#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

/* Avoid malloc/TLS: static musl pulls PT_TLS and mmap which complicated
 * earlier runs. Keep the fd table on the stack (fits the 8 MiB spawn VMA). */
static int open_any(void) {
  static const char *paths[] = {"/fat/probe.bin", "/fat/ul-test.cmd",
                                "/fat/UL-TEST.CMD", "/dev/null", NULL};
  int last = errno;
  for (int i = 0; paths[i]; i++) {
    int fd = open(paths[i], O_RDONLY);
    if (fd >= 0)
      return fd;
    last = errno;
  }
  errno = last;
  return -1;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  int fds[128];
  int n = 0;
  int hit_emfile = 0;
  for (; n < 128; n++) {
    int fd = open_any();
    if (fd < 0) {
      if (errno == EMFILE || errno == ENFILE) {
        hit_emfile = 1;
        break;
      }
      printf("FDSTRESS verdict=FAIL reason=open errno=%d\n", errno);
      return 1;
    }
    fds[n] = fd;
  }
  for (int i = 0; i < n; i++)
    close(fds[i]);

  int again = open_any();
  int dup_ok = 1;
  if (again >= 0) {
    int d = dup(again);
    if (d < 0)
      dup_ok = 0;
    else {
      if (dup2(again, d) < 0)
        dup_ok = 0;
      close(d);
    }
    close(again);
  } else {
    dup_ok = 0;
  }
  int pass = dup_ok && n > 0;
  printf("FDSTRESS opened=%d emfile=%d dup=%d verdict=%s\n", n, hit_emfile,
         dup_ok, pass ? "PASS" : "FAIL");
  return pass ? 0 : 1;
}
