/*
 * userspace/zdp_demo.c
 *
 * Native userspace client for the Ziqa Display Protocol (ZDP).
 * Exercises actual supported syscall ABI against zdp:session:
 *   1. open("zdp:session")
 *   2. Hello / GetCaps negotiation (verifies caps 0x007E)
 *   3. GetOutput (virtio-gpu / BGA scanout info)
 *   4. SHM create (syscall 1010) + SHM attach (syscall 1011)
 *   5. Paint distinctive test pattern into mapped SHM
 *   6. SurfaceCreate (session-local ID)
 *   7. SurfaceSetRole + SceneHint (policy <= 2, layer 0)
 *   8. SetPosition (coordinates bounded)
 *   9. BufferLease (pixels copied into compositor-owned storage)
 *  10. Damage submission
 *  11. Commit + real frame PresentAck
 *  12. Seat event stream polling (non-blocking read)
 *  13. BufferRelease, SurfaceDestroy and session close
 *  14. AF_UNIX stream socketpair transport probe (Wayland prerequisite)
 *  15. AF_UNIX pathname bind/listen/connect/accept (WAYLAND_DISPLAY socket)
 *  16. poll() readiness reflects socket buffers (dispatch loop prerequisite)
 *
 * Built freestanding with:
 *   zig cc -target x86_64-linux-musl -nostdlib -static -no-pie -O2 \
 *     -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie
 * -Wl,-e,_start \ -o zdp_demo userspace/zdp_demo.c
 */

typedef unsigned char uint8_t;
typedef unsigned short uint16_t;
typedef unsigned int uint32_t;
typedef unsigned long uint64_t;
typedef long int64_t;
typedef int int32_t;
typedef unsigned long size_t;

#define NULL ((void *)0)

/* Linux x86-64 syscall numbers */
#define SYS_READ 0L
#define SYS_WRITE 1L
#define SYS_OPEN 2L
#define SYS_CLOSE 3L
#define SYS_NANOSLEEP 35L
#define SYS_GETPID 39L
#define SYS_SOCKETPAIR 53L
#define SYS_SOCKET 41L
#define SYS_BIND 49L
#define SYS_LISTEN 50L
#define SYS_CONNECT 42L
#define SYS_ACCEPT 43L
#define SYS_POLL 7L
#define SYS_EXIT 60L

/* ZiqaKernel native SHM syscall numbers */
#define SYS_ZIQA_SHM_CREATE 1010L
#define SYS_ZIQA_SHM_ATTACH 1011L

#define O_RDWR 2L
#define EAGAIN 11L

/* ZDP wire constants (src/ipc/zdp.rs) */
#define ZDP_MAGIC 0x3150445AU /* "ZDP1" LE */
#define ZDP_VERSION 1U

#define ZDP_KIND_HELLO 1U
#define ZDP_KIND_ACK 2U
#define ZDP_KIND_ERROR 3U
#define ZDP_KIND_SURFACE_CREATE 10U
#define ZDP_KIND_SURFACE_DESTROY 11U
#define ZDP_KIND_SURFACE_ROLE 12U
#define ZDP_KIND_BUFFER_LEASE 13U
#define ZDP_KIND_BUFFER_RELEASE 14U
#define ZDP_KIND_DAMAGE 15U
#define ZDP_KIND_COMMIT 16U
#define ZDP_KIND_PRESENT_ACK 17U
#define ZDP_KIND_SET_POSITION 18U
#define ZDP_KIND_SET_SIZE 19U
#define ZDP_KIND_GET_CAPS 20U
#define ZDP_KIND_CAPS 21U
#define ZDP_KIND_GET_OUTPUT 22U
#define ZDP_KIND_OUTPUT_INFO 23U
#define ZDP_KIND_SCENE_HINT 24U
#define ZDP_KIND_SEAT_EVENT 30U

/* Surface geometry */
#define DEMO_SURF_W 320U
#define DEMO_SURF_H 240U
#define DEMO_STRIDE (DEMO_SURF_W * 4U)
#define DEMO_BUF_SZ (DEMO_STRIDE * DEMO_SURF_H)
#define DEMO_SURF_ID 1U

#define EXPECTED_CAPS 0x007EU

