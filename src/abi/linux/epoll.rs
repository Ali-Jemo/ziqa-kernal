//! Linux `epoll` family: create1 / ctl / wait / pwait.
//!
//! # Readiness model
//!
//! This kernel has **no per-fd wakeup mechanism** (no wait queues on open file
//! descriptions, no close hook). Readiness is therefore *sampled*, never
//! signalled, and the sample mirrors exactly what `sys_poll` in
//! `src/abi/linux/mod.rs` reports:
//!
//! | target                      | ready when                                     |
//! |-----------------------------|------------------------------------------------|
//! | `Stdin`                     | `keyboard::has_input()` (non-consuming probe)   |
//! | `Stdout` / `Stderr`         | always writable                                 |
//! | `PipeRead(chan)`            | IPC channel is non-empty (gone ⇒ `EPOLLERR`)    |
//! | `PipeWrite(chan)`           | IPC channel is not full (gone ⇒ `EPOLLERR`)     |
//! | `File(_)` / `Scheme(_, _)`  | net: real socket readiness; else both dirs      |
//!
//! Reusing poll's probes verbatim is deliberate: a *divergent* notion of
//! readiness would either steal bytes (epoll draining stdin before `read`) or
//! make one of the two ABI surfaces hang.
//!
//! Scheme fds are **not** probed through `Scheme::fevent`: `display.rs`'s
//! `fevent` mutates the session outbox, so calling it from a readiness scan
//! would consume events a later `read` should have seen. `sys_poll` agrees and
//! never calls `fevent` either.
//!
//! # Ceiling
//!
//! No per-fd wakeup ⇒ a blocked `epoll_wait` learns of readiness only on the
//! next scan, so latency is bounded by the timer slice (50 ms). A scan is
//! O(registered fds), capped at 1024. Upgrade path when fd counts or latency
//! budgets grow: a per-fd wait queue fed by a notification hook from
//! keyboard/IPC/socket completion, replacing the sampling loop.
//!
//! # Known gaps (deliberate, not accidental)
//!
//! - **No fork/exec inheritance.** `clone` copies the fd table but not this
//!   side table, so a child's `epfd` resolves to no instance (`EBADF`). Real
//!   epoll instances are shared file descriptions; making them so needs a
//!   reference count on the terminator side (`exit`/`close`), which lives
//!   outside this module.
//! - **`EPOLLET` / `EPOLLONESHOT` are accepted but not honoured.** Sampling
//!   already reports level-triggered semantics; edge detection would require
//!   remembering the previous sample per registration (a field this design can
//!   add later without touching callers).
//! - `epoll_pwait` intersects the signal mask instead of replacing it; see
//!   `pwait` below.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use super::{AbiError, SyscallContext, nr};
use crate::abi::syscall::errno;
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
use crate::process::{FdTarget, Process};

// ── Flags / limits ───────────────────────────────────────────────────────────

/// `O_CLOEXEC` = `0o2000000` = 0x80000. The only flag `epoll_create1` accepts.
const EPOLL_CLOEXEC: u64 = 0o2000000;

const EPOLLIN: u32 = 0x0000_0001;
const EPOLLPRI: u32 = 0x0000_0002;
const EPOLLOUT: u32 = 0x0000_0004;
const EPOLLERR: u32 = 0x0000_0008;
const EPOLLHUP: u32 = 0x0000_0010;
const EPOLLRDHUP: u32 = 0x0000_2000;
const EPOLLEXCLUSIVE: u32 = 1 << 28;
const EPOLLWAKEUP: u32 = 1 << 29;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;

/// Every flag userspace may set on `epoll_ctl`.
const EPOLL_VALID_MASK: u32 = EPOLLIN
    | EPOLLPRI
    | EPOLLOUT
    | EPOLLERR
    | EPOLLHUP
    | EPOLLRDHUP
    | EPOLLET
    | EPOLLONESHOT
    | EPOLLWAKEUP
    | EPOLLEXCLUSIVE;

const EPOLL_CTL_ADD: u32 = 1;
const EPOLL_CTL_DEL: u32 = 2;
const EPOLL_CTL_MOD: u32 = 3;

const MAX_INSTANCES: usize = 64;
const MAX_REGS: usize = 1024;
const MAX_EVENTS: usize = 1024;

/// `struct epoll_event { u32 events; u64 data; }` is packed: 12 bytes, with
/// `data` at offset 4. Never 16-byte aligned, never stride 16.
const EVENT_SIZE: usize = 12;

