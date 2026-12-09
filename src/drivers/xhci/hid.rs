//! USB HID boot keyboard & mouse -> ZiqaKernel input.
//!
//! Ported from ferrite `kernel/src/usb/hid.rs` (commit c763556). Reports are
//! decoded in the interrupt-IN completion callback and fanned out to:
//!   - `drivers::evdev` (Linux evdev KEY_*/REL_* for userspace/libinput)
//!   - `drivers::keyboard` byte buffers (kernel shell / compositor input)
//!
//! The HID usage -> evdev KEY_* table is Linux's `hid-input.c` mapping; the
//! byte feed uses a compact US-layout ASCII table covering the keys the
//! kernel console actually consumes.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use super::{EP_INTR_IN, Xhci};

// ── HID usage (page 0x07) -> evdev KEY_* (linux/input-event-codes.h) ────────
static HID_TO_KEY: [u16; 128] = [
    0, 0, 0, 0, 30, 48, 46, 32, // 0x00..0x07
    18, 33, 34, 35, 23, 36, 37, 38, // 0x08..0x0F
    50, 49, 24, 25, 16, 19, 31, 20, // 0x10..0x17
    22, 47, 17, 45, 21, 44, 2, 3, // 0x18..0x1F
    4, 5, 6, 7, 8, 9, 10, 11, // 0x20..0x27
    28, 1, 14, 15, 57, 12, 13, 26, // 0x28..0x2F
    27, 43, 43, 39, 40, 41, 51, 52, // 0x30..0x37
    53, 58, 59, 60, 61, 62, 63, 64, // 0x38..0x3F
    65, 66, 67, 68, 87, 88, 99, 70, // 0x40..0x47
    119, 110, 102, 104, 111, 107, 109, 106, // 0x48..0x4F
    105, 108, 103, 69, 98, 55, 74, 78, // 0x50..0x57
    96, 79, 80, 81, 75, 76, 77, 71, // 0x58..0x5F
    72, 73, 82, 83, 86, 127, 116, 117, // 0x60..0x67
    183, 184, 185, 186, 187, 188, 189, 190, // 0x68..0x6F
    191, 192, 193, 194, 0, 0, 0, 0, // 0x70..0x77
    0, 0, 0, 0, 0, 0, 0, 0, // 0x78..0x7F
];

/// HID modifier byte bit -> evdev KEY_* (LCtrl, LShift, LAlt, LMeta, RCtrl, RShift, RAlt, RMeta).
static MOD_KEYS: [u16; 8] = [29, 42, 56, 125, 97, 54, 100, 126];

// Arrow/special keys that produce no ASCII but must reach the console as
// Ziqa's extended key codes (same codes ps2_mouse/keyboard use: 0x80+).
fn usage_to_console_ext(usage: u8) -> Option<u8> {
    Some(match usage {
        0x4f => 0x83, // Right
        0x50 => 0x82, // Left
        0x51 => 0x81, // Down
        0x52 => 0x80, // Up
        0x4a => 0x84, // Home
        0x4d => 0x85, // End
        0x4b => 0x86, // PageUp
        0x4e => 0x87, // PageDown
        0x4c => 0x88, // Delete
        _ => return None,
    })
}

enum HidKind {
    Keyboard { prev: [u8; 8], caps: bool },
    Mouse { prev_btns: u8 },
}

struct HidInst {
    slot: u8,
    dci: u8,
    kind: HidKind,
}

static HIDS: Mutex<Vec<HidInst>> = Mutex::new(Vec::new());

/// HID usage -> ASCII byte for the kernel console, honoring shift/ctrl/alt.
/// Returns None for keys with no console meaning.
fn hid_to_byte(usage: u8, mods: u8, caps: bool) -> Option<u8> {
    let shift = mods & 0x22 != 0; // LShift | RShift
    let ctrl = mods & 0x11 != 0; // LCtrl | RCtrl
    let alt = mods & 0x44 != 0; // LAlt | RAlt
    let _ = alt; // AltGr combos are out of scope for the console byte path

    let ch: Option<u8> = match usage {
        0x28 => Some(b'\r'), // Enter
        0x29 => Some(0x1b),  // Esc
        0x2a => Some(0x7f),  // Backspace
        0x2b => Some(b'\t'), // Tab
        0x2c => {
            if ctrl {
                None
            } else {
                Some(b' ')
            }
        }
        0x2d => {
            if ctrl {
                Some(0x1f)
            } else if shift {
                Some(b'_')
            } else {
                Some(b'-')
            }
        }
        0x2e => Some(if shift { b'+' } else { b'=' }),
        0x2f => {
            if ctrl {
                Some(0x1b)
            } else if shift {
                Some(b'{')
            } else {
                Some(b'[')
            }
        }
        0x30 => {
            if ctrl {
                Some(0x1d)
            } else if shift {
                Some(b'}')
            } else {
                Some(b']')
            }
        }
        0x31 | 0x32 => {
            if ctrl {
                Some(0x1c)
            } else if shift {
                Some(b'|')
            } else {
                Some(b'\\')
            }
        }
        0x33 => Some(if shift { b':' } else { b';' }),
        0x34 => Some(if shift { b'"' } else { b'\'' }),
        0x35 => Some(if shift { b'~' } else { b'`' }),
        0x36 => Some(if shift { b'<' } else { b',' }),
        0x37 => Some(if shift { b'>' } else { b'.' }),
        0x38 => Some(if shift { b'?' } else { b'/' }),
        0x04..=0x1d => {
            let base = b'a' + (usage - 0x04);
            if ctrl {
                Some(usage - 0x03) // Ctrl-A=1 .. Ctrl-Z=26
            } else if shift ^ caps {
                Some(base - 32)
            } else {
                Some(base)
            }
        }
        0x1e..=0x27 => {
            const UNSH: [u8; 10] = *b"1234567890";
            const SHFT: [u8; 10] = *b"!@#$%^&*()";
            let i = (usage - 0x1e) as usize;
            Some(if shift { SHFT[i] } else { UNSH[i] })
        }
        0x54 => Some(b'/'),
        0x55 => Some(b'*'),
        0x56 => Some(b'-'),
        0x57 => Some(b'+'),
        0x59..=0x61 => Some(b'1' + (usage - 0x59)),
        0x62 => Some(b'0'),
        0x63 => Some(b'.'),
        _ => usage_to_console_ext(usage),
    };
    ch
}

