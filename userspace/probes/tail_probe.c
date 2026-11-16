#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
int main(void) {
  int a = open("/fat/large-a", O_RDONLY);
  unsigned char *p = mmap(0, 12288, PROT_READ, MAP_PRIVATE, a, 0);
  if (p == MAP_FAILED) {
    puts("TAILFAIL initial");
    return 1;
  }
  void *q = mmap(p + 4096, 4096, PROT_READ | PROT_WRITE,
                 MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
  if (q != p + 4096) {
    puts("TAILFAIL replace");
    return 1;
  }
  printf("TAILCHECK first=%c last=%c\n", p[0], p[8192]);
  fflush(stdout);
  return !(p[0] == 'A' && p[8192] == 'C');
}
