# 2026-11-16 — Report defect fixes (fix-all pass)

| Defect | Fix |
| :--- | :--- |
| `sched_yield` returned `Ok(0)` without scheduling — the core dispatch arm shadowed the Linux plugin for every ABI | `src/abi/syscall.rs`: `nr::SCHED_YIELD` now calls `SCHEDULER.schedule()` |
| Compressed tombstones and `PROT_NONE` pages leaked their source frames at address-space teardown (non-present leaves were skipped) | `src/memory/paging.rs`: `release_user_page_table` frees owned frames on any non-present user leaf with a nonzero address |
| `munmap`/`MAP_FIXED`/`mremap` unmapped pages but never freed frames or released compressed store slots | `src/abi/linux/mod.rs`: `unmap_range_pages` releases frames via `release_unmapped_frame` and `PAGE_STORE.release_in` |
| `memory:physical` scheme let any user process read/write arbitrary physical RAM (all user procs hold a write-capable Memory grant) | `src/scheme/memory.rs`: `physical` additionally requires `DeviceIo`; test updated + denial case added |
| `link`/`symlink`/`linkat`/`symlinkat` fabricated success for links the VFS cannot represent | all four now return `-EOPNOTSUPP` |
| `access()` always returned success | `src/abi/linux/mod.rs`: resolves path and reports real VFS existence (`-ENOENT`) |
| `rt_sigreturn` restored `cpu_state` but the int80 epilogue overwrote restored RAX with 0 | `src/abi/linux/signal.rs`: returns the frame's restored RAX |
| `umask` returned a constant and stored nothing | per-process `umask` field (`src/process/mod.rs`), inherited on fork/clone, real `sys_umask` |
| `ftruncate` on FAT32/RAMFS files always failed | `File::truncate` implemented for `RamFile` (bounded) and `Fat32File` (FAT chain shrink/grow + directory entry persist) |
| `ZiqaNative` ABI had no registered plugin — its processes got `ENOSYS` for every non-core syscall | `src/abi/ziqa.rs` module wired (`pub mod ziqa`) and `ZIQA_PLUGIN` registered; Linux-compatible handlers delegated |
| Kernel-heap `MAP_FIXED`/anonymous mappings could collide with the low-half kernel heap | `sys_mmap`, `map_redox_anonymous`, ELF `PT_LOAD`/`PT_INTERP` reject ranges overlapping `[HEAP_START, HEAP_START+HEAP_SIZE)` |
| `getrandom`/`/dev/random`/`rand:`/WASI `random_get` used a predictable LCG | RDRAND was added; current `src/scheme/rand.rs` falls back to a non-cryptographic TSC-seeded SplitMix64 when hardware randomness is unavailable. Do not treat the fallback as secure entropy. |
| VFS `create/remove/rename/mkdir/rmdir` reported success on failure; `sys_rmdir` called `remove` | fallible `Result<(),AbiError>` propagated through ABI, shell, edit, snapshot; FAT32 rename persists; `ENOTEMPTY`/`EOPNOTSUPP` errnos added |
| IPC legacy channel table disagreed with the 1-based `ChannelTable` (id 0 unusable) | legacy table removed; `get_channel`/`register_channel` use `IPC` directly |
| Snapshot save/restore accepted non-regular/volatile FDs and unsupported targets | rejects non-regular FDs, dupes, out-of-bounds; `/fat/` regular files only |
| `execve` mapped page-table alloc failure to success-path errno and bad format to wrong errno | alloc failure → `ENOMEM`, bad format → `ENOEXEC` |
| Scheduler spawn/fork/`exec_process` ignored page-table alloc failure | refuse on alloc failure; `exec_process` preserves the old address space |
| `readv` only worked on stdin; `writev` gathered correctly but `pread64` was stdio-only | `sys_readv` dispatches every iovec through `sys_read` (all fd types, short-read/error semantics); `sys_pread64` routes real fds through `sys_read` with a temporary offset override and returns `-ESPIPE` for non-seekable fds |
| `futex` returned `EFAULT` on demand-paged anonymous VMAs | `sys_futex` faults in non-present anonymous private pages via `demand_page_for_root` before translating; file-backed/memfd pages keep strict `EFAULT` |
| `openat`/`openat2` never checked the File capability for existing files | `sys_openat` requires `ResourceKind::File` read capability for all opens, matching `sys_open` |
| `/disk/` (ZiqaFS) `create/remove/rename/mkdir` were no-ops while other mounts worked | ZiqaFS helpers (`resolve_parent`, `create_handle`, `remove_path`, `rename_path`) wired into `Vfs` under `#[cfg(feature = "ziqafs")]`; `rmdir` stays honestly unsupported |

