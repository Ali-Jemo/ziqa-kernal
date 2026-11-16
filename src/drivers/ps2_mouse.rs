//! PS/2 Mouse Driver for ZiqaKernel
//!
//! Handles mouse interrupts and maintains (x, y) coordinates for the compositor.

use spin::Mutex;
use x86_64::instructions::port::Port;

/// Native desktop screen size (BGA framebuffer). The PS/2 driver tracks the
/// cursor in raw screen-pixel coordinates so the OrbitalBridge can forward
/// them to `orbclient::MouseEvent` unchanged — no HID 0..65535 scaling.
/// TODO: read dynamically from the framebuffer driver if multi-resolution
/// support is added.
const SCREEN_W: i32 = 1280;
const SCREEN_H: i32 = 960;
const MOUSE_GAIN: i32 = 1;

static MOUSE_STATE: Mutex<MouseState> = Mutex::new(MouseState::new());

pub struct MouseState {
    pub x: i32,
    pub y: i32,
    pub left_pressed: bool,
    pub right_pressed: bool,

    // Internal state
    cycle: u8,
    data: [u8; 3],
}

impl MouseState {
    pub const fn new() -> Self {
        Self {
            x: 400,
            y: 300,
            left_pressed: false,
            right_pressed: false,
            cycle: 0,
            data: [0; 3],
        }
    }
}

pub fn get_mouse_pos() -> (i32, i32) {
    let state = MOUSE_STATE.lock();
    (state.x, state.y)
}

pub fn get_mouse_btn() -> u8 {
    let state = MOUSE_STATE.lock();
    (state.left_pressed as u8) | ((state.right_pressed as u8) << 2)
}

/// Current (left, right) press state, parsed from PS/2 packet byte 0
/// (bit 0 = left, bit 1 = right) in `on_interrupt()`. Additive accessor;
/// `get_mouse_btn()` above is unchanged for existing callers.
pub fn get_mouse_buttons() -> (bool, bool) {
    let state = MOUSE_STATE.lock();
    (state.left_pressed, state.right_pressed)
}

/// Initialize PS/2 Mouse
pub fn init() {
    let mut port_64 = Port::<u8>::new(0x64);
    let mut port_60 = Port::<u8>::new(0x60);

    // Enable Auxiliary Device
    let ok = unsafe {
        wait_write();
        port_64.write(0xA8);

        // Enable interrupts
        wait_write();
        port_64.write(0x20);
        wait_read();
        let status = (port_60.read() | 2) & !0x20;
        wait_write();
        port_64.write(0x60);
        wait_write();
        port_60.write(status);

        // Tell mouse to use default settings
        mouse_write(0xF6);
        let ack1 = mouse_read();

        // Enable data reporting
        mouse_write(0xF4);
        let ack2 = mouse_read();

        ack1 == 0xFA && ack2 == 0xFA
    };

    if ok {
        crate::println!(" ~ PS/2 Mouse ........................... ready");
    } else {
        crate::println!(" ~ PS/2 Mouse ........................... not detected");
    }
}

fn wait_read() {
    let mut port = Port::<u8>::new(0x64);
    for _ in 0..100000 {
        if (unsafe { port.read() } & 1) != 0 {
            return;
        }
    }
}

fn wait_write() {
    let mut port = Port::<u8>::new(0x64);
    for _ in 0..100000 {
        if (unsafe { port.read() } & 2) == 0 {
            return;
        }
    }
}

