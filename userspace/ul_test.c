/*
 * ZiqaKernel Linux-ABI smoke test.
 *
 * Built static against musl by scripts/ul-test.sh:
 *   zig cc -target x86_64-linux-musl -static -no-pie -O2
 *
 * Exercises: ELF exec, initial stack (argv/envp/auxv), TLS, brk/malloc,
 * clock_gettime, getpid, write(2) through musl stdio.
 *
 * Prints one machine-checkable line on success.
 */
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

int main(int argc, char **argv) {
  struct timespec ts = {0};
  char *heap = (char *)malloc(4096);
  if (heap) {
    heap[0] = 42;
    heap[4095] = 7;
  }
  clock_gettime(CLOCK_MONOTONIC, &ts);

  const char *a0 = (argc > 0 && argv && argv[0]) ? argv[0] : "(null)";
  const char *e0 = "none";
  if (environ && environ[0])
    e0 = environ[0];

  printf("ULPASS argc=%d argv0=%s pid=%d heap=%d clk=%lld env0=%s\n", argc, a0,
         (int)getpid(), heap ? 1 : 0, (long long)ts.tv_sec, e0);
  fflush(stdout);
  return 0;
}
