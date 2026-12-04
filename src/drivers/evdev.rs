//! Minimal evdev (`struct input_event`) devices for Linux userspace.
//!
//! Exposes two character devices:
//!   /dev/input/event0 — "ZiqaKeyboard" (EV_KEY + EV_MSC + EV_SYN + EV_LED + EV_REP)
//!   /dev/input/event1 — "ZiqaMouse"    (EV_REL + EV_KEY(BTN_*) + EV_SYN)
//!
//! Producers: the PS/2 and xHCI input drivers push decoded events here;
//! libinput/libevdev read 24-byte `struct input_event` records and drive
//! EVIOC* ioctls for capability discovery.

use alloc::vec::Vec;
use spin::Mutex;

/// `struct input_event` on x86_64: timeval { i64 sec, i64 usec } +
/// u16 type + u16 code + i32 value = 24 bytes.
pub type InputEvent = [u8; 24];

// evdev event types (linux/input-event-codes.h)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_MSC: u16 = 0x04;
const EV_LED: u16 = 0x11;
const EV_SND: u16 = 0x12;
const EV_REP: u16 = 0x14;

const SYN_REPORT: u16 = 0;
const MSC_SCAN: u16 = 0x04;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
const BTN_FORWARD: u16 = 0x115;
const BTN_BACK: u16 = 0x116;

const MAX_EVENTS: usize = 512;

struct EvdevDevice {
    name: &'static str,
    phys: &'static str,
    /// (type, code, value) triples; serialized to 24B records on read.
    events: Vec<(u16, u16, i32)>,
    head: usize,
    /// Last mouse button bitmask emitted (for change detection).
    last_buttons: u8,
}

static DEVICES: Mutex<[EvdevDevice; 2]> = Mutex::new([
    EvdevDevice {
        name: "ZiqaKeyboard",
        phys: "isa0060/serio0/input0",
        events: Vec::new(),
        head: 0,
        last_buttons: 0,
    },
    EvdevDevice {
        name: "ZiqaMouse",
        phys: "isa0060/serio1/input0",
        events: Vec::new(),
        head: 0,
        last_buttons: 0,
    },
]);

fn push_event(idx: usize, ev_type: u16, code: u16, value: i32) {
    let mut devs = DEVICES.lock();
    let dev = &mut devs[idx];
    if dev.events.len() >= MAX_EVENTS {
        dev.events.remove(0);
        if dev.head > 0 {
            dev.head -= 1;
        }
    }
    dev.events.push((ev_type, code, value));
}

fn push_report(idx: usize) {
    push_event(idx, EV_SYN, SYN_REPORT, 0);
}

/// Keyboard key transition: MSC_SCAN + EV_KEY + SYN_REPORT.
/// `keycode` is the evdev KEY_* code (0 = unmapped, event dropped except scan).
pub fn key_transition(evdev_code: u16, scancode: u16, pressed: bool) {
    #[cfg(feature = "drm")]
    {
        use core::sync::atomic::{AtomicU32, Ordering};
        static EVKEY_LOG: AtomicU32 = AtomicU32::new(0);
        let n = EVKEY_LOG.fetch_add(1, Ordering::Relaxed);
        if n < 16 {
            crate::println!(
                "[EVKEY] code={} sc=0x{:x} pressed={}",
                evdev_code,
                scancode,
                pressed as u8
            );
        }
    }
    push_event(0, EV_MSC, MSC_SCAN, scancode as i32);
    if evdev_code != 0 {
        push_event(0, EV_KEY, evdev_code, if pressed { 1 } else { 0 });
    }
    push_report(0);
}

/// Mouse report: REL_X/REL_Y deltas (evdev sign convention: +Y = down),
/// button bitmask (bit0=L, bit1=R, bit2=M, bit3=side, bit4=extra/back,
/// bit5=forward) diffed against the last emitted mask.
pub fn mouse_report(dx: i32, dy: i32, buttons: u8) {
    if dx != 0 {
        push_event(1, EV_REL, REL_X, dx);
    }
    if dy != 0 {
        push_event(1, EV_REL, REL_Y, dy);
    }
    {
        let mut devs = DEVICES.lock();
        let dev = &mut devs[1];
        let changed = dev.last_buttons ^ buttons;
        dev.last_buttons = buttons;
        let map = [
            (0x01, BTN_LEFT),
            (0x02, BTN_RIGHT),
            (0x04, BTN_MIDDLE),
            (0x08, BTN_SIDE),
            (0x10, BTN_EXTRA),
            (0x20, BTN_BACK),
            (0x40, BTN_FORWARD),
        ];
        for (bit, code) in map {
            if changed & bit != 0 {
                dev.events
                    .push((EV_KEY, code, if buttons & bit != 0 { 1 } else { 0 }));
            }
        }
    }
    push_report(1);
}

