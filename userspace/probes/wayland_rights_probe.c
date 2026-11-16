#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <unistd.h>

int main(void) {
  enum { SIZE = 4096 };
  static const char initial[] = "wayland shared memory";
  static const char updated[] = "receiver updated bytes";
  int pair[2] = {-1, -1}, fd = -1, received_fd = -1, ok = 0;
  char *sender = MAP_FAILED, *receiver = MAP_FAILED;
  char sent = 'W', received = 0;
  union {
    struct cmsghdr align;
    unsigned char bytes[CMSG_SPACE(sizeof(int))];
  } control = {0};
  struct iovec iov = {.iov_base = &sent, .iov_len = 1};
  struct msghdr msg = {0};
  struct cmsghdr *cmsg;
  ssize_t n;

#define FAIL(message)                                                          \
  do {                                                                         \
    fprintf(stderr, "WAYLAND_RIGHTS %s: %s\n", message, strerror(errno));      \
    goto cleanup;                                                              \
  } while (0)
#define CHECK(condition, message)                                              \
  do {                                                                         \
    if (!(condition)) {                                                        \
      errno = EIO;                                                             \
      FAIL(message);                                                           \
    }                                                                          \
  } while (0)

  if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) < 0)
    FAIL("socketpair");
  if ((fd = memfd_create("wayland-rights-probe", 0)) < 0)
    FAIL("memfd_create");
  if (ftruncate(fd, SIZE) < 0)
    FAIL("ftruncate");
  sender = mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  if (sender == MAP_FAILED)
    FAIL("sender mmap");
  memcpy(sender, initial, sizeof(initial));

  msg.msg_iov = &iov;
  msg.msg_iovlen = 1;
  msg.msg_control = control.bytes;
  msg.msg_controllen = sizeof(control.bytes);
  cmsg = CMSG_FIRSTHDR(&msg);
  cmsg->cmsg_level = SOL_SOCKET;
  cmsg->cmsg_type = SCM_RIGHTS;
  cmsg->cmsg_len = CMSG_LEN(sizeof(fd));
  memcpy(CMSG_DATA(cmsg), &fd, sizeof(fd));
  n = sendmsg(pair[0], &msg, 0);
  if (n < 0)
    FAIL("sendmsg");
  CHECK(n == 1, "short sendmsg");
  if (close(fd) < 0) {
    fd = -1;
    FAIL("close sender fd");
  }
  fd = -1;
  if (munmap(sender, SIZE) < 0)
    FAIL("unmap sender before receive");
  sender = MAP_FAILED;

  memset(&control, 0, sizeof(control));
  memset(&msg, 0, sizeof(msg));
  iov.iov_base = &received;
  msg.msg_iov = &iov;
  msg.msg_iovlen = 1;
  msg.msg_control = control.bytes;
  msg.msg_controllen = sizeof(control.bytes);
  n = recvmsg(pair[1], &msg, MSG_DONTWAIT);
  if (n < 0)
    FAIL("recvmsg");
  CHECK(n == 1 && received == sent, "message data");
  CHECK(!(msg.msg_flags & (MSG_CTRUNC | MSG_TRUNC)), "truncated message");
  cmsg = CMSG_FIRSTHDR(&msg);
  CHECK(cmsg != NULL && cmsg->cmsg_level == SOL_SOCKET &&
            cmsg->cmsg_type == SCM_RIGHTS &&
            cmsg->cmsg_len == CMSG_LEN(sizeof(int)),
        "SCM_RIGHTS header");
  memcpy(&received_fd, CMSG_DATA(cmsg), sizeof(received_fd));
  CHECK(received_fd >= 0, "received fd");
  receiver =
      mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, received_fd, 0);
  if (receiver == MAP_FAILED)
    FAIL("receiver mmap");
  CHECK(memcmp(receiver, initial, sizeof(initial)) == 0,
        "received mapping contents");
  sender = mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, received_fd, 0);
  if (sender == MAP_FAILED)
    FAIL("second receiver mmap");
  if (close(received_fd) < 0) {
    received_fd = -1;
    FAIL("close received fd");
  }
  received_fd = -1;
  memcpy(receiver, updated, sizeof(updated));
  CHECK(memcmp(sender, updated, sizeof(updated)) == 0, "shared mapping write");
  ok = 1;

cleanup:
  if (receiver != MAP_FAILED && munmap(receiver, SIZE) < 0) {
    perror("munmap receiver");
    ok = 0;
  }
  if (sender != MAP_FAILED && munmap(sender, SIZE) < 0) {
    perror("munmap sender");
    ok = 0;
  }
  if (received_fd >= 0 && close(received_fd) < 0) {
    perror("close received fd");
    ok = 0;
  }
  if (fd >= 0 && close(fd) < 0) {
    perror("close sender fd");
    ok = 0;
  }
  if (pair[0] >= 0 && close(pair[0]) < 0) {
    perror("close socket 0");
    ok = 0;
  }
  if (pair[1] >= 0 && close(pair[1]) < 0) {
    perror("close socket 1");
    ok = 0;
  }
  printf("WAYLAND_RIGHTS verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
