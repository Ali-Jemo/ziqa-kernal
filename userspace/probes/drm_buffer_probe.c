#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/types.h>
#include <unistd.h>

/* Linux DRM UAPI, kept local so a static musl build needs no libdrm. */
struct drm_get_cap {
  uint64_t capability;
  uint64_t value;
};
struct drm_mode_create_dumb {
  uint32_t height, width, bpp, flags;
  uint32_t handle, pitch;
  uint64_t size;
};
struct drm_mode_map_dumb {
  uint32_t handle, pad;
  uint64_t offset;
};
struct drm_mode_destroy_dumb {
  uint32_t handle;
};
#define DRM_IOCTL_GET_CAP _IOWR('d', 0x0c, struct drm_get_cap)
#define DRM_IOCTL_MODE_CREATE_DUMB _IOWR('d', 0xb2, struct drm_mode_create_dumb)
#define DRM_IOCTL_MODE_MAP_DUMB _IOWR('d', 0xb3, struct drm_mode_map_dumb)
#define DRM_IOCTL_MODE_DESTROY_DUMB                                            \
  _IOWR('d', 0xb4, struct drm_mode_destroy_dumb)
#define DRM_CAP_DUMB_BUFFER 1

typedef char create_layout_is_32_bytes[sizeof(struct drm_mode_create_dumb) == 32
                                           ? 1
                                           : -1];
typedef char
    map_layout_is_16_bytes[sizeof(struct drm_mode_map_dumb) == 16 ? 1 : -1];
typedef char destroy_layout_is_4_bytes[sizeof(struct drm_mode_destroy_dumb) == 4
                                           ? 1
                                           : -1];

struct buffer {
  struct drm_mode_create_dumb create;
  struct drm_mode_map_dumb map;
  unsigned char *pixels;
  int created;
};

static void syscall_failure(const char *operation, unsigned int index) {
  int error = errno;
  fprintf(stderr, "FAIL %s buffer=%u errno=%d (%s)\n", operation, index, error,
          strerror(error));
}

static unsigned char pattern(unsigned int buffer, size_t offset) {
  return (unsigned char)((offset * 37u + (offset >> 8) + buffer * 113u + 19u) &
                         255u);
}

