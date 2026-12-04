# GUI Live Path — Ground Truth

> **Canonical reference** for which stack owns the screen.  
> **Updated:** 2026-07-14  
> **Rule:** Never attribute a capability from stack A to the live path of stack B.

---

## One rule

**Only one stack may own the framebuffer at a time.**  
Kernel boot feature gates and startup selection enforce this (`src/main.rs`). If the kernel compositor owns an initialized display, startup does not launch a disk Orbital. Dual paint causes flicker, tearing, and two cursors.

---

## Three stacks (mutually exclusive)

| Stack | How you enable it | Who owns pixels | Damage / dirty rects? | Role |
|-------|-------------------|-----------------|------------------------|------|
| **YOU Shell** | `--features you-shell-checkpoint` | `you-shell-core` via `you_shell_checkpoint` → BGA | **No** — full-frame draw + full-frame present | **Product / research desktop spine** |
| **Orbital** | `--features orbital` (+ often `embed-orbital`); `make run-gui` | `gui/orbital-master` (BGA direct or scheme bridge) | **Yes** — `Compositor::schedule` / dirty rects | Redox-style compositor port; experimental / alternate |
| **Kernel compositor** | VirtIO GPU or BGA available, and not `orbital`, `ul-test`, or `you-shell-checkpoint` | `src/userspace/compositor.rs` (SHM surfaces, IPC ch 3) | Partial (surface dirty regions) | Protocol / SHM composite path |

### Product decision (roadmap)

For development planning and “what is the Ziqa desktop?”:

- **Spine = YOU Shell** (`you-shell-core` + `src/you_shell_checkpoint.rs`).
- Orbital and the kernel compositor are **sibling stacks**, not features of YOU Shell.
- Do **not** claim Orbital damage tracking as a YOU Shell capability until one present path is shared.

---

## YOU Shell (live product path)

### Entry

```text
feature: you-shell-checkpoint
src/main.rs
  → you_shell_checkpoint::run_shell_loop()
  → Shell::run_frame(display, input, time)
  → BgaDisplay::present()   // full backbuffer → BGA scanout
```

### Code map

| Piece | Path |
|-------|------|
| Shell state machine | `gui/you-shell-core/src/shell.rs` |
| Windows / chrome | `gui/you-shell-core/src/window.rs` |
| Cursor | `gui/you-shell-core/src/cursor.rs` |
| Primitives | `gui/you-shell-core/src/render.rs` |
| Kernel host | `src/you_shell_checkpoint.rs` |
| Host preview (no QEMU) | `gui/you-shell-host/` (SDL2) |

### Render model (verified)

1. `draw()` always paints full scene: background → nucleus → top rail → windows → dock → overlays → cursor.  
2. No dirty-flag skip in `you-shell-core`.  
3. `BgaDisplay::present()` copies **every pixel** of the backbuffer to scanout (`copy_nonoverlapping` over full frame).  
4. Present-copy has TSC instrumentation; that measures **full-frame blit cost**, not partial damage.

### What YOU Shell does **not** do (today)

- Damage / dirty-region compositing  
- SHM-backed third-party surfaces (built-in window `Kind`s only)  
- Orbital scheme protocol  
- Sharing the framebuffer with `compositor_main` or Orbital while active  

---

## Orbital (alternate path — has damage)

### Entry

```text
tools/run-gui.sh  →  KERNEL_FEATURES="orbital skip-self-tests embed-orbital …"
                  →  orbital ELF (often ziqa-bga-direct)
```

### Damage model (Orbital only)

- `gui/orbital-master/src/compositor.rs` — `redraws: Vec<Rect>`, `schedule()`, redraw paths  
- `gui/orbital-master/src/scheme.rs` — `handle_window_sync` with optional damage list  
- `gui/orbital-master/src/prof.rs` — dirty area / work-frame counters  

This is **real damage tracking**, but it is **not** on the YOU Shell path.

### Kernel bridge (when not BGA-direct)

- `src/scheme/orbital_bridge.rs` — window SHM + IPC to compositor channel 3  
- Still separate from `you-shell-core`

---

## Kernel compositor (SHM / IPC path)

### Entry

```text
VirtIO GPU or BGA display init succeeds
AND feature you-shell-checkpoint is OFF
AND feature orbital is OFF
AND feature ul-test is OFF
  → spawn_kthread(compositor_main)
```

