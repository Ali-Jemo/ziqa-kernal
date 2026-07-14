//! Headless visual smoke test: render one real frame (with `orbclient::FONT`)
//! into a memory buffer and assert pixel-level properties that prove the
//! kernel-desktop parity actually drew — text, gradient, nucleus, dock icons.
//! Run: `cargo run -p you-shell-host --example render_check`

use std::time::{SystemTime, UNIX_EPOCH};

use you_shell_core::shell::Shell;
use you_shell_core::theme;
use you_shell_core::{DisplayBackend, InputBackend, TimeBackend, ZiqaInputEvent};

const W: u32 = 1024;
const H: u32 = 768;

struct MemDisplay {
    fb: Vec<u32>,
}
impl DisplayBackend for MemDisplay {
    fn width(&self) -> u32 {
        W
    }
    fn height(&self) -> u32 {
        H
    }
    fn framebuffer_mut(&mut self) -> &mut [u32] {
        &mut self.fb
    }
    fn present(&mut self) {}
}

struct MemInput;
impl InputBackend for MemInput {
    fn poll_events(&mut self) -> Vec<ZiqaInputEvent> {
        Vec::new()
    }
}

struct MemTime;
impl TimeBackend for MemTime {
    fn now_ns(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }
}

fn count_color(fb: &[u32], color: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> u32 {
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if fb[(y * W + x) as usize] == color {
                n += 1;
            }
        }
    }
    n
}

fn main() {
    let mut display = MemDisplay {
        fb: vec![0u32; (W * H) as usize],
    };
    let time = MemTime;
    let mut shell = Shell::new(W, H, orbclient::FONT);
    // Render one frame with the cursor centered over the focused window.
    shell.run_frame(&mut display, &mut MemInput, &time);

    let fb = &display.fb;
    let rail_text = count_color(fb, theme::TEXT, 24, 8, 140, 24);
    let bg_top = fb[0];
    let bg_bottom = fb[((H - 1) * W) as usize];
    let cursor_field = count_color(
        fb,
        theme::CURSOR_FIELD_STRONG,
        W / 2 - 40,
        H / 2 - 40,
        W / 2 + 40,
        H / 2 + 40,
    );
    let dock_icon = count_color(fb, theme::ICON_TERMINAL, 0, H - 80, W, H);
    let dock_settings = count_color(fb, theme::ICON_SETTINGS, 0, H - 80, W, H);
    let focused_body = count_color(fb, theme::WINDOW_BG_FOCUS, 0, 0, W, H);
    let close_btn = count_color(fb, theme::BTN_CLOSE, 0, 0, W, H);

    println!("rail_text_pixels={rail_text}");
    println!("bg_top=0x{bg_top:08X} bg_bottom=0x{bg_bottom:08X}");
    println!("cursor_field_pixels={cursor_field}");
    println!("dock_terminal_pixels={dock_icon}");
    println!("dock_settings_pixels={dock_settings}");
    println!("focused_body_pixels={focused_body}");
    println!("close_btn_pixels={close_btn}");

    assert!(rail_text > 20, "top rail 'ZiqaOS' text should be drawn");
    assert!(
        bg_top != bg_bottom,
        "background gradient should vary top vs bottom"
    );
    assert!(cursor_field > 0, "centered hover cursor should be drawn");
    assert!(dock_icon > 20, "dock Terminal icon should be drawn");
    assert!(dock_settings > 20, "dock Settings icon should be drawn");
    assert!(
        focused_body > 200,
        "focused window body should use focus color"
    );
    assert!(close_btn > 0, "window close button should be drawn");
    println!("OK: kernel-desktop parity + sprint2 rendered");
}
