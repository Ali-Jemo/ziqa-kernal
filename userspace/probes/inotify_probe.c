#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <poll.h>
#include <sys/epoll.h>
#include <sys/inotify.h>
#include <unistd.h>

/*
 * inotify probe.
 *
 * Watches a directory, creates and deletes a file inside it, and requires
 * IN_CREATE then IN_DELETE events naming the file. Before event delivery
 * existed the queue was permanently empty, so read() returned EAGAIN and
 * every watcher (Hyprland's config watcher among them) never fired.
 */
int main(void) {
  const char *dir = "/";
  const char *file = "/inotify-probe-file";
  int fd = inotify_init1(IN_NONBLOCK);
  if (fd < 0) {
    printf("FAIL inotify_init1 errno=%d\n", errno);
    return 1;
  }
  int wd = inotify_add_watch(fd, dir, IN_CREATE | IN_DELETE);
  if (wd < 0) {
    printf("FAIL add_watch errno=%d\n", errno);
    return 1;
  }
  int f = open(file, O_CREAT | O_WRONLY, 0600);
  if (f < 0) {
    printf("FAIL create errno=%d\n", errno);
    return 1;
  }
  close(f);
  unlink(file);

  /* Both poll and epoll must see the fd readable while events are queued. */
  struct pollfd pfd = {.fd = fd, .events = POLLIN};
  int poll_ok = poll(&pfd, 1, 1000) == 1 && (pfd.revents & POLLIN) != 0;
  int ep = epoll_create1(0);
  struct epoll_event ee = {.events = EPOLLIN, .data.u64 = 7};
  int epoll_ok = ep >= 0 && epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ee) == 0;
  if (epoll_ok) {
    struct epoll_event out;
    epoll_ok = epoll_wait(ep, &out, 1, 1000) == 1 && (out.events & EPOLLIN) != 0;
    close(ep);
  }

  int saw_create = 0, saw_delete = 0, named = 0;
  char buf[4096];
  for (int i = 0; i < 20 && !(saw_create && saw_delete); i++) {
    ssize_t n = read(fd, buf, sizeof buf);
    if (n <= 0) {
      usleep(10000);
      continue;
    }
    for (char *p = buf; p < buf + n;) {
      struct inotify_event *ev = (struct inotify_event *)p;
      if (ev->wd == wd) {
        if (ev->mask & IN_CREATE) saw_create = 1;
        if (ev->mask & IN_DELETE) saw_delete = 1;
        if (ev->len > 0 && strcmp(ev->name, "inotify-probe-file") == 0) named++;
      }
      p += sizeof(struct inotify_event) + ev->len;
    }
  }
  inotify_rm_watch(fd, wd);
  close(fd);
  int ok = saw_create && saw_delete && named >= 2 && poll_ok && epoll_ok;
  printf("INOTIFYCHECK create=%d delete=%d named=%d poll=%d epoll=%d verdict=%s\n",
         saw_create, saw_delete, named, poll_ok, epoll_ok, ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
