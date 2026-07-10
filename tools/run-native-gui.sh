#!/usr/bin/env bash
# run-native-gui.sh — Build ZiqaKernel with native compositor + ziqa_gui_demo
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
hash -r

BOOTIMAGE="target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin"
KERNEL_FEATURES="native-gui-demo"
QEMU_DISPLAY="${ZIQA_QEMU_DISPLAY:-gtk,gl=off}"

pkill -9 qemu-system-x86_64 2>/dev/null || true
sleep 0.5

echo "═══ Building ZiqaKernel (native compositor + ziqa_gui_demo) ═══"
if [ -f ".cargo/config.toml" ]; then
    mv .cargo/config.toml .cargo/config.toml.temp
fi

cargo build --release --bin ziqa-kernel --no-default-features --features "$KERNEL_FEATURES"

CARGO_MANIFEST_DIR="$PWD" cargo bootimage --release --bin ziqa-kernel --no-default-features --features "$KERNEL_FEATURES"

if [ -f ".cargo/config.toml.temp" ]; then
    mv .cargo/config.toml.temp .cargo/config.toml
fi

echo ""
echo "═══ Launching QEMU (native GUI mode) ═══"
echo "  • Feature: native-gui-demo (no Orbital)"
echo "  • Display: $QEMU_DISPLAY"
echo "  • Serial: /tmp/ziqa-native-gui-serial.log"
echo ""

qemu-system-x86_64 \
    -drive format=raw,file="$BOOTIMAGE" \
    -m 512M \
    -serial file:/tmp/ziqa-native-gui-serial.log \
    -display "$QEMU_DISPLAY" &
QEMU_PID=$!

sleep 1
if ! kill -0 "$QEMU_PID" 2>/dev/null; then
    echo "ERROR: QEMU failed to start"
    exit 1
fi

echo "QEMU running (PID=$QEMU_PID)"
echo "Serial log: tail -f /tmp/ziqa-native-gui-serial.log"
echo ""
echo "Look for these lines in serial:"
echo "  [BOOT] native gui demo mode — compositor spawned"
echo "  [BOOT] spawning ziqa_gui_demo.elf"
echo "  [GUI_DEMO] 0. start"
echo "  [GUI_DEMO] 8. flush (first commit)"
echo "  [Compositor] Surface 1 created"
echo ""

wait "$QEMU_PID" 2>/dev/null
