# ZiqaKernel / Axiq-IQ: Status & Engineering Roadmap
> **Historical roadmap:** The sections below record 2026 plans and observations, not a current capability or security assessment. Some claims were superseded by later changes. For current source-oriented guidance and the latest scoped boot result, see the [README](../README.md), [syscall ABI](SYSCALLS.md), and [GUI paths](../gui/LIVE_PATH.md). In particular, ignore the historical 50 ms, hardware, full-compatibility, and “verified gaps” claims unless independently re-tested against the revision being used.
The remainder preserves earlier roadmap notes for historical context.

---

## 🔬 Current State of the Kernel
As of June 2026, **ZiqaKernel** is a sophisticated architectural scaffold and OS research sandbox. It is fully capable of booting on **x86_64 bare metal** (or QEMU), initializing multi-processor cores (SMP), managing complex memory mappings (COW Fork/VMA), and running multi-windowed graphical applications in a Ring 3 userspace environment.

### What can we do with it now?
*   **Run Graphical Apps**: Boot into a graphical desktop (NWCC) with a mouse-driven window manager.
*   **Execute Linux Binaries**: Run static x86_64 Linux ELF binaries via the Linux ABI Plugin — including a custom Doom ELF port compiled from Zig.
*   **Dynamic Tracing**: Instrument the kernel in real-time using the **Obsidian-Tier eBPF VM** with tracepoints and shared maps.
*   **Scalable Multi-Processing**: Utilize multiple CPU cores with fine-grained locking (no Big Kernel Lock).
*   **Full TCP/UDP Lifecycle**: Run both client and server applications with `connect`, `listen`, and `accept` support.
*   **Security Research**: Experiment with **Instant Recursive Capability Revocation** to sever process access system-wide.
*   **Bare-metal Demos**: Run DOOM fire effects, a standalone Doom ELF process (via `int 0x80` syscall forwarding), and graphical Tetris directly from the boot screen.
*   **GPU-Accelerated Compositing**: VirtIO GPU framebuffer with kernel-mode compositor (IPC protocol: CreateSurface, Flush, Damage, BufferAttach, SetPosition, Input) — spawnable via `games` feature flag. Demo client renders to compositor surfaces via SHM buffers.
*   **ZDP Display Protocol**: Session-scoped display protocol (`src/ipc/zdp.rs`, `src/scheme/display.rs`) with typed LE wire format, capability-gated open, owner checks, and `PresentAck` gated on real framebuffer output. Smoke-tested by `userspace/zdp_demo.c` / `scripts/zdp-smoke.sh` (untracked as of 2026-11).
*   **Instant-On Resume**: Process snapshot save/restore through FAT32-backed storage. Full process state (registers, VMAs, FDs) serialized and restored at boot for instant-on resume. *(Caveat: restore silently drops fds ≥ 3 and cannot encode Redox-ABI processes — see Verified gaps.)*
*   **50ms Boot**: Optimized boot path reaches interactive shell in ~50ms on QEMU/KVM with spin-based APIC calibration and minimal debug output.
*   **Orbital GUI from Disk**: Orbital compositor loaded from FAT32 disk (`/fat/bin/orbital.elf`) or embedded compressed binary, with full capability grants for File, Memory, DeviceIo, and IPC.
---

## 🏛️ The Feature Floor Spectrum

### 1. Base Floor (Hardware & Core Memory)
*   **Arch Abstraction**: x86_64 Long Mode, GDT, IDT, TSS, PIC/IOAPIC remapping.
*   **SMP (Symmetric Multi-Processing)**: INIT-SIPI-SIPI AP boot, Per-CPU structs via GS.base, IPI infrastructure (TLB shootdown, Reschedule).
*   **APIC & ACPI**: Full table parsing (MADT, FADT), Local APIC timer calibration (PIT-based).
*   **Memory Management**:
    *   4-Level Paging with per-process address spaces.
    *   **COW Fork**: Copy-on-Write fork with page table cloning.
    *   **VMA System**: Virtual Memory Area management for `mmap`/`brk`.
    *   **Demand Paging**: ELF segments are registered as VMAs and populated on not-present page faults.
    *   **SMEP/SMAP/UMIP**: Hardware-enforced supervisor protection.

