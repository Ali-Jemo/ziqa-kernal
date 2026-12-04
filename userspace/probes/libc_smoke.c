#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static void *thr(void *arg) {
  *(int *)arg = 42;
  return NULL;
}

static int cmp(const void *a, const void *b) {
  return *(const int *)a - *(const int *)b;
}

int main(void) {
  char buf[64];
  snprintf(buf, sizeof(buf), "hello-%d", 7);
  if (strcmp(buf, "hello-7") != 0) {
    puts("LIBCFAIL snprintf");
    return 1;
  }
  void *p = malloc(128);
  if (!p) {
    puts("LIBCFAIL malloc");
    return 1;
  }
  memset(p, 0xab, 128);
  free(p);

  int a[] = {3, 1, 2};
  qsort(a, 3, sizeof(int), cmp);
  if (a[0] != 1 || a[2] != 3) {
    puts("LIBCFAIL qsort");
    return 1;
  }

  int v = 0;
  pthread_t t;
  if (pthread_create(&t, NULL, thr, &v) != 0 || pthread_join(t, NULL) != 0 ||
      v != 42) {
    puts("LIBCFAIL pthread");
    return 1;
  }

  struct timespec ts;
  if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
    puts("LIBCFAIL clock");
    return 1;
  }
  puts("LIBCPASS");
  return 0;
}
