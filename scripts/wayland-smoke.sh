#!/usr/bin/env bash
# Real musl + libwayland-client acceptance test for the in-kernel Wayland
# server. Boots ZiqaKernel with virtio-gpu (so the kernel compositor owns the
# display), runs a dynamically linked musl client from the FAT disk, and
# asserts that a shm buffer survived connect -> registry -> xdg configure ->
# memfd/SCM_RIGHTS -> attach -> frame callbacks.
#
#   make wayland-smoke
#   WAYLAND_TIMEOUT=120 make wayland-smoke
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/wayland-smoke"
SYSROOT="$ROOT/build/wayland-sysroot"
DISK="$OUT/disk.img"
LOG="$OUT/serial.log"
MON="$OUT/monitor.sock"
SHOT="$OUT/screen.ppm"
BOOTIMG="$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
TARGET=x86_64-unknown-none
TIMEOUT="${WAYLAND_TIMEOUT:-90}"
ALPINE="https://dl-cdn.alpinelinux.org/alpine/v3.20/main/x86_64"

mkdir -p "$OUT" "$SYSROOT"

if ! command -v zig >/dev/null; then
  echo "wayland-smoke: zig not found" >&2
  exit 2
fi
if ! command -v wayland-scanner >/dev/null; then
  echo "wayland-smoke: wayland-scanner not found (install wayland)" >&2
  exit 2
fi

echo "[wayland-smoke] building kernel (wayland + ul-test)"
# No orbital: the in-kernel compositor must own the framebuffer so Wayland has
# a presentation target. net is implied by the wayland feature.
KFEAT="${WAYLAND_KERNEL_FEATURES:-skip-self-tests ul-test vfs fat32 net wayland zig-hotpaths}"
CARGO_MANIFEST_DIR="$ROOT" "$CARGO" bootimage --release --target "$TARGET" \
  --bin ziqa-kernel --no-default-features --features "$KFEAT"

echo "[wayland-smoke] staging Alpine musl libwayland-client + libffi"
fetch_apk() {
  local pkg="$1"
  if [ ! -f "$SYSROOT/$pkg" ]; then
    curl -fsSL --max-time 90 -o "$SYSROOT/$pkg" "$ALPINE/$pkg"
  fi
  if [ ! -d "$SYSROOT/root" ]; then
    mkdir -p "$SYSROOT/root"
  fi
  if [ ! -e "$SYSROOT/.extracted-$pkg" ]; then
    tar -xzf "$SYSROOT/$pkg" -C "$SYSROOT/root" >/dev/null 2>&1 || true
    touch "$SYSROOT/.extracted-$pkg"
  fi
}
fetch_apk wayland-libs-client-1.22.0-r4.apk
fetch_apk libffi-3.4.6-r0.apk

LIBDIR="$SYSROOT/link"
mkdir -p "$LIBDIR"
cp -f "$SYSROOT/root/usr/lib/libwayland-client.so.0.22.0" "$LIBDIR/"
cp -f "$SYSROOT/root/usr/lib/libffi.so.8.1.4" "$LIBDIR/"
ln -sf libwayland-client.so.0.22.0 "$LIBDIR/libwayland-client.so"

echo "[wayland-smoke] generating xdg-shell bindings"
PROTO="$ROOT/userspace/wayland-smoke"
mkdir -p "$PROTO/include"
cp -f /usr/include/wayland-client.h \
      /usr/include/wayland-client-core.h \
      /usr/include/wayland-client-protocol.h \
      /usr/include/wayland-util.h \
      /usr/include/wayland-version.h "$PROTO/include/"
wayland-scanner client-header \
  /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml \
  "$PROTO/xdg-shell-client-protocol.h"
wayland-scanner private-code \
  /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml \
  "$PROTO/xdg-shell-protocol.c"

echo "[wayland-smoke] building musl client (dynamic libwayland)"
zig cc -target x86_64-linux-musl -dynamic -O2 \
  -I"$PROTO/include" -I"$PROTO" \
  "$PROTO/wayland_smoke.c" "$PROTO/xdg-shell-protocol.c" \
  -L"$LIBDIR" -lwayland-client \
  -o "$OUT/wayland_smoke"

LOADER="$ROOT/build/ul/ld-musl-x86_64.so.1"
if [ ! -f "$LOADER" ]; then
  echo "[wayland-smoke] fetching Alpine musl loader"
  python3 - "$ALPINE/musl-1.2.5-r4.apk" "$LOADER" <<'PY'
import io, sys, tarfile, urllib.request
url, dest = sys.argv[1], sys.argv[2]
data = urllib.request.urlopen(url, timeout=90).read()
with tarfile.open(fileobj=io.BytesIO(data)) as tf:
    for m in tf.getmembers():
        if m.isfile() and m.name.endswith("ld-musl-x86_64.so.1"):
            open(dest, "wb").write(tf.extractfile(m).read())
            break
PY
fi

ZIG_LIBC="$(ls -t "$HOME"/.cache/zig/o/*/libc.so 2>/dev/null | head -1)"
if [ -z "$ZIG_LIBC" ]; then
  echo "wayland-smoke: zig libc.so not found in cache" >&2
  exit 2
fi

echo "[wayland-smoke] creating FAT image"
rm -f "$DISK"
truncate -s 64M "$DISK"
parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null

