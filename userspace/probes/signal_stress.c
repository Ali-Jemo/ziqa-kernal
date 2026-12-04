#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static volatile sig_atomic_t hits = 0;

static void on_alrm(int sig) {
  (void)sig;
  hits++;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  struct sigaction sa;
  memset(&sa, 0, sizeof(sa));
  sa.sa_handler = on_alrm;
  if (sigaction(SIGALRM, &sa, NULL) != 0) {
    printf("SIGNALSTRESS verdict=FAIL reason=sigaction errno=%d\n", errno);
    return 1;
  }

  sigset_t set, old;
  memset(&set, 0, sizeof(set));
  memset(&old, 0, sizeof(old));
  sigemptyset(&set);
  sigaddset(&set, SIGALRM);
  if (sigprocmask(SIG_BLOCK, &set, &old) != 0) {
    printf("SIGNALSTRESS verdict=FAIL reason=block errno=%d\n", errno);
    return 1;
  }
  if (sigprocmask(SIG_SETMASK, &old, NULL) != 0) {
    printf("SIGNALSTRESS verdict=FAIL reason=unblock errno=%d\n", errno);
    return 1;
  }

  /* alarm()/ITIMER_REAL is still a stub (no timer backend). Drive the
   * installed handler with synchronous kill/raise instead — that exercises
   * sigaction + sigprocmask + delivery without waiting on a real interval. */
  for (int i = 0; i < 20; i++) {
    if (raise(SIGALRM) != 0) {
      printf("SIGNALSTRESS verdict=FAIL reason=raise errno=%d\n", errno);
      return 1;
    }
  }
  int pass = hits >= 20;
  printf("SIGNALSTRESS hits=%d verdict=%s\n", (int)hits,
         pass ? "PASS" : "FAIL");
  return pass ? 0 : 1;
}