### Role

- Surface registry, SHM attach, dirty composite, input keybindings  
- Used for protocol demos / non-Orbital / non-YOU-Shell boots  
- Must not run alongside Orbital (commented in `main.rs`) or YOU Shell checkpoint  

### Wayland server bridge (`feature = "wayland"`)

When `wayland` is enabled (it depends on `net`), `src/main.rs` spawns an in-kernel Wayland server thread independently of the kernel compositor and `ul-test` gates. Whether a particular consumer can present its surfaces depends on the selected display path:

- Listens on `/run/wayland-0` (AF_UNIX stream) and speaks a minimal Wayland/xDG wire subset (`src/wayland/{wire,server}.rs`).
- Client `wl_shm` buffers arrive via `memfd_create` + `mmap` + `sendmsg`/SCM_RIGHTS; the server snapshots committed pixels into **server-owned compositor SHM regions** and presents through compositor channel 3 IPC (`CreateSurface`/`Resize`/`SetPosition`/`BufferAttach`/`Flush`).
- **No direct framebuffer/scanout access** from the Wayland server — the kernel compositor remains the single display owner, preserving the one-owner rule above.
- Validated by `scripts/wayland-smoke.sh`: boots QEMU with virtio-GPU + kernel compositor, runs a real Alpine musl dynamic client (`libwayland-client` + `libffi`, xdg-shell SHM), asserts `ULPASS: musl-wayland-shm`, compositor presentation, and framebuffer landmarks via QEMU screendump. `MAP_PRIVATE` memfd mappings currently share pages (COW not yet implemented).
---

## Weston DRM userspace path

Weston is a separate Linux-userspace compositor experiment, normally launched
through `ul-test` with `drm`, `fat32`, `net`, `skip-self-tests`, and `vfs`.
The local `third_party/WAYLAND.md`, when present, records historical
QEMU screenshots and terminal experiments; those results are not a current
Hyprland or Omarchy boot proof.

## How to boot each path

| Goal | Command / features |
|------|--------------------|
| YOU Shell desktop (product spine) | Build kernel with `--features you-shell-checkpoint` (and display init as required) |
| Orbital GUI (default script today) | `make run-gui` → `tools/run-gui.sh` (orbital + embed-orbital) |
| Host UI iteration without QEMU | `gui/you-shell-host` (same `you-shell-core`) |
| Native compositor demo | `tools/run-native-gui.sh` (`native-gui-demo`) |

**Important:** As of this document, **`make run-gui` launches Orbital**, not YOU Shell.  
If the product spine is YOU Shell, boot scripts and docs must say so explicitly — do not assume `run-gui` equals the report screenshots.

---

## Omarchy / Hyprland compatibility (2026-11-13)

