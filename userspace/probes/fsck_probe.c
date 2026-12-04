#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(void) {
  setvbuf(stdout, NULL, _IONBF, 0);
  int fd = open("/fat/MARKER.TXT", O_RDONLY);
  if (fd < 0) {
    puts("FSCK FAIL open");
    return 1;
  }
  char buf[64];
  ssize_t n = read(fd, buf, sizeof(buf) - 1);
  close(fd);
  if (n <= 0) {
    puts("FSCK FAIL read");
    return 1;
  }
  buf[n] = 0;
  if (strstr(buf, "FSCKMARKER") == NULL) {
    printf("FSCK FAIL content=%s\n", buf);
    return 1;
  }
  puts("FSCK PASS");
  return 0;
}
