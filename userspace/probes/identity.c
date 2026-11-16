#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>
/*
 * File-identity probe.
 *
 * Two *different* files must yield different inode numbers and their real
 * sizes. ZiqaKernel used to key file identity on the descriptor number, which
 * made every open file look like a 4096-byte page named after its fd — the
 * exact shape the shared-library loader trips over.
 *
 * Prints the measurements plus a self-computed verdict, so the headless suite
 * asserts an invariant rather than eyeballing two numbers.
 */
int main(void) {
  const char *a = "/fat/lib/libmiddle.so", *b = "/fat/lib/libc.so.6";
  int x = open(a, O_RDONLY);
  int y = open(b, O_RDONLY);
  struct stat sx = {0}, sy = {0};
  int rx = x < 0 ? -1 : fstat(x, &sx);
  int ry = y < 0 ? -1 : fstat(y, &sy);
  int ok = (x >= 0) && (y >= 0) && (rx == 0) && (ry == 0) &&
           (sx.st_ino != sy.st_ino) && (sx.st_size > 0) && (sy.st_size > 0) &&
           (sx.st_size != sy.st_size);
  printf("IDCHECK fd=%d/%d fstat=%d/%d ino=%lu/%lu size=%ld/%ld verdict=%s\n",
         x, y, rx, ry, (unsigned long)sx.st_ino, (unsigned long)sy.st_ino,
         (long)sx.st_size, (long)sy.st_size, ok ? "PASS" : "FAIL");
  fflush(stdout);
  return ok ? 0 : 1;
}