Verified limitations (documented, not fixed):

- The LZ4 `CompressedPageStore` still costs one 4 KiB frame per compressed page and the swap/eviction tier remains dead code — architectural, tracked in `conductor/docs/IMPLEMENTATION_ROADMAP.md`.
- Thread exit reclamation is not race-free: `reap_dead_thread` can free a thread's kernel stack/CR3 while another CPU still runs it, and `kill_thread_group` may reap threads on other CPUs without quiescence. Needs deferred post-switch reclamation; fork/exit-heavy workloads are the risk surface.
- Process snapshots capture VMAs/FD table/cpu state but not transient resources (open sockets, scheme handles, IPC channel endpoints); restoring such a snapshot yields a process with dangling references — snapshot/restore is for RAM-state debugging, not live-process migration.
- `umask` is not persisted in the snapshot format (restored processes get the default `0o022`).

# 2026-11-16 — Display ownership fix

When the kernel compositor owns an initialized display, startup no longer launches a competing disk Orbital. QEMU boots with and without the disk executable confirmed kernel-compositor selection; a display-less boot still attempted disk Orbital.

# 2026-11-16 — DRM feature-gate build fix

Linux `read` and `poll` compile DRM event handling only when the `drm` feature is enabled. The `fast-dev`, Orbital, Wayland, and default x86_64 configurations pass `cargo check`.

# 2026-11-12 — Documentation audit & ZDP display protocol

| Item | Status |
| :--- | :--- |
| **Full read-only source audit** | All subsystems reviewed against source; findings recorded in README "Known Limitations" and `conductor/SYSCALLS.md` §5. No kernel code changed. |
| **ZDP display protocol** | New untracked stack: `src/ipc/zdp.rs` (16-byte LE header, 15 typed payloads, unit-tested wire vectors), `src/scheme/display.rs` (`zdp`/`ziqa_display` schemes, capability-gated sessions, owner checks, `PresentAck` gated on real framebuffer output), `src/ipc/compositor_ring.rs` (SPSC event ring), `userspace/zdp_demo.c` + `scripts/zdp-smoke.sh`. |
| **Doc corrections** | `COMPOSITOR_IPC.md` opcode table completed (opcodes 7–13 were undocumented; `CreateSurfaceMsg`/`InputMsg` fields corrected). `MEMORY_LAYOUT.md` updated with real heap/SHM addresses and the low-half kernel-heap `MAP_FIXED` hazard. `IMPLEMENTATION_ROADMAP.md` compression claims corrected (daemon is a no-op; store costs a frame per page; swap is dead code). `SYSCALLS.md` gained entry-path divergence notes and a verified-gaps section. |

| Verified defects (top) | Location |
| :--- | :--- |
| FPU double-save clobbers user FPU state every context switch | `src/process/scheduler.rs` |
| ~~`memory:` scheme write = arbitrary physical write behind read cap~~ **FIXED 2026-11-15** — write requires a write-capable Memory cap; boot test `memory scheme: write needs a write-capable Memory cap` | `src/scheme/memory.rs` |
| User `mmap(MAP_FIXED)` can overwrite low-half kernel heap | `src/abi/linux/mod.rs` + `src/memory/paging.rs` |
| Snapshot restore drops fds ≥ 3 | `src/process/snapshot.rs` |
| `sched_yield` never calls `schedule()` | `src/abi/syscall.rs` |
| IPC channel id 0 unusable (off-by-one) | `src/ipc/mod.rs` |

