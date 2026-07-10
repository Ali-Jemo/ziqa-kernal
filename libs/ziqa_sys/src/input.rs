//! Native Ziqa input ABI wrappers.
//!
//! The kernel exposes a ring-buffer of `OrbitalEvent` structs (the same format
//! used by the `input:` scheme) through the `ZIQA_INPUT_READ` and
//! `ZIQA_INPUT_WAIT_SEQ` syscalls.

use crate::error::Result;
use crate::{nr, syscall};

/// Kernel input event — matches `src/scheme/input_bridge.rs::OrbitalEvent`.
///
/// The 24-byte layout is ABI-stable from the kernel side; users do not
/// need the `orbclient` crate to decode these.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZiqaInputEvent {
    pub code: i64,
    pub a: i64,
    pub b: i64,
}

impl ZiqaInputEvent {
    pub const KEY: i64 = 1;
    pub const MOUSE: i64 = 2;
    pub const BUTTON: i64 = 3;
    pub const SCROLL: i64 = 4;
    pub const MOVE: i64 = 7;
    pub const RESIZE: i64 = 8;
}

/// Read pending input events from the kernel ring buffer.
///
/// `events` is filled with as many events as available (up to its length).
/// Returns the number of events actually written.
#[inline]
pub fn input_read(events: &mut [ZiqaInputEvent]) -> Result<usize> {
    let n = syscall::checked2(
        nr::ziqa::INPUT_READ,
        events.as_mut_ptr() as usize,
        events.len() * core::mem::size_of::<ZiqaInputEvent>(),
    )?;
    Ok(n)
}

/// Block until the input sequence number changes from `observed_seq`.
///
/// Returns the new sequence number after wakeup.  Use together with
/// `get_input_seq` to implement non-busy-polling input handling.
#[inline]
pub fn input_wait_seq(observed_seq: u64) -> Result<u64> {
    syscall::checked1(nr::ziqa::INPUT_WAIT_SEQ, observed_seq as usize)
        .map(|v| v as u64)
}

