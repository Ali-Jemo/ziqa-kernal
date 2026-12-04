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
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

int main(int argc, char **argv) {
  unsigned char *page = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                             MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (page == MAP_FAILED) {
    puts("ULFAIL mmap");
    return 1;
  }
  page[0] = 42;
  void *replacement = mmap(page, 4096, PROT_READ | PROT_WRITE,
                           MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
  if (replacement != page || page[0] != 0) {
    puts("ULFAIL MAP_FIXED did not replace mapped page");
    return 1;
  }
  munmap(page, 4096);

  page = mmap(NULL, 3 * 4096, PROT_READ | PROT_WRITE,
              MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (page == MAP_FAILED) {
    puts("ULFAIL mprotect mmap");
    return 1;
  }
  page[0] = 11;
  page[4096] = 22;
  if (mprotect(page + 4096, 4096, PROT_READ) != 0) {
    puts("ULFAIL mprotect subrange");
    return 1;
  }
  page[8192] = 44; // untouched neighbor must still fault in writable
  if (mprotect(page, 3 * 4096, PROT_READ | PROT_WRITE) != 0 ||
      mprotect(page + 4096, 4096, PROT_NONE) != 0 ||
      mprotect(page + 4096, 4096, PROT_READ | PROT_WRITE) != 0 ||
      page[0] != 11 || page[4096] != 22 || page[8192] != 44) {
    puts("ULFAIL mprotect data or range");
    return 1;
  }
  munmap(page, 3 * 4096);

  // The acceptance disk always contains the test ELF and its boot command.
  struct stat first, again, second;
  int fd = open("/fat/ul-test.cmd", O_RDONLY);
  if (fd < 0 || fstat(fd, &first) != 0 || fstat(fd, &again) != 0 ||
      first.st_ino != again.st_ino || first.st_size <= 0) {
    puts("ULFAIL fstat command file");
    return 1;
  }
  close(fd);
  char executable[256];
  int n = snprintf(executable, sizeof(executable), "/fat/%s", argv[0]);
  if (n < 0 || (size_t)n >= sizeof(executable) ||
      (fd = open(executable, O_RDONLY)) < 0 || fstat(fd, &second) != 0 ||
      (first.st_dev == second.st_dev && first.st_ino == second.st_ino) ||
      second.st_size <= 4096) {
    puts("ULFAIL fstat file identity or size");
    return 1;
  }
  close(fd);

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
