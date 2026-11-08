//! Shared Memory Event Ring (SMER) — compositor event delivery.
//!
//! The compositor maps a single SHM segment containing a ring buffer.
//! The kernel writes typed events (input, GUI messages, vsync, timer)
//! into the ring. The compositor reads them directly from shared memory
//! and advances the tail pointer directly — no syscall needed for consume.
//!
//! Single producer (kernel), single consumer (compositor). All atomics
//! are acquire/release — no SeqCst needed for the SPSC pattern.

use crate::abi::AbiError;
use crate::ipc::shm::SHM;
use crate::memory::paging::phys_offset;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

/// Maximum event payload in bytes (slot is 64 B total: kind(4)+flags(4)+seq(8)+data=48).
pub const MAX_EVENT_DATA: usize = 48;

/// Number of event slots (63 * 64 + 64 header = 4096, fits one page).
pub const RING_CAP: usize = 63;

/// Kernel event kinds pushed into the compositor ring.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventKind {
    Input = 0,
    GuiMsg = 1,
    Vsync = 2,
    Timer = 3,
}

/// Single event slot — exactly 64 bytes (header + inline data).
#[repr(C)]
pub struct CompositorEvent {
    pub kind: u32,
    pub flags: u32,
    pub seq: u64,
    pub data: [u8; MAX_EVENT_DATA],
}

/// Shared memory ring buffer layout.
///
/// `head` / `tail` are monotonically increasing u64 counters.
/// Slot index = `(head - 1) % RING_CAP` for the newest event.
/// `seq == 0` means the slot is free (compositor sets after consuming).
///
/// Entire ring fits one 4KiB page so `phys_offset(first_frame)` covers
/// all slots even when SHM frames are not physically contiguous.
#[repr(C)]
pub struct EventRing {
    /// Written by kernel (producer) after pushing an event.
    pub head: AtomicU64,
    /// Written by compositor (consumer) after consuming events.
    pub tail: AtomicU64,
    _pad: [u8; 48],
    pub slots: [CompositorEvent; RING_CAP],
}

impl EventRing {
    pub const fn new() -> Self {
        const ZERO: CompositorEvent = CompositorEvent {
            kind: 0,
            flags: 0,
            seq: 0,
            data: [0; MAX_EVENT_DATA],
        };
        Self {
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            _pad: [0; 48],
            slots: [ZERO; RING_CAP],
        }
    }
}

/// Kernel-side handle for the compositor event ring.
struct RingHandle {
    kernel_addr: u64,
    _compositor_addr: u64,
    compositor_pid: u32,
}

static COMPOSITOR_RING: Mutex<Option<RingHandle>> = Mutex::new(None);

/// Register the compositor event ring. Called on `ZIQA_COMPOSITOR_RING_CREATE`.
pub fn register(compositor_pid: u32) -> Result<u64, AbiError> {
    let mut guard = COMPOSITOR_RING.lock();
    if guard.is_some() {
        return Err(AbiError::Other("COMPOSITOR_RING already registered"));
    }

    let size = core::mem::size_of::<EventRing>();
    let shm_id = SHM
        .lock()
        .create(crate::process::Pid(compositor_pid as u64), size)?;

    // Single page — frame 0 covers the whole ring via phys_offset
    let kernel_addr = SHM
        .lock()
        .get_region(shm_id)
        .and_then(|r| r.phys_frames.first())
        .map(|frame| (phys_offset() + frame.start_address().as_u64()).as_u64())
        .ok_or(AbiError::Other("COMPOSITOR_RING: no frames"))?;

    let compositor_addr = SHM
        .lock()
        .attach(shm_id, crate::process::Pid(compositor_pid as u64))?;

    // Zero-initialize ring
    let ring_ptr = kernel_addr as *mut EventRing;
    unsafe {
        ring_ptr.write(EventRing::new());
    }

    *guard = Some(RingHandle {
        kernel_addr,
        _compositor_addr: compositor_addr,
        compositor_pid,
    });

    crate::klog!(
        crate::klog::Level::Info,
        "[COMPOSITOR_RING] registered kernel=0x{:x} compositor=0x{:x} shm_id={} pid={}",
        kernel_addr,
        compositor_addr,
        shm_id,
        compositor_pid
    );

    Ok(compositor_addr)
}

/// Push an event into the compositor ring.
///
/// Holds `COMPOSITOR_RING` lock through the unblock call to synchronize
/// with `wait_for_events`' check-block window, preventing lost wakeups.
pub fn push_event(kind: EventKind, data: &[u8]) -> Result<(), ()> {
    let guard = COMPOSITOR_RING.lock();
    let h = match guard.as_ref() {
        Some(h) => h,
        None => return Err(()), // ring not registered
    };

    let ring = unsafe { &mut *(h.kernel_addr as *mut EventRing) };
    let head = ring.head.load(Ordering::Relaxed);
    let mut tail = ring.tail.load(Ordering::Acquire);
    // The consumer owns tail and can corrupt it (tail > head). Without this
    // resync, head - tail underflows and the ring reports full forever,
    // silently dropping all input events.
    if tail > head {
        ring.tail.store(head, Ordering::Release);
        tail = head;
    }

    if head - tail >= RING_CAP as u64 {
        return Err(()); // ring full
    }

    let slot_idx = head as usize % RING_CAP;
    let slot = &mut ring.slots[slot_idx];
    let data_len = data.len().min(MAX_EVENT_DATA);

    slot.kind = kind as u32;
    slot.flags = 0;
    slot.seq = head.wrapping_add(1);
    slot.data[..data_len].copy_from_slice(&data[..data_len]);

    // Write barrier before publishing head
    core::sync::atomic::fence(Ordering::Release);
    ring.head.store(head.wrapping_add(1), Ordering::Release);

    // Wake compositor under the same lock used by wait_for_events'
    // check-block window, so the wake can't be lost.
    if h.compositor_pid != 0 {
        crate::process::scheduler::with_process_mut(
            crate::process::Pid(h.compositor_pid as u64),
            |proc| {
                proc.unblock();
            },
        );
    }
    Ok(())
} // guard dropped: COMPOSITOR_RING released

/// Block until the ring head advances past `observed_seq`.
///
/// Lost-wakeup prevention: re-check `head` while holding `COMPOSITOR_RING`
/// lock (the same lock `push_event` holds during unblock), then block.
/// Interrupts are disabled during check-block to prevent preemption on
/// the same CPU.
pub fn wait_for_events(observed_seq: u64) -> Result<u64, AbiError> {
    let kvaddr = {
        let guard = COMPOSITOR_RING.lock();
        guard
            .as_ref()
            .ok_or(AbiError::Other("ring not registered"))?
            .kernel_addr
    };

    loop {
        let ring = unsafe { &*(kvaddr as *const EventRing) };
        let head = ring.head.load(Ordering::Acquire);
        if head != observed_seq {
            return Ok(head);
        }

        // Atomic check-block: interrupts off + COMPOSITOR_RING lock
        crate::arch::without_interrupts(|| {
            let _guard = COMPOSITOR_RING.lock();
            let ring = unsafe { &*(kvaddr as *const EventRing) };
            if ring.head.load(Ordering::Acquire) == observed_seq {
                // push_event can't unblock between check and block because
                // it holds the same lock. Safe to block.
                let _ = crate::process::scheduler::try_current_task(|proc| {
                    proc.block();
                });
            }
        });

        crate::process::scheduler::SCHEDULER.schedule(true);
    }
}