### 2. Middle Floor (Drivers, I/O & VFS)
*   **Device Driver Model**: Generic `Driver` trait with PCI auto-probing and `DeviceManager`.
*   **Block & Storage**: `BlockRegistry` with VirtIO-Block (MMIO) and ATA drivers. **AHCI SATA** and **NVMe** drivers registered explicitly in `init()` for deterministic initialization.
*   **Filesystems**:
    *   **VFS**: Virtual Filesystem Switch with mount support.
    *   **ZiqaFS**: Journaling filesystem (Custom).
    *   **FAT32**: Pure-Rust host-interop driver mounted at `/fat`; read/write and cluster allocation work, but `truncate_on_disk` exists yet is unwired through the VFS (`File::truncate` is unimplemented), and VFS mutations hardcode the `/fat/` prefix — `/disk/` (ZiqaFS) create/remove are disconnected.
    *   **RamFS**: Memory-backed storage. (`pagecache.rs` exists but is dead code — never invoked.)
*   **Network Stack**: `smoltcp`-based TCP/UDP socket layer with full server/client support, VirtIO-Net drivers.
*   **Input/Output**: PS/2 Mouse, PS/2 Keyboard, UART serial, VGA/BGA LFB — all functional. **xHCI USB** and **Intel HDA Audio** are registered skeletons (probe/MMIO scaffolding; `poll()` no-op, no PCM path). **VirtIO-GPU** drives the real framebuffer used by the compositor.
*   **Process Management**:
    *   **CFS-style Scheduler**: Ready-set ordered by virtual runtime (`BTreeSet<(vruntime, Pid)>`); process `priority` is stored but not yet charged into vruntime. (Roadmap previously called this MLFQ — the implementation is DWRR/CFS-like, not multi-level feedback.)
    *   **Ring 3 Isolation**: Full privilege separation with assembly-hardened syscall trampolines.
    *   **IPC**: Bounded ring-buffer channels (note: channel id 0 is unusable due to an off-by-one), Signals, Shared Memory (SHM, 32×16 MiB regions), AF_UNIX sockets, and a partial `io_uring` fast path.
*   **Security & Capabilities**:
    *   **Capability Space**: Per-process resource tokens (Files, Devices, IPC).
    *   **Recursive Revocation**: Instant severance of delegated capabilities across descendants.
    *   **ABI Plugin System**:
    *   **Linux ABI**: Broad syscall coverage across modular handlers (memory/process/fs/time/net/signal/misc/ebpf), but with stubs — `clone` behaves as `fork` (no threads), `getrandom` is a deterministic LCG, and several calls (`access`, `sysinfo`, `getrlimit`, `chmod`, `link`, `symlink`, `umask`, `madvise`, `msync`, `timerfd_settime`, …) return fabricated success. See `conductor/SYSCALLS.md` §5.
    *   **Redox ABI**: Registered; delegates most numbers to Linux handlers plus `SYS_FMAP`. ELF `detect` prefers Linux for all `\x7fELF` — Redox ELFs load only via explicit `spawn_redox_elf*`.
    *   **WASM ABI**: Experimental; interpreter runs in Ring 0 with only `yield`/`random_get`/`proc_exit` host calls.
    *   **ZiqaNative**: ABI kind exists but **no plugin is registered** — ZiqaNative processes get `UnsupportedSyscall` for non-core/non-ZIQA numbers.
*   **eBPF Obsidian-Tier**: Advanced VM with Maps (Hash/Array/RingBuf), Tail Calls, Bounded Loops, and Tracepoints.
*   **Compositor (NWCC)**: VGA-downsampled text-mode window manager with an application API.

---

## 📈 Engineering Roadmap: Added vs. Missing