int main(void) {
  struct buffer buffers[2] = {0};
  struct drm_get_cap cap = {DRM_CAP_DUMB_BUFFER, 0};
  const uint32_t width = 64, height = 64, bpp = 32;
  int fd = -1, failed = 0;
  long page_size;
  unsigned int i;
  size_t j;

  fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
  if (fd < 0) {
    syscall_failure("open /dev/dri/card0", 0);
    return 1;
  }
  page_size = sysconf(_SC_PAGESIZE);
  if (page_size <= 0) {
    fprintf(stderr, "FAIL cannot determine page size\n");
    failed = 1;
    goto cleanup;
  }
  if (ioctl(fd, DRM_IOCTL_GET_CAP, &cap) != 0) {
    syscall_failure(
        "DRM_IOCTL_GET_CAP (dumb buffers unsupported or unavailable)", 0);
    failed = 1;
    goto cleanup;
  }
  if (cap.value != 1) {
    fprintf(stderr,
            "FAIL DRM_CAP_DUMB_BUFFER unsupported (value=%" PRIu64 ")\n",
            cap.value);
    failed = 1;
    goto cleanup;
  }

  for (i = 0; i < 2; i++) {
    struct buffer *b = &buffers[i];
    b->create.width = width;
    b->create.height = height;
    b->create.bpp = bpp;
    if (ioctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &b->create) != 0) {
      syscall_failure("DRM_IOCTL_MODE_CREATE_DUMB", i);
      failed = 1;
      goto cleanup;
    }
    b->created = 1;
    if (b->create.handle == 0 || b->create.pitch < width * (bpp / 8) ||
        b->create.size < (uint64_t)b->create.pitch * height ||
        b->create.size > SIZE_MAX) {
      fprintf(stderr,
              "FAIL create buffer=%u invalid handle=%" PRIu32 " pitch=%" PRIu32
              " size=%" PRIu64 "\n",
              i, b->create.handle, b->create.pitch, b->create.size);
      failed = 1;
      goto cleanup;
    }
    b->map.handle = b->create.handle;
    if (ioctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &b->map) != 0) {
      syscall_failure("DRM_IOCTL_MODE_MAP_DUMB", i);
      failed = 1;
      goto cleanup;
    }
    if (b->map.offset % (uint64_t)page_size != 0 || b->map.offset > INT64_MAX) {
      fprintf(stderr, "FAIL map buffer=%u invalid offset=%" PRIu64 "\n", i,
              b->map.offset);
      failed = 1;
      goto cleanup;
    }
  }
  if (buffers[0].create.handle == buffers[1].create.handle ||
      buffers[0].map.offset == buffers[1].map.offset) {
    fprintf(stderr,
            "FAIL buffers not independent: handles=%" PRIu32 ",%" PRIu32
            " offsets=%" PRIu64 ",%" PRIu64 "\n",
            buffers[0].create.handle, buffers[1].create.handle,
            buffers[0].map.offset, buffers[1].map.offset);
    failed = 1;
    goto cleanup;
  }
  for (i = 0; i < 2; i++) {
    struct buffer *b = &buffers[i];
    void *p = mmap(NULL, (size_t)b->create.size, PROT_READ | PROT_WRITE,
                   MAP_SHARED, fd, (off_t)b->map.offset);
    if (p == MAP_FAILED) {
      syscall_failure("mmap", i);
      failed = 1;
      goto cleanup;
    }
    b->pixels = p;
  }
  for (i = 0; i < 2; i++)
    for (j = 0; j < (size_t)buffers[i].create.size; j++)
      buffers[i].pixels[j] = pattern(i, j);
  /* Remapping must preserve the backing, not produce private zero pages. */
  for (i = 0; i < 2; i++) {
    struct buffer *b = &buffers[i];
    if (munmap(b->pixels, (size_t)b->create.size) != 0) {
      syscall_failure("munmap before remap", i);
      failed = 1;
      goto cleanup;
    }
    b->pixels = NULL;
    void *p = mmap(NULL, (size_t)b->create.size, PROT_READ | PROT_WRITE,
                   MAP_SHARED, fd, (off_t)b->map.offset);
    if (p == MAP_FAILED) {
      syscall_failure("mmap after unmap", i);
      failed = 1;
      goto cleanup;
    }
    b->pixels = p;
  }
  for (i = 0; i < 2; i++) {
    for (j = 0; j < (size_t)buffers[i].create.size; j++) {
      unsigned char expected = pattern(i, j);
      if (buffers[i].pixels[j] != expected) {
        fprintf(stderr,
                "FAIL isolation buffer=%u byte=%zu got=%u expected=%u\n", i, j,
                (unsigned int)buffers[i].pixels[j], (unsigned int)expected);
        failed = 1;
        goto cleanup;
      }
    }
  }

cleanup:
  for (i = 0; i < 2; i++) {
    if (buffers[i].pixels &&
        munmap(buffers[i].pixels, (size_t)buffers[i].create.size) != 0) {
      syscall_failure("munmap", i);
      failed = 1;
    }
    if (buffers[i].created) {
      struct drm_mode_destroy_dumb destroy = {buffers[i].create.handle};
      if (ioctl(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &destroy) != 0) {
        syscall_failure("DRM_IOCTL_MODE_DESTROY_DUMB", i);
        failed = 1;
      } else {
        struct drm_mode_map_dumb stale = {0};
        stale.handle = destroy.handle;
        if (ioctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &stale) == 0) {
          fprintf(stderr,
                  "FAIL destroyed buffer=%u handle=%" PRIu32
                  " remains mappable\n",
                  i, destroy.handle);
          failed = 1;
        }
      }
    }
  }
  if (close(fd) != 0) {
    syscall_failure("close", 0);
    failed = 1;
  }
  if (!failed)
    puts("PASS DRM dumb buffers: distinct handles and offsets, isolated "
         "read/write, destroyed");
  return failed ? 1 : 0;
}
