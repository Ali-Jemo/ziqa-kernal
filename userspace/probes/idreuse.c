#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>
/*
 * Descriptor-reuse probe: closing a descriptor and opening a different file
 * must not resurrect the old file's identity. A stat cached under the numeric
 * descriptor rather than the file it names will report the previous file here.
 */
int main(void) {
  struct stat a = {0}, b = {0};
  int fd = open("/fat/lib/libmiddle.so", O_RDONLY);
  int r1 = fstat(fd, &a);
  close(fd);
  int fd2 = open("/fat/lib/libc.so.6", O_RDONLY);
  int r2 = fstat(fd2, &b);
  int ok = (fd >= 0) && (fd2 >= 0) && (r1 == 0) && (r2 == 0) &&
           (a.st_ino != b.st_ino) && (a.st_size != b.st_size);
  printf(
      "REUSECHECK fd=%d/%d fstat=%d/%d ino=%lu/%lu size=%ld/%ld verdict=%s\n",
      fd, fd2, r1, r2, (unsigned long)a.st_ino, (unsigned long)b.st_ino,
      (long)a.st_size, (long)b.st_size, ok ? "PASS" : "FAIL");
  fflush(stdout);
  return ok ? 0 : 1;
}
