//! `eventfd:` scheme — a real Linux eventfd.
//!
//! An eventfd is a 64-bit counter with kernel-side blocking semantics:
//!
//! * `write(8 bytes)` adds to the counter (waking readers), EAGAIN when the
//!   add would overflow past `UINT64_MAX - 1` in non-semaphore mode.
//! * `read(8 bytes)` returns the counter and resets it to 0, blocking while it
//!   is 0 (unless opened `EFD_NONBLOCK`).
//! * Semaphore mode (`EFD_SEMAPHORE`) makes `read` decrement by one.
//!
//! The previous implementation handed userspace a plain `File` fd that ignored
//! both read and write, so every runtime polling it waited forever. This scheme
//! is the real thing.

use alloc::collections::BTreeMap;
use spin::Mutex;

use crate::scheme::{Scheme, SchemeResult};
use crate::sync::WaitCondition;

/// `EFD_SEMAPHORE`
const EFD_SEMAPHORE: u32 = 1;
/// `EFD_NONBLOCK`
const EFD_NONBLOCK: u32 = 0x800;
/// `EFD_CLOEXEC` — an fd-level flag, not a counter flag. Linux eventfd2
/// accepts it; it must be ignored here (the fd table handles cloexec).
const EFD_CLOEXEC: u32 = 0x80_000;
const _EFD_FLAGS_MASK: u32 = EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC;

struct EventFd {
    count: u64,
    semaphore: bool,
    nonblock: bool,
}

static EVENTFDS: Mutex<BTreeMap<usize, EventFd>> = Mutex::new(BTreeMap::new());
static NEXT_ID: Mutex<usize> = Mutex::new(1);
/// Level-triggered: notified on every state change so blocked readers re-check.
static WAITERS: WaitCondition = WaitCondition::new();

fn err(name: &'static str) -> crate::abi::AbiError {
    crate::abi::AbiError::Other(name)
}

/// Create an eventfd holding `init`, returning the scheme handle id.
pub fn create(init: u64, flags: u32) -> Result<usize, crate::abi::AbiError> {
    // EFD_CLOEXEC is an fd-level flag accepted by Linux eventfd2 but irrelevant
    // to the counter; strip it before validating the counter flags.
    let counter_flags = flags & !EFD_CLOEXEC;
    if counter_flags & !(EFD_SEMAPHORE | EFD_NONBLOCK) != 0 {
        return Err(err("EINVAL"));
    }
    // POSIX: initial value in semaphore mode must fit in a u32-ish counter and
    // must not already be the "would block" maximum.
    if init == u64::MAX {
        return Err(err("EINVAL"));
    }
    let id = {
        let mut next = NEXT_ID.lock();
        let id = *next;
        *next = next.wrapping_add(1);
        id
    };
    EVENTFDS.lock().insert(
        id,
        EventFd {
            count: init,
            semaphore: flags & EFD_SEMAPHORE != 0,
            nonblock: flags & EFD_NONBLOCK != 0,
        },
    );
    Ok(id)
}

/// Drop a counter that was created but never reached the fd table.
pub fn destroy(id: usize) {
    EVENTFDS.lock().remove(&id);
}

/// The `Scheme` surface. `open` is not how eventfds are created (that goes
/// through [`create`]), so it returns EINVAL rather than inventing a fd.
pub struct EventFdScheme;

impl Scheme for EventFdScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        if buf.len() < 8 {
            return Err(err("EINVAL"));
        }
        loop {
            {
                let mut map = EVENTFDS.lock();
                let efd = match map.get_mut(&id) {
                    Some(e) => e,
                    None => return Err(err("EBADF")),
                };
                if efd.count != 0 {
                    let (value, remaining) = if efd.semaphore {
                        (1, efd.count - 1)
                    } else {
                        (efd.count, 0)
                    };
                    efd.count = remaining;
                    buf[..8].copy_from_slice(&value.to_ne_bytes());
                    // A writer may be blocked waiting for space.
                    drop(map);
                    WAITERS.notify();
                    return Ok(8);
                }
                if efd.nonblock {
                    return Err(err("EAGAIN"));
                }
            }
            // Block until a writer notifies us, then re-check.
            // `WaitCondition::wait` panics outside a process context, so gate it.
            if crate::process::scheduler::SCHEDULER.current_pid().is_none() {
                return Err(err("EAGAIN"));
            }
            WAITERS.wait("eventfd read");
        }
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        if buf.len() < 8 {
            return Err(err("EINVAL"));
        }
        let add = u64::from_ne_bytes(match buf[..8].try_into() {
            Ok(b) => b,
            Err(_) => return Err(err("EINVAL")),
        });
        if add == u64::MAX {
            return Err(err("EINVAL"));
        }
        {
            let mut map = EVENTFDS.lock();
            let efd = match map.get_mut(&id) {
                Some(e) => e,
                None => return Err(err("EBADF")),
            };
            // Non-semaphore mode caps at UINT64_MAX - 1 to keep the
            // "would block" value distinct.
            let max = if efd.semaphore {
                u64::MAX
            } else {
                u64::MAX - 1
            };
            match efd.count.checked_add(add) {
                Some(v) if v <= max => efd.count = v,
                _ => return Err(err("EAGAIN")),
            }
        }
        WAITERS.notify();
        Ok(8)
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        EVENTFDS.lock().remove(&id);
        Ok(())
    }
}
