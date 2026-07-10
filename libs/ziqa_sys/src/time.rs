use crate::error::Result;
use crate::{nr, syscall};

/// Yield the remainder of the current scheduler timeslice.
#[inline]
pub fn yield_now() -> Result<()> {
    syscall::checked0(nr::linux::SCHED_YIELD).map(|_| ())
}

/// Sleep for at least `ns` nanoseconds.
///
/// ZiqaKernel's current syscall handler interprets the first argument as
/// milliseconds, so this rounds up to avoid undersleeping.
#[inline]
pub fn sleep_ns(ns: u64) -> Result<()> {
    let ms = ns.saturating_add(999_999) / 1_000_000;
    syscall::checked1(nr::linux::NANOSLEEP, ms as usize).map(|_| ())
}

/// Compatibility clock source backed by the existing `GET_TICKS` syscall.
#[inline]
pub fn ticks() -> Result<usize> {
    syscall::checked0(nr::axiq_legacy::GET_TICKS)
}
