#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  int ok = 1;
  size_t lens[] = {0, 4095, 4096, 4097, 1 << 20};
  for (int i = 0; i < 1000; i++) {
    size_t len = lens[i % 5];
    if (len == 0) {
      void *p = mmap(0, 0, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS,
                     -1, 0);
      if (p != MAP_FAILED) {
        ok = 0;
        break;
      }
      continue;
    }
    void *p = mmap(0, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS,
                   -1, 0);
    if (p == MAP_FAILED) {
      if (errno != ENOMEM && errno != EINVAL) {
        ok = 0;
        break;
      }
      continue;
    }
    ((volatile char *)p)[0] = (char)(i & 0xff);
    if (munmap(p, len) != 0) {
      ok = 0;
      break;
    }
  }
  printf("MMAPSTRESS verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
