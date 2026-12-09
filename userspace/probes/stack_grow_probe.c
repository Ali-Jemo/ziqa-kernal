#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>

/*
 * Stack auto-growth probe.
 *
 * The main stack starts as a fixed 8 MiB VMA. A process that uses more (deep
 * recursion, large alloca) faults below it; Linux grows the stack down on
 * fault, bounded by RLIMIT_STACK. Without growth the process dies on the
 * first touch below the VMA even though rlimit allows it.
 *
 * The probe raises RLIMIT_STACK, then touches memory well below the initial
 * stack window by recursing with a large frame and writing to every byte of
 * it. Success means every page was mapped on demand.
 */
#define FRAME_BYTES (256 * 1024)
#define DEPTH 40 /* ~10 MiB total, past the 8 MiB spawn VMA */

static volatile unsigned char *touched_at;
static int depth_reached;

__attribute__((noinline)) static int recurse(int n) {
  volatile unsigned char frame[FRAME_BYTES];
  for (size_t i = 0; i < sizeof frame; i += 4096) frame[i] = (unsigned char)n;
  depth_reached = n;
  touched_at = frame;
  if (n >= DEPTH) return frame[0];
  return recurse(n + 1) + frame[0];
}

int main(void) {
  struct rlimit rl = {64 * 1024 * 1024, 64 * 1024 * 1024};
  setrlimit(RLIMIT_STACK, &rl);
  int r = recurse(0);
  int ok = depth_reached == DEPTH && touched_at != 0;
  printf("STACKGROW depth=%d result=%d verdict=%s\n", depth_reached, r,
         ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