/// Drain pending events as serialized 24-byte records. Returns bytes written.
/// Number of queued input events for a `/dev/input/event*` path.
/// `None` when the path is not an evdev node. Used by poll/epoll readiness
/// so blocked readers only wake when real input is queued.
pub fn pending_events(path: &str) -> Option<usize> {
    device_index(path).map(|w| {
        let devs = DEVICES.lock();
        devs[w].events.len().saturating_sub(devs[w].head)
    })
}

pub fn read_events(which: usize, buf: &mut [u8]) -> usize {
    let mut devs = DEVICES.lock();
    let dev = &mut devs[which];
    let mut written = 0usize;
    // libinput button debounce / key filtering use event timestamps.
    // Zero timeval made expiry appear tens of seconds in the past
    // ("your system is too slow") and dropped clicks under TCG.
    // wterm31: +250ms still saw −95ms (read→process lag ~345ms).
    // wterm33: +2s left clicks ~2s in the future so debounce held the
    // button until after the smoke script had already typed keys →
    // 0 kbd_focus / 0 [wterm] key and no "too slow". Bias +500ms covers
    // the lag without parking clicks far ahead of MONOTONIC.
    let ms = crate::timer::uptime_ms().saturating_add(500);
    let sec = (ms / 1000) as i64;
    let usec = ((ms % 1000) * 1000) as i64;
    while written + 24 <= buf.len() && dev.head < dev.events.len() {
        let (t, c, v) = dev.events[dev.head];
        dev.head += 1;
        let rec = &mut buf[written..written + 24];
        rec[0..8].copy_from_slice(&sec.to_ne_bytes());
        rec[8..16].copy_from_slice(&usec.to_ne_bytes());
        rec[16..18].copy_from_slice(&t.to_ne_bytes());
        rec[18..20].copy_from_slice(&c.to_ne_bytes());
        rec[20..24].copy_from_slice(&v.to_ne_bytes());
        written += 24;
    }
    if dev.head == dev.events.len() {
        dev.events.clear();
        dev.head = 0;
    }
    written
}

/// Which device index a /dev/input/eventN path maps to.
pub fn device_index(path: &str) -> Option<usize> {
    match path {
        "/dev/input/event0" => Some(0),
        "/dev/input/event1" => Some(1),
        _ => None,
    }
}

// ── pc_keyboard::KeyCode → evdev KEY_* ─────────────────────────────────────

fn keycode_to_evdev(kc: pc_keyboard::KeyCode) -> u16 {
    use pc_keyboard::KeyCode::*;
    match kc {
        Escape => 1,
        Key1 => 2,
        Key2 => 3,
        Key3 => 4,
        Key4 => 5,
        Key5 => 6,
        Key6 => 7,
        Key7 => 8,
        Key8 => 9,
        Key9 => 10,
        Key0 => 11,
        OemMinus => 12,
        OemPlus => 13,
        Backspace => 14,
        Tab => 15,
        Q => 16,
        W => 17,
        E => 18,
        R => 19,
        T => 20,
        Y => 21,
        U => 22,
        I => 23,
        O => 24,
        P => 25,
        Oem4 => 26,
        Oem6 => 27,
        Return => 28,
        LControl => 29,
        A => 30,
        S => 31,
        D => 32,
        F => 33,
        G => 34,
        H => 35,
        J => 36,
        K => 37,
        L => 38,
        Oem1 => 39,
        Oem3 => 40,
        Oem7 => 86,
        Oem8 => 86,
        LShift => 42,
        Oem5 => 43,
        Z => 44,
        X => 45,
        C => 46,
        V => 47,
        B => 48,
        N => 49,
        M => 50,
        OemComma => 51,
        OemPeriod => 52,
        Oem2 => 53,
        RShift => 54,
        NumpadMultiply => 55,
        LAlt => 56,
        Spacebar => 57,
        CapsLock => 58,
        F1 => 59,
        F2 => 60,
        F3 => 61,
        F4 => 62,
        F5 => 63,
        F6 => 64,
        F7 => 65,
        F8 => 66,
        F9 => 67,
        F10 => 68,
        NumpadLock => 69,
        ScrollLock => 70,
        Numpad7 => 71,
        Numpad8 => 72,
        Numpad9 => 73,
        NumpadSubtract => 74,
        Numpad4 => 75,
        Numpad5 => 76,
        Numpad6 => 77,
        NumpadAdd => 78,
        Numpad1 => 79,
        Numpad2 => 80,
        Numpad3 => 81,
        Numpad0 => 82,
        NumpadPeriod => 83,
        F11 => 87,
        F12 => 88,
        NumpadEnter => 96,
        RControl | RControl2 => 97,
        NumpadDivide => 98,
        PrintScreen | SysRq => 99,
        RAltGr | RAlt2 => 100,
        Home => 102,
        ArrowUp => 103,
        PageUp => 104,
        ArrowLeft => 105,
        ArrowRight => 106,
        End => 107,
        ArrowDown => 108,
        PageDown => 109,
        Insert => 110,
        Delete => 111,
        PauseBreak => 119,
        Mute => 113,
        VolumeDown => 114,
        VolumeUp => 115,
        LWin => 125,
        RWin => 126,
        Apps => 139,
        Calculator => 140,
        WWWHome => 150,
        NextTrack => 163,
        Play => 164,
        PrevTrack => 165,
        Stop => 166,
        _ => 0,
    }
}

