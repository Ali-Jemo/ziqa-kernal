#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod cursor;
pub mod cursor_math;
pub mod font;
/// YOU Shell core: pure visual UI logic, reusable on host (SDL2) or later
/// inside ZiqaKernel via a different backend. No syscalls, no kernel deps.
///
/// The UI only ever sees three backend traits:
///   - DisplayBackend (framebuffer + present)
///   - InputBackend   (input events)
///   - TimeBackend    (monotonic clock for animation)
/// Swapping host <-> kernel is just swapping the impls.
pub mod render;
pub mod shell;
pub mod theme;
pub mod window;

/// Input event shape shared with the kernel ABI (`ZiqaInputEvent` is
/// `{ kind, code, a, b, c, timestamp_ns }`). Kept identical so a host event
/// can be fed straight into the kernel input ring unchanged.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ZiqaInputEvent {
    /// 0 = key, 1 = mouse move, 2 = mouse button, 3 = wheel.
    pub kind: u32,
    /// SDL/USB physical scancode for key events.
    pub code: i64,
    /// mouse x | key scancode
    pub a: i64,
    /// mouse y
    pub b: i64,
    pub c: i64,
    pub timestamp_ns: u64,
}

pub const EVENT_KEY: u32 = 0;
pub const EVENT_MOUSE_MOVE: u32 = 1;
pub const EVENT_MOUSE_BTN: u32 = 2;
pub const EVENT_MOUSE_WHEEL: u32 = 3;

pub const SCANCODE_H: i64 = 11;
pub const SCANCODE_J: i64 = 13;
pub const SCANCODE_K: i64 = 14;
pub const SCANCODE_L: i64 = 15;
pub const SCANCODE_NUM_1: i64 = 30;
pub const SCANCODE_NUM_9: i64 = 38;
pub const SCANCODE_NUM_0: i64 = 39;
pub const SCANCODE_TAB: i64 = 43;
pub const SCANCODE_SPACE: i64 = 44;
pub const SCANCODE_LEFT_GUI: i64 = 227;
pub const SCANCODE_RIGHT_GUI: i64 = 231;

pub const MOUSE_BTN_LEFT: i64 = 1;
pub const MOUSE_BTN_RIGHT: i64 = 3;

/// Anything the UI draws into. Owns the pixel buffer; `present` flushes it.
pub trait DisplayBackend {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn framebuffer_mut(&mut self) -> &mut [u32];
    fn present(&mut self);
}

/// Yields pending input events (non-blocking drain).
pub trait InputBackend {
    fn poll_events(&mut self) -> alloc::vec::Vec<ZiqaInputEvent>;
}

/// Monotonic nanoseconds, for animation/pulse without jumping on wall-clock.
pub trait TimeBackend {
    fn now_ns(&self) -> u64;
}
