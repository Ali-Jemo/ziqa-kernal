//! Driver IRQ vector allocation and dispatch.
//!
//! The IDT is built once at boot with `generic_interrupt_handler` covering
//! every vector 32..255. Drivers that need interrupts (MSI/MSI-X today:
//! xHCI) register a callback here; the generic handler looks the vector up
//! and calls it, then EOI's as before.
//!
//! Handlers are ordinary `extern "C" fn()`s: `generic_interrupt_handler`
//! calls them as plain functions and does the EOI itself. They must NOT be
//! `extern "x86-interrupt"`: that epilogue ends in `iretq`, which faults
//! (#GP) when there was no CPU interrupt entry. xHCI never hit it because
//! MSI-X was never armed; virtio-snd does.

use alloc::vec::Vec;
use spin::Mutex;
use x86_64::structures::idt::InterruptStackFrame;

type IrqHandler = extern "C" fn();

static HANDLERS: Mutex<Vec<Option<IrqHandler>>> = Mutex::new(Vec::new());

/// Register a handler for `vector`.
/// Returns false if the vector is out of range or already taken.
pub fn register(vector: u8, handler: extern "C" fn()) -> bool {
    if !(32..=254).contains(&vector) {
        return false;
    }
    let mut h = HANDLERS.lock();
    let idx = (vector - 32) as usize;
    if h.len() <= idx {
        h.resize(idx + 1, None);
    }
    if h[idx].is_some() {
        return false;
    }
    h[idx] = Some(handler);
    true
}

/// Called from `generic_interrupt_handler` for every vector it services.
/// Returns true when a driver handler consumed the interrupt.
pub fn dispatch(vector: u8, _frame: &InterruptStackFrame) -> bool {
    let h = {
        let handlers = HANDLERS.lock();
        let idx = (vector as usize).wrapping_sub(32);
        if idx >= handlers.len() {
            None
        } else {
            handlers[idx]
        }
    };
    match h {
        Some(f) => {
            f();
            true
        }
        None => false,
    }
}
