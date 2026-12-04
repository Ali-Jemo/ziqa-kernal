# Makefile for ZiqaKernel - Fast build system

SHELL := /bin/zsh

.PHONY: build run run-gui run-headless run-vnc clean test profile fat-disk ul-test soak run-aarch64 run-riscv64
# Ensure rustup nightly is used (distro cargo/rustc may shadow it).
export PATH := $(HOME)/.cargo/bin:$(PATH)

# Build targets
TARGET := x86_64-unknown-none
BIN_RELEASE := target/$(TARGET)/release/ziqa-kernel
BOOT_IMAGE_RELEASE := target/$(TARGET)/release/bootimage-ziqa-kernel.bin
BIN := target/$(TARGET)/debug/ziqa-kernel
BOOT_IMAGE := target/$(TARGET)/debug/bootimage-ziqa-kernel.bin

# Default build
default: build

# Fast debug build
build:
	cargo build --bin ziqa-kernel --target x86_64-unknown-none

# Release build
release:
	cargo build --release --bin ziqa-kernel --target x86_64-unknown-none

# Kill any leftover QEMU from interrupted runs (avoids "Failed to get write lock")
kill-qemu:
	-pkill -9 qemu-system-x86_64 2>/dev/null; sleep 0.5; true

# Run on QEMU (headless)
run: kill-qemu boot disk.img
	qemu-system-x86_64 -drive format=raw,file=$(BOOT_IMAGE) -drive file=disk.img,if=none,format=raw,id=hdr0 -device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -device virtio-net-pci,netdev=net0 -netdev user,id=net0

# Run with graphical display AND interactive serial in THIS terminal.
# Uses TCP serial + socat to avoid Wayland/GTK keyboard-grab issues.
run-gui: kill-qemu
	./tools/run-gui.sh

# Run headless with terminal-only I/O (debug build).
run-headless: kill-qemu boot-gui disk.img
	qemu-system-x86_64 -drive format=raw,file=$(BOOT_IMAGE_RELEASE) -drive file=disk.img,if=none,format=raw,id=hdr0 -device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -device virtio-net-pci,netdev=net0 -netdev user,id=net0

# Run with terminal I/O AND graphical display via VNC (connect with 'vncviewer :0')
run-vnc: kill-qemu boot-gui disk.img
	qemu-system-x86_64 -drive format=raw,file=$(BOOT_IMAGE_RELEASE) -drive file=disk.img,if=none,format=raw,id=hdr0 -device virtio-blk-pci,drive=hdr0 -m 512M -monitor none -serial stdio -vnc :0 -device virtio-net-pci,netdev=net0 -netdev user,id=net0

# Build the FAT32 disk image with orbital.elf.lz4 and development files.
# Uses mtools with offset syntax; no sudo needed.
# Only create the image when absent: an existing disk.img must never be
# destroyed by `make run`. Rebuild explicitly with `make fat-disk`.
disk.img:
	[ -f disk.img ] || $(MAKE) fat-disk