pub fn mouse_write(data: u8) {
    let mut port_64 = Port::<u8>::new(0x64);
    let mut port_60 = Port::<u8>::new(0x60);
    wait_write();
    unsafe {
        port_64.write(0xD4);
    }
    wait_write();
    unsafe {
        port_60.write(data);
    }
}
/// Apply a USB HID mouse report (called from the xHCI HID driver).
/// Updates the shared mouse state so the compositor/mouse-server
/// sees USB mouse movement and button events in the same coordinate
/// system as PS/2 mouse input.
pub fn apply_usb_report(buttons: u8, dx: i8, dy: i8) {
    let mut state = MOUSE_STATE.lock();
    state.left_pressed = (buttons & 0x01) != 0;
    state.right_pressed = (buttons & 0x02) != 0;
    // evdev: HID +dy is already down-positive; remap button bits
    // (HID b3=side1/back→mask 0x20, b4=side2/forward→mask 0x40).
    let ev_mask = (buttons & 0x07) | ((buttons & 0x18) << 2);
    crate::drivers::evdev::mouse_report(dx as i32, dy as i32, ev_mask);
    let dx = (dx as i32).saturating_mul(MOUSE_GAIN);
    let dy = (dy as i32).saturating_mul(MOUSE_GAIN);
    state.x = state.x.saturating_add(dx).clamp(0, SCREEN_W - 1);
    state.y = state.y.saturating_add(dy).clamp(0, SCREEN_H - 1);
}
fn mouse_read() -> u8 {
    let mut port = Port::<u8>::new(0x60);
    wait_read();
    unsafe { port.read() }
}

/// Called from the keyboard/mouse interrupt handler
pub fn on_interrupt() {
    let mut port_64 = Port::<u8>::new(0x64);
    // IRQ12 only fires for mouse data; the old 0x21 mask required the
    // keyboard-data bit (0x20) and silently dropped every mouse packet.
    if (unsafe { port_64.read() } & 0x01) == 0 {
        return;
    }
    let mut port = Port::<u8>::new(0x60);
    let b = unsafe { port.read() };

    // Push to serio scheme (device index 1 = mouse)
    crate::scheme::serio::SerioScheme::input(1, b);

    let mut state = MOUSE_STATE.lock();
    match state.cycle {
        0 => {
            if (b & 0x08) != 0 && (b & 0xC0) == 0 {
                state.data[0] = b;
                state.cycle = 1;
            }
        }
        1 => {
            state.data[1] = b;
            state.cycle = 2;
        }
        2 => {
            state.data[2] = b;
            state.cycle = 0;
            // Process packet
            let old_btn_mask = (if state.left_pressed { 1 } else { 0 })
                | (if state.right_pressed { 4 } else { 0 });

            state.left_pressed = (state.data[0] & 1) != 0;
            state.right_pressed = (state.data[0] & 2) != 0;

            let dx = (state.data[1] as i32 - (((state.data[0] as i32) << 4) & 0x100))
                .saturating_mul(MOUSE_GAIN);
            let dy = (state.data[2] as i32 - (((state.data[0] as i32) << 3) & 0x100))
                .saturating_mul(MOUSE_GAIN);

            state.x = (state.x + dx).clamp(0, SCREEN_W - 1);
            state.y = (state.y - dy).clamp(0, SCREEN_H - 1);

            // Push current position for every complete packet, including
            // button-only packets, so Orbital always has the position that
            // belongs to the following button state.
            crate::scheme::input_bridge::push_mouse_screen_event(state.x, state.y);
            // evdev gets raw deltas in evdev convention (+Y = down); PS/2 Y
            // is inverted, so negate. Buttons are packet bits 0-2.
            let ev_dx = state.data[1] as i32 - (((state.data[0] as i32) << 4) & 0x100);
            let ev_dy = -(state.data[2] as i32 - (((state.data[0] as i32) << 3) & 0x100));
            crate::drivers::evdev::mouse_report(ev_dx, ev_dy, state.data[0] & 0x07);
            let btn_mask = (if state.left_pressed { 1 } else { 0 })
                | (if state.right_pressed { 4 } else { 0 });
            if btn_mask != old_btn_mask {
                crate::scheme::input_bridge::push_mouse_button_event(btn_mask);
            }
        }
        _ => state.cycle = 0,
    }
}
