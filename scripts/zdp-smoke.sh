#!/usr/bin/env bash
# scripts/zdp-smoke.sh — Isolated QEMU acceptance harness for native ZDP client.
#
# Builds userspace/zdp_demo.c, creates an isolated throwaway FAT32 disk image
# in a unique temporary directory, boots QEMU with VirtIO-GPU and VirtIO-Blk,
# captures concrete serial log and screenshot evidence via QEMU monitor,
# and verifies ULPASS / honest blocker logs.
#
# Safe and non-destructive: uses mktemp -d under /tmp, leaves repo disk.img intact.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/zdp-smoke.XXXXXXXX")"
trap 'rm -rf -- "$SCRATCH"' EXIT

DISK="$SCRATCH/zdp-disk.img"
LOG="$SCRATCH/serial.log"
PPM="$SCRATCH/zdp_screenshot.ppm"
PNG="$SCRATCH/zdp_screenshot.png"
BOOT_RUN="$SCRATCH/boot.bin"
MON_SOCK="$SCRATCH/monitor.sock"

BOOTIMG="${ZDP_BOOTIMG:-$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin}"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
TARGET=x86_64-unknown-none
TIMEOUT="${ZDP_TIMEOUT:-45}"
KFEAT="${ZDP_KERNEL_FEATURES:-skip-self-tests ul-test shell vfs fat32}"

if ! command -v zig >/dev/null; then
    echo "[zdp-smoke] ERROR: zig compiler not found in PATH" >&2
    exit 2
fi

echo "[zdp-smoke] 1. Building freestanding userspace/zdp_demo.c"
zig cc -target x86_64-linux-musl -nostdlib -static -no-pie -O2 \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie -Wl,-e,_start \
    -o "$SCRATCH/zdp_demo" "$ROOT/userspace/zdp_demo.c"

echo "[zdp-smoke] 2. Creating isolated throwaway FAT32 disk image at $DISK"
truncate -s 64M "$DISK"
parted -s "$DISK" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
mkfs.vfat --offset=2048 -F 32 "$DISK" >/dev/null

mcopy -i "$DISK@@1M" "$SCRATCH/zdp_demo" ::zdp_demo
printf 'zdp_demo\n' > "$SCRATCH/cmd.txt"
mcopy -i "$DISK@@1M" "$SCRATCH/cmd.txt" ::UL-TEST.CMD

# Always build the requested feature set; a pre-existing image may be stale.
echo "[zdp-smoke] Building kernel bootimage (features: $KFEAT)"
CARGO_MANIFEST_DIR="$ROOT" "$CARGO" bootimage --release --target "$TARGET" \
    --bin ziqa-kernel --no-default-features --features "$KFEAT"

cp "$BOOTIMG" "$BOOT_RUN"

echo "[zdp-smoke] 3. Booting QEMU (VirtIO-GPU + isolated scratch disk)"
qemu-system-x86_64 \
    -drive format=raw,file="$BOOT_RUN" \
    -drive file="$DISK",if=none,format=raw,id=hdr0 \
    -device virtio-blk-pci,drive=hdr0 \
    -device virtio-gpu-pci \
    -device virtio-net-pci,netdev=net0 -netdev user,id=net0 \
    -m 512M \
    -display none \
    -no-reboot \
    -serial "file:$LOG" \
    -monitor "unix:$MON_SOCK,server,nowait" \
    >/dev/null 2>&1 &
QPID=$!
trap 'kill "$QPID" 2>/dev/null || true; rm -rf -- "$SCRATCH"' EXIT

echo "[zdp-smoke] Waiting for zdp_demo completion (timeout: ${TIMEOUT}s)..."
deadline=$((SECONDS + TIMEOUT))
status=1

while kill -0 "$QPID" 2>/dev/null && [ "$SECONDS" -lt "$deadline" ]; do
    if [ -f "$LOG" ]; then
        if grep -q 'ULPASS zdp_demo' "$LOG"; then
            status=0
            break
        fi
        if grep -qE 'ZDP_FAIL|\[PANIC\]|KERNEL PANIC' "$LOG"; then
            status=1
            break
        fi
    fi
    sleep 0.25
done

# Capture screenshot via QEMU monitor before terminating QEMU
if [ -S "$MON_SOCK" ]; then
    echo "[zdp-smoke] Capturing QEMU screendump via monitor socket..."
    python3 -c "
import socket, time
s = socket.socket(socket.AF_UNIX)
try:
    s.settimeout(2.0)
    s.connect('$MON_SOCK')
    time.sleep(0.1)
    s.sendall(b'screendump $PPM\n')
    time.sleep(0.3)
    s.sendall(b'quit\n')
    s.close()
except Exception:
    pass
" 2>/dev/null || true
fi

kill "$QPID" 2>/dev/null || true
wait "$QPID" 2>/dev/null || true

# If caller specified ZDP_ARTIFACT_DIR, preserve evidence there without deleting preexisting paths
if [ -n "${ZDP_ARTIFACT_DIR:-}" ]; then
    mkdir -p "$ZDP_ARTIFACT_DIR"
    ZDP_ARTIFACT_DIR="$(mktemp -d "$ZDP_ARTIFACT_DIR/zdp-run.XXXXXXXX")"
    cp "$LOG" "$ZDP_ARTIFACT_DIR/serial.log"
    [ -f "$PPM" ] && cp "$PPM" "$ZDP_ARTIFACT_DIR/zdp_screenshot.ppm"
fi

# Convert screenshot to PNG if tools available
if [ -f "$PPM" ] && [ -s "$PPM" ]; then
    ppm_sz=$(stat -c%s "$PPM" 2>/dev/null || wc -c < "$PPM")
    echo "[zdp-smoke] Framebuffer dump captured: $PPM ($ppm_sz bytes)"
    if command -v ffmpeg >/dev/null 2>&1; then
        ffmpeg -y -v error -i "$PPM" "$PNG" 2>/dev/null || true
    elif command -v magick >/dev/null 2>&1; then
        magick "$PPM" "$PNG" 2>/dev/null || true
    fi
    if [ -f "$PNG" ]; then
        echo "[zdp-smoke] Screenshot converted: $PNG"
        [ -n "${ZDP_ARTIFACT_DIR:-}" ] && cp -f "$PNG" "$ZDP_ARTIFACT_DIR/zdp_screenshot.png"
    fi
else
    echo "[zdp-smoke] Warning: screendump unavailable or monitor socket closed"
fi

echo "===== Serial Tail ($LOG) ====="
tail -n 35 "$LOG" 2>/dev/null || true
echo "=============================="

if [ "$status" -eq 0 ]; then
    echo "[zdp-smoke] PASS: $(grep -m1 'ULPASS zdp_demo' "$LOG")"
    exit 0
fi

echo "[zdp-smoke] FAIL: zdp_demo did not produce ULPASS within ${TIMEOUT}s" >&2
exit 1
