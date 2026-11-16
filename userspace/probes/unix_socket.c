#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

int main(void) {
  int pair[2];
  char received = 0;
  int ok = socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, pair) == 0;
  if (ok) {
    int a = fcntl(pair[0], F_GETFL), b = fcntl(pair[1], F_GETFL);
    ok = a >= 0 && b >= 0 && (a & O_ACCMODE) == O_RDWR &&
         (b & O_ACCMODE) == O_RDWR && (a & O_NONBLOCK) && (b & O_NONBLOCK) &&
         fcntl(pair[0], F_GETFD) == 0 && fcntl(pair[1], F_GETFD) == 0;
    struct iovec out = {.iov_base = "W", .iov_len = 1};
    struct msghdr send = {.msg_iov = &out, .msg_iovlen = 1};
    struct iovec in = {.iov_base = &received, .iov_len = 1};
    struct msghdr recv = {.msg_iov = &in, .msg_iovlen = 1};
    ok = ok && sendmsg(pair[0], &send, 0) == 1 &&
         recvmsg(pair[1], &recv, 0) == 1 && received == 'W';
    errno = 0;
    ok = ok && recvmsg(pair[1], &recv, 0) == -1 &&
         (errno == EAGAIN || errno == EWOULDBLOCK);
    close(pair[0]);
    close(pair[1]);
  }
  printf("UNIX_SOCKET nonblocking_stream verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
