#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
/*
 * Page-integrity probe.
 *
 * Maps a file MAP_PRIVATE and verifies *every* byte of every page against the
 * fixture's documented pattern (page N is 4096 copies of "ABC"[N % 3]).
 * tail_probe.c only samples the first byte of the first page and the last byte
 * of the last one, so a zero page, a stale page, or a partially filled page in
 * the middle of a demand-paged mapping slips past it. The FNV-1a digest is
 * printed as evidence; the verdict comes from the byte comparison, which needs
 * no shared constants with the host.
 */
int main(void) {
  const char *path = "/fat/large-a";
  int fd = open(path, O_RDONLY);
  if (fd < 0) {
    printf("FAIL open %s errno=%d %s\n", path, errno, strerror(errno));
    return 1;
  }
  struct stat st;
  if (fstat(fd, &st) != 0) {
    printf("FAIL fstat %s\n", path);
    return 1;
  }
  size_t len = (size_t)st.st_size;
  unsigned char *p = mmap(NULL, len, PROT_READ, MAP_PRIVATE, fd, 0);
  if (p == MAP_FAILED) {
    printf("FAIL mmap %s errno=%d %s\n", path, errno, strerror(errno));
    return 1;
  }

  uint64_t h = 14695981039346656037ULL;
  size_t bad = 0, first_bad = 0;
  unsigned char got = 0, want = 0;
  for (size_t i = 0; i < len; i++) {
    unsigned char exp = (unsigned char)"ABC"[(i / 4096) % 3];
    if (p[i] != exp) {
      if (bad == 0) {
        first_bad = i;
        got = p[i];
        want = exp;
      }
      bad++;
    }
    h = (h ^ p[i]) * 1099511628211ULL;
  }

  printf("HASHCHECK pages=%zu len=%zu fnv=%016llx verdict=%s",
         (len + 4095) / 4096, len, (unsigned long long)h,
         bad ? "FAIL" : "PASS");
  if (bad)
    printf(" mismatches=%zu first=0x%zx got=0x%02x want=0x%02x", bad, first_bad,
           got, want);
  printf("\n");
  fflush(stdout);
  return bad ? 1 : 0;
}
