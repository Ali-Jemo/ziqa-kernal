// Sound probe: drives /dev/snd through the raw ioctl ABI (no alsa-lib).
// Opens the control and PCM nodes, sets HW params, writes a 440 Hz tone,
// drains, then records from the capture stream. The host checks the WAV
// QEMU's wav audiodev wrote (scripts/wavcheck.py); this prints the verdict
// for everything the guest can see itself.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define PCM_P "/dev/snd/pcmC0D0p"
#define PCM_C "/dev/snd/pcmC0D0c"
#define CTL "/dev/snd/controlC0"

#define HW_PARAMS 0xc2604111u
#define SW_PARAMS 0xc0884113u
#define STATUS 0x80984120u
#define PREPARE 0x4140u
#define START 0x4142u
#define DROP 0x4143u
#define DRAIN 0x4144u
#define WRITEI 0x40184150u
#define READI 0x80184151u
#define CTL_PVERSION 0x80045500u
#define PCM_PVERSION 0x80044100u

struct hwp {
  uint32_t flags;
  uint32_t masks[8][8];
  uint32_t iv[21][3];
  uint32_t rmask, cmask, info, msbits, rate_num, rate_den;
  uint64_t fifo;
  uint8_t sync[16];
  uint8_t reserved[48];
};
struct swp {
  int32_t tstamp_mode;
  uint32_t period_step, sleep_min, pad;
  uint64_t avail_min, xfer_align, start_threshold, stop_threshold,
      silence_threshold, silence_size, boundary;
  uint32_t proto, tstamp_type;
  uint8_t reserved[56];
};
struct xferi { int64_t result; void *buf; uint64_t frames; };
_Static_assert(sizeof(struct hwp) == 608, "hwp");
_Static_assert(sizeof(struct swp) == 136, "swp");

static int xi(int fd, unsigned long r, void *a) { return ioctl(fd, r, a) < 0 ? -errno : 0; }

static int set_hw(int fd, int fmt, int ch, int rate, int period, int buffer) {
  struct hwp p;
  memset(&p, 0, sizeof p);
  for (int i = 0; i < 3; i++) memset(p.masks[i], 0xff, 32);
  for (int i = 0; i < 12; i++) { p.iv[i][0] = 0; p.iv[i][1] = ~0u; }
  memset(p.masks[0], 0, 32); p.masks[0][0] = 1u << 3;  // RW_INTERLEAVED
  memset(p.masks[1], 0, 32); p.masks[1][fmt / 32] = 1u << (fmt % 32);
  int v[][2] = {{10, ch}, {11, rate}, {13, period}, {17, buffer}};
  for (int i = 0; i < 4; i++) p.iv[v[i][0] - 8][0] = p.iv[v[i][0] - 8][1] = v[i][1];
  p.rmask = ~0u;
  return xi(fd, HW_PARAMS, &p);
}
static int set_sw(int fd, uint64_t start) {
  struct swp s;
  memset(&s, 0, sizeof s);
  s.period_step = 1; s.avail_min = 1; s.start_threshold = 1; s.stop_threshold = 1; s.proto = 0x20012;
  int r = xi(fd, SW_PARAMS, &s);
  if (r) return r;
  uint64_t b = s.boundary;
  memset(&s, 0, sizeof s);
  s.period_step = 1; s.proto = 0x20012; s.avail_min = 1;
  s.start_threshold = start; s.stop_threshold = b;
  return xi(fd, SW_PARAMS, &s);
}
static int state(int fd) {
  uint8_t b[152];
  return ioctl(fd, STATUS, b) < 0 ? -errno : *(int *)b;
}

#define RATE 48000
#define SECS 2

