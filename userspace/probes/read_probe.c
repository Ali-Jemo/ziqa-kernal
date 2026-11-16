#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
/*
 * read() content probe.
 *
 * The mmap probes (tail, hash) never touch the copy path. The dynamic loader
 * reads ELF headers and string tables through read()/pread() *before* it maps
 * anything, so a read() that returns wrong or short data breaks the loader
 * long before mmap is reached. Reads /fat/large-a in 1500-byte chunks — an odd
 * size, so individual calls straddle page boundaries — and checks every byte
 * against the fixture's documented pattern (page N is 4096 copies of
 * "ABC"[N % 3]), then pins EOF: a further read must be a clean 0, not an error
 * and not stale bytes.
 */
int main(void) {
  const char *path = "/fat/large-a";
  struct stat st;
  int fd = open(path, O_RDONLY);
  if (fd < 0) {
    printf("FAIL open %s errno=%d %s\n", path, errno, strerror(errno));
    return 1;
  }
  if (fstat(fd, &st) != 0) {
    printf("FAIL fstat %s\n", path);
    return 1;
  }

  unsigned char buf[1500];
  size_t total = (size_t)st.st_size, off = 0, bad = 0, first_bad = 0;
  unsigned char got = 0, want = 0;
  /* Progress on stderr-style line boundaries: if a read() never returns, the
   * last CHUNK line says exactly which call hung — the alternative is a bare
   * timeout with no idea whether open(), read() or the comparison stalled. */
  printf("READSTART len=%zu\n", total);
  fflush(stdout);
  while (off < total) {
    ssize_t n = read(fd, buf, sizeof buf);
    printf("CHUNK off=%zu n=%ld\n", off, (long)n);
    fflush(stdout);
    if (n <= 0) {
      printf("FAIL read %s at=%zu n=%ld errno=%d\n", path, off, (long)n, errno);
      return 1;
    }
    for (ssize_t i = 0; i < n; i++) {
      unsigned char exp = (unsigned char)"ABC"[((off + (size_t)i) / 4096) % 3];
      if (buf[i] != exp) {
        if (bad == 0) {
          first_bad = off + (size_t)i;
          got = buf[i];
          want = exp;
        }
        bad++;
      }
    }
    off += (size_t)n;
  }

  errno = 0;
  ssize_t eof = read(fd, buf, sizeof buf);
  int eof_errno = errno;
  close(fd);

  int pass = bad == 0 && eof == 0;
  printf("READCHECK len=%zu read=%zu eof=%ld verdict=%s", total, off, (long)eof,
         pass ? "PASS" : "FAIL");
  if (bad)
    printf(" mismatches=%zu first=0x%zx got=0x%02x want=0x%02x", bad, first_bad,
           got, want);
  if (eof > 0)
    printf(" eof_bytes=%ld", (long)eof);
  if (eof < 0)
    printf(" eof_errno=%d", eof_errno);
  printf("\n");
  fflush(stdout);
  return pass ? 0 : 1;
}