/// Called from the keyboard driver with a decoded key event.
pub fn keyboard_keycode(kc: pc_keyboard::KeyCode, scancode: u16, pressed: bool) {
    key_transition(keycode_to_evdev(kc), scancode, pressed);
}

// ── EVIOC* ioctl handling ──────────────────────────────────────────────────

const EV_VERSION: u32 = 0x0100_01;

fn name_of(which: usize) -> &'static str {
    DEVICES.lock()[which].name
}

fn phys_of(which: usize) -> &'static str {
    DEVICES.lock()[which].phys
}

/// Capability bitmap for EVIOCGBIT. `ev` is the event-type index.
/// Returns the bitmap bytes (bit i of the type's code space).
fn evbit_bitmap(which: usize, ev: u32, out: &mut Vec<u8>) {
    out.clear();
    // EVIOCGBIT(0) is special: it returns the bitmap of supported event
    // TYPES (bit per EV_*), not a code bitmap. libevdev stores it in
    // dev->bits and tests bit_is_set(bits, EV_REP) etc.
    if ev == 0 {
        out.resize(8, 0u8);
        let types: &[u16] = match which {
            0 => &[EV_SYN, EV_KEY, EV_MSC, EV_LED, EV_SND, EV_REP],
            1 => &[EV_SYN, EV_KEY, EV_REL],
            _ => &[],
        };
        for &t in types {
            out[(t / 8) as usize] |= 1 << (t % 8);
        }
        return;
    }
    let need = match ev {
        // EV_KEY(1): keyboard needs bits up to KEY_MAX(~0x2ff=767) → 96B;
        // mouse needs BTN_* up to BTN_TOUCH(0x14a=330) → 42B.
        1 => {
            if which == 0 {
                96
            } else {
                42
            }
        }
        // EV_REL(2): REL_X..REL_MISC (0..9) → 2B
        2 => {
            if which == 1 {
                2
            } else {
                0
            }
        }
        // EV_ABS(3): none
        3 => 0,
        // EV_MSC(4): MSC_SCAN=4 → 1B (bit4)
        4 => {
            if which == 0 {
                1
            } else {
                0
            }
        }
        // EV_SW(5): SW_LID etc — none
        5 => 0,
        // EV_LED(0x11): LED_NUML=0,CAPSL=1,SCROLLL=2 → 1B
        0x11 => {
            if which == 0 {
                1
            } else {
                0
            }
        }
        // EV_SND(0x12): SND_CLICK=0 → 1B
        0x12 => {
            if which == 0 {
                1
            } else {
                0
            }
        }
        // EV_REP(0x14): REP_DELAY=0,REP_PERIOD=1 → 1B
        0x14 => {
            if which == 0 {
                1
            } else {
                0
            }
        }
        _ => 0,
    };
    out.resize(need, 0u8);
    if need == 0 {
        return;
    }
    match (which, ev) {
        (0, 0) => {
            out[0] = 0b0000_1111; // SYN_REPORT..SYN_DROPPED
        }
        (0, 1) => {
            // Keyboard: standard PC key range 1..=0x7f covers letters,
            // digits, F-keys, arrows, nav, keypad, modifiers. Media keys
            // live above 0x7f — set those individually.
            for code in 1u32..=0x7f {
                out[(code / 8) as usize] |= 1 << (code % 8);
            }
            for code in [0x8bu32, 0x8c, 0x96, 0xa3, 0xa4, 0xa5, 0xa6] {
                out[(code / 8) as usize] |= 1 << (code % 8);
            }
        }
        (1, 1) => {
            // Mouse buttons BTN_LEFT(0x110)..BTN_BACK(0x116)
            for code in 0x110u32..=0x116 {
                out[(code / 8) as usize] |= 1 << (code % 8);
            }
            out[(0x14a / 8) as usize] |= 1 << (0x14a % 8); // BTN_TOUCH
        }
        (1, 2) => {
            // REL_X=0,REL_Y=1,REL_WHEEL=8
            out[0] = 0b0000_0011;
            out[1] = 0b0000_0001;
        }
        (0, 4) => out[0] = 1 << (MSC_SCAN % 8), // MSC_SCAN=4 → byte0 bit4
        (0, 0x11) => out[0] = 0b0000_0111,      // LED_NUML/CAPSL/SCROLLL
        (0, 0x12) => out[0] = 0x01,             // SND_CLICK
        (0, 0x14) => out[0] = 0b0000_0011,      // REP_DELAY/REP_PERIOD
        _ => {}
    }
}