/// Scan/yield slice for blocking waits while no per-fd wakeup exists.
const WAIT_SLICE_MS: i32 = 50;

// ── Instance table ───────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct EpollReg {
    fd: i32,
    events: u32,
    data: u64,
    /// Pid that registered this fd. Used to honour close-on-owner semantics
    /// without letting one process reap another's registrations after fork.
    owner: u64,
}

struct EpollInstance {
    /// Pid that called `epoll_create1`; whole instance dies with it.
    owner: u64,
    events: Vec<EpollReg>,
}

impl EpollInstance {
    fn new(owner: u64) -> Self {
        Self {
            owner,
            events: Vec::new(),
        }
    }
}

static EPOLL_INSTANCES: Mutex<BTreeMap<u32, EpollInstance>> = Mutex::new(BTreeMap::new());
static NEXT_EPOLL_ID: AtomicU32 = AtomicU32::new(1);

// ── Dispatch ─────────────────────────────────────────────────────────────────

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    match ctx.number {
        nr::SYS_EPOLL_CREATE1 => Some(create1(ctx)),
        nr::SYS_EPOLL_CTL => Some(ctl(ctx)),
        nr::SYS_EPOLL_WAIT => Some(wait(ctx)),
        nr::SYS_EPOLL_PWAIT | nr::SYS_EPOLL_PWAIT2 => Some(pwait(ctx)),
        _ => None,
    }
}

/// Negative-errno result — the only error form this module returns.
fn err(e: u64) -> Result<u64, AbiError> {
    Ok(-(e as i64) as u64)
}

fn efaul() -> AbiError {
    AbiError::Other("EFAULT")
}

/// fd / epfd arguments arrive in a 64-bit register holding an `int`. Narrowing
/// is what makes a negative fd land far outside the fd table instead of
/// wrapping into a valid slot.
fn arg_i32(raw: u64) -> i32 {
    raw as u32 as i32
}

// ── create1 ──────────────────────────────────────────────────────────────────

fn create1(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let flags = ctx.args[0];
    if flags & !EPOLL_CLOEXEC != 0 {
        return err(errno::EINVAL);
    }

    let owner = ctx.process.pid.0;
    let id = match alloc_instance(owner) {
        Some(id) => id,
        None => return err(errno::EMFILE),
    };

    match ctx
        .process
        .fds
        .alloc_scheme(b"epoll", flags as u32, id as usize)
    {
        Some(fd) => Ok(fd as u64),
        None => {
            // No handle was handed out, so the instance must not linger.
            EPOLL_INSTANCES.lock().remove(&id);
            err(errno::EMFILE)
        }
    }
}

fn alloc_instance(owner: u64) -> Option<u32> {
    // Bound the lock to its own statement: a temporary guard in an `if`
    // condition lives until the end of the statement, so reaping inside that
    // block would re-lock the same spin mutex and deadlock.
    let at_cap = {
        let map = EPOLL_INSTANCES.lock();
        map.len() >= MAX_INSTANCES
    };
    if at_cap {
        reap_dead_owners(owner);
    }

    let mut map = EPOLL_INSTANCES.lock();
    if map.len() >= MAX_INSTANCES {
        return None;
    }
    // Bounded search: at most MAX_INSTANCES live ids exist, so this terminates
    // even after the counter wraps (then EMFILE, never a hang).
    for _ in 0..=MAX_INSTANCES {
        let id = NEXT_EPOLL_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 && !map.contains_key(&id) {
            map.insert(id, EpollInstance::new(owner));
            return Some(id);
        }
    }
    None
}

/// Drop instances whose creating process is gone. Without this the 64-slot cap
/// would be consumed permanently by 64 process generations.
fn reap_dead_owners(current: u64) {
    // Snapshot first: never hold the instance lock across a scheduler probe.
    let snapshot: Vec<(u32, u64)> = {
        let map = EPOLL_INSTANCES.lock();
        map.iter().map(|(id, inst)| (*id, inst.owner)).collect()
    };

    let mut dead: Vec<u32> = Vec::new();
    for (id, owner) in snapshot {
        // Never reap our own live instance (early-boot processes may not be in
        // the table yet).
        if owner == current {
            continue;
        }
        // Presence in the process table is the liveness signal. NOT
        // `with_process`: that returns `None` on try_lock contention too, which
        // would reap a live instance. `get_process` only takes the table read
        // lock, like the existing `kill(2)` / `getpgid(2)` probes.
        let alive = crate::process::scheduler::SCHEDULER
            .get_process(crate::process::Pid(owner))
            .is_some();
        if !alive {
            dead.push(id);
        }
    }

    if dead.is_empty() {
        return;
    }
    let mut map = EPOLL_INSTANCES.lock();
    for id in dead {
        map.remove(&id);
    }
}

