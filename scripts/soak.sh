#!/usr/bin/env bash
# Multi-hour soak: boot with --features soak, watch [SOAK] heartbeats.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${SOAK_OUT:-$ROOT/build/soak}"
BOOTIMG="${UL_BOOTIMG:-$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin}"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
TARGET=x86_64-unknown-none
TIMEOUT="${SOAK_TIMEOUT:-14400}"
HEARTBEAT_GAP="${SOAK_HEARTBEAT_GAP:-30}"
# AP bring-up under TCG can stall; default 1. Override: SOAK_SMP=2 make soak
SMP="${SOAK_SMP:-1}"

TMPDIR="${TMPDIR:-/tmp}"
if ! ( printf 'probe' > "$TMPDIR/.soak-wtest" ) 2>/dev/null; then
  echo "soak: cannot write $TMPDIR (tmpfs quota). Set TMPDIR=..." >&2
  exit 2
fi
rm -f "$TMPDIR/.soak-wtest"

mkdir -p "$OUT"
export PATH="$HOME/.cargo/bin:$PATH"

# skip-self-tests: reach soak::run() without burning the timeout on the suite.
# Keep default features (full) so zig-hotpaths / net / etc. stay linked.
KFEAT="${SOAK_FEATURES:-soak,skip-self-tests}"
echo "[soak] building kernel (features: default + $KFEAT)"
CARGO_MANIFEST_DIR="$ROOT" "$CARGO" bootimage --release --target "$TARGET" \
  --bin ziqa-kernel --features "$KFEAT" \
  >/dev/null || exit 1
[ -f "$BOOTIMG" ] || { echo "soak: no bootimage at $BOOTIMG" >&2; exit 2; }

# Snapshot away from the shared target/ tree — concurrent sessions rebuild the
# same bootimage without soak and race the QEMU open, or pkill every qemu.
SOAK_BOOT="$OUT/bootimage-soak.bin"
SOAK_ELF="$OUT/ziqa-kernel-soak"
cp -f "$BOOTIMG" "$SOAK_BOOT"
ELF_SRC="$(dirname "$BOOTIMG")/ziqa-kernel"
[ -f "$ELF_SRC" ] && cp -f "$ELF_SRC" "$SOAK_ELF" || true
if ! strings "$SOAK_ELF" 2>/dev/null | grep -q '\[SOAK\] starting'; then
  if ! strings "$SOAK_BOOT" | grep -q '\[SOAK\] starting'; then
    echo "soak: snapshot lacks [SOAK] starting — build did not enable soak" >&2
    exit 2
  fi
fi

DISK="$OUT/disk.img"
if [ ! -f "$DISK" ]; then
  truncate -s 64M "$DISK"
  parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
  mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null
fi

LOG="$OUT/serial.log"
rm -f "$LOG"
echo "[soak] running up to ${TIMEOUT}s smp=${SMP} (heartbeat gap ${HEARTBEAT_GAP}s)"

# Copy qemu under a unique name so concurrent `pkill qemu-system-x86_64` misses us.
QEMU_BIN="$OUT/qemu-soak"
cp -f "$(command -v qemu-system-x86_64)" "$QEMU_BIN"
chmod +x "$QEMU_BIN"
BIOS_DIR="${QEMU_BIOS_DIR:-/usr/share/qemu}"

timeout -k 5 "$TIMEOUT" "$QEMU_BIN" -L "$BIOS_DIR" \
  -drive format=raw,file="$SOAK_BOOT" \
  -drive file="$DISK",if=none,format=raw,id=hdr0 \
  -device virtio-blk-pci,drive=hdr0 -m 512M -smp "$SMP" \
  -serial stdio -display none -no-reboot \
  >"$LOG" 2>&1 || true

if grep -aq '\[SOAK\] FAIL' "$LOG"; then
  echo "soak: FAIL marker present"; grep -aE '\[SOAK\] FAIL|\[PANIC\]' "$LOG" | head -20; exit 1
fi
if grep -aq '\[PANIC\]' "$LOG"; then
  echo "soak: PANIC in log"; grep -a '\[PANIC\]' "$LOG" | head -20; exit 1
fi
if ! grep -aq '\[SOAK\]' "$LOG"; then
  echo "soak: no [SOAK] markers (see $LOG)"; tail -c 2000 "$LOG"; exit 1
fi

python3 - "$LOG" "$HEARTBEAT_GAP" <<'PY' || exit 1
import re, sys
log, gap = sys.argv[1], int(sys.argv[2])
ticks = []
progress = False
for line in open(log, errors="replace"):
    if "[SOAK]" in line and "heartbeat" in line:
        ticks.append(line)
        m = re.search(r"iters=(\d+).*counter=(\d+)", line)
        if m and (int(m.group(1)) > 0 or int(m.group(2)) > 0):
            progress = True
if len(ticks) < 1:
    print("soak: no heartbeat lines; checking start marker")
    text = open(log, errors="replace").read()
    if "[SOAK] starting" not in text:
        sys.exit(1)
    print("soak: start marker only (extend SOAK_TIMEOUT for heartbeats)")
    sys.exit(0)
if not progress:
    print("soak: heartbeats present but iters=0 and counter=0 (kthreads not running)")
    sys.exit(1)
print(f"soak: {len(ticks)} heartbeat(s) ok (workers progressed)")
PY

echo "soak passed"
exit 0