fn write_to_user(ptr: u64, bytes: &[u8]) -> Result<i64, &'static str> {
    if ptr == 0 {
        return Ok(0);
    }
    crate::abi::usercopy::UserSliceWo::wo(ptr, bytes.len())
        .map_err(|_| "EFAULT: bad evdev ioctl buffer")?
        .copy_from_slice(bytes)
        .map_err(|_| "EFAULT: evdev ioctl copy failed")?;
    Ok(0)
}

fn read_from_user(ptr: u64, len: usize) -> Result<Vec<u8>, &'static str> {
    let mut buf = alloc::vec![0u8; len];
    crate::abi::usercopy::UserSliceRo::ro(ptr, len)
        .map_err(|_| "EFAULT: bad evdev ioctl arg")?
        .copy_to_slice(&mut buf)
        .map_err(|_| "EFAULT: evdev ioctl read failed")?;
    Ok(buf)
}

/// Handle EVIOC* ioctl. `which` selects the device.
pub fn handle_ioctl(which: usize, cmd: u64, arg: u64) -> Result<i64, &'static str> {
    let cmd32 = cmd & 0xFFFF_FFFF;
    let nr = cmd32 & 0xFF;
    let dir = (cmd32 >> 30) & 3;
    let size = ((cmd32 >> 16) & 0x3FFF) as usize;
    let _ = dir;

    match nr {
        0x01 => {
            // EVIOCGVERSION
            write_to_user(arg, &EV_VERSION.to_ne_bytes())
        }
        0x02 => {
            // EVIOCGID → struct input_id { u16 bustype, vendor, product, version }
            // BUS_VIRTUAL = 0x06
            let id = [0x06u16, 0x1af4, 0x0001, 0x0001];
            let mut b = [0u8; 8];
            for (i, v) in id.iter().enumerate() {
                b[i * 2..i * 2 + 2].copy_from_slice(&v.to_ne_bytes());
            }
            write_to_user(arg, &b)
        }
        0x03 => {
            // EVIOCGREP / EVIOCSREP → int[2] {delay, period}; report 0s.
            write_to_user(arg, &[0u8; 8])
        }
        0x06 => {
            // EVIOCGNAME(len)
            let name = name_of(which).as_bytes();
            let mut out = alloc::vec![0u8; size.max(name.len() + 1).min(256)];
            let n = name.len().min(out.len().saturating_sub(1));
            out[..n].copy_from_slice(&name[..n]);
            out.truncate(n + 1);
            write_to_user(arg, &out)
        }
        0x07 => {
            // EVIOCGPHYS(len)
            let phys = phys_of(which).as_bytes();
            let mut out = alloc::vec![0u8; size.max(phys.len() + 1).min(256)];
            let n = phys.len().min(out.len().saturating_sub(1));
            out[..n].copy_from_slice(&phys[..n]);
            out.truncate(n + 1);
            write_to_user(arg, &out)
        }
        0x08 => {
            // EVIOCGUNIQ(len) → empty string
            write_to_user(arg, &alloc::vec![0u8; size.max(1).min(256)])
        }
        0x09 => {
            // EVIOCGPROP(len) → INPUT_PROP bitmap; none → zeros
            write_to_user(arg, &alloc::vec![0u8; size.max(1).min(256)])
        }
        0x18 => {
            // EVIOCGKEY(len) → global key state bitmap; all released → zeros
            write_to_user(arg, &alloc::vec![0u8; size.max(1).min(256)])
        }
        0x19 | 0x1a | 0x1b => {
            // EVIOCGLED / EVIOCGSND / EVIOCGSW → zeros
            write_to_user(arg, &alloc::vec![0u8; size.max(1).min(256)])
        }
        0x20..=0x3f => {
            // EVIOCGBIT(ev, len): nr = 0x20 + evtype (ev up to ~0x17)
            let ev = nr - 0x20;
            let mut bm = Vec::new();
            evbit_bitmap(which, ev as u32, &mut bm);
            bm.truncate(size.max(1).min(256));
            while bm.len() < size.min(256) {
                bm.push(0);
            }
            write_to_user(arg, &bm)
        }
        0x90 => {
            // EVIOCGRAB — accept (single client anyway)
            Ok(0)
        }
        0x91 => Ok(0), // EVIOCREVOKE
        0xa0 => Ok(0), // EVIOCSCLOCKID
        _ => Err("ENOTTY: unsupported evdev ioctl"),
    }
}
