#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/sendfile.h>
#include <sys/stat.h>
#include <time.h>
#include <sys/time.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <sys/select.h>

/*
 * sendfile(2)/copy_file_range(2) probe.
 *
 * These calls move bytes between fds inside the kernel; a broken
 * implementation returns success with the wrong contents, which no existing
 * probe checks. The bring-up harness grants read-only File capability, so
 * the copies target a pipe (write side is a pipe fd, not a file):
 *   file --sendfile--> pipe --> hash
 * and copy_file_range copies the fixture onto itself at offset 0 through an
 * O_RDONLY fd pair is invalid on Linux (out must be writable), so only the
 * sendfile direction is exercised here; the kernel-side file→file path is
 * covered by the xcopy variant in ul-probe when a writable mount exists.
 */
static unsigned long fnv(const unsigned char *p, size_t n) {
  unsigned long h = 0xcbf29ce484222325UL;
  for (size_t i = 0; i < n; i++) {
    h ^= p[i];
    h *= 0x100000001b3UL;
  }
  return h;
}

static unsigned long hash_fd(int fd, size_t total, size_t *got) {
  unsigned char buf[1500];
  size_t off = 0;
  unsigned long h = 0xcbf29ce484222325UL;
  while (off < total) {
    ssize_t n = read(fd, buf, sizeof buf);
    if (n <= 0) break;
    for (ssize_t i = 0; i < n; i++) {
      h ^= buf[i];
      h *= 0x100000001b3UL;
    }
    off += (size_t)n;
  }
  *got = off;
  return h;
}

