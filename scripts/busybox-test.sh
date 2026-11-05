#!/usr/bin/env bash
# BusyBox acceptance test: boot ZiqaKernel, run a static-musl BusyBox command
# from the FAT disk, assert a marker on the serial console.
#
#   scripts/busybox-test.sh "busybox echo ULPASS"
#   BB_EXPECT="hello" scripts/busybox-test.sh "busybox echo hello"
#   BB_CMD='busybox sh -c "echo ULPASS"' scripts/busybox-test.sh
#
# Env:
#   BB_CMD      command line written to /fat/UL-TEST.CMD (default: busybox echo ULPASS)
#   BB_EXPECT   marker asserted on serial (default: ULPASS)
#   BB_TIMEOUT  seconds to wait for the marker (default: 60)
#   BB_KEEP     keep the scratch dir (default: unset)
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${BB_OUT:-$ROOT/target/busybox-test}"
BUSYBOX="${BB_BIN:-$ROOT/userspace/busybox-1.36.1/busybox}"
CMD_LINE="${BB_CMD:-busybox echo ULPASS}"
EXPECT="${BB_EXPECT:-ULPASS}"
TIMEOUT="${BB_TIMEOUT:-60}"
TARGET=x86_64-unknown-none
BOOTIMG="$ROOT/target/$TARGET/release/bootimage-ziqa-kernel.bin"

[ -f "$BUSYBOX" ] || { echo "busybox-test: missing $BUSYBOX" >&2; exit 2; }
[ -f "$BOOTIMG" ] || { echo "busybox-test: missing bootimage (run make build first)" >&2; exit 2; }

rm -rf "$OUT"
mkdir -p "$OUT"
DISK="$OUT/disk.img"
LOG="$OUT/serial.log"

# 64 MiB FAT32 disk with a 1 MiB partition offset, matching the repo layout.
truncate -s 64M "$DISK"
parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null

mcopy -i "$DISK@@1M" "$BUSYBOX" ::busybox
printf '%s\n' "$CMD_LINE" >"$OUT/cmd.txt"
mcopy -i "$DISK@@1M" "$OUT/cmd.txt" ::UL-TEST.CMD

echo "[bb-test] booting: $CMD_LINE"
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
  if [ -f "$LOG" ] && grep -q -- "$EXPECT" "$LOG"; then
    status=0
    break
  fi
  sleep 0.3
done

if [ "$status" -eq 0 ]; then
  echo "[bb-test] PASS: found '$EXPECT'"
else
  echo "[bb-test] FAIL: '$EXPECT' not found within ${TIMEOUT}s"
fi

echo "----- serial (tail) -----"
tail -n "${BB_TAIL:-40}" "$LOG" 2>/dev/null

if [ -z "${BB_KEEP:-}" ]; then
  kill "$QPID" 2>/dev/null || true
  rm -rf "$OUT"
fi
exit "$status"
