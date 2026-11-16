#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

/* Linux drm_version: each length immediately precedes its pointer. */
struct drm_version {
  int major, minor, patch;
  size_t name_len;
  char *name;
  size_t date_len;
  char *date;
  size_t desc_len;
  char *desc;
};
#define DRM_IOCTL_VERSION _IOWR('d', 0x00, struct drm_version)
_Static_assert(sizeof(struct drm_version) == 64, "x86_64 drm_version size");
_Static_assert(offsetof(struct drm_version, name) == 24 &&
                   offsetof(struct drm_version, date_len) == 32 &&
                   offsetof(struct drm_version, date) == 40 &&
                   offsetof(struct drm_version, desc_len) == 48 &&
                   offsetof(struct drm_version, desc) == 56,
               "DRM UAPI offsets");

int main(void) {
  int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
  int ok = 1;
  if (fd < 0) {
    printf("DRM_VERSION open errno=%d verdict=FAIL\n", errno);
    return 1;
  }
  struct drm_version query = {0};
  if (ioctl(fd, DRM_IOCTL_VERSION, &query) != 0 || query.name_len == 0 ||
      query.name_len > 255 || query.date_len > 255 || query.desc_len > 255) {
    printf("DRM_VERSION query errno=%d verdict=FAIL\n", errno);
    close(fd);
    return 1;
  }
  unsigned char name[3] = {0xcc, 0xcc, 0xcc};
  unsigned char date[3] = {0xcc, 0xcc, 0xcc};
  unsigned char desc[3] = {0xcc, 0xcc, 0xcc};
  struct drm_version limited = {.name_len = 1,
                                .name = (char *)&name[1],
                                .date_len = 1,
                                .date = (char *)&date[1],
                                .desc_len = 1,
                                .desc = (char *)&desc[1]};
  if (ioctl(fd, DRM_IOCTL_VERSION, &limited) != 0 ||
      limited.name != (char *)&name[1] || limited.date != (char *)&date[1] ||
      limited.desc != (char *)&desc[1] || limited.name_len != query.name_len ||
      limited.date_len != query.date_len ||
      limited.desc_len != query.desc_len || name[0] != 0xcc ||
      name[2] != 0xcc || date[0] != 0xcc || date[2] != 0xcc ||
      desc[0] != 0xcc || desc[2] != 0xcc || name[1] == 0xcc)
    ok = 0;
  struct drm_version invalid = {.name_len = 1, .name = (char *)(uintptr_t)1};
  errno = 0;
  if (ioctl(fd, DRM_IOCTL_VERSION, &invalid) != -1 || errno != EFAULT)
    ok = 0;
  if (close(fd) != 0)
    ok = 0;
  printf("DRM_VERSION bounds_and_layout verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