### ✅ ADDED (Completed & Hardened)
*   **SMP/APIC/ACPI**: Full multi-core and interrupt infrastructure.
*   **COW Fork & VMA**: Mature memory management for process cloning.
*   **Ring 3 & SMEP/SMAP**: Hardened security boundaries.
*   **eBPF VM (Full Stack)**: Verifier, Maps, Tracepoints, and Helpers.
*   **PCI/Device Model**: Robust driver discovery and registration.
*   **Native `io_uring` & SHM**: Fast-path IPC and I/O.
*   **PS/2 Mouse**: Smooth cursor integration for NWCC.
*   **Recursive Revocation**: Advanced capability security model.
*   **Doom ELF Port**: Standalone Doom ELF binary (`src/zig/doom_port.zig`) compiled for x86_64-linux-musl, embedded in the kernel VFS at `/bin/doom`, and executed as a userspace process via `int 0x80` syscall forwarding (FB_BLIT, GET_TICKS, GET_KEY syscalls).
*   **Boot-time Optimization**: Removed ~70% of debug prints from boot path, fixed APIC timer calibration bug (0-ticks → 12.5kHz flood), spin-based calibration producing proper ~73M count at 100Hz. Boot to shell: ~50ms.
*   **Process Snapshot & Instant-On Resume**: Binary snapshot format (v1) with ZSNP magic, serializes full process state (CPU registers, VMAs with page data, FD table, metadata). Restored at boot from FAT32-backed storage for instant-on resume.
*   **Orbital GUI from Disk**: Orbital compositor loaded from `/fat/bin/orbital.elf` on FAT32 disk or from embedded compressed binary (behind `orbital` feature). Full capability grants (File, Memory, DeviceIo, IpcChannel) for Orbital process.
*   **QEMU GUI Mode**: `make run-gui` opens GTK display while keeping the serial shell in the invoking terminal through a TCP serial socket attached by `socat`. The runner restores terminal state on exit, avoids direct QEMU/GTK ownership of stdio, and keeps the foreground shell in charge of command-line input.
*   **BGA Console Fallback**: If VirtIO GPU framebuffer setup fails, the compositor does not take over the display; the BGA framebuffer console remains active so QEMU GTK continues mirroring shell output.
*   **Keyboard Driver ABI Detection**: Orbital gets Redox ABI by name; keyboard driver ABI detection improved for compatibility.
*   **Demand Paging Foundation**: Not-present page faults allocate and populate process pages from VMA metadata and stored ELF bytes.
*   **FAT32**: Read/write and cluster allocation; rename/truncate routines exist but are not fully wired through the VFS (see Verified gaps).
*   **Doom ELF Port**: Standalone Doom ELF binary (`src/zig/doom_port.zig`) compiled for x86_64-linux-musl, embedded in the kernel VFS at `/bin/doom`, and executed as a userspace process via `int 0x80` syscall forwarding (FB_BLIT, GET_TICKS, GET_KEY syscalls).

### 🧪 IN-PROGRESS (Experimental / Needs Maturation)
*   **Userspace Drivers**: DRM driver now supports basic GPU command submission via IPC; VirtIO-Net driver implements full packet processing (RX rings, DMA buffer management, event loops) and command management via native syscalls; ready for network protocol stack integration.
*   **POSIX Completeness**: Signal management is improving (trampoline logic and registration implemented); advanced memory protection polish remains required.
*   **WASM ABI**: Host function dispatcher refactored to be modular and capability-aware; key WASI functions implemented (`fd_read`, `fd_write`, `args_get`, `args_sizes_get`, `proc_exit`); further expansion required for full capability mapping.
*   **Kernel Threading**: `spawn_kthread()` supports generic arguments; `join` and `cancel` semantics are implemented; requires additional work on worker pools and scheduler parity with user processes.
*   **Zig Build Orchestration**: Unified `build.zig` manages the full pipeline (Zig static libs → doom.elf → cargo build → bootimage → QEMU runners). The `build.rs` triggers Zig compilation for freestanding hot-path libs when `zig-hotpaths` feature is enabled.
*   **Zig Hot-paths (blitter)**: Framebuffer blitter (`src/zig/blitter.zig`) with fill_rect, blit_bitmap, scroll_up, clear, doom_fire_step, fireworks_burst — called from Rust via C ABI. Compiled for `x86_64-freestanding-none` with ReleaseFast.

