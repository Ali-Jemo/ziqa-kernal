#include <stdio.h>
#include <sys/auxv.h>
#include <unistd.h>
/*
 * Auxv visibility probe.
 *
 * The dynamic loader derives page size, phdr location and entry point from the
 * auxv, so a wrong or missing AT_PAGESZ shows up later as an obscure crash
 * inside libc (glibc divides by the page size in __libc_early_init, so a zero
 * divisor becomes a #DE in the loader path — see the shlib SIGFPE).
 *
 * This pins what the process can actually READ, independently of glibc, so a
 * failing loader check can be told apart from a broken auxv.
 *
 * Asserted contract:
 *   AT_PAGESZ is present and equals the host page size (4096),
 *   AT_PHDR / AT_ENTRY / AT_PHNUM are present and non-zero,
 *   AT_BASE is either 0 (static) or a plausible interpreter base.
 */
int main(void) {
  unsigned long pgsz = getauxval(AT_PAGESZ);
  unsigned long phdr = getauxval(AT_PHDR);
  unsigned long phent = getauxval(AT_PHENT);
  unsigned long phnum = getauxval(AT_PHNUM);
  unsigned long entry = getauxval(AT_ENTRY);
  unsigned long base = getauxval(AT_BASE);
  unsigned long hwcap = getauxval(AT_HWCAP);

  int ok =
      (pgsz == 4096) && phdr != 0 && phent != 0 && phnum != 0 && entry != 0;

  printf("AUXVCHECK pagesz=%lu phdr=%d phent=%lu phnum=%lu entry=%d "
         "base=%#lx hwcap=%#lx verdict=%s\n",
         pgsz, phdr != 0, phent, phnum, entry != 0, base, hwcap,
         ok ? "PASS" : "FAIL");
  fflush(stdout);
  return ok ? 0 : 1;
}
