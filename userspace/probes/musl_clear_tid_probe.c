#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <unistd.h>

#define STACK_BYTES 65536

static _Atomic int child_tid;
static _Atomic int parent_ok;

static long futex_wait(_Atomic int *addr, int expected, int timeout_ms) {
  struct timespec ts = {.tv_sec = 0, .tv_nsec = timeout_ms * 1000000L};
  return syscall(SYS_futex, (int *)addr, FUTEX_WAIT, expected, &ts, NULL, 0);
}

static long futex_wake(_Atomic int *addr, int count) {
  return syscall(SYS_futex, (int *)addr, FUTEX_WAKE, count, NULL, NULL, 0);
}

int main(void) {
  uint8_t *stack = mmap(NULL, STACK_BYTES, PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS | MAP_STACK, -1, 0);
  if (stack == MAP_FAILED) {
    printf("MUSL_CLEAR_TID verdict=FAIL stage=mmap errno=%d\n", errno);
    return 1;
  }
  uint8_t *stack_top = stack + STACK_BYTES;
  _Atomic int clear_tid = 1;
  int flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD |
              CLONE_SYSVSEM | CLONE_SETTLS | CLONE_PARENT_SETTID |
              CLONE_CHILD_CLEARTID;
  long tid = syscall(SYS_clone, flags, stack_top, &child_tid, &clear_tid, 0);
  if (tid < 0) {
    printf("MUSL_CLEAR_TID verdict=FAIL stage=clone errno=%d\n", errno);
    munmap(stack, STACK_BYTES);
    return 1;
  }
  if (tid == 0) {
    atomic_store_explicit(&child_tid, (int)syscall(SYS_gettid),
                          memory_order_release);
    futex_wake(&child_tid, 1);
    while (!atomic_load_explicit(&parent_ok, memory_order_acquire))
      futex_wait(&parent_ok, 0, 50);
    syscall(SYS_exit, 0);
  }
  int seen_tid = 0;
  for (int i = 0;
       i < 40 &&
       (seen_tid = atomic_load_explicit(&child_tid, memory_order_acquire)) == 0;
       i++)
    futex_wait(&child_tid, 0, 50);
  if (seen_tid <= 0) {
    printf("MUSL_CLEAR_TID verdict=FAIL stage=child_tid\n");
    munmap(stack, STACK_BYTES);
    return 1;
  }
  atomic_store_explicit(&parent_ok, 1, memory_order_release);
  futex_wake(&parent_ok, 1);
  int final_tid = atomic_load_explicit(&clear_tid, memory_order_acquire);
  for (int i = 0; i < 80 && final_tid != 0; i++) {
    futex_wait((_Atomic int *)&clear_tid, final_tid, 50);
    final_tid = atomic_load_explicit(&clear_tid, memory_order_acquire);
  }
  int ok = final_tid == 0;
  printf("MUSL_CLEAR_TID verdict=%s child=%d clear=%d\n", ok ? "PASS" : "FAIL",
         seen_tid, final_tid);
  munmap(stack, STACK_BYTES);
  return ok ? 0 : 1;
}