### ❌ MISSING (Not Yet Added / Future)
*   **Production-grade Graphics**: Move from VGA LFB to real DRM/KMS acceleration. **Progress**: VirtIO GPU driver with framebuffer init, IPC listener, `get_fb_info()`. Kernel-mode compositor with IPC protocol (CreateSurface, Flush, Damage, BufferAttach, SetPosition, Input) and demo client. DRM damage tracking via `MODE_DAMAGE` ioctl and `DrmRect`.
*   **Multi-Architecture**: Support for `aarch64` (ARM64) or `riscv64`.
*   **Production Demand Paging**: Current demand paging is functional but rough; anonymous/file-backed page policy, eviction, swap, and stricter VMA source handling are still missing.
*   **USB Stack**: xHCI scaffolding exists (PCI probe, MMIO mapping, command/event rings) but `poll()` is a no-op — no functional HID input yet. Mass storage not implemented.
*   **Sound Subsystem**: Intel HDA skeleton (PCI detection, MMIO BAR mapping, CORB/RIRB buffers, codec enumeration scaffolding). No PCM path; audio ABI not exposed.
*   **Production Kernel Threading**: Need worker pools and affinity controls.
---

## 🚀 Future Vision (P2 Roadmap)
1.  **Microkernel Maturation**: Move remaining Block, Net, and GPU driver logic into Ring 3 using `DeviceIo` capabilities. Current state is Phase 1: `DeviceIo` syscalls plus DRM/Net userspace driver skeletons, while block and several hardware drivers still initialize in kernel space.
2.  **Native Rust ABI**: Move beyond Linux emulation to a native Ziqa-native ABI optimized for capability security.
3.  **Zig Hot-paths (Expansion)**: Extend Zig usage beyond the blitter to VFS, networking, and filesystem hot-paths. The `build.zig` + `build.rs` infrastructure is in place for integrating more Zig code into the kernel.
4.  **Doom ELF Maturation**: Connect the standalone `doom_port.zig` with `doomgeneric` C source (when imported) for a full playable Doom port. Currently the DG_* exports and syscall layer are ready for linking.
5.  **Self-Hosting**: Port a compiler (Rustc/Zig) and build tools to run natively on ZiqaKernel.

---

## ⚠️ Historical gaps (static source audit, 2026-11-12; superseded)

Claims above describe implemented source, not runtime-verified behavior. Confirmed defects/gaps, severity-ordered:

*   **Privilege escalation:** ~~`memory:` scheme `write()` performs arbitrary physical-memory writes gated only by a *read* capability~~ **FIXED 2026-11-15** (`src/scheme/memory.rs`: `write()` now requires a write-capable Memory capability, captured at open; boot test in `src/tests_fix.rs`). Redox `SYS_FMAP` framebuffer path still lacks a DeviceIo check (`src/abi/redox.rs`).
*   **Kernel-memory hazard:** kernel heap `0x4444_4444_0000` sits inside the user half; `mmap(MAP_FIXED)` can overwrite kernel mappings (`src/abi/linux/mod.rs`, `src/memory/paging.rs`).
*   **Correctness:** FPU double-save clobbers user FPU state per context switch; `sched_yield` never schedules; `rt_sigreturn` clobbers restored RAX; `exit` leaks orphaned children; snapshot restore drops fds ≥ 3.
*   **Memory leaks:** unmap/PROT_NONE leak frames; LZ4 store costs one frame per compressed page and leaks the source frame; swap/eviction is dead code.
*   **ABI:** `ZiqaNative` plugin unregistered; WASM interpreter runs in Ring 0; `int 0x80` skips signal delivery and rflags sanitization; no `swapgs`/user GS.
*   **VFS:** `/fat/` hardcoded in mutations; `/disk/` disconnected for create/remove; rename never persists; truncate unimplemented.
*   **Perf:** unconditional ready-queue `println!`+`String` alloc every `schedule()`; serial byte writes in the timer tick ISR.

---
*ZiqaKernel is an architectural laboratory for exploring the limits of safety-critical systems.*
