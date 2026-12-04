//! `timerfd:` scheme — a Linux timerfd.
//!
//! A timerfd is a file descriptor that becomes readable when a timer expires.
//! `read()` returns a `u64` count of expirations since the last read (and
//! resets it), blocking until at least one expiry has occurred unless the fd
//! was created `TFD_NONBLOCK`.
//!
//! `timerfd_settime`/`timerfd_gettime` are real syscalls (not ioctls); they
//! reach this module's helpers via `abi::linux`.
//!
//! Expiry is tracked in `crate::timer::uptime_ms()` (the kernel monotonic
//! clock, ~100 Hz tick granularity). Relative timers arm `now + duration`;
//! `TFD_TIMER_ABSTIME` treats `it_value` as an absolute monotonic timestamp.
//! ponytail: 10 ms tick granularity means sub-10 ms timers round up to one
//! tick; fine for libinput/aquamarine bring-up, refine if latency matters.

use alloc::collections::BTreeMap;

use spin::Mutex;

use crate::process::Pid;
use crate::scheme::Scheme;
use crate::sync::WaitCondition;

/// `TFD_NONBLOCK` — read returns EAGAIN instead of blocking.
const TFD_NONBLOCK: u32 = 0x800;
/// `TFD_CLOEXEC` — fd-level flag; ignored here (fd table handles cloexec).
const _TFD_CLOEXEC: u32 = 0x80_000;
const _TFD_FLAGS_MASK: u32 = TFD_NONBLOCK | _TFD_CLOEXEC;

/// `TFD_TIMER_ABSTIME` — `it_value` is an absolute timestamp, not a duration.
pub const TFD_TIMER_ABSTIME: u32 = 0x1;

struct TimerFd {
    clockid: u32,
    /// Absolute uptime_ms of the next expiration; `u64::MAX` = disarmed.
    expiry_ms: u64,
    /// Repeat interval in ms; 0 = one-shot.
    interval_ms: u64,
    /// Expirations accumulated since the last successful read.
    expirations: u64,
    nonblock: bool,
}

static TIMERFDS: Mutex<BTreeMap<usize, TimerFd>> = Mutex::new(BTreeMap::new());
static NEXT_ID: Mutex<usize> = Mutex::new(1);
static WAITERS: WaitCondition = WaitCondition::new();

fn err(name: &'static str) -> crate::abi::AbiError {
    crate::abi::AbiError::Other(name)
}

fn now_ms() -> u64 {
    crate::timer::uptime_ms()
}

/// Create a timerfd, returning the scheme handle id. `flags` is the
/// timerfd_create flags word (TFD_NONBLOCK | TFD_CLOEXEC).
pub fn create(clockid: u32, flags: u32) -> Result<usize, crate::abi::AbiError> {
    let counter_flags = flags & !_TFD_CLOEXEC;
    if counter_flags & !TFD_NONBLOCK != 0 {
        return Err(err("EINVAL"));
    }
    let mut next = NEXT_ID.lock();
    let id = *next;
    *next += 1;
    TIMERFDS.lock().insert(
        id,
        TimerFd {
            clockid,
            expiry_ms: u64::MAX,
            interval_ms: 0,
            expirations: 0,
            nonblock: flags & TFD_NONBLOCK != 0,
        },
    );
    Ok(id)
}

/// Drop a timerfd that never reached the fd table.
pub fn destroy(id: usize) {
    TIMERFDS.lock().remove(&id);
}

/// Advance `expiry_ms` past `now`, counting expirations. Returns the number of
/// expirations that came due. One-shot timers disarm after firing.
fn accrue(t: &mut TimerFd, now: u64) -> u64 {
    if t.expiry_ms == u64::MAX {
        return 0;
    }
    let mut due = 0u64;
    while now >= t.expiry_ms {
        due += 1;
        t.expirations = t.expirations.saturating_add(1);
        if t.interval_ms == 0 {
            t.expiry_ms = u64::MAX; // one-shot: disarm
            break;
        }
        // Advance to the next scheduled expiry, skipping missed periods.
        let step = t.interval_ms.max(1);
        t.expiry_ms = t.expiry_ms.saturating_add(step);
        if t.expiry_ms <= now {
            // fell behind: fast-forward to the first future expiry
            let missed = (now - t.expiry_ms) / step + 1;
            t.expiry_ms = t.expiry_ms.saturating_add(missed * step);
        }
    }
    due
}

