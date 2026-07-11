//! YOU Shell kernel checkpoint — live PS/2 mouse input.
//!
//! Borrows the existing BGA framebuffer mapping and lets `you-shell-core`
//! render continuously, feeding absolute cursor positions from the
//! boot-initialized PS/2 mouse driver. Motion only — no clicks, no apps,
//! no scheduler integration, no Orbital/syscall path.

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use you_shell_core::shell::Shell;
use you_shell_core::{
    DisplayBackend, EVENT_MOUSE_BTN, EVENT_MOUSE_MOVE, InputBackend, MOUSE_BTN_LEFT,
    MOUSE_BTN_RIGHT, TimeBackend, ZiqaInputEvent,
};

static SHELL_FONT: &[u8] = include_bytes!("../third_party/orbclient/res/unifont.font");

struct BgaDisplay {
    /// Live BGA scanout (phys-offset-mapped BAR0). Only written in `present()`.
    ptr: *mut u32,
    width: u32,
    height: u32,
    pixels: usize,
    /// Off-screen backbuffer the shell renders into each frame. `present()`
    /// blits it to `ptr` in one pass so the scanout is never read mid-redraw.
    backbuffer: Vec<u32>,
}

impl DisplayBackend for BgaDisplay {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn framebuffer_mut(&mut self) -> &mut [u32] {
        // Render into the off-screen backbuffer — never the live scanout.
        self.backbuffer.as_mut_slice()
    }

    fn present(&mut self) {
        // Single full-frame blit to the live scanout. This is now the *only*
        // place `ptr` is written, so the scanout is never sampled mid-clear
        // (the top-to-bottom tear proven in the diagnosis). No vblank/hardware
        // sync: QEMU's BGA/stdvga exposes no usable vblank IRQ, and one copy
        // pass is sufficient to defeat the specific mid-redraw tear.
        //
        // SAFETY: `ptr` is the phys-offset-mapped BGA scanout (`width*height`
        // u32, validated at init). `backbuffer` is a distinct heap allocation,
        // so source and destination never overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(self.backbuffer.as_ptr(), self.ptr, self.pixels);
        }
    }
}

/// Reads absolute cursor position from the boot-initialized PS/2 mouse driver
/// (`drivers::ps2_mouse`) and emits `EVENT_MOUSE_MOVE` events for you-shell-core.
/// Motion only — button state is intentionally ignored for this checkpoint.
struct Ps2MouseInput {
    last_x: i32,
    last_y: i32,
    moves: u32,
    last_left: bool,
    last_right: bool,
    btn_events: u32,
}

impl Ps2MouseInput {
    fn new() -> Self {
        let (x, y) = crate::drivers::ps2_mouse::get_mouse_pos();
        let (left, right) = crate::drivers::ps2_mouse::get_mouse_buttons();
        Self {
            last_x: x,
            last_y: y,
            moves: 0,
            last_left: left,
            last_right: right,
            btn_events: 0,
        }
    }
}

impl InputBackend for Ps2MouseInput {
    fn poll_events(&mut self) -> Vec<ZiqaInputEvent> {
        let (x, y) = crate::drivers::ps2_mouse::get_mouse_pos();
        let (left, right) = crate::drivers::ps2_mouse::get_mouse_buttons();
        let mut events = Vec::new();

        // Motion.
        if x != self.last_x || y != self.last_y {
            let dx = x - self.last_x;
            let dy = y - self.last_y;
            self.last_x = x;
            self.last_y = y;
            self.moves = self.moves.wrapping_add(1);
            // ponytail: sample every 30th move so logging never floods the hot path.
            if self.moves % 30 == 0 {
                crate::println!(
                    "[INPUT] move #{} dx={} dy={} -> x={} y={}",
                    self.moves, dx, dy, x, y
                );
            }
            events.push(ZiqaInputEvent {
                kind: EVENT_MOUSE_MOVE,
                code: 0,
                a: x as i64,
                b: y as i64,
                c: 0,
                timestamp_ns: 0,
            });
        }

        // Button press/release. Emits EVENT_MOUSE_BTN transitions in the exact
        // shape the host's `mouse_btn_ev` produces and the shell consumes
        // (code = MOUSE_BTN_*, a/b = cursor pos, c = 1 press / 0 release). Shell
        // focus/drag reacts only to MOUSE_BTN_LEFT; RIGHT is wired for parity +
        // logging. Transitions are inherently rare (one per click), so every
        // transition is logged — no per-frame flood.
        if left != self.last_left {
            self.last_left = left;
            self.btn_events = self.btn_events.wrapping_add(1);
            crate::println!(
                "[INPUT] btn #{} LEFT {} (x={} y={})",
                self.btn_events,
                if left { "press" } else { "release" },
                x,
                y
            );
            events.push(ZiqaInputEvent {
                kind: EVENT_MOUSE_BTN,
                code: MOUSE_BTN_LEFT,
                a: x as i64,
                b: y as i64,
                c: left as i64,
                timestamp_ns: 0,
            });
        }
        if right != self.last_right {
            self.last_right = right;
            self.btn_events = self.btn_events.wrapping_add(1);
            crate::println!(
                "[INPUT] btn #{} RIGHT {} (x={} y={})",
                self.btn_events,
                if right { "press" } else { "release" },
                x,
                y
            );
            events.push(ZiqaInputEvent {
                kind: EVENT_MOUSE_BTN,
                code: MOUSE_BTN_RIGHT,
                a: x as i64,
                b: y as i64,
                c: right as i64,
                timestamp_ns: 0,
            });
        }

        events
    }
}

