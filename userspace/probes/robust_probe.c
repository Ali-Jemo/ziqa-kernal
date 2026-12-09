#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <unistd.h>

/*
 * Robust-futex owner-death probe.
 *
 * A task that dies while holding a robust mutex must hand it to the next
 * locker with FUTEX_OWNER_DIED set, otherwise every waiter hangs forever.
 * A thread stores its TID in a futex word, registers that word via
 * set_robust_list, and exits without clearing it; the main thread then
 * requires the OWNER_DIED bit. Threads are used because they share one
 * address space (forked children here do not share even MAP_SHARED pages).
 * FUTEX_LOCK_PI is not implemented, so the probe reads the word directly.
 */

static int word;
/* Static, not stack: musl's thread-exit path reuses the dead thread's stack
 * before the kernel walks the robust list at exit. */
static struct {
  void *next;
  long futex_offset;
  void *list_op_pending;
} head;
static struct {
  void *next;
  int *futex_word;
} entry;

static void *holder(void *arg) {
  (void)arg;
  entry.next = &head;
  entry.futex_word = &word;
  head.next = &entry;
  head.futex_offset = 0;
  syscall(SYS_set_robust_list, &head, sizeof head);
  word = (int)syscall(SYS_gettid);
  return 0; /* thread exits holding the "lock" */
}

int main(void) {
  pthread_t t;
  if (pthread_create(&t, 0, holder, 0) != 0) {
    printf("FAIL pthread_create errno=%d\n", errno);
    return 1;
  }
  pthread_join(t, 0);

  const unsigned OWNER_DIED = 0x40000000u;
  int ok = ((unsigned)word & OWNER_DIED) != 0;

  /* PI lock over a plain word: LOCK_PI takes it, UNLOCK_PI releases it, and a
   * second LOCK_PI from the same task is a no-op (owner == tid). */
  int pi = 0;
  int pi_ok = 0;
  if (syscall(SYS_futex, &pi, FUTEX_LOCK_PI, 0, 0, 0, 0) == 0 &&
      (pi & 0x3fffffffu) == (unsigned)syscall(SYS_gettid)) {
    if (syscall(SYS_futex, &pi, FUTEX_UNLOCK_PI, 0, 0, 0, 0) == 0 && pi == 0)
      pi_ok = 1;
  }

  ok = ok && pi_ok;
  printf("ROBUSTCHECK owner_died=%d value=%x pi=%s verdict=%s\n",
         ok && pi_ok, (unsigned)word, pi_ok ? "PASS" : "FAIL",
         ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
