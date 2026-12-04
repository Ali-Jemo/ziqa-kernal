#!/usr/bin/env bash
# Kill QEMU mid-write, reboot, and assert the FAT file is still readable.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${FSCK_OUT:-$ROOT/build/fs-consistency}"
ITERS="${FSCK_ITERS:-100}"
BOOTIMG="${UL_BOOTIMG:-$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin}"
export PATH="$HOME/.cargo/bin:$PATH"

TMPDIR="${TMPDIR:-/tmp}"
if ! ( printf 'x' > "$TMPDIR/.fsck-wtest" ) 2>/dev/null; then
  echo "fs-consistency: cannot write $TMPDIR" >&2; exit 2
fi
rm -f "$TMPDIR/.fsck-wtest"

mkdir -p "$OUT"
need() { command -v "$1" >/dev/null 2>&1 || { echo "missing $1" >&2; exit 2; }; }
need qemu-system-x86_64; need mcopy; need mkfs.vfat; need parted; need zig

if [ -z "${UL_SKIP_BUILD:-}" ]; then
  CARGO_MANIFEST_DIR="$ROOT" cargo bootimage --release --target x86_64-unknown-none \
    --bin ziqa-kernel --no-default-features --features "skip-self-tests orbital embed-orbital ul-test" \
    >/dev/null || exit 1
fi
# Private snapshot so concurrent QEMU (soak/sysfuzz) cannot steal the write lock.
BOOT_SNAP="$OUT/bootimage.bin"
cp -f "$BOOTIMG" "$BOOT_SNAP"
BOOTIMG="$BOOT_SNAP"

zig cc -target x86_64-linux-musl -static -no-pie -O2 -s \
  -o "$OUT/fsck_probe" "$ROOT/userspace/probes/fsck_probe.c" || exit 1

pass=0
for i in $(seq 1 "$ITERS"); do
  DISK="$OUT/disk-$i.img"
  rm -f "$DISK"
  truncate -s 64M "$DISK"
  parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
  mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null
  echo "FSCKMARKER-$i" > "$OUT/marker.txt"
  mcopy -o -i "$DISK@@1M" "$OUT/marker.txt" ::MARKER.TXT
  mcopy -o -i "$DISK@@1M" "$OUT/fsck_probe" ::probe.bin
  printf 'probe.bin\n' > "$OUT/cmd.txt"
  mcopy -o -i "$DISK@@1M" "$OUT/cmd.txt" ::UL-TEST.CMD

  LOG="$OUT/run-$i.log"
  # Start QEMU, kill at a random short offset, then reboot to check.
  qemu-system-x86_64 -drive format=raw,file="$BOOTIMG" \
    -drive file="$DISK",if=none,format=raw,id=hdr0 \
    -device virtio-blk-pci,drive=hdr0 -m 512M -serial "file:$LOG" -display none -no-reboot \
    >/dev/null 2>&1 &
  qpid=$!
  sleep "0.$((RANDOM % 5 + 1))"
  kill -9 "$qpid" 2>/dev/null || true
  wait "$qpid" 2>/dev/null || true

  LOG2="$OUT/check-$i.log"
  timeout -k 2 45 qemu-system-x86_64 -drive format=raw,file="$BOOTIMG" \
    -drive file="$DISK",if=none,format=raw,id=hdr0 \
    -device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -no-reboot \
    >"$LOG2" 2>&1 || true

  if grep -q "FSCK PASS" "$LOG2"; then
    pass=$((pass + 1))
  else
    echo "fs-consistency: iter $i FAIL"; tail -20 "$LOG2"; exit 1
  fi
done
echo "fs-consistency: $pass/$ITERS passed"
exit 0
