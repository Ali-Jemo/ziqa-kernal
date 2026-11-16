#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

/* An external timeout is still required if the kernel never delivers SIGALRM.
 */
static void watchdog(int sig) {
  static const char message[] = "MUSL_THREADS reason=watchdog verdict=FAIL\n";
  (void)sig;
  (void)write(STDERR_FILENO, message, sizeof(message) - 1);
  _exit(1);
}

static _Thread_local int tls_value = 7;
static atomic_int arrived;
static atomic_int release_workers;
static atomic_int shared_sum;

struct worker_result {
  int id;
  int initial_tls;
  int final_tls;
  int *tls_address;
};

static void *worker(void *arg) {
  struct worker_result *result = arg;
  result->initial_tls = tls_value;
  tls_value = 100 + result->id;
  result->tls_address = &tls_value;
  atomic_fetch_add_explicit(&arrived, 1, memory_order_acq_rel);
  while (!atomic_load_explicit(&release_workers, memory_order_acquire))
    sched_yield();
  result->final_tls = tls_value;
  atomic_fetch_add_explicit(&shared_sum, result->id, memory_order_relaxed);
  return result;
}

int main(void) {
  struct sigaction action = {0};
  struct worker_result results[2] = {{.id = 1}, {.id = 2}};
  pthread_t threads[2];
  void *returns[2] = {NULL, NULL};
  struct timespec start, now;
  int created = 0, ok = 1;

  action.sa_handler = watchdog;
  if (sigemptyset(&action.sa_mask) != 0 ||
      sigaction(SIGALRM, &action, NULL) != 0) {
    printf("MUSL_THREADS reason=sigaction errno=%d verdict=FAIL\n", errno);
    return 1;
  }
  alarm(10);
  if (clock_gettime(CLOCK_MONOTONIC, &start) != 0) {
    printf("MUSL_THREADS reason=clock errno=%d verdict=FAIL\n", errno);
    return 1;
  }
  tls_value = 42;
  for (int i = 0; i < 2; ++i) {
    int rc = pthread_create(&threads[i], NULL, worker, &results[i]);
    if (rc != 0) {
      fprintf(stderr, "MUSL_THREADS pthread_create index=%d error=%d\n", i, rc);
      ok = 0;
      break;
    }
    ++created;
  }
  if (created == 2) {
    while (atomic_load_explicit(&arrived, memory_order_acquire) != 2) {
      if (clock_gettime(CLOCK_MONOTONIC, &now) != 0 ||
          now.tv_sec - start.tv_sec >= 5) {
        ok = 0;
        break;
      }
      sched_yield();
    }
    if (ok &&
        (pthread_equal(threads[0], threads[1]) ||
         pthread_equal(threads[0], pthread_self()) ||
         pthread_equal(threads[1], pthread_self()) ||
         results[0].tls_address == results[1].tls_address ||
         results[0].tls_address == &tls_value ||
         results[1].tls_address == &tls_value || results[0].initial_tls != 7 ||
         results[1].initial_tls != 7 || tls_value != 42))
      ok = 0;
  }
  atomic_store_explicit(&release_workers, 1, memory_order_release);
  for (int i = 0; i < created; ++i) {
    int rc = pthread_join(threads[i], &returns[i]);
    if (rc != 0 || returns[i] != &results[i])
      ok = 0;
  }
  if (created != 2 || results[0].final_tls != 101 ||
      results[1].final_tls != 102 ||
      atomic_load_explicit(&shared_sum, memory_order_relaxed) != 3 ||
      tls_value != 42)
    ok = 0;
  alarm(0);
  printf("MUSL_THREADS created=%d arrived=%d sum=%d verdict=%s\n", created,
         atomic_load_explicit(&arrived, memory_order_relaxed),
         atomic_load_explicit(&shared_sum, memory_order_relaxed),
         ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