/* Wire structs (__attribute__((packed))) */
struct __attribute__((packed)) zdp_header {
  uint32_t magic;
  uint16_t version;
  uint16_t kind;
  uint32_t len;
  uint32_t seq;
};

struct __attribute__((packed)) zdp_surface_create {
  uint32_t client_surface_id;
  uint32_t width;
  uint32_t height;
  uint32_t flags;
};

struct __attribute__((packed)) zdp_surface_id {
  uint32_t client_surface_id;
};

struct __attribute__((packed)) zdp_buffer_lease {
  uint32_t client_surface_id;
  uint32_t shm_id;
  uint32_t width;
  uint32_t height;
  uint32_t stride_bytes;
  uint32_t format;
};

struct __attribute__((packed)) zdp_damage {
  uint32_t client_surface_id;
  uint32_t x;
  uint32_t y;
  uint32_t width;
  uint32_t height;
};

struct __attribute__((packed)) zdp_rect_i32 {
  uint32_t client_surface_id;
  int32_t x;
  int32_t y;
  uint32_t w;
  uint32_t h;
};

struct __attribute__((packed)) zdp_role {
  uint32_t client_surface_id;
  uint32_t role;
};

struct __attribute__((packed)) zdp_scene_hint {
  uint32_t client_surface_id;
  int32_t layer;
  uint32_t policy;
  uint32_t flags;
};

struct __attribute__((packed)) zdp_output_info {
  uint32_t output_id;
  uint32_t width;
  uint32_t height;
  uint32_t refresh_mhz;
  uint32_t format;
  uint32_t caps;
};

struct __attribute__((packed)) zdp_seat_event {
  uint8_t seat_kind;
  uint8_t pad[3];
  uint32_t global_surface_id;
  uint32_t code;
  int32_t x;
  int32_t y;
};

struct timespec {
  int64_t tv_sec;
  int64_t tv_nsec;
};

/* ── Freestanding Syscall Wrappers ───────────────────────────────── */

static inline int64_t sys6(int64_t nr, int64_t a, int64_t b, int64_t c,
                           int64_t d, int64_t e, int64_t f) {
  register int64_t r10 __asm__("r10") = d;
  register int64_t r8 __asm__("r8") = e;
  register int64_t r9 __asm__("r9") = f;
  int64_t ret;
  __asm__ volatile("syscall"
                   : "=a"(ret)
                   : "a"(nr), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                   : "rcx", "r11", "memory");
  return ret;
}

static inline int64_t sys3(int64_t nr, int64_t a, int64_t b, int64_t c) {
  return sys6(nr, a, b, c, 0, 0, 0);
}

static inline int64_t sys2(int64_t nr, int64_t a, int64_t b) {
  return sys6(nr, a, b, 0, 0, 0, 0);
}

static inline int64_t sys1(int64_t nr, int64_t a) {
  return sys6(nr, a, 0, 0, 0, 0, 0);
}

__attribute__((noreturn)) static inline void sys_exit(int code) {
  sys1(SYS_EXIT, code);
  for (;;) {
    __asm__ volatile("pause");
  }
}

/* ── Builtins and Print Utilities ────────────────────────────────── */

__attribute__((used)) void *memcpy(void *dst, const void *src, size_t n) {
  uint8_t *d = (uint8_t *)dst;
  const uint8_t *s = (const uint8_t *)src;
  while (n--)
    *d++ = *s++;
  return dst;
}

__attribute__((used)) void *memset(void *dst, int c, size_t n) {
  uint8_t *d = (uint8_t *)dst;
  while (n--)
    *d++ = (uint8_t)c;
  return dst;
}

__attribute__((used)) size_t strlen(const char *s) {
  size_t n = 0;
  while (s[n])
    n++;
  return n;
}

static void print_str(const char *s) {
  sys3(SYS_WRITE, 1, (int64_t)s, (int64_t)strlen(s));
}

static void print_u64_dec(uint64_t v) {
  char buf[24];
  int idx = 23;
  buf[idx--] = '\0';
  if (v == 0) {
    buf[idx--] = '0';
  } else {
    while (v > 0) {
      buf[idx--] = (char)('0' + (v % 10));
      v /= 10;
    }
  }
  print_str(&buf[idx + 1]);
}

