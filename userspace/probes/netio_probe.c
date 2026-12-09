// netio probe: TCP and UDP round trips through the Ziqa net stack to the host
// peer (tools/netio_peer.py) at QEMU's slirp gateway 10.0.2.2.
//   TCP: send N bytes, read "sum=<fnv1a>" + the echo back, compare.
//   UDP: send one datagram, the peer reverses it.
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <string.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#define GW "10.0.2.2"
#define TCP_PORT 17777
#define UDP_PORT 17778
// Under the 8 KiB smoltcp buffers on each side: a write-then-read
// exchange larger than that deadlocks both ends in the window.
#define N (1024)

static unsigned char req[N];
static unsigned char rsp[256];  // header + the echoed bytes, drained in chunks

static unsigned fnv1a(const unsigned char *b, int n) {
  unsigned h = 0x811C9DC5u;
  for (int i = 0; i < n; i++) h = (h ^ b[i]) * 0x01000193u;
  return h;
}

static int tcp(void) {
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) { printf("NETIOFAIL tcp socket errno=%d\n", errno); return 0; }
  struct timeval tv = {10, 0};
  setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
  setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
  struct sockaddr_in a = {0};
  a.sin_family = AF_INET;
  a.sin_port = htons(TCP_PORT);
  inet_pton(AF_INET, GW, &a.sin_addr);
  if (connect(fd, (struct sockaddr *)&a, sizeof a) < 0) {
    printf("NETIOFAIL tcp connect errno=%d\n", errno);
    close(fd);
    return 0;
  }
  for (int i = 0; i < N; i++) req[i] = (unsigned char)(i * 7 + 3);
  int sent = 0;
  while (sent < N) {
    int r = write(fd, req + sent, N - sent);
    if (r <= 0) { printf("NETIOFAIL tcp write r=%d errno=%d\n", r, errno); close(fd); return 0; }
    sent += r;
  }
  shutdown(fd, SHUT_WR);
  // "sum=xxxxxxxx\n" then the N echoed bytes
  // Read the 14-byte header, check the sum, then drain and compare the echo
  // in chunks: the probe's stack is 8 KiB, so nothing N-sized lives there.
  struct pollfd pf = {fd, POLLIN, 0};
  int got = 0;
  // "sum=xxxxxxxx\n" is 13 bytes: read up to the newline, not a fixed count.
  while (got < (int)sizeof rsp && !memchr(rsp, '\n', got)) {
    if (poll(&pf, 1, 5000) <= 0) { printf("NETIOFAIL tcp poll timeout got=%d\n", got); close(fd); return 0; }
    int r = read(fd, rsp + got, 1);
    if (r < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) continue;
    if (r <= 0) { printf("NETIOFAIL tcp hdr got=%d errno=%d\n", got, errno); close(fd); return 0; }
    got += r;
  }
  unsigned sum = 0;
  if (sscanf((char *)rsp, "sum=%08x", &sum) != 1) { printf("NETIOFAIL tcp bad header\n"); close(fd); return 0; }
  int same = 1, echoed = 0;
  while (echoed < N) {
    if (poll(&pf, 1, 5000) <= 0) { printf("NETIOFAIL tcp poll timeout echoed=%d\n", echoed); close(fd); return 0; }
    int r = read(fd, rsp, sizeof rsp);
    if (r < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) continue;
    if (r <= 0) { printf("NETIOFAIL tcp echo echoed=%d errno=%d\n", echoed, errno); close(fd); return 0; }
    for (int i = 0; i < r && echoed + i < N; i++) {
      if (rsp[i] != req[echoed + i]) same = 0;
    }
    echoed += r;
  }
  close(fd);
  int ok = sum == fnv1a(req, N) && same;
  printf("NETIOINFO tcp sent=%d echoed=%d sum=%08x echo=%s\n", N, echoed, sum, same ? "same" : "differs");
  return ok;
}

static int udp(void) {
  int fd = socket(AF_INET, SOCK_DGRAM, 0);
  if (fd < 0) { printf("NETIOFAIL udp socket errno=%d\n", errno); return 0; }
  struct timeval tv = {5, 0};
  setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
  struct sockaddr_in a = {0};
  a.sin_family = AF_INET;
  a.sin_port = htons(UDP_PORT);
  inet_pton(AF_INET, GW, &a.sin_addr);
  unsigned char msg[64], back[64];
  for (int i = 0; i < 64; i++) msg[i] = (unsigned char)(i + 1);
  int rr = sendto(fd, msg, 64, 0, (struct sockaddr *)&a, sizeof a);
  if (rr < 0) {
    printf("NETIOFAIL udp send errno=%d\n", errno);
    close(fd);
    return 0;
  }
  struct pollfd pf = {fd, POLLIN, 0};
  int r = -1;
  for (int i = 0; i < 50 && r < 0; i++) {
    if (poll(&pf, 1, 100) > 0) r = read(fd, back, sizeof back);
    else if (i == 0) { /* keep waiting, the reply may be slow */ }
  }
  close(fd);
  int ok = r == 64;
  for (int i = 0; ok && i < 64; i++) ok = back[i] == msg[63 - i];
  printf("NETIOINFO udp reply=%d reversed=%s\n", r, ok ? "yes" : "no");
  return ok;
}

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  int t = tcp();
  int u = udp();
  int ok = t && u;
  printf("NETIOCHECK tcp=%d udp=%d verdict=%s\n", t, u, ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
