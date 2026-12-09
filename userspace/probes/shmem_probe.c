#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

/*
 * Anonymous MAP_SHARED probe.
 *
 * POSIX: memory mapped MAP_SHARED|MAP_ANONYMOUS is shared between a process
 * and its forked children. If fork COW-copies it instead (private semantics),
 * a child's write is invisible to the parent after waitpid. The child stores
 * a magic value and the parent requires to see it.
 */
int main(void) {
  volatile int *word = mmap(0, 4096, PROT_READ | PROT_WRITE,
                            MAP_SHARED | MAP_ANONYMOUS, -1, 0);
  if (word == MAP_FAILED) {
    printf("FAIL mmap errno=%d\n", errno);
    return 1;
  }
  *word = 0;

  pid_t child = fork();
  if (child == 0) {
    *word = 0x5A5A1234;
    _exit(0);
  }
  int status = 0;
  waitpid(child, &status, 0);

  int ok = *word == 0x5A5A1234;
  printf("SHMEMCHECK child_value=%x verdict=%s\n", (unsigned)*word,
         ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