mmd -i "$DISK@@1M" ::lib
mcopy -i "$DISK@@1M" "$LOADER" ::lib/ld-musl-x86_64.so.1
mcopy -i "$DISK@@1M" "$ZIG_LIBC" ::lib/libc.so
mcopy -i "$DISK@@1M" "$LIBDIR/libwayland-client.so.0.22.0" ::lib/libwayland-client.so.0
mcopy -i "$DISK@@1M" "$LIBDIR/libffi.so.8.1.4" ::lib/libffi.so.8
mcopy -i "$DISK@@1M" "$OUT/wayland_smoke" ::wayland_smoke
printf 'wayland_smoke\n' >"$OUT/cmd.txt"
mcopy -i "$DISK@@1M" "$OUT/cmd.txt" ::UL-TEST.CMD

echo "[wayland-smoke] booting"
cp "$BOOTIMG" "$OUT/boot.bin"
rm -f "$LOG" "$MON" "$SHOT"
qemu-system-x86_64 \
  -drive format=raw,file="$OUT/boot.bin" \
  -drive file="$DISK",if=none,format=raw,id=hdr0 \
  -device virtio-blk-pci,drive=hdr0 \
  -vga std \
  -m 512M -display none -no-reboot \
  -serial "file:$LOG" \
  -monitor "unix:$MON,server=on,wait=off" \
  >/dev/null 2>&1 &
QPID=$!
trap 'kill "$QPID" 2>/dev/null || true' EXIT

deadline=$((SECONDS + TIMEOUT))
status=1
while kill -0 "$QPID" 2>/dev/null && [ "$SECONDS" -lt "$deadline" ]; do
  if [ -f "$LOG" ]; then
    if grep -q 'ULPASS: musl-wayland-shm' "$LOG"; then
      status=0
      break
    fi
    if grep -qE 'ULFAIL|\[PANIC\]|KERNEL PANIC' "$LOG"; then
      status=1
      break
    fi
  fi
  sleep 0.25
done

if [ "$status" -eq 0 ] && ! grep -q '\[Wayland\] presented surface' "$LOG"; then
  echo "[wayland-smoke] client passed the wire protocol but never reached the compositor" >&2
  status=1
fi

if [ "$status" -eq 0 ]; then
  # Capture while the client is still alive (it sleeps after ULPASS) so the
  # server's disconnect cleanup cannot remove the presented surface first.
  # The ULPASS comes after frame callbacks, so the compositor has already
  # painted at least one frame.
  for _ in $(seq 1 40); do
    if [ -S "$MON" ]; then break; fi
    sleep 0.05
  done
  if [ ! -S "$MON" ]; then
    echo "[wayland-smoke] FAIL: QEMU monitor socket missing ($MON)" >&2
    status=1
  else
    python3 - "$MON" "$SHOT" <<'PY'
import socket, sys, time
sock, shot = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(5)
s.connect(sock)
time.sleep(0.3)
s.sendall(("screendump %s\n" % shot).encode())
time.sleep(0.5)
s.close()
PY
    if [ ! -s "$SHOT" ]; then
      echo "[wayland-smoke] FAIL: QEMU screendump missing ($SHOT)" >&2
      status=1
    else
      python3 - "$SHOT" <<'PY' || status=1
import sys
raw = open(sys.argv[1], "rb").read()
pos = 0
def tok():
    global pos
    while pos < len(raw) and raw[pos:pos+1].isspace():
        pos += 1
    start = pos
    while pos < len(raw) and not raw[pos:pos+1].isspace():
        pos += 1
    return raw[start:pos]
if tok() != b"P6":
    print("wayland-smoke: unsupported screenshot format", file=sys.stderr)
    raise SystemExit(1)
w = int(tok()); h = int(tok()); maxv = int(tok())
if maxv != 255:
    print("wayland-smoke: unsupported screenshot depth", file=sys.stderr)
    raise SystemExit(1)
pos += 1
pix = raw[pos:]
if len(pix) < w * h * 3:
    print("wayland-smoke: truncated screenshot", file=sys.stderr)
    raise SystemExit(1)
def px(x, y):
    o = (y * w + x) * 3
    return pix[o], pix[o + 1], pix[o + 2]
print("wayland-smoke: framebuffer %dx%d" % (w, h))
ok = False
for ox in (64, 96):
    for oy in (64, 96):
        a = px(ox + 40, oy + 40)
        b = px(ox + 275, oy + 170)
        print("wayland-smoke: origin %d,%d sample red=%s green=%s" % (ox, oy, a, b))
        if a[0] > 150 and a[1] < 90 and a[2] < 90 and b[0] < 90 and b[1] > 150 and b[2] < 90:
            ok = True
if not ok:
    print("wayland-smoke: FAIL: client red/green landmarks not in framebuffer", file=sys.stderr)
    raise SystemExit(1)
PY
    fi
  fi
fi

kill "$QPID" 2>/dev/null || true
wait "$QPID" 2>/dev/null || true
trap - EXIT

echo "----- serial (tail) -----"
tail -n 120 "$LOG" 2>/dev/null || true
echo "-------------------------"

if [ "$status" -eq 0 ]; then
  echo "[wayland-smoke] PASS: $(grep -m1 'ULPASS' "$LOG")"
  exit 0
fi
echo "[wayland-smoke] FAIL: no musl-wayland-shm ULPASS within ${TIMEOUT}s" >&2
exit 1