fat-disk:
	rm -f disk.img
	truncate -s 64M disk.img
	parted -s disk.img mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
	mkfs.vfat --offset=2048 -F 32 disk.img
	mkdir -p fat-root/bin
	/tmp/decomp_tool/target/release/decomp_tool 2>/dev/null || true
	cp assets/orbital.elf fat-root/bin/ 2>/dev/null || true
	rm -f assets/orbital.elf 2>/dev/null || true
	echo 'Hello from host FAT32 disk' > fat-root/README.TXT
	mcopy -i disk.img@@1M -s fat-root/* ::/ 2>/dev/null || true
	rm -rf fat-root

# Clean build artifacts
clean:
	rm -rf target

# Kernel self-tests: boot headlessly, capture serial, assert the summary.
# `cargo test` cannot link a no_std kernel, so run the in-kernel harness.
test: release
	cargo bootimage --release --target $(TARGET)
	cp -f disk.img /tmp/ziqa-test-disk.img
	timeout -k 2 240 qemu-system-x86_64 \
		-drive format=raw,file=$(BOOT_IMAGE_RELEASE) \
		-drive file=/tmp/ziqa-test-disk.img,if=none,format=raw,id=hdr0 \
		-device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -no-reboot \
		> /tmp/ziqa-test.log 2>&1 || true
	@grep -aq "\[TEST\] Results:" /tmp/ziqa-test.log || (echo "NO TEST SUMMARY (see /tmp/ziqa-test.log)"; exit 1)
	@if grep -aEq '\[TEST\][[:space:]]+FAIL([[:space:]]|:)' /tmp/ziqa-test.log; then grep -aE '\[TEST\][[:space:]]+FAIL([[:space:]]|:)' /tmp/ziqa-test.log; exit 1; fi
	@grep -a "\[TEST\] Results:" /tmp/ziqa-test.log
	@echo "kernel self-tests passed"

# Headless userland acceptance test: boots QEMU, runs a static-musl binary
# from a FAT image and asserts its marker on the serial console.
ul-test:
	./scripts/ul-test.sh

# Real musl + libwayland-client Wayland smoke test (virtio-gpu + compositor).
wayland-smoke:
	./scripts/wayland-smoke.sh

# Linux-ABI probe suite (mmap aliasing, file identity, signal isolation, auxv,
# shared-library chain).
#   make ul-probe              # all probes
#   make ul-probe PROBE=signal # one probe
ul-probe:
	./scripts/ul-probe.sh

# Multi-hour soak (override with SOAK_TIMEOUT=600 make soak).
soak:
	chmod +x ./scripts/soak.sh
	./scripts/soak.sh

# Boot with fault-injection feature; assert no panic (machine stays up).
test-fault: release
	cargo bootimage --release --target $(TARGET) --features fault-injection
	cp -f disk.img /tmp/ziqa-fault-disk.img
	timeout -k 2 120 qemu-system-x86_64 \
		-drive format=raw,file=$(BOOT_IMAGE_RELEASE) \
		-drive file=/tmp/ziqa-fault-disk.img,if=none,format=raw,id=hdr0 \
		-device virtio-blk-pci,drive=hdr0 -m 512M -serial stdio -display none -no-reboot \
		> /tmp/ziqa-fault.log 2>&1 || true
	@grep -q "\[TEST\] Results:" /tmp/ziqa-fault.log || (echo "NO TEST SUMMARY (see /tmp/ziqa-fault.log)"; exit 1)
	@! grep -q "\[PANIC\]" /tmp/ziqa-fault.log || (echo "PANIC under fault-injection"; exit 1)
	@echo "fault-injection boot survived"

# Multi-arch QEMU virt (direct -kernel; no bootloader crate).
run-aarch64:
	cargo build --release --target aarch64-unknown-none.json --bin ziqa-kernel || \
	  cargo build --release --target aarch64-unknown-none --bin ziqa-kernel
	qemu-system-aarch64 -M virt -cpu cortex-a57 -m 512M -serial stdio -display none \
	  -kernel target/aarch64-unknown-none/release/ziqa-kernel

run-riscv64:
	cargo build --release --target riscv64gc-unknown-none-elf.json --bin ziqa-kernel || \
	  cargo build --release --target riscv64-unknown-none --bin ziqa-kernel || true
	@echo "[INFERENCE] riscv64 boot depends on start.rs reaching kmain; see docs/TESTING.md"

# Profile build (with sccache if available)
profile:
	rustc --version && cargo build --release --target x86_64-unknown-none

# Incremental rebuild (fast after changes)
inc:
	cargo build --bin ziqa-kernel --incremental --target x86_64-unknown-none

# Boot image
boot-gui:
	cargo build --release --target x86_64-unknown-none --bin ziqa-kernel --no-default-features --features "skip-self-tests orbital embed-orbital"
	CARGO_MANIFEST_DIR="$(CURDIR)" cargo bootimage --release --target x86_64-unknown-none --bin ziqa-kernel --no-default-features --features "skip-self-tests orbital embed-orbital"

boot: build
	CARGO_MANIFEST_DIR="$(CURDIR)" cargo bootimage --target x86_64-unknown-none

# Install sccache for faster rebuilds
install-sccache:
	cargo install sccache

# Fast parallel build
fast:
	cargo build --bin ziqa-kernel -j $$(nproc) --target x86_64-unknown-none

# Update dependencies
update:
	cargo update

# Check Zig code compiles independently
zig-check:
	zig build-obj src/zig/blitter.zig -O ReleaseFast -target x86_64-freestanding-none -fPIC -fno-stack-protector -femit-bin=/dev/null 2>&1 || zig build-obj src/zig/blitter.zig -O ReleaseFast -target x86_64-freestanding-none -fPIC -fno-stack-protector