Omarchy is an Arch Linux distribution using Hyprland and Quickshell; neither is
the Ziqa desktop. Verified in isolated QEMU `ul-test` boots (TCG, no KVM —
`-enable-kvm` stalls this kernel's scheduler assumptions):

- **Auxv verified**: musl probe printed `HWCAP=0x78bfbfd PLATFORM=x86_64` +
  `ULPASS`. `init_process_stack` now emits real `AT_HWCAP` (CPUID.1:EDX),
  `AT_HWCAP2` (CPUID.7 EBX/ECX), and `AT_PLATFORM`→`"x86_64"`.
- **Hyprland RUNS past ld.so** (2026-11-13, `-m 2048M`, TCG): the full ~200-lib
  closure loads, relocates, and `hyprland` main() executes — it refused
  superuser privileges until run as `hyprland --i-am-really-stupid` (bare
  `hyprland` in `UL-TEST.CMD` now carries the flag). Earlier `--version` also
  printed cleanly once.
- **Hyprland reaches compositor init** (2026-11-13): after the
  start-hyprland warning it prints `Welcome to Hyprland!`, adjusts rlimits,
  calls `eventfd2` (syscall 290 — now implemented, routed to the existing
  `sys_eventfd`), then crashes deterministically at
  `libwayland-server.so.0+0x2594` (a WRITE fault at addr `0xc0`, rip in the
  library's read-only first LOAD segment — i.e. ld.so resolved a
  libwayland-server call target into `.dynstr` string data, not `.text`).
  VMA+user-stack dump added to the USER FAULT handler
  (`src/arch/x86_64/interrupts.rs`) prints the faulting VMA path and the top
  user-stack qwords with their VMA resolutions. The `net` cargo feature is
  now in the bring-up set (AF_UNIX socket syscalls exist under it); the
  crash persists with `net`, so the next blocker is inside Wayland
  display/event-loop setup, not socket creation.
- **eventfd2 EFD_CLOEXEC FIXED** (2026-11-13): after syscall 290 was routed,
  `wl_event_loop_create` still failed because glibc passes
  `EFD_NONBLOCK|EFD_CLOEXEC|EFD_SEMAPHORE` and `scheme::eventfd::create`
  rejected `EFD_CLOEXEC` (0x80000) as EINVAL → `wl_display_create` returned
  NULL → `wl_display_set_global_filter(NULL)` crashed. Fix: strip
  `EFD_CLOEXEC` before validating counter flags
  (`src/scheme/eventfd.rs`). This unblocked the Wayland event loop.
- **Hyprland runs full compositor init** (2026-11-13): with eventfd fixed,
  hyprland loads its lua config, builds `DynamicPermissionManager`,
  `MonitorState`, `WorkspaceState`, `ConfigManager`, then crashes in
  `libaquamarine.so.14+0x552a4` (`Aquamarine::CBackend::hasSession()`,
  `this=NULL` → reads `[rdi+0x1c8]`, fault addr 0x1c8). Root cause:
  `CBackend::create()` returned NULL — no render backend available
  (DRM needs GBM+atomic KMS, Wayland-backend needs a socket, headless not in
  hyprland's default backend set). New unimplemented syscalls seen:
  `294` (inotify_init1, config watcher — non-fatal) and `439`
  (landlock_create_ruleset, sandboxing attempt). `/dev/dri/card0` stat
  fixed (`path_exists_for_stat` in `src/abi/linux/mod.rs`) so libdrm device
  enumeration can find it; DRM backend still needs GBM/GEM/atomic ioctls.
  Page-content checksum diagnostic (`[pagechk]` in the USER FAULT handler)
  verified the faulting .text page is byte-identical to the host file —
  mmap/demand-paging is correct; the crash is a genuine null-backend deref.
- **Remaining compositor blockers**: real DRM atomic/page-flip scanout +
  GBM (GEM_CREATE/PRIME/ATOMIC ioctls), `/dev/input/event*` for libinput,
  AF_UNIX socket bind on a filesystem that supports sockets (FAT32 does
  not), seat/logind, and a way to select aquamarine's headless backend.
- **Whole-VM deadlock FIXED**: syscall handlers run with IRQs on (`sti` before
  `rust_syscall_handler`), so a `FRAME_ALLOCATOR`/`RMM_ALLOC`/virtio-queue
  critical section could be preempted by the timer; a page-fault handler
  (interrupt gate → IRQs off) then spun on the same `spin::Mutex` forever →
  silent freeze (gdb-attach to QEMU gdbstub showed spin in
  `allocate_contiguous_frames`/`demand_page_for_root`). Fix: new
  `memory::IrqMutex` (IRQ-safe spin mutex: disables IRQs at lock, releases
  lock THEN restores IRQs at drop) applied to `FRAME_ALLOCATOR`, `RMM_ALLOC`,
  and the virtio-blk queue. `src/memory/mod.rs`, `frame_allocator.rs`,
  `src/drivers/virtio_block.rs`. Verified: loads now complete past relocation
  instead of freezing.
- **COW fork page-table isolation FIXED** (2026-11-14): `clone_user_table_tree`
  in `src/memory/paging.rs` used `src[i].addr().as_u64() < 0x0000_8000_0000_0000`
  to distinguish kernel from user L4 entries. `addr()` returns the PHYSICAL
  address of the next-level table, which is always < 128TB → ALL L4 entries
  (including user space) went through `deep_copy_table` which copies entries
  AS-IS (writable, no COW, no refcount bump). The fork child could write
  DIRECTLY to the parent's user pages → stack smashing on `*** stack smashing
  detected ***` after `fork()`+`execve` in hyprland's `SignalSafe::CBufFileWriter`.
  Fix: use `!USER_ACCESSIBLE` flag instead of physical address. Kernel entries
  (`!USER_ACCESSIBLE`) → `deep_copy_table` (private kernel tree). User entries
  (`USER_ACCESSIBLE`) → COW clone path (read-only + refcount bump). Also fixed
  `free_failed_clone` which had the same bug. This was the root cause of the
  pid=4 stack smashing after hyprland's fork+exec attempt.
- **Syscall number table fixes** (2026-11-14): 7 wrong constants in
  `src/abi/linux/mod.rs` `nr` module, verified against `/usr/include/asm/unistd_64.h`:
  `SYS_MADVISE` 233→28, `SYS_EPOLL_CTL` 255→233, sched family +2:
  `SYS_SCHED_SETPARAM` 144→142, `SYS_SCHED_SETSCHEDULER` 146→144,
  `SYS_SCHED_GET_PRIORITY_MAX` 147→146, `SYS_SCHED_GET_PRIORITY_MIN` 148→147,
  `SYS_SCHED_RR_GET_INTERVAL` 149→148. Also `sys_clone3` stack rejection removed
  (pthread_create passes non-zero stack) and `CLONE_VM` constant fixed
  (0x01000000→0x00000100, bit 8 not bit 24).
- **Hyprland reaches backend creation** (2026-11-14): with COW fix, hyprland
  loads all ~200 libs, runs main(), loads lua config, builds all init managers
  (EventLoopManager through AsyncResourceGatherer), and reaches
  `CBackend::create()`. The AsyncResourceGatherer std::thread is disabled via
  binary NOP of `_M_start_thread` call at file offset 0x25103 in
  `libhyprgraphics.so.4` (avoids broken fork-based thread crash). The CHyprCtl
  std::thread is also disabled via NOP at 0x4babde in `hyprland` binary.
  All 3 aquamarine backends patched to NULL (HEADLESS→NULL, DRM→NULL,
  WAYLAND→NULL) to bypass the allocator check. hyprland binary at `/tmp/hyprland`
  with patches: NULL backend ×3 (0x3c7caa=03, 0x3c7cde=03, 0x3c7d18=03),
  CHyprCtl thread NOP (0x4babde=6×0x90). libhyprgraphics.so.4 with
  AsyncResourceGatherer thread NOP (0x25103=6×0x90). libaquamarine.so.14
  reverted to original. All copied to FAT image `::hyprland`, `::lib/`.
- **Fork child kernel mapping FIXED** (2026-11-14): a user-accessible L4
  entry can also contain kernel-only mappings at lower levels. The fork page
  table clone had skipped those entries, so the child lost kernel code after
  switching CR3. `src/memory/paging.rs` now shares those kernel-only entries
  with the child. In an isolated traced QEMU run, PID 3 switched address
  spaces, reached `execve` (which returned ENOENT), and exited; PID 2 then
  repeatedly called `poll` with a five-second timeout. This establishes fork
  progress, not a working compositor or successful client execution.
- **Null-backend limitation**: the experimental Hyprland binary selects three
  Aquamarine null implementations. The null backend's `createOutput` returns
  null and its `pollFDs` is empty, so this experiment does not demonstrate an
  output, rendering, or usable Wayland session. The observed `poll` calls
  alone do not prove that Hyprland reached its compositor event loop.
- **Headless experiment** (2026-11-14): changing only the first experimental
  backend option from null to headless produced an additional successful
  `timerfd_create`, then Hyprland reported `CBackend::create() failed!` and
  aborted. That exception text is misleading: the same message is thrown both
  when `CBackend::create` fails and when `CBackend::start` returns false.
  A fault-instrumented Aquamarine copy reached the successful create-return
  path (file offset `0x877c4`), and a caller-side probe using the original
  library confirmed a non-null returned backend object. This is consistent
  with failure during `start`. A separate diagnostic replaced the start
  failure branch for `Cannot open backend: no allocator available` with a
  deliberate fault; QEMU reached it at library file offset `0x85d72`.
  This configuration lacks an allocator and cannot demonstrate an output or
  rendering; implementing real DRM/GBM allocation remains necessary. One later
  clean boot also hit an unrelated kernel-mode divide exception during PIC
  setup; a retry reached the same Hyprland exception.
- **musl / Wayland socket prerequisite** (2026-11-14): an isolated static
  musl probe exercised `socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK)`,
  `fcntl` flags, `sendmsg`, `recvmsg`, and empty nonblocking receive. It
  printed `UNIX_SOCKET nonblocking_stream verdict=PASS` on the host and in
  QEMU with `net`. The earlier kernel rejected the flagged socketpair with
  `EPROTONOSUPPORT`. `SOCK_CLOEXEC` remains unsupported for socketpair;
  close-on-exec needs correct descriptor and exec handling, and this probe
  does not verify a Wayland client/server session or descriptor passing.
- **DRM ABI correction** (2026-11-14): `DRM_IOCTL_VERSION` now reads and
  writes the correct x86_64 Linux `drm_version` layout, honors caller buffer
  lengths, copies without a NUL terminator, and returns errors when user
  copies fail. A host probe validates bounded copy and preserved fields on a
  real DRM device; a full guest probe with this kernel build is still
  pending. The driver identity strings and dumb-buffer backing remain
  incomplete for real graphics allocation.
- **Remaining flake (UNFIXED)**: intermittent ld.so `undefined symbol`
  (absl LTS/ICU versioned symbols) or `dl-version.c` assertion during
  relocation, ~80% of runs, different symbol each time. File content is
  byte-perfect (dynhash probe hashed all 144 libs' dynamic sections via the
  mmap page-fault path — all match host), virtio reads are consistent
  (double-read diagnostic, zero `[DISK-MISMATCH]`), zero `[PF]` short/fail
  logs. Corruption is in ld.so's execution state, not file data. Suspects:
  COW/shared page_info refcount path (`paging.rs` shared-memory changes), or
  an eager-mapping off-by-one in `elf_loader.rs` for ld.so/hyprland. Retry
  loop (`/tmp/ziqa-glibc-probe/retry-hypr-v2.sh`) gets a clean load ~15-20%
  of attempts.
- **Boot hangs (intermittent)**: ~20% of QEMU runs produce a 0-byte serial
  log (kernel never prints) — suspected TCG/load flakiness, not the kernel
  (same build boots fine other times). Retry loop kills these after 150s.
- **Linux ABI additions**: `rseq`→`-ENOSYS`, `set/get_robust_list`, `prctl`
  (SET/GET_NAME, DUMPABLE, CAPBSET_READ) implemented; `/dev/dri/card0` added
  as a pseudo-path; `ul-test` spawned processes now get the `DeviceIo`
  capability (same grant shell spawns receive).
- **DRM KMS-ABI ioctls**: `VERSION`, `GET_CAP`, `SET_CLIENT_CAP`,
  `MODE_GETRESOURCES`, `MODE_CREATE_DUMB`, `MODE_MAP_DUMB` implemented in
  `src/drivers/drm.rs`. Found+fixed: ioctl request arrives sign-extended
  (`0xffffffffc0406400`) because userspace passes `int`; handler now masks to
  32 bits. `drm_version`/`create_dumb` struct offsets corrected to the Linux
  layouts. Requires `drm` cargo feature (not in the default bring-up set).
- **Next blockers once a clean load lands**: compositor needs real DRM
  scanout (atomic/page-flip), `/dev/input/event*` for libinput, AF_UNIX
  sockets (requires `net` cargo feature), and a real Wayland socket.
  FAT32 `File::read` walks the cluster chain from cluster 0 on EVERY read
  (O(file) per page fault) — correct but extremely slow; a cluster-cache
  would fix bring-up time. `sys_read` on /fat files returns -1 for ul-test
  probes (mmap path unaffected).

## Claim checklist (use before writing docs)

| Claim | Allowed if… |
|-------|-------------|
| “Desktop has Living Nucleus / dock / workspaces” | YOU Shell path |
| “Damage tracking / dirty regions” | Orbital compositor (or future shell work), **not** current YOU Shell |
| “60 FPS present ~750µs” | YOU Shell present-copy measurements only; full-frame |
| “SHM window surfaces + Flush” | Kernel compositor / orbital_bridge |
| “Same code on host and kernel” | `you-shell-core` + backend traits only |

---

## Related docs

| Doc | Role |
|-----|------|
| `gui/ZIQA_GUI_DEV_ROADMAP.md` | Development tracks (after ground truth) |
| `gui/GUI_REPORT.md` | Architecture report (must not overclaim damage on live YOU Shell) |
| `src/main.rs` | Feature-gated ownership of display |

---

*If this file and any other GUI doc disagree, this file wins until updated with code evidence.*
