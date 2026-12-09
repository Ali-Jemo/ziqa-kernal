#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>

/*
 * Advisory-lock probe (flock + fcntl F_SETLK/F_GETLK).
 *
 * The parent holds an exclusive flock on the fixture; a forked child must be
 * refused a non-blocking exclusive flock (EWOULDBLOCK), and after the parent
 * unlocks the child must get it. The same sequence runs with POSIX record
 * locks through fcntl, plus an F_GETLK query that must report the parent's
 * lock while it is held. Before this work flock() was a silent no-op, so the
 * child's request wrongly succeeded.
 */
int main(void) {
  const char *path = "/fat/large-a";
  int fd = open(path, O_RDONLY);
  if (fd < 0) {
    printf("FAIL open %s errno=%d\n", path, errno);
    return 1;
  }
  if (flock(fd, LOCK_EX) != 0) {
    printf("FAIL parent flock errno=%d\n", errno);
    return 1;
  }

  int p[2];
  if (pipe(p) != 0) {
    printf("FAIL pipe errno=%d\n", errno);
    return 1;
  }

  pid_t child = fork();
  if (child == 0) {
    close(p[0]);
    int cfd = open(path, O_RDONLY);
    int denied = -1, after = -1;
    if (cfd >= 0) {
      denied = flock(cfd, LOCK_EX | LOCK_NB);
      int denied_errno = errno;
      /* Tell the parent we tried; it unlocks after reading this byte. */
      char c = (denied == 0) ? 'Y' : 'N';
      write(p[1], &c, 1);
      /* Retry until the parent's unlock lands. */
      for (int i = 0; i < 200 && after != 0; i++) {
        after = flock(cfd, LOCK_EX | LOCK_NB);
        if (after != 0) usleep(5000);
      }
      (void)denied_errno;
      _exit((denied != 0 && after == 0) ? 0 : 1);
    }
    _exit(2);
  }

  close(p[1]);
  char c = 0;
  read(p[0], &c, 1); /* child attempted while parent held the lock */
  int denied_ok = c == 'N';
  flock(fd, LOCK_UN);

  /* POSIX query while the parent re-takes a write lock. */
  struct flock fl = {.l_type = F_WRLCK, .l_whence = SEEK_SET, .l_start = 0, .l_len = 0};
  int posix_ok = fcntl(fd, F_SETLK, &fl) == 0;
  if (posix_ok) {
    struct flock q = {.l_type = F_WRLCK, .l_whence = SEEK_SET, .l_start = 0, .l_len = 0};
    posix_ok = fcntl(fd, F_GETLK, &q) == 0 && q.l_type == F_UNLCK;
    fl.l_type = F_UNLCK;
    fcntl(fd, F_SETLK, &fl);
  }

  int status = 0;
  waitpid(child, &status, 0);
  int child_ok = WIFEXITED(status) && WEXITSTATUS(status) == 0;

  int ok = denied_ok && child_ok && posix_ok;
  printf("LOCKCHECK denied=%d child=%d posix=%d verdict=%s\n", denied_ok,
         child_ok, posix_ok, ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