---

# 2026-07-05 — Shell Architecture, Typed IDs, and Cursor States

| Issue / Gap | Fix / Implementation |
| :--- | :--- |
| **Compositor raw keyboard forwarding** | Shifted keycode handling from raw passthrough to typed Event mapping in `keyboard.rs`. Decodes key modifiers and packs them into a single `AtomicU32` event preventing input drop. |
| **Lack of shell keybinding control** | Added static keybindings for window control (Super+Q to close focused window, Super+Tab/Super+Shift+Tab to cycle focus, Super+F to toggle fullscreen). |
| **Un-typed surface/SHM/IPC identifiers** | Replaced u32 identities with `SurfaceId`, `ShmId`, and `EventChannelId` newtypes to prevent ID mix-ups. |
| **Low compositor/GUI frame rate** | Upgraded APIC timer tick frequency from 100Hz to 1000Hz (1ms resolution) by adjusting spin loop calibration count, allowing exact frame budget sleeps. |
| **Frame damage not flushed to screen** | Kernel compositor's `composite()` cleared damage before main loop read it → cursor-only updates reached screen. Changed return type from `bool` to `Rect` to preserve damage. |
| **Triple-buffer desync causing flicker** | Incorrect triple-buffering in `display_ziqa_bga.rs` alternated 3 out-of-sync buffers. Reverted to single-backbuffer design. |
| **Instant::now() 1s granularity limits fps** | Replaced `std::time::Instant`-based frame pacing with TSC (RDTSC) calibrated busy-spin, targeting exact 60 Hz regardless of APIC timer tick resolution. |
| **TSC calibration accuracy** | Extended calibration sleep from 100ms to 500ms for 5× better cycles-per-us measurement. |

| Feature | Description |
| :--- | :--- |
| **Fullscreen Toggle & Window Rules** | Added VFS window kinds (Floating, Tiled, Dialog, Popup, Fullscreen). Compositor skips shadows for popups and supports saving/restoring geometry on Super+F. |
| **Cursor Shape State Machine** | Added `CursorShape` support (Default, Text/I-beam, Hidden). Compositor auto-detects hover region to set text vs arrow cursors, damage-tracking both boundaries. |
| **1ms Sleep Resolution** | Upgraded monotonic system clock (`TICKS_PER_SEC` = 1000) and `sleep_ms` resolution to 1ms to eliminate frame pacing caps. |

---

# 2026-06-20 — QEMU input ownership and BGA console fallback

| Issue | Fix |
| :--- | :--- |
| **Shell freezes after first timer slice** | The in-kernel shell now keeps timer-driven scheduler preemption disabled while it owns the command line, preventing boot-spawned demos/drivers from stealing the input loop after the prompt appears. |
| **Host terminal echo looked like kernel input** | `run-gui.sh` now starts QEMU with a TCP-backed serial port, attaches it to the host terminal through `socat`, and restores terminal settings on exit instead of letting QEMU/GTK own stdio directly. |
| **QEMU GTK keyboard duplication/misses** | PS/2 keyboard input is polled from `read_stdin()` with IRQ1 disabled, avoiding ISR/poll double-consumption and missed GUI keystrokes. |
| **Display handoff froze BGA console** | VirtIO GPU display initialization now reports success/failure; the compositor only takes over a working VirtIO framebuffer, and BGA keeps the framebuffer console active. |

| Feature | Description |
| :--- | :--- |
| **Foreground shell input ownership** | Serial and PS/2 input remain responsive even after delayed typing at the shell prompt. Verified with delayed serial `help` and QEMU monitor `sendkey h-e-l-p-ret`. |
| **TCP-attached QEMU GUI runner** | `make run-gui` launches GTK display plus a `socat`-attached serial shell, restores host terminal state on exit, and detaches with `Ctrl-]`. |

---

# 2026-06-17 — QEMU GUI fixes, Orbital from disk, snapshot resume