int main(int argc, char **argv) {
  int fails = 0;
  int do_cap = argc > 1 && strcmp(argv[1], "cap") == 0;
#define CHECK(c, ...) do { if (!(c)) { printf("SNDFAIL " __VA_ARGS__); printf("\n"); fails++; } } while (0)

  int ctl = open(CTL, O_RDWR);
  CHECK(ctl >= 0, "open %s errno=%d", CTL, errno);
  int ver = 0;
  CHECK(ctl >= 0 && ioctl(ctl, CTL_PVERSION, &ver) == 0 && ver >> 16 == 2,
        "ctl pversion %#x errno=%d", ver, errno);

  int fd = open(PCM_P, O_RDWR);
  CHECK(fd >= 0, "open %s errno=%d", PCM_P, errno);
  if (fd < 0) { printf("SNDCHECK verdict=FAIL fails=%d\n", fails + 1); return 1; }
  CHECK(state(fd) == 0, "initial state %d want OPEN", state(fd));

  int r = set_hw(fd, 2 /*S16_LE*/, 2, RATE, 4800, 19200);
  CHECK(r == 0, "hw_params %d", r);
  r = set_sw(fd, 4800);
  CHECK(r == 0, "sw_params %d", r);
  CHECK(ioctl(fd, PREPARE, 0) == 0, "prepare errno=%d", errno);
  CHECK(state(fd) == 2, "state after prepare %d want PREPARED", state(fd));

  // The one PCM device is exclusively held by the open above.
  int fd2 = open(PCM_P, O_RDWR | O_NONBLOCK);
  CHECK(fd2 < 0 && errno == EBUSY, "second open fd=%d errno=%d want EBUSY", fd2, errno);

  int16_t *buf = malloc(RATE * SECS * 4);
  for (int i = 0; i < RATE * SECS; i++) {
    int16_t s = (int16_t)(16000 * sin(2 * M_PI * 440.0 * i / RATE));
    buf[2 * i] = buf[2 * i + 1] = s;
  }
  uint64_t left = RATE * SECS;
  int16_t *p = buf;
  while (left) {
    struct xferi x = {0, p, left > 4800 ? 4800 : left};
    r = xi(fd, WRITEI, &x);
    if (r) { CHECK(0, "writei %d (left %llu)", r, (unsigned long long)left); break; }
    CHECK(x.result > 0, "writei result %lld", (long long)x.result);
    if (x.result <= 0) break;
    p += x.result * 2;
    left -= x.result;
  }
  CHECK(state(fd) == 3, "state while playing %d want RUNNING", state(fd));
  CHECK(ioctl(fd, DRAIN, 0) == 0, "drain errno=%d", errno);
  CHECK(state(fd) <= 2, "state after drain %d", state(fd));
  close(fd);
  printf("SNDPLAY frames=%d rate=%d hz=440\n", RATE * SECS, RATE);

  // Capture: virtio-snd exposes stream 1 as capture. The data is the host's
  // silence, so only the transfer mechanics are asserted.
  int cap = do_cap ? open(PCM_C, O_RDWR) : -1;
  if (!do_cap) {
    printf("SNDINFO capture skipped (no arg)\n");
  } else if (cap < 0) {
    printf("SNDINFO capture node absent errno=%d\n", errno);
  } else {
    CHECK(set_hw(cap, 2, 1, RATE, 4800, 19200) == 0, "capture hw_params");
    CHECK(set_sw(cap, 1) == 0, "capture sw_params");
    CHECK(ioctl(cap, PREPARE, 0) == 0, "capture prepare");
    CHECK(ioctl(cap, START, 0) == 0, "capture start errno=%d", errno);
    int16_t cb[4800];
    struct xferi x = {0, cb, 4800};
    r = xi(cap, READI, &x);
    CHECK(r == 0 && x.result == 4800, "readi r=%d result=%lld", r, (long long)x.result);
    printf("SNDCAPTURE frames=%lld\n", (long long)x.result);
    ioctl(cap, DROP, 0);
    close(cap);
  }
  printf("SNDCHECK verdict=%s fails=%d\n", fails ? "FAIL" : "PASS", fails);
  return fails != 0;
}
