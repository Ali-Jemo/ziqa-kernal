//! Wait-queue shim for the ported sound core.
//!
//! Ferrite's `WaitQueue` is a task wait queue with a `generation` counter used
//! by `wait_until` to distinguish "woken, condition still false" from "never
//! woken". Ziqa has `WaitCondition` (process block/notify) but no generation
//! counter and no timed wait, so this shim pairs an atomic counter with a
//! deadline-aware `timer::sleep_ms` + `SCHEDULER.schedule()` poll.
//!
//! PCM waits are millisecond-scale (period completions, drain, control
//! replies), so a ≤1 ms reschedule quantum is fine. `wake_*` bumps the
//! generation for `wait_until`'s edge detection; actual sleeping waiters are
//! released by the scheduler quantum, not by the notify — a missed wake costs
//! at most one quantum.

use crate::sound::errno::*;
use crate::sync::wait_condition::WaitCondition;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

/// A wakeup counter + notify channel. `generation` increments on every
/// `wake_*`, matching Ferrite's edge-triggered semantics.
pub struct WaitQueue {
    pub generation: AtomicU64,
    cond: WaitCondition,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            cond: WaitCondition::new(),
        }
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Wake all current waiters and bump the generation.
    pub fn wake_all(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.cond.notify();
    }

    /// Ferrite's wake_one wakes a single waiter; WaitCondition::notify wakes
    /// all registered waiters. Over-waking is correct here — every waiter
    /// re-checks its own condition and goes back to sleep.
    pub fn wake_one(&self) {
        self.wake_all();
    }
}

/// Nanoseconds since boot on the same clock `time::now()` uses.
#[inline]
fn now_ns() -> u64 {
    crate::sound::time::now()
}

/// Block the current process for up to `ms` milliseconds, then yield.
/// Returns false when there is no process context (early boot / interrupt).
pub(crate) fn sleep_slice(pid: crate::process::Pid, ms: u64) {
    // Completions are what these waits are sleeping for. Drain them before
    // giving up the CPU, including when MSI-X never fired.
    super::poll_devices();
    crate::timer::sleep_ms(pid, ms.max(1));
    crate::process::scheduler::SCHEDULER.schedule();
    crate::process::scheduler::with_process_mut(pid, |p| {
        if p.state == crate::process::ProcessState::Blocked {
            p.state = crate::process::ProcessState::Running;
        }
    });
}

/// Sleep until `cond` yields `Some(r)` or `deadline` (ns on `time::now()`'s
/// clock) passes. `wqs` are consulted for their generation counters by the
/// callers' `cond` closures; the queue objects themselves only provide the
/// notify side-channel. Never returns EINTR — sound waits are uninterruptible.
pub fn wait_until<R>(
    _wqs: &[&WaitQueue],
    deadline: Option<u64>,
    mut cond: impl FnMut() -> Option<R>,
) -> KResult<R> {
    loop {
        // Drain the device before testing the condition so a completion that
        // arrived without an interrupt is visible on this iteration.
        super::poll_devices();
        if let Some(r) = cond() {
            return Ok(r);
        }
        if let Some(d) = deadline {
            let now = now_ns();
            if now >= d {
                return Err(ETIMEDOUT);
            }
            // Sleep at most 1 ms, never past the deadline.
            let remain_ms = (d - now + 999_999) / 1_000_000;
            let slice = remain_ms.min(1);
            match crate::process::scheduler::SCHEDULER.current_pid() {
                Some(pid) => sleep_slice(pid, slice),
                None => core::hint::spin_loop(),
            }
        } else {
            match crate::process::scheduler::SCHEDULER.current_pid() {
                Some(pid) => sleep_slice(pid, 1),
                None => core::hint::spin_loop(),
            }
        }
        if let Some(r) = cond() {
            return Ok(r);
        }
    }
}

/// Uninterruptible variant — identical here since `wait_until` never returns
/// EINTR anyway.
pub fn wait_uninterruptible<R>(wqs: &[&WaitQueue], mut cond: impl FnMut() -> Option<R>) -> R {
    match wait_until(wqs, None, cond) {
        Ok(r) => r,
        Err(_) => unreachable!("wait_until(None) cannot time out"),
    }
}

/// `Arc<WaitQueue>` alias kept for parity with Ferrite's `use` sites.
#[allow(dead_code)]
pub type SharedWaitQueue = Arc<WaitQueue>;
