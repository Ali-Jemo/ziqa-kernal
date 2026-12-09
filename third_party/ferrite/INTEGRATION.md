# Ferrite integration snapshot

Source: <https://github.com/lxe/ferrite>
Upstream commit: `c7635567d91d86bf05b45fafdd273bc8f52dfc60` (`docs: update ARCHITECTURE.md`)

This directory vendors the Ferrite tree for ZiqaKernel development and research:

- `kernel/` — Ferrite's standalone `no_std` x86_64 kernel.
- `loader/`, `vdso/` — Ferrite boot and userspace support components.
- `user/` — Ferrite userspace tests, benchmarks, scripts, and smoke programs.
- `docs/` — Ferrite architecture and benchmark notes.
- `scripts/` — Ferrite build, comparison, benchmark, and smoke-test scripts.
- `third_party/smoltcp/` — Ferrite's patched smoltcp 0.14 fork.
- `assets/` — upstream README demo asset.

## Wired into ZiqaKernel

`Cargo.toml` points the optional `net` feature at
`third_party/ferrite/third_party/smoltcp`, replacing crates.io smoltcp 0.11.
Ziqa's PHY/socket adapters were updated for the smoltcp 0.14 API.

The xHCI USB stack is ported and verified:

- `src/drivers/xhci.rs` — xHCI host controller (TRB rings, command/event rings,
  slot contexts, control/bulk/interrupt transfers) ported from
  `kernel/src/usb/xhci.rs`.
- `src/drivers/xhci/hid.rs` — boot-protocol keyboard/mouse → Ziqa `evdev` +
  `keyboard::push_raw_byte` (ported from `usb/hid.rs`).
- `src/drivers/xhci/msc.rs` — Bulk-Only Transport + SCSI transparent commands →
  `drivers::block::BlockDevice` + `block_registry` (ported from `usb/msc.rs`,
  adapted from byte-based to 512-byte-sector API).
- `src/drivers/xhci/usb_core.rs` — device enumeration, string descriptors,
  hub recursion, interface/endpoint walk (ported from `usb/mod.rs`, with
  sysfs/devtmpfs plumbing removed).
- `src/drivers/irqs.rs` — vector-indexed IRQ handler registry consulted by
  `generic_interrupt_handler`; MSI-X vectors are registered there when the
  controller advertises them (QEMU xHCI falls back to event-ring polling).

Verified in QEMU (`-device qemu-xhci -device usb-kbd -device usb-mouse
-device usb-storage`): all three devices enumerate, `[block] registered
/dev/usb1 via usb-msc`, `usb-hid:` binds both HIDs, and all 84 boot self-tests
pass with zero panics.

The ALSA sound stack is ported (`src/sound/`, `src/scheme/snd.rs`):

- `src/sound/{ctl,pcm,params,mod}.rs` — ALSA control/PCM core, ported from
  `kernel/src/sound/`. `/dev/snd/*` paths resolve to the `snd:` scheme
  (`sound::scheme_path_for_dev`), with Linux's major 116 minor scheme.
- `src/sound/virtio_snd.rs` + `src/sound/virtio.rs` — virtio-sound over modern
  virtio-pci, ported from `sound/virtio_snd.rs` and `virtio.rs`.
- `src/sound/{wait,time,uaccess,errno}.rs` — shims over Ziqa's scheduler, TSC,
  user-copy and errno.

Verified in QEMU (`-device virtio-sound-pci`) by `make ul-probe`:

- `PROBE=snd` (playback, WAV audiodev): the card registers, the probe opens
  `controlC0`/`pcmC0D0p`, sets HW/SW params, writes a 2 s 440 Hz tone,
  drains, and the host `tools/wavcheck.py` measures the WAV QEMU wrote at
  440.0 Hz with no gaps.
- `PROBE=snd-capture`: the capture stream starts and reads a full period.
- `PROBE=snd-race`: ferrite's `user/sound/pcm_hwparams_race.c` (raw ioctls,
  no libasound) passes.

`sound::init` runs after APIC bring-up, so virtio-snd takes an MSI-X vector
instead of polling. Not verified: alsa-lib-level tests (`user/sound/*.c`
besides `pcm_hwparams_race.c` need libasound) and audible output on hardware.

`arch::x86_64::apic::disable_pic` only masks the 8259s. It used to resend
ICW1, which reset the PIC vector base while the virtio-sound INTx was pending
and delivered it as vector 2 (`#NP`, code 0x12).

The Intel I225-V (igc, 8086:15f3) NIC is ported behind a NIC seam:

- `src/drivers/igc.rs` — polled single RX/TX queue pair from `kernel/src/igc.rs`:
  register map, SW/FW semaphore, MDIC/PHY bring-up and reset, descriptor
  formats. Dropped: MSI-X, checksum/TSO offload, pause resolution and the
  MAC-loopback self-test (Ziqa's smoltcp stack polls and checksums in
  software).
- `src/net/nic.rs` — `Nic` trait + `register`/`recv`/`send`/`mac`/`info`,
  derived from `kernel/src/nic.rs` without its offload hooks. The smoltcp
  PHY (`net/device.rs`), `NetDevice::transmit`, `net::init` and `/proc/net`
  go through it; with no NIC registered they fall back to
  `drivers::virtio_net::VIRTIO_NET`, whose raw users (syscall NET_NOTIFY,
  io_uring) are untouched. `igc::probe` runs from `net::init`, after TSC
  calibration, because it busy-waits on the TSC.

Verification: compiles; the virtio-net path through the seam gets a DHCP
lease, TCP and UDP round trips pass (`PROBE=netio`, a kernel built with
`net`, echoing 512 B over TCP and one reversed datagram over UDP against
`tools/netio_peer.py`), and `/proc/net` reports the MAC/link. The igc
hardware path is NOT verified: QEMU has no `igc` device and this host's NIC
is an I219-V. Treat it as untested until it runs on an I225-V.

## Deliberately not ported

- `kernel/src/nvidia/` — links NVIDIA's `nv-kernel.o`, built from NVIDIA's
  open GPU kernel modules by `scripts/fetch-nvidia.sh`, for an RTX-class GPU
  with GSP firmware. Not applicable; cannot be exercised in QEMU.
- `kernel/src/fs/` (tmpfs/pipe/proc/cpio/devfs) — Ziqa has its own
  scheme/fs architecture; Ferrite's VFS is a different design.
- `kernel/src/input.rs` — superseded by the HID port above.
- `kernel/src/syscall/`, `task/`, `mm/`, `net.rs`, `inet.rs`, `blk.rs`,
  `virtio_net.rs` — Ziqa has its own ABI/scheduler/mm/net/block/virtio
  implementations; Ferrite's are reference-only.