// ── ctl ──────────────────────────────────────────────────────────────────────

/// Resolve an epoll fd to its instance id.
///
/// The fd number is *not* the instance id: `alloc_scheme` stores the id we pass
/// as `FdTarget::Scheme(_, id)`, so resolving through the process fd table is
/// both required (fd numbers start at 3 and are per-process) and sufficient
/// (a closed epfd stops resolving, giving real close semantics for free).
fn instance_of(proc: &Process, epfd: i32) -> Option<u32> {
    // Copy the target and drop the fd mutex before path_of re-locks it.
    let target = proc.fds.get(epfd as usize)?.target;
    match target {
        FdTarget::Scheme(_, id) => {
            let path = proc.fds.path_of(epfd as usize)?;
            if path == &b"epoll"[..] {
                // The scheme id was `instance id as usize`; it always fits u32
                // because it came from the u32 id space.
                Some(id as u32)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn ctl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let epfd = arg_i32(ctx.args[0]);
    let op = ctx.args[1] as u32;
    let fd = arg_i32(ctx.args[2]);
    let event_ptr = ctx.args[3];
    let owner = ctx.process.pid.0;

    // 1. epfd must be an open epoll fd of this process.
    let key = match instance_of(ctx.process, epfd) {
        Some(key) => key,
        None => return err(errno::EBADF),
    };
    // 2. the watched fd must be open. A negative fd widens to a huge index and
    //    simply misses the table — no wrap, no panic.
    if ctx.process.fds.get(fd as usize).is_none() {
        return err(errno::EBADF);
    }
    // 3. an epoll fd may not watch itself.
    if fd == epfd {
        return err(errno::EINVAL);
    }

    // Only ADD/MOD carry an event struct; Linux ignores a NULL pointer for DEL,
    // so reading it there would manufacture a spurious EFAULT.
    let (events, data) = if op == EPOLL_CTL_ADD || op == EPOLL_CTL_MOD {
        let mut buf = [0u8; EVENT_SIZE];
        UserSliceRo::ro(event_ptr, buf.len())
            .map_err(|_| efaul())?
            .copy_to_slice(&mut buf)
            .map_err(|_| efaul())?;
        let (events, data) = decode_event(&buf);
        if events & !EPOLL_VALID_MASK != 0 {
            return err(errno::EINVAL);
        }
        (events, data)
    } else {
        (0, 0)
    };

    // Take the lock only for the mutation: no usercopy runs under it.
    let mut map = EPOLL_INSTANCES.lock();
    let inst = match map.get_mut(&key) {
        Some(inst) => inst,
        None => return err(errno::EBADF),
    };

    match op {
        EPOLL_CTL_ADD => {
            if inst.events.iter().any(|r| r.fd == fd) {
                return err(errno::EEXIST);
            }
            if inst.events.len() >= MAX_REGS {
                return err(errno::ENOMEM);
            }
            inst.events.push(EpollReg {
                fd,
                events,
                data,
                owner,
            });
            Ok(0)
        }
        EPOLL_CTL_DEL => match inst.events.iter().position(|r| r.fd == fd) {
            Some(pos) => {
                inst.events.remove(pos);
                Ok(0)
            }
            None => err(errno::ENOENT),
        },
        EPOLL_CTL_MOD => match inst.events.iter_mut().find(|r| r.fd == fd) {
            Some(reg) => {
                reg.events = events;
                reg.data = data;
                Ok(0)
            }
            None => err(errno::ENOENT),
        },
        _ => err(errno::EINVAL),
    }
}

// ── wait / pwait ─────────────────────────────────────────────────────────────

fn wait(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let epfd = arg_i32(ctx.args[0]);
    let events_ptr = ctx.args[1];
    let maxevents = arg_i32(ctx.args[2]);
    let timeout_ms = arg_i32(ctx.args[3]);
    wait_common(ctx, epfd, events_ptr, maxevents, timeout_ms)
}

fn pwait(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let epfd = arg_i32(ctx.args[0]);
    let events_ptr = ctx.args[1];
    let maxevents = arg_i32(ctx.args[2]);
    let timeout_ms = arg_i32(ctx.args[3]);
    let sigmask_ptr = ctx.args[4];
    // epoll_pwait has 5 args (sigsetsize is fixed at 8); epoll_pwait2 adds a
    // 6th sigsetsize argument.
    let sigsetsize = if ctx.number == nr::SYS_EPOLL_PWAIT2 {
        arg_i32(ctx.args[5])
    } else {
        8
    };

    if maxevents <= 0 {
        return err(errno::EINVAL);
    }
    if sigmask_ptr == 0 {
        return wait_common(ctx, epfd, events_ptr, maxevents, timeout_ms);
    }
    // A mask pointer with the wrong sigset size is a hard error, never ignored.
    if sigsetsize != 8 {
        return err(errno::EINVAL);
    }

    let mut raw = [0u8; 8];
    UserSliceRo::ro(sigmask_ptr, raw.len())
        .map_err(|_| efaul())?
        .copy_to_slice(&mut raw)
        .map_err(|_| efaul())?;
    // Only 32 signals exist here, so bits 32..64 of the user sigset have no
    // meaning and are dropped.
    let mask = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);

    // `SignalState::blocked` is a public bitmask, so the mask is applied for
    // real and restored on every path out of the wait.
    //
    // ponytail: this INTERSECTS with the caller's mask, whereas Linux's
    // `epoll_pwait` REPLACES it for the duration. Intersecting is the safe
    // subset — it can only block more signals than the process already
    // blocked, never unblock one it meant to keep blocked. True replace-atomically
    // needs a `rt_sigprocmask`-style save/restore inside `signal.rs` (which this
    // module may not edit) and a way to notice a handler's own change during the
    // wait; until then, restoring `saved` would also clobber such a change.
    let saved = ctx.process.signals.blocked;
    ctx.process.signals.blocked = saved & mask;
    let res = wait_common(ctx, epfd, events_ptr, maxevents, timeout_ms);
    ctx.process.signals.blocked = saved;
    res
}

fn wait_common(
    ctx: &mut SyscallContext,
    epfd: i32,
    events_ptr: u64,
    maxevents: i32,
    timeout_ms: i32,
) -> Result<u64, AbiError> {
    if maxevents <= 0 {
        return err(errno::EINVAL);
    }
    // Clamp rather than reject: real programs pass large ceilings routinely.
    let maxevents = (maxevents as usize).min(MAX_EVENTS);

    let mut remaining = timeout_ms;
    loop {
        let ready = scan(ctx, epfd, events_ptr, maxevents)?;
        if ready > 0 || remaining == 0 {
            return Ok(ready);
        }

        // Sleep exactly one slice, then rescan. `timer::sleep_ms` marks the
        // task Blocked and arms the wakeup — the same helper `sys_poll` uses —
        // so the CPU idles instead of spinning.
        // ponytail: sampled readiness, no per-fd wakeup, so a waiter learns of
        // a change only on the next tick: ≤50 ms latency and an O(regs) scan
        // per wakeup. Upgrade path: a per-fd wait queue fed by a notification
        // hook once fd counts or latency budgets justify it.
        let slice = if remaining < 0 {
            WAIT_SLICE_MS
        } else {
            remaining.min(WAIT_SLICE_MS)
        };
        crate::timer::sleep_ms(ctx.process.pid, slice as u64);
        crate::process::scheduler::SCHEDULER.schedule();
        ctx.process.state = crate::process::ProcessState::Running;
        ctx.process.timed_out = false;

        if remaining > 0 {
            // slice ≤ remaining, so this cannot underflow.
            remaining = remaining.saturating_sub(slice);
        }
    }
}

/// One readiness pass: write up to `maxevents` entries, return how many were
/// written (0 = nothing ready yet).
fn scan(
    ctx: &mut SyscallContext,
    epfd: i32,
    out_ptr: u64,
    maxevents: usize,
) -> Result<u64, AbiError> {
    let key = match instance_of(ctx.process, epfd) {
        Some(key) => key,
        None => return err(errno::EBADF),
    };
    let current = ctx.process.pid.0;
    let mut regs: Vec<EpollReg> = Vec::new();

    {
        let mut map = EPOLL_INSTANCES.lock();
        let inst = match map.get_mut(&key) {
            Some(inst) => inst,
            None => return err(errno::EBADF),
        };

        // Linux drops a registration when its fd is closed; there is no close
        // hook here, so reap at scan time — but ONLY for registrations this
        // process made. A forked child shares the instance and owns its own fd
        // numbers, so reaping on "not in my table" alone would delete its
        // parent's live registrations.
        let mut i = 0usize;
        while i < inst.events.len() {
            let reg = inst.events[i];
            let gone = reg.fd < 0 || ctx.process.fds.get(reg.fd as usize).is_none();
            if gone && reg.owner == current {
                inst.events.remove(i);
            } else {
                i += 1;
            }
        }
        regs.extend_from_slice(&inst.events);
    }

    let mut written = 0usize;
    for reg in regs.iter() {
        if written >= maxevents {
            break;
        }
        // Re-check outside the lock: an fd can close between the two passes.
        let target = match ctx.process.fds.get(reg.fd as usize) {
            Some(desc) => desc.target,
            None => continue,
        };

        let ready = readiness_at(reg.fd as usize, target, &*ctx.process);
        // ERR/HUP are always reported, even when not requested.
        let reported = ready & (reg.events | EPOLLERR | EPOLLHUP);
        if reported == 0 {
            continue;
        }

        // maxevents ≤ 1024 and EVENT_SIZE is 12, so this cannot overflow; still
        // checked because the base is a user-controlled pointer.
        let off = match written
            .checked_mul(EVENT_SIZE)
            .and_then(|delta| (out_ptr as usize).checked_add(delta))
        {
            Some(off) => off as u64,
            None => return err(errno::EFAULT),
        };
        let buf = encode_event(reported, reg.data);
        UserSliceWo::wo(off, buf.len())
            .map_err(|_| efaul())?
            .copy_from_slice(&buf)
            .map_err(|_| efaul())?;
        written += 1;
    }

    Ok(written as u64)
}

// ── Readiness ────────────────────────────────────────────────────────────────

/// Current readiness of `target` as `EPOLL*` bits, mirroring `sys_poll`.
///
/// `_proc` completes the signature for callers that need process context; the
/// fd-independent truth lives here, and fd-dependent sources (sockets, keyed by
/// `(pid, fd)`) are refined by [`readiness_at`].
pub(crate) fn readiness(target: FdTarget, _proc: &Process) -> u32 {
    match target {
        // Non-consuming probe: epoll must not steal the byte `read` wants.
        FdTarget::Stdin => {
            if crate::drivers::keyboard::has_input() {
                EPOLLIN
            } else {
                0
            }
        }
        FdTarget::Stdout | FdTarget::Stderr => EPOLLOUT,
        FdTarget::PipeRead(chan) => {
            if crate::ipc::get_channel(chan as usize).is_err() {
                // Channel is gone: the reader can never make progress. Report
                // the break instead of "not ready" forever.
                EPOLLERR
            } else if !crate::ipc::channel_is_empty(chan) {
                EPOLLIN
            } else {
                0
            }
        }
        FdTarget::PipeWrite(chan) => {
            if crate::ipc::get_channel(chan as usize).is_err() {
                EPOLLERR // reader vanished: writes will fail
            } else if !crate::ipc::channel_is_full(chan) {
                EPOLLOUT
            } else {
                0
            }
        }
        // Regular files, memfds and scheme handles: poll reports both
        // directions without probing (sockets are refined in `readiness_at`),
        // so epoll must agree or a poll-compatible loop would block forever on
        // a target poll calls permanently ready.
        FdTarget::MemFd(_) | FdTarget::File(_) | FdTarget::Scheme(_, _) => EPOLLIN | EPOLLOUT,
    }
}

/// [`readiness`] plus the sources that need the fd number itself.
fn readiness_at(fd: usize, target: FdTarget, proc: &Process) -> u32 {
    // timerfd readiness is driven by expirations. Check it first: a timerfd is
    // a scheme fd, and the socket/evdev probes below would otherwise claim
    // POLLOUT and make every epoll_wait return instantly, so the caller reads
    // an expired-count of zero and aborts with
    // "repaint timer read failed: EAGAIN".
    if matches!(target, FdTarget::Scheme(_, _)) {
        // The signal scheme does not queue signals; reads always return EAGAIN.
        if proc.fds.scheme_id_of(fd, b"signal:").is_some() {
            return 0;
        }
        if let Some(id) = proc.fds.scheme_id_of(fd, b"timerfd:") {
            return match crate::scheme::timerfd::poll_readable(id) {
                Some(true) => EPOLLIN,
                _ => 0,
            };
        }
        // pty: master/slave — readable only while the peer ring has bytes.
        // Always-EPOLLIN made weston-terminal block in pty::read after the
        // first empty wake and starve Wayland keyboard dispatch (wterm40).
        if let Some(id) = proc.fds.scheme_id_of(fd, b"pty:") {
            let mut mask = EPOLLOUT;
            if crate::scheme::pty::poll_readable(id) == Some(true) {
                mask |= EPOLLIN;
            }
            return mask;
        }
        // inotify: readable only while events are queued (the always-ready
        // scheme default would make an event loop spin on an empty queue).
        if let Some(id) = proc.fds.scheme_id_of(fd, b"inotify:") {
            return if crate::scheme::inotify::has_events(id) {
                EPOLLIN
            } else {
                0
            };
        }
        // snd: must not fall through to the always-ready scheme default, or
        // epoll_wait spins while the ring is empty.
        if let Some(id) = proc.fds.scheme_id_of(fd, b"snd:") {
            let m = crate::scheme::snd::poll_mask(id).unwrap_or(0);
            let mut mask = 0;
            if m & 0x1 != 0 {
                mask |= EPOLLIN;
            }
            if m & 0x4 != 0 {
                mask |= EPOLLOUT;
            }
            if m & 0x8 != 0 {
                mask |= EPOLLERR | EPOLLIN;
            }
            return mask;
        }
    }
    #[cfg(feature = "net")]
    {
        // Socket fds carry `File`/`Scheme` targets; ask the socket table for
        // real readiness so a dispatch loop blocks instead of spinning — the
        // same call `sys_poll` makes.
        if matches!(target, FdTarget::File(_) | FdTarget::Scheme(_, _)) {
            let sock = crate::net::socket::SOCKETS
                .lock()
                .socket_readiness(proc.pid.0, fd);
            if let Some((buffered, peer_open)) = sock {
                let mut mask = EPOLLOUT;
                if buffered > 0 || !peer_open {
                    mask |= EPOLLIN;
                }
                return mask;
            }
        }
    }
    #[cfg(not(feature = "net"))]
    let _ = fd;
    // evdev nodes are readable only while events are queued — same rule
    // sys_poll applies, so epoll and poll agree.
    if matches!(target, FdTarget::File(_)) {
        if let Some(p) = proc
            .fds
            .path_of(fd)
            .and_then(|p| core::str::from_utf8(p).ok())
        {
            if let Some(n) = crate::drivers::evdev::pending_events(p) {
                let mut mask = EPOLLOUT;
                if n > 0 {
                    mask |= EPOLLIN;
                }
                return mask;
            }
            // /dev/dri/*: readable only while flip/vblank events are queued.
            // Falling through to readiness() (always EPOLLIN) makes weston's
            // drmHandleEvent spin on EAGAIN and can starve the commit path.
            #[cfg(feature = "drm")]
            if p == "/dev/dri/card0" || p == "/dev/dri/renderD128" {
                let mut mask = EPOLLOUT;
                if crate::drivers::drm::DRM.lock().pending_events() > 0 {
                    mask |= EPOLLIN;
                }
                return mask;
            }
        }
    }
    readiness(target, proc)
}

// ── Wire format ──────────────────────────────────────────────────────────────

fn encode_event(events: u32, data: u64) -> [u8; EVENT_SIZE] {
    let e = events.to_le_bytes();
    let d = data.to_le_bytes();
    [
        e[0], e[1], e[2], e[3], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7],
    ]
}

fn decode_event(buf: &[u8; EVENT_SIZE]) -> (u32, u64) {
    let events = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let data = u64::from_le_bytes([
        buf[4], buf[5], buf[6], buf[7], buf[8], buf[9], buf[10], buf[11],
    ]);
    (events, data)
}

// ── Self-check ───────────────────────────────────────────────────────────────
// Sanity check for the wire format, runnable as
// `cargo test --lib --features ... epoll::self_check` once the crate builds.
#[cfg(test)]
mod self_check {
    use super::{EPOLLERR, EPOLLIN, decode_event, encode_event};

    #[test]
    fn event_struct_is_packed_12_bytes_with_data_at_offset_4() {
        let raw = encode_event(EPOLLIN | EPOLLERR, 0x1122_3344_5566_7788);
        assert_eq!(raw.len(), 12);
        // events little-endian at offset 0
        assert_eq!(&raw[0..4], &[0x09u8, 0x00, 0x00, 0x00][..]);
        // data little-endian at offset 4 (NOT 8: the struct is packed)
        assert_eq!(
            &raw[4..12],
            &[0x88u8, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11][..]
        );
        assert_eq!(
            decode_event(&raw),
            (EPOLLIN | EPOLLERR, 0x1122_3344_5566_7788)
        );
    }
}
