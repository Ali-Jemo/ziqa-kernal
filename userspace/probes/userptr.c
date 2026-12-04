#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

/* Bad user pointers must return EFAULT/EINVAL, never a kernel fault. */
static int expect_err(const char *op, long rc, int want) {
  if (rc >= 0) {
    printf("USERPTRFAIL %s unexpected ok=%ld\n", op, rc);
    return 0;
  }
  if (errno != want && errno != EFAULT && errno != EINVAL) {
    printf("USERPTRFAIL %s errno=%d want=%d\n", op, errno, want);
    return 0;
  }
  return 1;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  char buf[64];
  int ok = 1;
  int fd = open("/fat/UL-TEST.CMD", O_RDONLY);
  if (fd < 0)
    fd = open("/dev/null", O_RDONLY);

  /* NULL */
  ok &= expect_err("read_null", (long)read(fd, NULL, 16), EFAULT);
  ok &= expect_err("write_null", (long)write(1, NULL, 16), EFAULT);

  /* low non-canonical-ish user garbage */
  ok &= expect_err("read_1", (long)read(fd, (void *)0x1, 16), EFAULT);

  /* kernel VA */
  void *kva = (void *)0xFFFF800000000000ULL;
  ok &= expect_err("read_kva", (long)read(fd, kva, 16), EFAULT);

  /* USER_ADDR_MAX-ish */
  void *hi = (void *)0x00007FFFFFFFF000ULL;
  ok &= expect_err("read_hi", (long)read(fd, hi, 16), EFAULT);

  /* mmap with bad addr hint should not panic */
  void *m = mmap(kva, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS,
                 -1, 0);
  if (m == MAP_FAILED) {
    if (errno != EINVAL && errno != EFAULT && errno != ENOMEM)
      ok = 0;
  } else {
    munmap(m, 4096);
  }

  (void)buf;
  printf("USERPTRCHECK verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