/// `timerfd_settime(fd_handle, flags, interval_ms, value_ms)`.
/// `value_ms == u64::MAX` disarms. Returns old remaining/interval via `old`.
/// `abstime` treats `value_ms` as an absolute uptime_ms timestamp.
pub fn settime(
    id: usize,
    flags: u32,
    interval_ms: u64,
    value_ms: u64,
) -> Result<(), crate::abi::AbiError> {
    let mut map = TIMERFDS.lock();
    let t = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
    let abstime = flags & TFD_TIMER_ABSTIME != 0;
    if interval_ms != 0 && value_ms == 0 {
        // Linux allows interval with zero value? it disarms; keep it simple.
    }
    t.interval_ms = interval_ms;
    // Linux: it_value == {0,0} disarms the timer.
    t.expiry_ms = if value_ms == 0 {
        u64::MAX
    } else if abstime {
        value_ms
    } else {
        now_ms().saturating_add(value_ms)
    };
    // Arm immediately so a pending read sees the new schedule.
    let _ = accrue(t, now_ms());
    WAITERS.notify();
    Ok(())
}

/// `timerfd_gettime` → (remaining_ms until expiry, interval_ms).
/// remaining is `u64::MAX` when disarmed.
pub fn gettime(id: usize) -> Result<(u64, u64), crate::abi::AbiError> {
    let mut map = TIMERFDS.lock();
    let t = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
    let now = now_ms();
    let _ = accrue(t, now);
    let remaining = if t.expiry_ms == u64::MAX {
        u64::MAX
    } else {
        t.expiry_ms.saturating_sub(now)
    };
    Ok((remaining, t.interval_ms))
}

/// Poll support: a timerfd is readable only once an expiration is due.
/// Reporting it ready unconditionally made Watcom/Weston poll loops spin and
/// then see EAGAIN on read ("repaint timer read failed").
pub fn poll_readable(id: usize) -> Option<bool> {
    let mut map = TIMERFDS.lock();
    let t = map.get_mut(&id)?;
    let now = now_ms();
    let _ = accrue(t, now);
    Some(t.expirations > 0)
}

/// The `Scheme` surface.
pub struct TimerFdScheme;

impl Scheme for TimerFdScheme {
    fn open(&self, _path: &str, _flags: usize) -> crate::scheme::SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> crate::scheme::SchemeResult<usize> {
        if buf.len() < 8 {
            return Err(err("EINVAL"));
        }
        loop {
            {
                let mut map = TIMERFDS.lock();
                let t = match map.get_mut(&id) {
                    Some(t) => t,
                    None => return Err(err("EBADF")),
                };
                let now = now_ms();
                let _ = accrue(t, now);
                if t.expirations > 0 {
                    let n = t.expirations;
                    t.expirations = 0;
                    buf[..8].copy_from_slice(&n.to_ne_bytes());
                    drop(map);
                    WAITERS.notify();
                    return Ok(8);
                }
                if t.nonblock {
                    return Err(err("EAGAIN"));
                }
            }
            // Block until the timer fires. Sleep in bounded chunks so a
            // settime/cancel or a spurious wake re-checks promptly.
            let pid = match crate::process::scheduler::SCHEDULER.current_pid() {
                Some(p) => p,
                None => return Err(err("EAGAIN")),
            };
            crate::timer::sleep_ms(pid, 10);
            // After sleeping, loop to re-accrue expirations.
        }
    }

    fn write(&self, _id: usize, _buf: &[u8]) -> crate::scheme::SchemeResult<usize> {
        Err(err("EINVAL")) // timerfd is not writable
    }

    fn close(&self, id: usize) -> crate::scheme::SchemeResult<()> {
        TIMERFDS.lock().remove(&id);
        WAITERS.notify();
        Ok(())
    }
}
