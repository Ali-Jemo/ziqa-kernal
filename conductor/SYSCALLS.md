# ZiqaKernel Syscall ABI Contract

This document defines the formal ABI contract for ZiqaKernel syscalls. All implementations must adhere to this contract.

## 1. Register Contract (Calling Convention)
ZiqaKernel uses a subset of the x86_64 System V ABI for syscalls via `int 0x80`.

| Register | Usage |
| :--- | :--- |
| `RAX` | Syscall Number (Entry), Return Value (Exit) |
| `RDI` | Argument 0 |
| `RSI` | Argument 1 |
| `RDX` | Argument 2 |
| `R10` | Argument 3 |
| `R8`  | Argument 4 |
| `R9`  | Argument 5 |

## 2. Return & Error Convention
*   **Success**: Syscall handlers must return a non-negative value (>= 0) in `RAX`.
*   **Failure**: Syscall handlers must return a negative value (`-errno`) in `RAX`.
    *   Example: `EPERM` (1) becomes `-1` in `RAX`.
*   **Constraint**: The `syscall_handler` implementation **must not** overwrite `RAX` with any value *other than* the intended return value before executing `iretq`.

## 3. Entry Paths

The `syscall` instruction and `int 0x80` have separate assembly entries in `src/arch/x86_64/switch.rs`, but both invoke `rust_syscall_handler`. The common handler writes the result, sanitizes RFLAGS, and delivers pending catchable signals before returning to Ring 3. The IDT installs `int80_entry`; an older `syscall_handler` in `interrupts.rs` is not the installed entry. Register mapping above applies to both paths.

## 4. Supported Syscall Families

**Linux x86_64 ABI (broad coverage; ~100+ numbers routed):**
*   Core I/O: `read`, `write`, `open`, `close`, `lseek`, `pread64`, `readv`, `writev`
*   Process control: `getpid`, `gettid`, `getppid`, `exit`, `exit_group`, `clone`, `waitpid`, `kill`, `tgkill`
*   Memory management: `brk`, `mmap`, `mprotect`, `munmap`, `madvise`
*   Filesystem: `stat`, `fstat`, `lstat`, `openat`, `getdents64`, `mkdir`, `rmdir`, `unlink`, `rename`, `creat`, `chmod`
*   Signals: `rt_sigaction`, `rt_sigreturn`, `sigaltstack`
*   IPC: `semget`, `semop`, `semctl`, `msgget`, `msgsnd`, `msgrcv`, `shmget`, `shmat`, `shmdt`, `shm_open`, `shm_unlink`
*   Scheduling: `sched_getparam`, `sched_setparam`, `sched_getscheduler`, `sched_setscheduler`, `yield`
*   Time: `nanosleep`, `gettimeofday`, `time`, `clock_gettime`, `clock_getres`
*   Network: `socket`, `bind`, `listen`, `connect`, `accept`, `sendto`, `recvfrom` (feature-gated)
*   Capabilities: `setpriority`, `getpriority`

**WASI ABI (syscall numbers mapped internally):**
*   File I/O: `fd_read`, `fd_write`
*   Process: `args_get`, `args_sizes_get`, `proc_exit`
*   Misc: `sched_yield`, `random_get`

**ZiqaNative:** the registered plugin delegates Linux-compatible calls. Native fast paths 200–206 include SHM, I/O, framebuffer and input operations; some are stubs. Other Ziqa-specific calls use the 1000+ range. See `src/abi/syscall.rs` for the actual dispatch.

**WASM ABI:** detects `\0asm` magic; its interpreter runs **in Ring 0**. The plugin's direct random route returns WASI `NOSYS` because it lacks an instance's linear memory; the interpreter has a separate bounds-checked `random_get` helper.

**Redox ABI:** `SYS_FMAP` (`0x21000384`) handles framebuffer/SHM mapping; many other numbers delegate to Linux handlers. Linux ELF detection takes precedence; Redox ELFs use explicit `spawn_redox_elf*` paths.

---

## 5. Known Gaps (verified 2026-11)

Coverage is broad but uneven. Verified gaps as of 2026-11-16 (post fix-all pass):

- `clone` implements both fork semantics and `CLONE_THREAD` shared-VM threads (`clone_thread`), but `CLONE_SETTLS`/`CLONE_PARENT_SETTID` corner cases and robust-futex `ctid` clearing are approximations.
- The random source prefers RDRAND but falls back to a TSC-seeded SplitMix64 generator when hardware randomness is unavailable. That fallback is not cryptographically secure.
- `access`/`faccessat` report real VFS existence; `sysinfo`/`getrlimit`/`prlimit64` (read side) return real values.
- `link`/`symlink`/`linkat`/`symlinkat` return `-EOPNOTSUPP` — the VFS has no link/symlink node kind (previously fabricated success).
- `chmod` checks existence only (VFS modes are synthesized, not stored); `umask` is a real per-process field now.
- `setrlimit`/`prlimit64` new-limit writes are accepted and ignored — no rlimit enforcement exists.
- `madvise`/`msync` are no-ops (optimization hints only); `alarm`/`setitimer`/`getitimer` have no signal-delivery backend.
- `pread64`/`readv`/`writev` now cover all fd types; `futex` demand-pages anonymous VMAs.
- `rt_sigreturn` preserves the restored RAX; `sched_yield` schedules on every ABI.
- `ARCH_SET_GS` returns `-EINVAL` — no `swapgs` exists on any entry path, so user GS/TLS is unsupported by design.
- The common syscall return handler delivers pending signals and sanitizes RFLAGS on both entry paths; signal semantics remain partial.
- WASM runs its interpreter in Ring 0; ZiqaNative delegates to the Linux handler modules.

---
*Note: This contract supersedes any previous informal implementation conventions.*