struct FixedTime;

impl TimeBackend for FixedTime {
    fn now_ns(&self) -> u64 {
        crate::timer::uptime_ms().saturating_mul(1_000_000)
    }
}

pub fn run_shell_loop() {
    crate::drivers::fb_console::GPU_CONSOLE_ACTIVE.store(false, Ordering::SeqCst);
    crate::println!("[KERNEL_CHECKPOINT] you-shell-core render start");

    let Some((fb_virt, width, height, bpp)) = crate::drivers::framebuffer::get_bga_fb_info() else {
        crate::println!("[KERNEL_CHECKPOINT] BGA framebuffer unavailable");
        return;
    };

    if bpp != 32 {
        crate::println!("[KERNEL_CHECKPOINT] unsupported BGA bpp {}", bpp);
        return;
    }

    let Some(pixels) = (width as usize).checked_mul(height as usize) else {
        crate::println!(
            "[KERNEL_CHECKPOINT] invalid BGA dimensions {}x{}",
            width,
            height
        );
        return;
    };

    let mut display = BgaDisplay {
        ptr: fb_virt as *mut u32,
        width,
        height,
        pixels,
        backbuffer: vec![0u32; pixels],
    };
    let mut input = Ps2MouseInput::new();
    let time = FixedTime;
    let mut shell = Shell::new(width, height, SHELL_FONT);
    crate::println!(
        "[KERNEL_CHECKPOINT] BgaDisplay {}x{} ({} bpp), Shell::new({},{})",
        display.width(),
        display.height(),
        bpp,
        width,
        height
    );

    crate::println!("[KERNEL_CHECKPOINT] entering continuous input loop (PS/2 mouse)");
    let mut frames: u32 = 0;
    // ponytail: FPS probe — uptime_ms() is a read-only counter read, so this
    // touches no timer/scheduler code, only this checkpoint file.
    let mut fps_window: u32 = 0;
    let mut last_fps_ms: u64 = crate::timer::uptime_ms();
    loop {
        shell.run_frame(&mut display, &mut input, &time);
        frames = frames.wrapping_add(1);
        fps_window = fps_window.wrapping_add(1);
        // ponytail: liveness heartbeat every ~300 frames (~3s @100Hz hlt-wake)
        // so serial proves the loop stays alive across the observation window.
        if frames % 300 == 0 {
            let (mx, my) = crate::drivers::ps2_mouse::get_mouse_pos();
            crate::println!("[LOOP] frame={} mouse=({},{})", frames, mx, my);
        }
        // FPS once per wall-clock second.
        let now_ms = crate::timer::uptime_ms();
        let elapsed = now_ms.saturating_sub(last_fps_ms);
        if elapsed >= 1000 {
            crate::println!(
                "[FPS] {} frames / {} ms = {} fps (total {})",
                fps_window,
                elapsed,
                fps_window as u64 * 1000 / elapsed,
                frames
            );
            fps_window = 0;
            last_fps_ms = now_ms;
        }
        // hlt paces the loop to the next IRQ (timer tick / mouse); no scheduler
        // yield for this checkpoint.
        x86_64::instructions::hlt();
    }
}
