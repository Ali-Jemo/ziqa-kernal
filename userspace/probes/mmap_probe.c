#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
int main(void) {
  int a = open("/fat/map-a", O_RDONLY), b = open("/fat/map-b", O_RDONLY);
  if (a < 0 || b < 0) {
    puts("MMAPFAIL open");
    return 1;
  }
  unsigned char *p = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE, a, 0);
  if (p == MAP_FAILED) {
    puts("MMAPFAIL first");
    return 2;
  }
  unsigned char before = p[0];
  void *q =
      mmap(p, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED, b, 0);
  if (q != p) {
    puts("MMAPFAIL replace");
    return 3;
  }
  unsigned char after = p[0];
  printf("MMAPCHECK before=%c after=%c\n", before, after);
  fflush(stdout);
  return !(before == 'A' && after == 'B');
}