int main(void) {
  const char *src = "/fat/large-a";
  struct stat st;
  int in = open(src, O_RDONLY);
  if (in < 0 || fstat(in, &st) != 0) {
    printf("FAIL open/fstat %s errno=%d\n", src, errno);
    return 1;
  }
  size_t total = (size_t)st.st_size;
  size_t got = 0;
  unsigned long want = hash_fd(in, total, &got);
  if (got != total) {
    printf("FAIL source short read %zu/%zu\n", got, total);
    return 1;
  }

  int pfd[2];
  if (pipe(pfd) != 0) {
    printf("FAIL pipe errno=%d\n", errno);
    return 1;
  }

  /* sendfile file -> pipe, draining the pipe between calls: a pipe is
   * bounded (the ring holds ~15 messages), so send-then-read must interleave
   * or sendfile correctly reports EAGAIN once it fills. */
  lseek(in, 0, SEEK_SET);
  size_t sent = 0, got_sf = 0;
  unsigned long h_sf = 0xcbf29ce484222325UL;
  unsigned char buf[1500];
  while (sent < total) {
    ssize_t n = sendfile(pfd[1], in, NULL, total - sent);
    if (n <= 0) {
      printf("FAIL sendfile n=%zd errno=%d %s at %zu\n", n, errno,
             strerror(errno), sent);
      return 1;
    }
    sent += (size_t)n;
    size_t drained = 0;
    while (drained < (size_t)n) {
      ssize_t r = read(pfd[0], buf, sizeof buf);
      if (r <= 0) {
        printf("FAIL pipe read r=%zd errno=%d\n", r, errno);
        return 1;
      }
      for (ssize_t i = 0; i < r; i++) {
        h_sf ^= buf[i];
        h_sf *= 0x100000001b3UL;
      }
      drained += (size_t)r;
    }
    got_sf += drained;
  }
  close(pfd[1]);

  /* tee: duplicate a queued message without consuming the source. Write
   * one chunk into a pipe, tee it into a second pipe, then read both and
   * require identical bytes from each. */
  int p1[2], p2[2];
  int tee_ok = 1;
  if (pipe(p1) != 0 || pipe(p2) != 0) {
    tee_ok = 0;
  } else {
    const char msg[] = "tee-probe-payload";
    if (write(p1[1], msg, sizeof msg - 1) != (ssize_t)(sizeof msg - 1)) {
      tee_ok = 0;
    } else {
      ssize_t t = tee(p1[0], p2[1], sizeof msg - 1, 0);
      char a[64] = {0}, b[64] = {0};
      ssize_t ra = read(p1[0], a, sizeof a);
      ssize_t rb = read(p2[0], b, sizeof b);
      tee_ok = t > 0 && ra == t && rb == t && memcmp(a, b, (size_t)t) == 0 &&
               memcmp(a, msg, (size_t)t) == 0;
      if (!tee_ok)
        printf("FAIL tee t=%zd ra=%zd rb=%zd a=%s b=%s\n", t, ra, rb, a, b);
    }
    close(p1[0]);
    close(p1[1]);
    close(p2[0]);
    close(p2[1]);
  }

  /* mtime: a fresh file stats with a real mtime, and utimensat sets it. */
  /* mtime: set a known mtime with raw utimensat, then require both stat
   * paths to report it. musl's stat() wrapper disagrees with the kernel
   * struct here, so the probe reads the raw syscalls it actually needs. */
  int mtime_ok = 0;
  {
    struct timespec ts[2] = {{0, UTIME_OMIT}, {1234567890, 0}};
    int ut = syscall(SYS_utimensat, AT_FDCWD, "/fat/large-a", ts, 0);
    struct stat raw_sb;
    long raw = syscall(SYS_newfstatat, AT_FDCWD, "/fat/large-a", &raw_sb, 0);
    struct statx sxb;
    long sx = syscall(SYS_statx, AT_FDCWD, "/fat/large-a", 0, 0x7ff, &sxb);
    // Every stat entry point (musl stat(), raw newfstatat, statx) must
    // report the stored mtime.
    struct stat libc_sb;
    long libc = stat("/fat/large-a", &libc_sb);
    mtime_ok = ut == 0 && raw == 0 && raw_sb.st_mtime == 1234567890 &&
               sx == 0 && sxb.stx_mtime.tv_sec == 1234567890 && libc == 0 &&
               libc_sb.st_mtime == 1234567890;
    printf("MTIMEDIAG ut=%d raw=%ld rawm=%ld sx=%ld sxm=%ld libc=%ld libcm=%ld\n",
           ut, raw, (long)raw_sb.st_mtime, sx,
           sx == 0 ? (long)sxb.stx_mtime.tv_sec : -1, libc,
           (long)libc_sb.st_mtime);
  }

  /* membarrier: QUERY must succeed, and GLOBAL must be a no-op success. */
  int mb_ok = 0;
  {
    long q = syscall(SYS_membarrier, 0 /* QUERY */, 0, 0);
    long g = syscall(SYS_membarrier, 1 /* GLOBAL */, 0, 0);
    mb_ok = q >= 0 && (q & 1) != 0 && g == 0;
    printf("MEMBARDIAG query=%ld global=%ld\n", q, g);
  }

  /* close_range: three fds, then close 3.. last; every one must be bad. */
  int cr_ok = 0;
  {
    int a = open("/fat/large-a", O_RDONLY);
    int b = open("/fat/large-a", O_RDONLY);
    int c = open("/fat/large-a", O_RDONLY);
    if (a >= 0 && b >= 0 && c >= 0 &&
        syscall(SYS_close_range, a, c, 0) == 0) {
      unsigned char byte;
      cr_ok = read(a, &byte, 1) < 0 && read(b, &byte, 1) < 0 &&
              read(c, &byte, 1) < 0;
    }
    printf("CLOSERANGEDIAG a=%d b=%d c=%d ok=%d\n", a, b, c, cr_ok);
  }

  /* select: a pipe holding data must be readable, an empty pipe must not. */
  int sel_ok = 0;
  {
    int sp[2];
    if (pipe(sp) == 0) {
      fd_set rf;
      FD_ZERO(&rf);
      FD_SET(sp[0], &rf);
      struct timeval tv0 = {0, 0};
      int empty = select(sp[0] + 1, &rf, 0, 0, &tv0);
      char c = 's';
      write(sp[1], &c, 1);
      FD_ZERO(&rf);
      FD_SET(sp[0], &rf);
      struct timeval tv = {0, 100000};
      int ready = select(sp[0] + 1, &rf, 0, 0, &tv);
      sel_ok = empty == 0 && ready == 1 && FD_ISSET(sp[0], &rf);
      close(sp[0]);
      close(sp[1]);
    }
    printf("SELECTDIAG ok=%d\n", sel_ok);
  }

  int ok = h_sf == want && got_sf == total && tee_ok && mtime_ok && mb_ok &&
           cr_ok && sel_ok;
  printf("XCOPYCHECK len=%zu sf=%lx want=%lx tee=%s mtime=%s verdict=%s\n", total, h_sf, want,
         tee_ok ? "PASS" : "FAIL", mtime_ok ? "PASS" : "FAIL",
         ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
