/*
 * syzkaller-lite: random valid-ish syscalls against a curated table.
 * Kernel EXCEPTION / missing DONE within timeout is a harness fail.
 *
 * Smoke table omits mmap/munmap/mprotect/brk/fork — those can unmap the
 * stack or OOM the process; the kernel then terminate()s without delivering
 * SIGSEGV, so the fuzzer never reaches DONE.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#ifndef SYSFUZZ_DEFAULT_ITERS
#define SYSFUZZ_DEFAULT_ITERS 100000
#endif

static inline long call6(long n, long a, long b, long c, long d, long e,
                         long f) {
  long ret;
  register long r10 __asm__("r10") = d;
  register long r8 __asm__("r8") = e;
  register long r9 __asm__("r9") = f;
  __asm__ volatile("syscall"
                   : "=a"(ret)
                   : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                   : "rcx", "r11", "memory");
  return ret;
}

static const long TABLE[] = {
    0,   1,   2,   3,   4,   5,   8,   13,  14,  16,  17, 18,
    19,  20,  21,  22,  24,  28,  32,  33,  39,  62,  72, 96,
    158, 186, 202, 257, 262, 273, 280, 291, 318, 334,
};
static const int NT = (int)(sizeof(TABLE) / sizeof(TABLE[0]));

static uint64_t rng = 0xC0FFEEULL;
static uint64_t rnd(void) {
  rng ^= rng << 13;
  rng ^= rng >> 7;
  rng ^= rng << 17;
  return rng;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  char buf[64];
  long pool[] = {
      0,    1,         -1,        0xff,
      4096, (long)buf, (long)0x1, /* low non-canonical-ish — should EFAULT, not
                                     kill */
  };
  const int NP = (int)(sizeof(pool) / sizeof(pool[0]));
  int n = SYSFUZZ_DEFAULT_ITERS;
  char *env = getenv("SYSFUZZ_ITERS");
  if (env && env[0])
    n = atoi(env);
  if (n < 1)
    n = 1;
  if (n > 1000000)
    n = 1000000;

  for (int i = 0; i < n; i++) {
    long nr = TABLE[rnd() % NT];
    long a = pool[rnd() % NP];
    long b = pool[rnd() % NP];
    long c = pool[rnd() % NP];
    long d = pool[rnd() % NP];
    long e = pool[rnd() % NP];
    long f = pool[rnd() % NP];
    long r = call6(nr, a, b, c, d, e, f);
    if ((i % 1000) == 0)
      printf("[SYSFUZZ] iter=%d nr=%ld ret=%ld\n", i, nr, r);
  }
  printf("[SYSFUZZ] DONE iters=%d\n", n);
  return 0;
}