| Issue | Fix |
| :--- | :--- |
| **QEMU GUI terminal input** | Historical note: the GUI runner was iterated from `-nographic`/TCP serial toward foreground `-serial stdio` with explicit raw terminal handling; see the 2026-06-20 entry for the current behavior. |
| **Orbital GUI from disk** | Orbital compositor loaded from `/fat/bin/orbital.elf` on FAT32 disk instead of embedded binary. Full capability grants (File, Memory, DeviceIo, IpcChannel) for Orbital process. |
| **Keyboard driver ABI detection** | Orbital gets Redox ABI by name; keyboard driver ABI detection improved for compatibility. |
| **Shell spawnelf reads entire file** | Fixed shell `spawnelf` command to read entire ELF file, not just first 64KB. |
| **Orbital ELF spawn OOM** | Fixed 37MB allocation failure when spawning orbital.elf; processes now get CPU time. |
| **Process snapshot instant-on** | Process snapshot save/restore through FAT32-backed storage. Full process state (registers, VMAs, FDs) serialized and restored at boot for instant-on resume. |
| **Makefile cleanup** | Expanded gitignore, removed tracked temporary artifacts, documentation audit notes. |

| Feature | Description |
| :--- | :--- |
| **Process Snapshot (v1)** | Binary snapshot format with ZSNP magic: serializes CPU state, VMAs with page data, FD table, and metadata. Restored at boot from FAT32-backed storage. |
| **QEMU GUI Mode** | `make run-gui` keeps terminal keyboard input usable while a GTK display is open; current runner behavior is documented in the 2026-06-20 entry. |
| **Orbital from Disk** | Orbital compositor loaded from FAT32 disk or embedded compressed binary, with full capability grants. |

---

# 2026-06-13 — Boot-time optimization (50ms to shell)

| Issue | Fix |
| :--- | :--- |
| **Slow boot (~50+ debug prints)** | Removed ~70% of debug `println!` calls from boot path: scheduler spawn_elf (5x per ELF), init step logging (20→3 summary lines), per-device PCI scan, device-manager match loops. Serial I/O reduced from ~50+ lines to ~15. |
| **APIC timer calibration bug (0-ticks → 12.5kHz flood)** | `calibrate_timer(5)` computed `5 × 100 / 1000 = 0` PIT ticks → garbage calibration count → timer fires at insane rate, CPU floods on ISRs, tests hang. Replaced PIT-based wait (which also deadlocks `TIMER.lock()` with timer ISR) with spin-based calibration producing proper ~73M count at 100Hz. |
| **Self-tests held `without_interrupts`** | Removed `interrupts::without_interrupts()` wrapper from `tests.rs::run_all()`. Timer ISR now fires during tests, tick counter advances, no test-side deadlock. |
| **37MB `orbital.elf` embedded by default** | Gated `orbital.elf` behind `orbital` Cargo feature. Without this, kernel binary was 76MB and bootloader triple-faulted. |

| Optimization | Before | After |
| :--- | ---: | ---: |
| Boot to shell | Seconds (or panic) | **~50ms** |
| Self-tests | 0/42 (hung in calibration) | **41/42 pass** |
| PCI scan output | 7+ lines per device | 1 summary line |
| ELF spawn debug | 5× println per spawn | 0 |
| Init verbosity | ~20 progress lines | 3 summary lines |
| APIC timer counts | 0 (garbage) | ~73,000,000 (100Hz) |

---


# ZiqaKernel Changelog

## What We've Fixed

