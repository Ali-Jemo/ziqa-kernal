#!/usr/bin/env bash
# Boot once with userspace/probes/sysfuzz.c and assert [SYSFUZZ] DONE.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${SYSFUZZ_OUT:-$ROOT/build/sysfuzz}"
export UL_PROBE_OUT="$OUT"
export PROBE=sysfuzz
export UL_TIMEOUT="${UL_TIMEOUT:-180}"
export SYSFUZZ_ITERS="${SYSFUZZ_ITERS:-100000}"

TMPDIR="${TMPDIR:-/tmp}"
if ! ( printf 'probe' > "$TMPDIR/.sysfuzz-wtest" ) 2>/dev/null; then
  echo "sysfuzz: cannot write $TMPDIR" >&2; exit 2
fi
rm -f "$TMPDIR/.sysfuzz-wtest"

mkdir -p "$OUT"
# Build the fuzzer binary the same way ul-probe does, then reuse its runner
# by temporarily extending the probe table via a one-shot compile + QEMU.
ZC=(zig cc -target x86_64-linux-musl -static -no-pie -O2 -s)
need() { command -v "$1" >/dev/null 2>&1 || { echo "sysfuzz: missing $1" >&2; exit 2; }; }
need zig; need qemu-system-x86_64; need mcopy; need mkfs.vfat; need parted

export PATH="$HOME/.cargo/bin:$PATH"
BOOTIMG="${UL_BOOTIMG:-$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin}"
KFEAT="${UL_KERNEL_FEATURES:-skip-self-tests orbital embed-orbital ul-test}"
if [ -z "${UL_SKIP_BUILD:-}" ]; then
  CARGO_MANIFEST_DIR="$ROOT" cargo bootimage --release --target x86_64-unknown-none \
    --bin ziqa-kernel --no-default-features --features "$KFEAT" >/dev/null || exit 1
fi
# Private snapshot avoids write-lock races with make test / soak / fsck.
BOOT_SNAP="$OUT/bootimage.bin"
cp -f "$BOOTIMG" "$BOOT_SNAP"
BOOTIMG="$BOOT_SNAP"

# Bake iteration count at compile time — the guest has no host getenv.
"${ZC[@]}" -DSYSFUZZ_DEFAULT_ITERS="$SYSFUZZ_ITERS" \
  -o "$OUT/bin-sysfuzz" "$ROOT/userspace/probes/sysfuzz.c" || exit 1

DISK="$OUT/disk.img"
rm -f "$DISK"
truncate -s 64M "$DISK"
parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null
mcopy -o -i "$DISK@@1M" "$OUT/bin-sysfuzz" ::probe.bin
printf 'probe.bin\n' > "$OUT/cmd.txt"
mcopy -o -i "$DISK@@1M" "$OUT/cmd.txt" ::UL-TEST.CMD

LOG="$OUT/serial.log"
rm -f "$LOG"
timeout -k 2 "$UL_TIMEOUT" qemu-system-x86_64 \
  -drive format=raw,file="$BOOTIMG" \
  -drive file="$DISK",if=none,format=raw,id=hdr0 \
  -device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -no-reboot \
  >"$LOG" 2>&1 || true

# USER FAULT means the kernel killed the fuzzer for a bad arg — expected.
# Only a kernel EXCEPTION (panic/#GP in ring0) is a harness failure.
if grep -Eq '^EXCEPTION:|DOUBLE FAULT|PAGE FAULT \(Unresolved\)' "$LOG"; then
  echo "sysfuzz: kernel EXCEPTION in log"; grep -E 'EXCEPTION|DOUBLE FAULT|Unresolved' "$LOG" | head; exit 1
fi
if ! grep -q '\[SYSFUZZ\] DONE' "$LOG"; then
  echo "sysfuzz: missing DONE (see $LOG)"; python3 -c "print(open('$LOG',errors='replace').read()[-3000:])"; exit 1
fi
echo "sysfuzz passed"
exit 0
