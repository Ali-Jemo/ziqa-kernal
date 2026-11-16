#include <stdio.h>
/*
 * Shared-library chain probe: glprobe -> libmiddle.so -> libleaf.so, where the
 * loader must resolve two levels of dynamic dependencies plus libc before
 * running main. Prints the measured value with a self-computed verdict so the
 * headless suite asserts an invariant instead of re-deriving the expectation.
 */
extern int middle_value(void);
int main(void) {
  int v = middle_value();
  printf("GLIBC_SHARED value=%d verdict=%s\n", v, v == 43 ? "PASS" : "FAIL");
  fflush(stdout);
  return v != 43;
}