| Issue | Fix |
| :--- | :--- |
| **Shell handoff starvation** | Keeps the foreground shell non-preemptible while reading/executing commands and removed the idle input `yield_now()`, preventing Doom/kthreads from stealing serial input. |
| **Shell syscall tools** | Added `syscalls [filter]` and `syscall <name|nr>` so the shell can inspect supported syscall numbers and safely probe harmless kernel syscalls. |
| **VGA color mapping** | Corrected syntax error in VGA color palette initialization for proper CP437-safe rendering. |
| **Linear framebuffer (LFB)** | Enabled and initialized LFB for high-res graphics; fixed hardware blitting path. |
| **nwm-test compilation** | Resolved linker errors and compilation failures; ensured kernel threads have proper stacks. |
| **nwm-test invisible in GUI** | Mirrored the NWM text-mode desktop into the active linear framebuffer and replaced its PID 0 sleep with a foreground-safe frame delay. |
| **nwm-test compositor hang** | Fixed deadlock by spawning compositor and client as separate tasks instead of blocking on the same thread. |
| **Missing SHM/IPC syscalls** | Implemented missing native SHM and IPC syscalls; synchronized Zig client ABI with kernel. |
| **Compositor heap exhaustion** | Resolved heap exhaustion panic by pre-registering the demo surface. |
| **Kernel heap size** | Increased kernel heap to 32MiB to support compositor backbuffers and prevent OOM. |
| **Recursive syscall dispatch** | Removed recursive `dispatch_syscall` from `LinuxAbiPlugin` to prevent stack overflow. |
| **SMP/APIC/Memory compilation errors** | Fixed kernel compilation errors across SMP, APIC, and Memory subsystems during eBPF integration. |
| **Scheduler hardening** | Added `without_interrupts` blocks and interrupt-safe scheduling to prevent race conditions. |
| **Boot sequence logging** | Added extensive serial logging to `init.rs` and `main.rs` for debugging boot failures. |
| **VirtIO PCI register offsets** | Corrected VirtIO network device PCI register offsets for proper device detection. |
| **Double fault on context switch** | Added kernel stack allocation in `spawn_elf()` for all processes (including WASM); static frame allocator array replaced early heap allocation. |
| **VFS not initialized panic** | Moved VFS initialization before self-tests in `init_subsystems()` to prevent uninitialized access during snapshot tests. |
| **WASM loop control flow** | Replaced malformed WASM binary with valid loop module; inline interpreter tests avoid scheduler deadlock. |
| **Capability I/O test failure** | Fixed test to use `pipe:` scheme (which exists and supports read/write) instead of non-existent file. |
| **HPET hang on boot** | Fixed APIC timer calibration hang by ensuring HPET counter is enabled and TSC calibrated after ACPI init. |
| **NVMe AbiError lifetime** | Replaced `alloc::format!` / `AbiError::Other(&msg)` (local String can't satisfy `'static`) with `println!` + static error string in NVMe poll_cq path. |
| **Dynamic linker compilation** | Fixed type inference, unused variable warnings, and memory ordering in `elf_loader.rs` to compile cleanly against nightly kernel ABI. |

## What We've Added

| Feature | Description |
| :--- | :--- |
| **SMP (Multi-Processor)** | AP boot via INIT-SIPI-SIPI protocol, per-CPU data via GS.base MSR, IPI reschedule/TLB shootdown, APIC timer. |
| **ACPI Table Parsing** | RSDP/MADT/FADT parsing for processor topology and interrupt routing (KernelAcpiHandler). |
| **PCI Enumeration** | Full CF8/CFC bus scan (0–255 × 0–31 × 0–7), BAR decoding, class-based device discovery. |
| **Device Driver Model** | Generic `Driver` trait with PCI match/init lifecycle, global `DeviceManager`, block device registry. |
| **PS/2 Mouse Driver** | 3-byte packet decode, signed delta clamping, integrated with NWCC desktop for cursor/window interaction. |
| **AHCI/SATA Driver** | AHCI 1.3 compliant DMA driver with 4K bounce buffers, port multiplication, NCQ-ready architecture. Registers `sata{N}` block devices. |
| **NVMe Driver** | NVMe 1.4 driver with admin/I/O queues, namespace identification, LBA read/write. Registers `nvme{N}n{M}` block devices. |
| **FAT32 (Read-Only)** | Pure Rust FAT32: MBR/BPB parsing, cluster chain walking, short-name directory parsing, recursive VFS mount. |
| **Socket Stack (TCP/UDP)** | Socket state machine via smoltcp, connect/send/recv/close, AF_UNIX loopback, UDP datagrams. |
| **eBPF Hash Maps** | Linear-probing hash map type with insert/update/delete, shared via `Arc<BpfMap>`. |
| **eBPF Tail Calls** | `bpf_tail_call` with ProgArray map type for chaining eBPF programs. |
| **eBPF Tracepoints** | Attach/detach/run for SyscallEntry/SyscallExit tracepoints with verifier gating. |
| **eBPF Bounded Loops** | Instruction-limit-based loop detection instead of strict backward-jump ban. |
| **eBPF Helpers** | `bpf_get_current_comm`, `bpf_probe_read` for safe kernel memory access. |
| **COW Fork** | Full copy-on-write fork with per-process page table cloning, `handle_cow_fault()`. |
| **VMA System** | `Vma` struct with `find_free_range()`, replacing static region model for mmap/brk. |
| **NWCC Desktop Demo** | 80×25 VGA text-mode window manager with 6 apps, mouse/keyboard interaction, double-buffered rendering, animated starfield, taskbar, start menu. |
| **Userspace DRM Driver** | Userspace DRM driver with IPC ioctl dispatch, MMIO mapping via `syscall_dev_map`, and test pattern rendering. |
| **Userspace Net Driver** | VirtIO-Net driver with RX ring management, packet processing, DMA buffer management via `ZIQA_DEV_VIRT_TO_PHYS`, and IRQ event loop. |
| **sys_stat / sys_pipe** | Finalized POSIX syscall additions for filesystem stat and inter-process pipe communication. |
| **sys_waitpid status** | Corrected child exit status reporting in `sys_waitpid`. |
| **POSIX ABI Cleanup** | Synchronized waitpid options, fixed compiler issues, consolidated POSIX implementation. |
| **Debug Instrumentation** | Serial logging across boot sequence, missing exception handlers, `without_interrupts` scheduler hardening. |
| **Redox Port: dtb Scheme** | Device Tree Blob access (`/scheme/dtb`) for ARM/RISC-V bootloader-passed FDT. |
| **Redox Port: memory Scheme** | Direct physical memory access (`/scheme/memory:physical`) with offset tracking via VFS. |
| **Redox Port: user Scheme** | Userspace scheme hosting for running drivers/filesystems in Ring 3 (`/scheme/user`). |
| **Redox Port: debug Scheme** | Enhanced serial/debug console with `disable-vga` special fd and wait-queue input buffer. |
| **Redox Port: sys Scheme** | System info endpoints: `sys:context` (process list), `sys:scheme` (registered schemes), `sys:cpu`, `sys:uptime`. |
| **Redox Port: event Scheme** | Event notification (`/scheme/event`) with `fevent` readiness and `sys_epoll_create1` integration. |
| **Schemes Registry** | Unified `SCHEME_REGISTRY` with `iter_names()` for dynamic `sys:scheme` listing. |
| **VFS Offset Support** | `Scheme` trait extended with `offset` parameter; VFS now manages file pointers. |
| **Capability I/O Test** | `[Path 2] userspace: capability-based I/O` test using `pipe:` scheme for libposix simulation. |
| **WASM Inline Tests** | Self-tests use inline `parse_wasm`/`execute_function` avoiding scheduler deadlocks. |
| **VFS Early Init** | VFS initialized before self-tests to support snapshot tests and capability I/O. |
| **Documentation refresh** | Updated README and compositor IPC docs to describe foreground-safe shell input, syscall inspection/probe commands, and the NWM linear-framebuffer mirror path. |
| **AHCI SATA Driver** | Full AHCI 1.3 driver: PCI BAR5 MMIO mapping, HBA reset/init, port scanning, DMA bounce buffers for PRD page-boundary safety, polling command completion with error decode, `BlockDevice` trait per-port registration. |
| **In-Kernel Dynamic Linker** | `load_elf()` resolves DT_NEEDED shared libraries with DT_GNU_HASH bloom-filter O(1) symbol lookup. Handles R_X86_64_RELATIVE, GLOB_DAT, JUMP_SLOT, COPY, PC32, GOT64 relocations. Library search: DT_RUNPATH → `/lib/` → `/usr/lib/`. 16-byte stack alignment per Linux ABI. Circular dependency detection for `dlopen` cycles. |
| **NVMe Driver (Gap #3)** | Full NVMe controller: PCI BAR3 MMIO, admin queue with identify/namespace commands. Multi-queue I/O (up to 8 queue pairs, round-robin distribution), namespace enumeration (each active NSID → `nvme0n{N}`), DMA bounce buffers for PRP page-boundary safety, controller capability-aware queue sizing, identity logging (vendor/model/serial/fw/LBA format), async event configuration via Set Features. 632 lines. |
| **TTY/PTY Completion** | Blocking reads via `WaitCondition` in PTY scheme, SIGQUIT/SIGTSTP signal dispatch through `send_signal_to_process_group()`, `TIOCSCTTY` fix for session leader attachment, `RingBuf` made public, `SIGTSTP = 20` constant. |
| **Audio Subsystem (Gap #4)** | Intel HDA driver: PCI class 0x04/0x03 detection (Intel/AMD/NVIDIA), MMIO BAR mapping via BAR 0, DMA buffers for CORB/RIRB command interface, immediate verb polling for codec enumeration, `Driver` trait integration. PCI `class_name` extended with "Multimedia" (0x04). 335 lines. |
| **VirtIO GPU / Compositor Support** | VirtIO GPU driver: framebuffer initialization (`init_display`), GPU IPC listener thread, `get_fb_info()` for framebuffer metadata (virtual address, width, height, BPP). New syscall `ZIQA_DEV_GET_GPU_CHAN (1040)` returns GPU IPC channel ID. Two new IPC channels registered at init: Channel 3 (compositor protocol) and Channel 4 (compositor input events). |
| **Kernel-Mode Compositor Protocol** | Display server IPC protocol with opcodes: `CreateSurface`, `Flush`, `Damage` (dirty rect tracking via `DrmRect`), `BufferAttach` (SHM buffer attachment), `SetPosition`, `Input`. Compositor kernel thread (`compositor_main`) and demo client (`demo_client_main`) spawned via `games` feature flag. |
| **Input Subsystem for Compositor** | Keyboard driver exposes `COMPOSITOR_LAST_KEY` (AtomicU16) for ISR-safe key event delivery to compositor. PS/2 mouse driver adds `apply_usb_report()` for xHCI HID mouse events unified with PS/2 input. DRM driver adds `MODE_DAMAGE` ioctl and `DrmRect` for damage tracking. |
| **Audio Subsystem (Gap #4)** | Intel HDA driver: PCI class 0x04/0x03 detection (Intel/AMD/NVIDIA), MMIO BAR mapping via BAR 0, DMA buffers for CORB/RIRB command interface, immediate verb polling for codec enumeration, `Driver` trait integration. PCI `class_name` extended with "Multimedia" (0x04). 335 lines. |
| **nwm-test Enhancements** | Added full desktop mouse interactions (double-click to maximize/restore windows and launch icons, drag-to-select on desktop, taskbar window focus/restore clicks, start button click). Upgraded keyboard controls (WASD support for Snake, `f` key for maximize/restore toggle). Dynamic contextual mouse cursor shapes (resize, drag, selection). Integrated ZRAM memory compression stats (page counts, ratio) into `SysMon` and Terminal `zram`/`neofetch` commands, fixed missing desktop icon for "3D Cube", enabled down arrow menu navigation, and added serial terminal escape sequence mapping to prevent immediate WM exit on arrow key presses. |
| **ABI Enhancement** | Added System V IPC syscall numbers (semget/semop/semctl, msgget/msgsnd/msgrcv, shmget/shmat/shmdt). WASI ABI now has sched_yield and random_get helpers integrated into the WASM interpreter. Added shm_open/shm_unlink for POSIX shared memory. All stubs return 0 until kernel IPC infrastructure is implemented. |
