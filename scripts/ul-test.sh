#!/usr/bin/env bash
# Headless userland acceptance test: boot ZiqaKernel, run a musl binary from
# the FAT disk, assert its marker on the serial console.
#
#   make ul-test              # static musl binary (baseline)
#   UL_MODE=dynamic make ul-test   # PT_INTERP + real ELF interpreter
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build/ul"
DISK="$OUT/disk.img"
LOG="$OUT/serial.log"
BOOTIMG="$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
TARGET=x86_64-unknown-none
TIMEOUT="${UL_TIMEOUT:-45}"
MODE="${UL_MODE:-static}"
BIN_NAME="${UL_BIN_NAME:-test.bin}"
CMD_LINE="${UL_CMD:-$BIN_NAME hello world}"
PASS_MARKER="${UL_PASS_MARKER:-ULPASS argc=}"
ALPINE_MUSL_URL="https://dl-cdn.alpinelinux.org/alpine/v3.20/main/x86_64/musl-1.2.5-r4.apk"

mkdir -p "$OUT"

if ! command -v zig >/dev/null; then
  echo "ul-test: zig not found" >&2
  exit 2
fi

echo "[ul-test] building kernel (feature ul-test)"
KFEAT="${UL_KERNEL_FEATURES:-skip-self-tests orbital embed-orbital ul-test}"
CARGO_MANIFEST_DIR="$ROOT" "$CARGO" bootimage --release --target "$TARGET" \
  --bin ziqa-kernel --no-default-features \
  --features "$KFEAT"

echo "[ul-test] creating FAT image"
rm -f "$DISK"
truncate -s 64M "$DISK"
parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null

if [ "$MODE" = "dynamic" ]; then
  echo "[ul-test] building userspace binary (dynamic musl + PT_INTERP)"
  zig cc -target x86_64-linux-musl -O2 -s -dynamic \
    -o "$OUT/ul_test" "$ROOT/userspace/ul_test.c"

  LOADER="$OUT/ld-musl-x86_64.so.1"
  if [ ! -f "$LOADER" ]; then
    echo "[ul-test] fetching Alpine musl loader"
    python3 - "$ALPINE_MUSL_URL" "$LOADER" <<'PY'
import io, sys, tarfile, urllib.request
url, dest = sys.argv[1], sys.argv[2]
data = urllib.request.urlopen(url, timeout=60).read()
with tarfile.open(fileobj=io.BytesIO(data)) as tf:
    for m in tf.getmembers():
        if m.isfile() and m.name.endswith("ld-musl-x86_64.so.1"):
            open(dest, "wb").write(tf.extractfile(m).read())
            break
PY
  fi

  # Zig's runtime libc for this target.
  ZIG_LIBC="$(ls -t "$HOME"/.cache/zig/o/*/libc.so 2>/dev/null | head -1)"
  if [ -z "$ZIG_LIBC" ]; then
    echo "ul-test: zig libc.so not found in cache" >&2
    exit 2
  fi

  mmd -i "$DISK@@1M" ::bin ::lib
  mcopy -i "$DISK@@1M" "$LOADER" ::bin/ld-musl
  mcopy -i "$DISK@@1M" "$LOADER" ::lib/ld-musl-x86_64.so.1
  mcopy -i "$DISK@@1M" "$ZIG_LIBC" ::lib/libc.so
  CMD_ENV="LD_PRELOAD="
else
  echo "[ul-test] building userspace binary (static musl)"
  zig cc -target x86_64-linux-musl -static -no-pie -O2 -s \
    -o "$OUT/ul_test" "$ROOT/userspace/ul_test.c"
  CMD_ENV=""
fi

PROG="${UL_BIN_PATH:-$OUT/ul_test}"
mcopy -i "$DISK@@1M" "$PROG" "::$BIN_NAME"

# Extra binaries: UL_EXTRA="name=path;name2=path2"
if [ -n "${UL_EXTRA:-}" ]; then
  IFS=';' read -ra extras <<<"$UL_EXTRA"
  for item in "${extras[@]}"; do
    name="${item%%=*}"
    path="${item#*=}"
    mcopy -i "$DISK@@1M" "$path" "::$name"
  done
fi
printf '%s\n' "$CMD_LINE" >"$OUT/cmd.txt"
mcopy -i "$DISK@@1M" "$OUT/cmd.txt" ::UL-TEST.CMD

echo "[ul-test] booting ($MODE)"
cp "$BOOTIMG" "$OUT/boot.bin"
rm -f "$LOG"
qemu-system-x86_64 \
  -drive format=raw,file="$OUT/boot.bin" \
  -drive file="$DISK",if=none,format=raw,id=hdr0 \
  -device virtio-blk-pci,drive=hdr0 \
  -m 512M -display none -no-reboot \
  -serial "file:$LOG" \
  -device virtio-net-pci,netdev=net0 -netdev user,id=net0 \
  >/dev/null 2>&1 &
QPID=$!
trap 'kill "$QPID" 2>/dev/null || true' EXIT

deadline=$((SECONDS + TIMEOUT))
status=1
while kill -0 "$QPID" 2>/dev/null && [ "$SECONDS" -lt "$deadline" ]; do
  if [ -f "$LOG" ]; then
    if grep -qE 'ULFAIL|\[UL\] FAIL|\[PANIC\]|KERNEL PANIC' "$LOG"; then
      status=1
      break
    fi
    if grep -Fq "$PASS_MARKER" "$LOG"; then
      status=0
      break
    fi
    if grep -q '\[UL\] cmd not on /fat; using embedded static musl test' "$LOG"; then
      status=1
      break
    fi
  fi
  sleep 0.25
done
kill "$QPID" 2>/dev/null || true
wait "$QPID" 2>/dev/null || true
trap - EXIT

echo "----- serial (tail) -----"
tail -n 40 "$LOG" 2>/dev/null || true
echo "-------------------------"

if [ "$status" -eq 0 ]; then
  echo "[ul-test] PASS: $(grep -Fm1 "$PASS_MARKER" "$LOG")"
  exit 0
fi
echo "[ul-test] FAIL: no '$PASS_MARKER' within ${TIMEOUT}s ($MODE)" >&2
exit 1
