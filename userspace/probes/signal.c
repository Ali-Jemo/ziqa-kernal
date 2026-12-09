#include <signal.h>
#include <string.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <stdint.h>
#include <unistd.h>
/*
 * Signal-isolation probe.
 *
 * A user process that raises SIGFPE (a hardware divide error) must die *alone*:
 * the kernel has to deliver the signal to that process and let its parent keep
 * running. The kernel's divide_by_zero_handler currently println!s and then
 * hlt-loops, which stops the whole machine instead — one bad user instruction
 * takes the kernel down with it.
 *
 * The observable contract asserted here:
 *   1. the child dies from SIGFPE (WTERMSIG == SIGFPE),
 *   2. the parent survives to print its verdict,
 *   3. the parent then exits 0.
 * Any of those failing means kernel/user fault isolation is broken.
 *
 * `0 * volatile_zero` keeps the compiler from folding the division away.
 */
static volatile int volatile_zero = 0;

/* SA_ONSTACK check: the handler records whether its own frame lies inside
 * the alternate stack we registered. */
static char alt_stack[16384];
static volatile int on_alt = -1;

static void alt_handler(int sig) {
  (void)sig;
  char local = 0;
  uintptr_t here = (uintptr_t)&local;
  on_alt = here >= (uintptr_t)alt_stack &&
           here < (uintptr_t)alt_stack + sizeof alt_stack;
}

int main(void) {
  fflush(stdout);

  pid_t pid = fork();
  if (pid < 0) {
    printf("SIGNAL_ISOLATION child=fork-failed errno-verdict=FAIL\n");
    fflush(stdout);
    return 1;
  }

  if (pid == 0) {
    int zero = volatile_zero;
    /* SIGFPE from a real #DE, not raise(): exercises the fault path itself. */
    volatile int boom = 100 / zero;
    (void)boom;
    /* Reaching here means no signal was delivered at all. */
    printf("SIGCHILD survived the divide (no signal delivered)\n");
    fflush(stdout);
    _exit(42);
  }

  int status = 0;
  pid_t got = waitpid(pid, &status, 0);
  int sig = WIFSIGNALED(status) ? WTERMSIG(status) : 0;
  int exited = WIFEXITED(status) ? WEXITSTATUS(status) : -1;

  /* SA_ONSTACK: a handled signal must run on the sigaltstack. */
  int alt_ok = 0;
  {
    stack_t ss = {.ss_sp = alt_stack, .ss_flags = 0, .ss_size = sizeof alt_stack};
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = alt_handler;
    sa.sa_flags = SA_ONSTACK;
    if (sigaltstack(&ss, 0) == 0 && sigaction(SIGUSR1, &sa, 0) == 0) {
      raise(SIGUSR1);
      alt_ok = on_alt == 1;
    }
  }

  int ok = got == pid && sig == SIGFPE && alt_ok;
  printf("SIGNAL_ISOLATION got=%d exited=%d sig=%d term=%d onstack=%d verdict=%s\n",
         (int)got, exited, sig, (int)WIFSIGNALED(status), alt_ok,
         ok ? "PASS" : "FAIL");
  fflush(stdout);
  return ok ? 0 : 1;
}
