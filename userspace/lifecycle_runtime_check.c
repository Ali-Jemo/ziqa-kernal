/*
 * Ring-3 Linux x86-64 ABI regression tests for ZiqaKernel.
 * Build and boot one case at a time with scripts/lifecycle-runtime-check.sh.
 * No libc is needed; all observations are real syscall results or memory reads.
 */
#include <stddef.h>
#include <stdint.h>

#define PAGE 4096UL
#define EFAULT 14L
#define EAGAIN 11L
#define SYS_READ 0L
#define SYS_WRITE 1L
#define SYS_OPEN 2L
#define SYS_MMAP 9L
#define SYS_MPROTECT 10L
#define SYS_MUNMAP 11L
#define SYS_FORK 57L
#define SYS_EXIT 60L
#define SYS_WAIT4 61L
#define SYS_FUTEX 202L
#define SYS_ZIQA_MEM_COMPRESS_PAGE 1050L
#define MAP_PRIVATE 2L
#define MAP_ANONYMOUS 32L
#define PROT_READ 1L
#define PROT_WRITE 2L
#define FUTEX_WAIT 0L
#define FUTEX_WAKE 1L

/* Kept on a dedicated page so neither side writes the futex's COW frame. */
static volatile uint32_t futex_word __attribute__((aligned(4096))) = 7;

static long call6(long n, long a, long b, long c, long d, long e, long f) {
  register long r10 __asm__("r10") = d;
  register long r8 __asm__("r8") = e;
  register long r9 __asm__("r9") = f;
  long result;
  __asm__ volatile("syscall"
                   : "=a"(result)
                   : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                   : "rcx", "r11", "memory");
  return result;
}

static long call3(long n, long a, long b, long c) {
  return call6(n, a, b, c, 0, 0, 0);
}

/* zig may lower the length loop in say() to a libc strlen call. */
__attribute__((used)) size_t strlen(const char *s) {
  size_t n = 0;
  while (s[n])
    ++n;
  return n;
}

static void say(const char *s) {
  call3(SYS_WRITE, 1, (long)s, (long)strlen(s));
}

__attribute__((noreturn)) static void finish(long status) {
  call3(SYS_EXIT, status, 0, 0);
  for (;;)
    __asm__ volatile("pause");
}

__attribute__((noreturn)) static void fail(const char *message) {
  say(message);
  finish(1);
}

