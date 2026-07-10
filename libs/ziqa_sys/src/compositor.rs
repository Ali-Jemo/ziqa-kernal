//! Native Ziqa compositor event ring (SMER) ABI wrappers.
//!
//! The compositor creates a shared-memory event ring with the kernel,
//! then reads typed events directly from the ring.  The only syscalls
//! are CREATE (one-shot setup) and WAIT (block until events available).
//! Consuming events is zero-copy: the compositor reads from SHM and
//! writes `tail` directly into the ring — no syscall overhead.

use crate::error::Result;
use crate::{nr, syscall};

/// Create the compositor event ring.
///
/// Allocates a shared-memory ring buffer and maps it into the
/// compositor's address space.  Returns the virtual address where
/// the `EventRing` struct can be read/written directly.
///
/// `slot_count` and `flags` are reserved; pass 0 for both.
#[inline]
pub fn ring_create(slot_count: u32, flags: u32) -> Result<u64> {
    let packed = (slot_count as usize) | ((flags as usize) << 32);
    syscall::checked1(nr::ziqa::COMPOSITOR_RING_CREATE, packed)
        .map(|v| v as u64)
}

/// Block until new events arrive in the compositor ring.
///
/// `ring_id` is reserved (pass 0 for the single compositor ring).
/// `observed_seq` is the last head value the caller saw — the kernel
/// blocks until the ring head advances past this.
/// `timeout_ms` is reserved (pass 0 for infinite wait).
///
/// Returns the new head sequence number.  The caller reads events
/// from `ring.slots[old_head % RING_CAP .. new_head % RING_CAP]`
/// directly, then writes `ring.tail = new_head` to free the slots.
#[inline]
pub fn ring_wait(ring_id: u64, observed_seq: u64, timeout_ms: u64) -> Result<u64> {
    syscall::checked3(
        nr::ziqa::COMPOSITOR_RING_WAIT,
        ring_id as usize,
        observed_seq as usize,
        timeout_ms as usize,
    )
    .map(|v| v as u64)
}