fn push_console_byte(b: u8) {
    // Same destination the PS/2 path uses for decoded keys.
    crate::drivers::keyboard::push_raw_byte(b);
}

fn on_hid_report(slot: u8, dci: u8, data: &[u8]) {
    let mut hids = HIDS.lock();
    let Some(h) = hids.iter_mut().find(|x| x.slot == slot && x.dci == dci) else {
        return;
    };
    match &mut h.kind {
        HidKind::Keyboard { prev, caps } => {
            if data.len() < 8 {
                return;
            }
            let mut cur = [0u8; 8];
            cur.copy_from_slice(&data[..8]);
            // Ignore phantom "all keys pressed" rollover reports.
            if cur[2] == 1 && cur[3] == 1 {
                return;
            }
            // Modifier transitions -> evdev KEY_* for the modifier keys.
            let mod_diff = cur[0] ^ prev[0];
            for bit in 0..8 {
                if mod_diff & (1 << bit) != 0 {
                    let pressed = cur[0] & (1 << bit) != 0;
                    crate::drivers::evdev::key_transition(MOD_KEYS[bit], 0, pressed);
                }
            }
            // Released keys (in prev, not in cur).
            for &old_k in &prev[2..8] {
                if old_k >= 4 && (old_k as usize) < HID_TO_KEY.len() && !cur[2..8].contains(&old_k)
                {
                    let code = HID_TO_KEY[old_k as usize];
                    if code != 0 {
                        crate::drivers::evdev::key_transition(code, old_k as u16, false);
                    }
                    // Console sees the release only through modifier state; the
                    // byte path is make-only, matching push_scancode behaviour.
                }
            }
            // Newly pressed keys.
            for &new_k in &cur[2..8] {
                if new_k >= 4 && (new_k as usize) < HID_TO_KEY.len() && !prev[2..8].contains(&new_k)
                {
                    if new_k == 0x39 {
                        *caps = !*caps; // CapsLock toggle
                    }
                    let code = HID_TO_KEY[new_k as usize];
                    if code != 0 {
                        crate::drivers::evdev::key_transition(code, new_k as u16, true);
                    }
                    if let Some(b) = hid_to_byte(new_k, cur[0], *caps) {
                        push_console_byte(b);
                    }
                }
            }
            *prev = cur;
        }
        HidKind::Mouse { prev_btns } => {
            if data.len() < 3 {
                return;
            }
            let btns = data[0];
            let dx = data[1] as i8;
            let dy = data[2] as i8;
            // ps2_mouse::apply_usb_report owns the whole downstream path:
            // evdev REL_X/REL_Y + BTN_*, MOUSE_STATE (compositor cursor),
            // and the button-bit remap for side buttons.
            if *prev_btns != btns || dx != 0 || dy != 0 {
                crate::drivers::ps2_mouse::apply_usb_report(btns, dx, dy);
                *prev_btns = btns;
            }
        }
    }
}

/// Attach a HID interface: configure the interrupt-IN endpoint and arm the
/// report pump. `protocol` 1 = keyboard, 2 = mouse.
pub fn attach(
    xhci: &Arc<Xhci>,
    slot: u8,
    _port: u8,
    speed: u8,
    _vid: u16,
    _pid: u16,
    name: String,
    iface_num: u8,
    subclass: u8,
    protocol: u8,
    ep_addr: u8,
    max_pkt: u16,
    interval: u8,
) {
    if protocol != 1 && protocol != 2 {
        return;
    }
    let ep_num = ep_addr & 0x0f;
    let dci = ep_num * 2 + 1; // Interrupt IN

    // Boot protocol gives a fixed 8-byte keyboard / 3-4 byte mouse report.
    if subclass == 1 {
        let setup_proto = [0x21, 0x0B, 0x00, 0x00, iface_num, 0x00, 0x00, 0x00]; // SET_PROTOCOL(0)
        let _ = xhci.control_xfer(slot, setup_proto, false, &mut []);
    }
    // SET_IDLE(0): only report on state change.
    let setup_idle = [0x21, 0x0A, 0x00, 0x00, iface_num, 0x00, 0x00, 0x00];
    let _ = xhci.control_xfer(slot, setup_idle, false, &mut []);

    if !xhci.configure_endpoint(slot, dci, EP_INTR_IN, max_pkt.max(8), interval, speed) {
        crate::println!(
            "usb-hid: configure_endpoint failed on slot {} ep {:#x}",
            slot,
            ep_addr
        );
        return;
    }

    let kind = if protocol == 1 {
        HidKind::Keyboard {
            prev: [0; 8],
            caps: false,
        }
    } else {
        HidKind::Mouse { prev_btns: 0 }
    };
    HIDS.lock().push(HidInst { slot, dci, kind });
    xhci.start_intr_in(slot, dci, max_pkt.min(64).max(8), on_hid_report);
    crate::println!("usb-hid: {} on slot {} intf {}", name, slot, iface_num);
}