static volatile unsigned char *map_pages(long count) {
  long addr = call6(SYS_MMAP, 0, count * PAGE, PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (addr < 0)
    fail("LIFECYCLE_FAIL mmap\n");
  return (volatile unsigned char *)addr;
}

/* The harness creates this known one-byte FAT file (not an emulated source). */
static long input(void) {
  long fd = call3(SYS_OPEN, (long)"/fat/lc-data", 0, 0);
  if (fd < 0)
    fail("LIFECYCLE_FAIL open input\n");
  return fd;
}

static void wx_case(void) {
  volatile unsigned char *p = map_pages(1);
  long fd;
  p[0] = 0x5a; /* Instantiate the page before kernel usercopy. */
  fd = input();
  if (call3(SYS_READ, fd, (long)p, 1) != 1 || p[0] != 'Z')
    fail("LIFECYCLE_FAIL writable read\n");
  if (call3(SYS_MPROTECT, (long)p, PAGE, PROT_READ) != 0)
    fail("LIFECYCLE_FAIL mprotect\n");
  fd = input();
  if (call3(SYS_READ, fd, (long)p, 1) != -EFAULT || p[0] != 'Z')
    fail("LIFECYCLE_FAIL readonly read\n");

  /* A read fault on PROT_NONE must kill only the child, not map a zero page. */
  long child = call3(SYS_FORK, 0, 0, 0);
  if (child < 0)
    fail("LIFECYCLE_FAIL prot-none fork\n");
  if (child == 0) {
    if (call3(SYS_MPROTECT, (long)p, PAGE, 0) != 0)
      finish(2);
    volatile unsigned char value = p[0];
    (void)value;
    finish(3);
  }
  int status = 0;
  if (call6(SYS_WAIT4, child, (long)&status, 0, 0, 0, 0) != child ||
      (status & 0x7f) != 11)
    fail("LIFECYCLE_FAIL prot-none read did not SIGSEGV\n");
  say("ULPASS lifecycle wx\n");
}

static void munmap_case(void) {
  volatile unsigned char *p = map_pages(3);
  long fd, result;
  p[0] = 0x11;
  p[PAGE] = 0x22;
  p[2 * PAGE] = 0x33;
  if (call3(SYS_MUNMAP, (long)(p + PAGE), PAGE, 0) != 0)
    fail("LIFECYCLE_FAIL middle munmap\n");
  if (p[0] != 0x11 || p[2 * PAGE] != 0x33)
    fail("LIFECYCLE_FAIL munmap neighbors\n");
  fd = input();
  result = call3(SYS_READ, fd, (long)(p + PAGE), 1);
  if (result != -EFAULT)
    fail("LIFECYCLE_FAIL munmap hole usercopy\n");
  /* Remap only the hole without MAP_FIXED. A stale present PTE would reveal
   * the old byte 0x22 instead of a new zero-filled anonymous page. */
  result = call6(SYS_MMAP, (long)(p + PAGE), PAGE, PROT_READ | PROT_WRITE,
                 MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (result != (long)(p + PAGE) || p[PAGE] != 0)
    fail("LIFECYCLE_FAIL munmap stale page\n");
  fd = input();
  if (call3(SYS_READ, fd, (long)p, 1) != 1 || p[0] != 'Z')
    fail("LIFECYCLE_FAIL munmap head usercopy\n");
  fd = input();
  if (call3(SYS_READ, fd, (long)(p + 2 * PAGE), 1) != 1 || p[2 * PAGE] != 'Z')
    fail("LIFECYCLE_FAIL munmap tail usercopy\n");
  say("ULPASS lifecycle munmap\n");
}

static void fork_case(void) {
  long child = call3(SYS_FORK, 0, 0, 0);
  int status = -1;
  if (child < 0)
    fail("LIFECYCLE_FAIL fork\n");
  if (child == 0) {
    say("LIFECYCLE_CHILD executed\n");
    finish(37);
  }
  if (call6(SYS_WAIT4, child, (long)&status, 0, 0, 0, 0) != child ||
      status != (37 << 8))
    fail("LIFECYCLE_FAIL fork child status\n");
  say("ULPASS lifecycle fork\n");
}

static void wake_case(void) {
  long child, result;
  /* Positive control: mismatched expected value must not block. */
  if (call6(SYS_FUTEX, (long)&futex_word, FUTEX_WAIT, 8, 0, 0, 0) != -EAGAIN)
    fail("LIFECYCLE_FAIL futex mismatch control\n");
  child = call3(SYS_FORK, 0, 0, 0);
  if (child < 0)
    fail("LIFECYCLE_FAIL wake fork\n");
  if (child == 0) {
    /* This page is never written after fork: both PTEs still refer to the
     * same physical futex key despite the kernel's COW implementation. */
    do {
      result = call6(SYS_FUTEX, (long)&futex_word, FUTEX_WAKE, 1, 0, 0, 0);
      if (result < 0)
        fail("LIFECYCLE_FAIL futex wake syscall\n");
      if (result == 0)
        __asm__ volatile("pause");
    } while (result == 0);
    if (result != 1)
      fail("LIFECYCLE_FAIL futex wake count\n");
    say("LIFECYCLE_WAKE one waiter\n");
    finish(0);
  }
  result = call6(SYS_FUTEX, (long)&futex_word, FUTEX_WAIT, 7, 0, 0, 0);
  if (result != 0)
    fail("LIFECYCLE_FAIL futex waiter return\n");
  {
    int status = -1;
    if (call6(SYS_WAIT4, child, (long)&status, 0, 0, 0, 0) != child ||
        status != 0)
      fail("LIFECYCLE_FAIL futex waking child\n");
  }
  say("ULPASS lifecycle wake\n");
}

static void compress_case(void) {
  volatile unsigned char *p = map_pages(2);
  volatile unsigned char snap[PAGE];
  long r;
  /* Period-64 pattern: low entropy, classifier says compressible. */
  for (long i = 0; i < 2 * (long)PAGE; i++)
    p[i] = (unsigned char)(i & 0x3F);
  for (long i = 0; i < (long)PAGE; i++)
    snap[i] = p[i];
  r = call3(SYS_ZIQA_MEM_COMPRESS_PAGE, (long)p, 0, 0);
  if (r != 0)
    fail("LIFECYCLE_FAIL compress syscall\n");
  /* The page is no longer PRESENT: a second compress must be refused. */
  if (call3(SYS_ZIQA_MEM_COMPRESS_PAGE, (long)p, 0, 0) == 0)
    fail("LIFECYCLE_FAIL compress twice\n");
  /* Reading the compressed page must fault, decompress, and match. */
  for (long i = 0; i < (long)PAGE; i++)
    if (p[i] != snap[i])
      fail("LIFECYCLE_FAIL compress roundtrip\n");
  /* The neighbour page was never compressed: still plainly writable. */
  p[PAGE] = 0xA5;
  if (p[PAGE] != 0xA5)
    fail("LIFECYCLE_FAIL compress neighbor\n");
  say("ULPASS lifecycle compress\n");
}

static int equal(const char *a, const char *b) {
  while (*a && *a == *b) {
    ++a;
    ++b;
  }
  return *a == *b;
}

/* argc/argv come directly from the kernel's Linux ELF initial stack. */
__attribute__((noreturn, used)) void lifecycle_start(uintptr_t *stack) {
  uintptr_t argc = stack[0];
  char **argv = (char **)(stack + 1);
  if (argc != 2)
    fail("LIFECYCLE_FAIL expected case argument\n");
  if (equal(argv[1], "wx"))
    wx_case();
  else if (equal(argv[1], "munmap"))
    munmap_case();
  else if (equal(argv[1], "fork"))
    fork_case();
  else if (equal(argv[1], "wake"))
    wake_case();
  else if (equal(argv[1], "compress"))
    compress_case();
  else
    fail("LIFECYCLE_FAIL unknown case\n");
  finish(0);
}

__asm__(".global _start\n"
        "_start:\n"
        "  mov %rsp, %rdi\n"
        "  and $-16, %rsp\n"
        "  call lifecycle_start\n"
        "  ud2\n");
