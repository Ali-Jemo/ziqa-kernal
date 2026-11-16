#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>
/*
 * Reap-path bisection probe.
 *
 * `signal` conflates four things: fork, a user fault, signal death, and the
 * parent's reap. It now dies deterministically right after
 * `[Scheduler] REAPING process PID N!`, so the reap is the suspect — but
 * "reap of a signaled child" and "any reap at all" are different bugs.
 *
 * This probe splits them across two phases in one boot:
 *   phase A: child exits normally  -> is a plain reap fatal?
 *   phase B: child dies from SIGFPE -> is a *signaled* reap fatal?
 *
 * Both phases print before and after the reap, so the serial log names the
 * failing phase instead of just stopping.
 */
static int wait_for(pid_t pid, int *status) {
  pid_t got;
  do {
    got = waitpid(pid, status, 0);
  } while (got < 0 && errno == EINTR);
  return got == pid;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);

  /* ---- phase A: child exits normally ---- */
  printf("REAPCHECK phase=A start=normal\n");
  pid_t a = fork();
  if (a < 0) {
    printf("REAPCHECK phase=A verdict=FAIL reason=fork errno=%d\n", errno);
    return 1;
  }
  if (a == 0)
    _exit(0);
  int st = 0;
  int ok = wait_for(a, &st);
  printf("REAPCHECK phase=A reaped=%d exited=%d code=%d\n", ok,
         WIFEXITED(st) ? 1 : 0, WIFEXITED(st) ? WEXITSTATUS(st) : -1);
  if (!ok || !WIFEXITED(st) || WEXITSTATUS(st) != 0) {
    printf("REAPCHECK phases=2 verdict=FAIL\n");
    fflush(stdout);
    return 1;
  }

  /* ---- phase B: child dies from a real #DE ---- */
  printf("REAPCHECK phase=B start=signaled\n");
  pid_t b = fork();
  if (b < 0) {
    printf("REAPCHECK phase=B verdict=FAIL reason=fork errno=%d\n", errno);
    return 1;
  }
  if (b == 0) {
    /* volatile operands so gcc cannot fold the division away; the volatile
     * destination forces the quotient to be computed (a discarded result
     * `(void)(one / zero)` is removable, since div-by-zero is UB). */
    volatile int zero = 0;
    volatile int one = 1;
    volatile int q = one / zero;
    (void)q;
    _exit(3); /* only reached if the #DE never fired */
  }
  st = 0;
  ok = wait_for(b, &st);
  int sig = WIFSIGNALED(st) ? WTERMSIG(st) : 0;
  int code = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
  printf("REAPCHECK phase=B reaped=%d signaled=%d sig=%d exited=%d code=%d\n",
         ok, WIFSIGNALED(st) ? 1 : 0, sig, WIFEXITED(st) ? 1 : 0, code);
  int pass = ok && WIFSIGNALED(st) && sig == SIGFPE;
  printf("REAPCHECK phases=2 verdict=%s\n", pass ? "PASS" : "FAIL");
  fflush(stdout);
  return pass ? 0 : 1;
}
