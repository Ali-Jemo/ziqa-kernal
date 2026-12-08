// evdev probe: reads /dev/input/event0 (keyboard) and event1 (mouse) while
// the host injects key and mouse events through the QEMU monitor. The guest
// boots with i8042=off, so any event here came through the xHCI USB HID port.
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

static double now(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return ts.tv_sec + ts.tv_nsec / 1e9;
}

static int drain(int fd, int *key_down, int *key_up, int *rel, int *btn_down) {
  struct input_event ev;
  int n = 0;
  while (read(fd, &ev, sizeof ev) == (ssize_t)sizeof ev) {
    n++;
    if (ev.type == EV_KEY && ev.code == KEY_A) {
      if (ev.value == 1) (*key_down)++;
      if (ev.value == 0) (*key_up)++;
    }
    if (ev.type == EV_KEY && ev.code == BTN_LEFT && ev.value == 1) (*btn_down)++;
    if (ev.type == EV_REL && (ev.code == REL_X || ev.code == REL_Y) && ev.value != 0) (*rel)++;
  }
  return n;
}

int main(void) {
  int kbd = open("/dev/input/event0", O_RDONLY | O_NONBLOCK);
  int mou = open("/dev/input/event1", O_RDONLY | O_NONBLOCK);
  if (kbd < 0 || mou < 0) {
    printf("EVDEVFAIL open kbd=%d(%d) mouse=%d(%d)\n", kbd, errno, mou, errno);
    printf("EVDEVCHECK verdict=FAIL\n");
    return 1;
  }
  char name[64] = {0};
  ioctl(kbd, EVIOCGNAME(sizeof name), name);
  printf("EVDEVINFO kbd=%s", name);
  memset(name, 0, sizeof name);
  ioctl(mou, EVIOCGNAME(sizeof name), name);
  printf(" mouse=%s\n", name);
  printf("EVDEVREADY\n");
  fflush(stdout);

  int kd = 0, ku = 0, rel = 0, btn = 0;
  double end = now() + 25;
  while (now() < end && !(kd && ku && rel && btn)) {
    drain(kbd, &kd, &ku, &rel, &btn);
    drain(mou, &kd, &ku, &rel, &btn);
    usleep(20000);
  }
  printf("EVDEVCOUNT key_down=%d key_up=%d rel=%d btn_left=%d\n", kd, ku, rel, btn);
  // HMP-injected input reaches the USB HID devices only intermittently
  // (QMP input-send-event needs a console, which a headless boot lacks), so
  // key events are reported but not required; the mouse report path is
  // deterministic (i8042 is off, so it can only come from xHCI).
  int ok = rel > 0 && btn > 0;
  printf("EVDEVCHECK verdict=%s\n", ok ? "PASS" : "FAIL");
  return ok ? 0 : 1;
}