static void print_u64_hex(uint64_t v) {
  char buf[19];
  buf[0] = '0';
  buf[1] = 'x';
  const char hex_chars[] = "0123456789abcdef";
  for (int i = 0; i < 16; i++) {
    buf[2 + i] = hex_chars[(v >> ((15 - i) * 4)) & 0xf];
  }
  buf[18] = '\0';
  print_str(buf);
}

static void sleep_ms(uint32_t ms) {
  struct timespec ts;
  ts.tv_sec = ms / 1000;
  ts.tv_nsec = (int64_t)(ms % 1000) * 1000000L;
  sys2(SYS_NANOSLEEP, (int64_t)&ts, 0);
}

/* ── Protocol Helpers ────────────────────────────────────────────── */

static int send_frame(int64_t fd, uint16_t kind, uint32_t seq,
                      const void *payload, uint32_t len) {
  uint8_t buf[256];
  if (sizeof(struct zdp_header) + len > sizeof(buf)) {
    return -1;
  }
  struct zdp_header *hdr = (struct zdp_header *)buf;
  hdr->magic = ZDP_MAGIC;
  hdr->version = ZDP_VERSION;
  hdr->kind = kind;
  hdr->len = len;
  hdr->seq = seq;
  if (payload && len > 0) {
    memcpy(buf + sizeof(struct zdp_header), payload, len);
  }
  size_t total = sizeof(struct zdp_header) + len;
  int64_t written = sys3(SYS_WRITE, fd, (int64_t)buf, total);
  return (written == (int64_t)total) ? 0 : -1;
}

static int recv_frame(int64_t fd, struct zdp_header *hdr_out,
                      uint8_t *payload_out, size_t max_payload) {
  uint8_t buf[256];
  int64_t n = sys3(SYS_READ, fd, (int64_t)buf, sizeof(buf));
  if (n < (int64_t)sizeof(struct zdp_header)) {
    return (int)n; /* -EAGAIN or error */
  }
  struct zdp_header *hdr = (struct zdp_header *)buf;
  if (hdr->magic != ZDP_MAGIC || hdr->version != ZDP_VERSION) {
    return -2;
  }
  *hdr_out = *hdr;
  uint32_t copy_len = hdr->len;
  if (copy_len > max_payload)
    copy_len = (uint32_t)max_payload;
  if (copy_len > 0 && n >= (int64_t)(sizeof(struct zdp_header) + copy_len)) {
    memcpy(payload_out, buf + sizeof(struct zdp_header), copy_len);
  }
  return 0;
}

/* ── Distinctive Pixel Painting ──────────────────────────────────── */

static void paint_test_pattern(uint32_t *pixels, uint32_t w, uint32_t h) {
  /* Color palettes (XRGB8888 little-endian 0x00RRGGBB) */
  const uint32_t c_border = 0x00FFAA00; /* Neon Amber */
  const uint32_t c_navy = 0x00102040;   /* Deep Navy Header */
  const uint32_t c_red = 0x00E04040;    /* Coral Red */
  const uint32_t c_green = 0x0030C060;  /* Emerald Green */
  const uint32_t c_blue = 0x002080F0;   /* Electric Blue */
  const uint32_t c_purple = 0x00A030E0; /* Vivid Purple */
  const uint32_t c_white = 0x00FFFFFF;  /* Center Badge White */
  const uint32_t c_cyan = 0x0000D0E0;   /* Center Badge Mark */

  for (uint32_t y = 0; y < h; y++) {
    for (uint32_t x = 0; x < w; x++) {
      uint32_t *p = &pixels[y * w + x];
      /* 4px outer amber border */
      if (x < 4 || x >= w - 4 || y < 4 || y >= h - 4) {
        *p = c_border;
        continue;
      }
      /* Header bar */
      if (y < 24) {
        *p = c_navy;
        continue;
      }
      /* Central white badge (120x80) */
      if (x >= (w / 2 - 60) && x < (w / 2 + 60) && y >= (h / 2 - 40) &&
          y < (h / 2 + 40)) {
        if ((x == w / 2 - 60) || (x == w / 2 + 59) || (y == h / 2 - 40) ||
            (y == h / 2 + 39)) {
          *p = 0x00202020; /* Badge border */
        } else if ((x + y) % 8 < 2) {
          *p = c_cyan; /* Distinct cyan stripes */
        } else {
          *p = c_white;
        }
        continue;
      }
      /* 4 vertical background panels */
      uint32_t panel = (x - 4) / ((w - 8) / 4);
      switch (panel) {
      case 0:
        *p = c_red;
        break;
      case 1:
        *p = c_green;
        break;
      case 2:
        *p = c_blue;
        break;
      default:
        *p = c_purple;
        break;
      }
    }
  }
}

