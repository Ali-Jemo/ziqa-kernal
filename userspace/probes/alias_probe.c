#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
int main(void) {
  int a = open("/fat/map-a", O_RDONLY), b = open("/fat/map-b", O_RDONLY);
  unsigned char *p = mmap(0, 4096, PROT_READ, MAP_PRIVATE, a, 0);
  unsigned char *q = mmap(0, 4096, PROT_READ, MAP_PRIVATE, b, 0);
  if (p == MAP_FAILED || q == MAP_FAILED) {
    puts("ALIASFAIL mmap");
    return 1;
  }
  printf("ALIASCHECK distinct=%d first=%c second=%c addr=%p/%p\n", p != q, p[0],
         q[0], p, q);
  fflush(stdout);
  return !(p != q && p[0] == 'A' && q[0] == 'B');
}