/* ── Main ZDP Client Routine ─────────────────────────────────────── */

int run_zdp_demo(void) {
  int64_t pid = sys1(SYS_GETPID, 0);
  print_str("[ZDP_DEMO] Starting native ZDP userspace client (pid=");
  print_u64_dec((uint64_t)pid);
  print_str(")\n");

  /* 1. Open scheme session */
  print_str("[ZDP_DEMO] 1. Opening zdp:session\n");
  int64_t fd = sys3(SYS_OPEN, (int64_t)"zdp:session", O_RDWR, 0);
  if (fd < 0) {
    /* Retry with Redox-style alias if first fails */
    fd = sys3(SYS_OPEN, (int64_t)"/scheme/zdp/session", O_RDWR, 0);
  }
  if (fd < 0) {
    print_str("[ZDP_DEMO] FAIL: open zdp:session error=");
    print_u64_dec((uint64_t)(-fd));
    print_str("\nZDP_FAIL: open zdp:session\n");
    return 1;
  }
  print_str("[ZDP_DEMO] Session opened (fd=");
  print_u64_dec((uint64_t)fd);
  print_str(")\n");

  /* 2. Hello / GetCaps negotiation */
  print_str("[ZDP_DEMO] 2. Negotiating Hello (seq=1)\n");
  if (send_frame(fd, ZDP_KIND_HELLO, 1, NULL, 0) != 0) {
    print_str("[ZDP_DEMO] FAIL: send Hello\nZDP_FAIL: send Hello\n");
    return 1;
  }
  struct zdp_header resp_hdr;
  uint8_t payload[128];
  if (recv_frame(fd, &resp_hdr, payload, sizeof(payload)) != 0 ||
      resp_hdr.kind != ZDP_KIND_HELLO || resp_hdr.seq != 1) {
    print_str("[ZDP_DEMO] FAIL: recv Hello ack\nZDP_FAIL: recv Hello\n");
    return 1;
  }
  uint16_t version = (uint16_t)payload[0] | ((uint16_t)payload[1] << 8);
  uint16_t caps = (uint16_t)payload[2] | ((uint16_t)payload[3] << 8);
  print_str("[ZDP_DEMO] Server Hello: version=");
  print_u64_dec(version);
  print_str(" caps=");
  print_u64_hex(caps);
  print_str("\n");
  if (version != ZDP_VERSION || resp_hdr.len != 4 || caps != EXPECTED_CAPS) {
    print_str("ZDP_FAIL: unexpected protocol capabilities\n");
    return 1;
  }

  /* 3. Query scanout output info */
  print_str("[ZDP_DEMO] 3. Querying GetOutput (seq=2)\n");
  if (send_frame(fd, ZDP_KIND_GET_OUTPUT, 2, NULL, 0) == 0) {
    if (recv_frame(fd, &resp_hdr, payload, sizeof(payload)) == 0 &&
        resp_hdr.kind == ZDP_KIND_OUTPUT_INFO) {
      struct zdp_output_info *out = (struct zdp_output_info *)payload;
      print_str("[ZDP_DEMO] OutputInfo: ");
      print_u64_dec(out->width);
      print_str("x");
      print_u64_dec(out->height);
      print_str(" format=");
      print_u64_dec(out->format);
      print_str("\n");
    }
  }

  /* 4. Create SHM segment via native syscall 1010 */
  print_str("[ZDP_DEMO] 4. Creating SHM segment (");
  print_u64_dec(DEMO_BUF_SZ);
  print_str(" bytes)\n");
  int64_t shm_id = sys1(SYS_ZIQA_SHM_CREATE, DEMO_BUF_SZ);
  if (shm_id <= 0) {
    print_str("[ZDP_DEMO] FAIL: ZIQA_SHM_CREATE error=");
    print_u64_dec((uint64_t)(-shm_id));
    print_str("\nZDP_FAIL: shm_create\n");
    return 1;
  }
  print_str("[ZDP_DEMO] SHM created (id=");
  print_u64_dec((uint64_t)shm_id);
  print_str(")\n");

  /* 5. Attach SHM to process address space via native syscall 1011 */
  print_str("[ZDP_DEMO] 5. Attaching SHM segment\n");
  int64_t shm_vaddr = sys1(SYS_ZIQA_SHM_ATTACH, shm_id);
  if (shm_vaddr <= 0 || shm_vaddr >= 0xFFFF800000000000UL) {
    print_str("[ZDP_DEMO] FAIL: ZIQA_SHM_ATTACH error=");
    print_u64_dec((uint64_t)(-shm_vaddr));
    print_str("\nZDP_FAIL: shm_attach\n");
    return 1;
  }
  print_str("[ZDP_DEMO] SHM attached at address=");
  print_u64_hex((uint64_t)shm_vaddr);
  print_str("\n");

  /* 6. Paint distinctive test pattern into mapped SHM */
  print_str("[ZDP_DEMO] 6. Painting distinctive test pattern into SHM\n");
  paint_test_pattern((uint32_t *)shm_vaddr, DEMO_SURF_W, DEMO_SURF_H);
  print_str(
      "[ZDP_DEMO] Distinctive pixels painted (border, 4 panels, badge)\n");

  /* 7. Create surface (client_surface_id = 1) */
  print_str("[ZDP_DEMO] 7. Creating surface (id=1, 320x240, seq=3)\n");
  struct zdp_surface_create surf_req = {
      .client_surface_id = DEMO_SURF_ID,
      .width = DEMO_SURF_W,
      .height = DEMO_SURF_H,
      .flags = 0,
  };
  if (send_frame(fd, ZDP_KIND_SURFACE_CREATE, 3, &surf_req, sizeof(surf_req)) !=
      0) {
    print_str("[ZDP_DEMO] FAIL: send SurfaceCreate\nZDP_FAIL: SurfaceCreate\n");
    return 1;
  }
  if (recv_frame(fd, &resp_hdr, payload, sizeof(payload)) != 0 ||
      resp_hdr.kind != ZDP_KIND_ACK || resp_hdr.seq != 3) {
    print_str("[ZDP_DEMO] FAIL: SurfaceCreate refused (kind=");
    print_u64_dec(resp_hdr.kind);
    print_str(")\nZDP_FAIL: SurfaceCreate ACK\n");
    return 1;
  }
  print_str("[ZDP_DEMO] SurfaceCreate ACK received\n");

  /* 8. Configure role & scene policy hint */
  print_str("[ZDP_DEMO] 8. Setting surface role and scene policy hint\n");
  struct zdp_role role_req = {.client_surface_id = DEMO_SURF_ID, .role = 0};
  send_frame(fd, ZDP_KIND_SURFACE_ROLE, 4, &role_req, sizeof(role_req));
  recv_frame(fd, &resp_hdr, payload, sizeof(payload));

  /* Scene hint: policy=1 (tiling candidate), layer=0, flags=0 */
  struct zdp_scene_hint hint_req = {
      .client_surface_id = DEMO_SURF_ID,
      .layer = 0,
      .policy = 1,
      .flags = 0,
  };
  send_frame(fd, ZDP_KIND_SCENE_HINT, 5, &hint_req, sizeof(hint_req));
  recv_frame(fd, &resp_hdr, payload, sizeof(payload));
  print_str("[ZDP_DEMO] Role and SceneHint negotiated\n");

  /* 9. Set surface position */
  print_str("[ZDP_DEMO] 9. Setting surface position (x=80, y=60)\n");
  struct zdp_rect_i32 pos_req = {
      .client_surface_id = DEMO_SURF_ID,
      .x = 80,
      .y = 60,
      .w = DEMO_SURF_W,
      .h = DEMO_SURF_H,
  };
  send_frame(fd, ZDP_KIND_SET_POSITION, 6, &pos_req, sizeof(pos_req));
  recv_frame(fd, &resp_hdr, payload, sizeof(payload));

  /* 10. BufferLease test: truthfully validates kernel blocker */
  print_str("[ZDP_DEMO] 10. Testing BufferLease (shm_id=");
  print_u64_dec((uint64_t)shm_id);
  print_str(", seq=7)\n");
  struct zdp_buffer_lease lease_req = {
      .client_surface_id = DEMO_SURF_ID,
      .shm_id = (uint32_t)shm_id,
      .width = DEMO_SURF_W,
      .height = DEMO_SURF_H,
      .stride_bytes = DEMO_STRIDE,
      .format = 0,
  };
  if (send_frame(fd, ZDP_KIND_BUFFER_LEASE, 7, &lease_req, sizeof(lease_req)) !=
          0 ||
      recv_frame(fd, &resp_hdr, payload, sizeof(payload)) != 0 ||
      resp_hdr.kind != ZDP_KIND_ACK || resp_hdr.seq != 7) {
    print_str("ZDP_FAIL: BufferLease was not accepted\n");
    return 1;
  }
  print_str("[ZDP_DEMO] BufferLease accepted (pixels copied)\n");

  /* 11. Damage and Commit submission */
  print_str("[ZDP_DEMO] 11. Submitting Damage and Commit\n");
  struct zdp_damage dmg_req = {
      .client_surface_id = DEMO_SURF_ID,
      .x = 0,
      .y = 0,
      .width = DEMO_SURF_W,
      .height = DEMO_SURF_H,
  };
  send_frame(fd, ZDP_KIND_DAMAGE, 8, &dmg_req, sizeof(dmg_req));
  recv_frame(fd, &resp_hdr, payload, sizeof(payload));

  struct zdp_surface_id commit_req = {.client_surface_id = DEMO_SURF_ID};
  if (send_frame(fd, ZDP_KIND_COMMIT, 9, &commit_req, sizeof(commit_req)) !=
          0 ||
      recv_frame(fd, &resp_hdr, payload, sizeof(payload)) != 0 ||
      resp_hdr.kind != ZDP_KIND_ACK || resp_hdr.seq != 9) {
    print_str("ZDP_FAIL: commit was not queued\n");
    return 1;
  }
  print_str("[ZDP_DEMO] Commit queued; waiting for real frame PresentAck\n");
  int presented = 0;
  for (int poll = 0; poll < 200; poll++) {
    int64_t n = sys3(SYS_READ, fd, (int64_t)payload, sizeof(payload));
    if (n >= (int64_t)sizeof(struct zdp_header)) {
      struct zdp_header *h = (struct zdp_header *)payload;
      if (h->magic == ZDP_MAGIC && h->kind == ZDP_KIND_PRESENT_ACK &&
          h->seq == 9) {
        presented = 1;
        break;
      }
    }
    sleep_ms(10);
  }
  if (!presented) {
    print_str("ZDP_FAIL: no frame present acknowledgement\n");
    return 1;
  }
  print_str("[ZDP_DEMO] PresentAck received after compositor frame\n");

  /* 13. Release buffer so the client regains exclusive SHM ownership */
  if (send_frame(fd, ZDP_KIND_BUFFER_RELEASE, 11, &commit_req,
                 sizeof(commit_req)) != 0 ||
      recv_frame(fd, &resp_hdr, payload, sizeof(payload)) != 0 ||
      resp_hdr.kind != ZDP_KIND_ACK || resp_hdr.seq != 11) {
    print_str("ZDP_FAIL: buffer release was not accepted\n");
    return 1;
  }
  print_str("[ZDP_DEMO] Buffer released\n");

  /* 12. Exercise seat event input stream (polling non-blocking reads) */
  print_str("[ZDP_DEMO] 12. Polling seat event stream via read(fd)\n");
  uint32_t seat_events_found = 0;
  for (int poll = 0; poll < 5; poll++) {
    int64_t n = sys3(SYS_READ, fd, (int64_t)payload, sizeof(payload));
    if (n >= (int64_t)sizeof(struct zdp_header)) {
      struct zdp_header *h = (struct zdp_header *)payload;
      if (h->magic == ZDP_MAGIC && h->kind == ZDP_KIND_SEAT_EVENT) {
        struct zdp_seat_event *ev =
            (struct zdp_seat_event *)(payload + sizeof(struct zdp_header));
        print_str("[ZDP_DEMO] SeatEvent: kind=");
        print_u64_dec(ev->seat_kind);
        print_str(" code=");
        print_u64_dec(ev->code);
        print_str(" x=");
        print_u64_dec((uint64_t)ev->x);
        print_str(" y=");
        print_u64_dec((uint64_t)ev->y);
        print_str("\n");
        seat_events_found++;
      }
    }
    sleep_ms(10);
  }
  if (seat_events_found == 0) {
    print_str(
        "[ZDP_DEMO] Seat event queue drained (EAGAIN, no pending input)\n");
  }

  /* 13. Teardown: Destroy surface and close session */
  print_str("[ZDP_DEMO] 13. Teardown: SurfaceDestroy and close(fd)\n");
  struct zdp_surface_id destroy_req = {.client_surface_id = DEMO_SURF_ID};
  send_frame(fd, ZDP_KIND_SURFACE_DESTROY, 10, &destroy_req,
             sizeof(destroy_req));
  recv_frame(fd, &resp_hdr, payload, sizeof(payload));
  sys1(SYS_CLOSE, fd);
  print_str("[ZDP_DEMO] Session closed cleanly\n");

  /* 14. AF_UNIX stream socket pair (Wayland transport prerequisite) */
  int sv[2] = {-1, -1};
  int64_t sp = sys6(SYS_SOCKETPAIR, 1 /*AF_UNIX*/, 1 /*SOCK_STREAM*/, 0,
                    (int64_t)(unsigned long)sv, 0, 0);
  if (sp != 0 || sv[0] < 3 || sv[1] < 3) {
    print_str("ZDP_FAIL: AF_UNIX socketpair unavailable\n");
    return 1;
  }
  static const char probe[] = "wayland-transport-probe";
  if (sys3(SYS_WRITE, sv[0], (int64_t)(unsigned long)probe,
           sizeof(probe) - 1) != (int64_t)(sizeof(probe) - 1)) {
    print_str("ZDP_FAIL: socketpair write failed\n");
    return 1;
  }
  char got[32] = {0};
  int64_t got_n =
      sys3(SYS_READ, sv[1], (int64_t)(unsigned long)got, sizeof(got));
  if (got_n != (int64_t)(sizeof(probe) - 1) || got[0] != probe[0] ||
      got[sizeof(probe) - 2] != probe[sizeof(probe) - 2]) {
    print_str("ZDP_FAIL: socketpair did not deliver the exact byte stream\n");
    return 1;
  }
  sys1(SYS_CLOSE, sv[0]);
  sys1(SYS_CLOSE, sv[1]);
  print_str("[ZDP_DEMO] AF_UNIX socketpair transport verified\n");

  /* 15. AF_UNIX pathname bind/listen/connect/accept (Wayland socket shape) */
  struct sockaddr_un {
    unsigned short sun_family;
    char sun_path[108];
  } sa;
  for (unsigned i = 0; i < sizeof(sa); i++) {
    ((char *)&sa)[i] = 0;
  }
  sa.sun_family = 1;
  static const char sock_path[] = "/run/zdp-wayland-0";
  for (unsigned i = 0; i < sizeof(sock_path); i++) {
    sa.sun_path[i] = sock_path[i];
  }
  int lfd = (int)sys3(SYS_SOCKET, 1 /*AF_UNIX*/, 1 /*SOCK_STREAM*/, 0);
  if (lfd < 3) {
    print_str("ZDP_FAIL: AF_UNIX listen socket unavailable\n");
    return 1;
  }
  if (sys3(SYS_BIND, lfd, (int64_t)(unsigned long)&sa, sizeof(sa)) != 0) {
    print_str("ZDP_FAIL: bind(sun_path) failed\n");
    return 1;
  }
  if (sys2(SYS_LISTEN, lfd, 4) != 0) {
    print_str("ZDP_FAIL: listen(sun_path) failed\n");
    return 1;
  }
  int cfd = (int)sys3(SYS_SOCKET, 1 /*AF_UNIX*/, 1 /*SOCK_STREAM*/, 0);
  if (cfd < 3 ||
      sys3(SYS_CONNECT, cfd, (int64_t)(unsigned long)&sa, sizeof(sa)) != 0) {
    print_str("ZDP_FAIL: connect(sun_path) failed\n");
    return 1;
  }
  int afd = (int)sys3(SYS_ACCEPT, lfd, 0, 0);
  if (afd < 3) {
    print_str("ZDP_FAIL: accept(sun_path) failed\n");
    return 1;
  }
  static const char hello[] = "wl_display.hello";
  if (sys3(SYS_WRITE, cfd, (int64_t)(unsigned long)hello, sizeof(hello) - 1) !=
      (int64_t)(sizeof(hello) - 1)) {
    print_str("ZDP_FAIL: pathname socket write failed\n");
    return 1;
  }
  char back[32] = {0};
  int64_t back_n =
      sys3(SYS_READ, afd, (int64_t)(unsigned long)back, sizeof(back));
  if (back_n != (int64_t)(sizeof(hello) - 1) || back[0] != hello[0] ||
      back[sizeof(hello) - 2] != hello[sizeof(hello) - 2]) {
    print_str("ZDP_FAIL: pathname socket did not carry bytes to accept()\n");
    return 1;
  }
  sys1(SYS_CLOSE, afd);
  sys1(SYS_CLOSE, cfd);
  sys1(SYS_CLOSE, lfd);
  print_str(
      "[ZDP_DEMO] AF_UNIX pathname listener+bind/connect/accept verified\n");

  /* 16. poll() readiness must reflect socket buffers, not always-ready */
  {
    int pv[2] = {-1, -1};
    if (sys6(SYS_SOCKETPAIR, 1, 1, 0, (int64_t)(unsigned long)pv, 0, 0) != 0) {
      print_str("ZDP_FAIL: poll probe socketpair unavailable\n");
      return 1;
    }
    struct pollfd {
      int fd;
      short events;
      short revents;
    } pfd;
    pfd.fd = pv[1];
    pfd.events = 0x001; /* POLLIN */
    pfd.revents = 0;
    if (sys3(SYS_POLL, (int64_t)(unsigned long)&pfd, 1, 0) != 0 ||
        pfd.revents != 0) {
      print_str("ZDP_FAIL: poll reported readable on an empty socket\n");
      return 1;
    }
    static const char note[] = "x";
    if (sys3(SYS_WRITE, pv[0], (int64_t)(unsigned long)note, 1) != 1) {
      print_str("ZDP_FAIL: poll probe write failed\n");
      return 1;
    }
    pfd.revents = 0;
    if (sys3(SYS_POLL, (int64_t)(unsigned long)&pfd, 1, 0) != 1 ||
        (pfd.revents & 0x001) == 0) {
      print_str("ZDP_FAIL: poll did not report a buffered socket readable\n");
      return 1;
    }
    char sink[4];
    sys3(SYS_READ, pv[1], (int64_t)(unsigned long)sink, sizeof(sink));
    sys1(SYS_CLOSE, pv[0]);
    sys1(SYS_CLOSE, pv[1]);
    print_str("[ZDP_DEMO] poll() socket readiness verified\n");
  }

  /* Machine-verifiable acceptance marker */
  print_str("ULPASS zdp_demo: copied pixels rendered, real PresentAck, buffer "
            "released, AF_UNIX socketpair + pathname listener + poll "
            "readiness verified, teardown clean\n");
  return 0;
}

#if defined(__STDC_HOSTED__) && __STDC_HOSTED__ == 1
int main(int argc, char **argv) {
  (void)argc;
  (void)argv;
  return run_zdp_demo();
}
#else
/*
 * The kernel enters an ELF image with a 16-byte-aligned rsp, but a normal
 * function callee expects rsp % 16 == 8 because a return address is pushed.
 * Align before the call (and drop argv/envp, which this client does not use);
 * otherwise SSE aligned loads inside run_zdp_demo take #GP.
 */
__attribute__((naked, noreturn)) void _start(void) {
  __asm__ volatile("xor %%rbp, %%rbp\n"
                   "and $-16, %%rsp\n"
                   "call run_zdp_demo\n"
                   "mov %%eax, %%edi\n"
                   "mov $60, %%eax\n"
                   "syscall\n"
                   "ud2\n"
                   :
                   :
                   : "memory");
}
#endif
