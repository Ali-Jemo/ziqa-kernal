//! YOU Shell kernel checkpoint — live PS/2 input.
//!
//! Borrows the existing BGA framebuffer mapping and lets `you-shell-core`
//! render continuously, feeding keyboard, absolute cursor, and button events
//! from the boot-initialized PS/2 drivers. No scheduler integration or
//! Orbital/syscall path.

use alloc::vec;
use alloc::vec::Vec;
use core::arch::x86_64::_rdtsc;
use core::sync::atomic::Ordering;
use pc_keyboard::KeyCode;
use you_shell_core::shell::Shell;
use you_shell_core::{
    DisplayBackend, EVENT_KEY, EVENT_MOUSE_BTN, EVENT_MOUSE_MOVE, InputBackend, MOUSE_BTN_LEFT,
    MOUSE_BTN_RIGHT, SCANCODE_H, SCANCODE_J, SCANCODE_K, SCANCODE_L, SCANCODE_LEFT_GUI,
    SCANCODE_NUM_1, SCANCODE_SPACE, SCANCODE_TAB, TimeBackend, ZiqaInputEvent,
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
    present_calls: u64,
    copy_sample_calls: u64,
    copy_total_cycles: u64,
    copy_max_cycles: u64,
    rate_window_calls: u64,
    last_rate_ms: u64,
    last_rate_cycles: u64,
    tsc_per_us_est: u64,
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
        let start_cycles = unsafe { _rdtsc() };
        unsafe {
            core::ptr::copy_nonoverlapping(self.backbuffer.as_ptr(), self.ptr, self.pixels);
        }
        let end_cycles = unsafe { _rdtsc() };
        let copy_cycles = end_cycles.wrapping_sub(start_cycles);

        self.present_calls = self.present_calls.wrapping_add(1);
        self.copy_sample_calls = self.copy_sample_calls.wrapping_add(1);
        self.copy_total_cycles = self.copy_total_cycles.wrapping_add(copy_cycles);
        self.copy_max_cycles = self.copy_max_cycles.max(copy_cycles);
        self.rate_window_calls = self.rate_window_calls.wrapping_add(1);

        let now_ms = crate::timer::uptime_ms();
        let elapsed_ms = now_ms.saturating_sub(self.last_rate_ms);
        if elapsed_ms >= 1000 {
            let elapsed_cycles = end_cycles.wrapping_sub(self.last_rate_cycles);
            let estimated = elapsed_cycles / elapsed_ms.saturating_mul(1000).max(1);
            if estimated > 0 {
                self.tsc_per_us_est = estimated;
            }
            let per_sec = self.rate_window_calls.saturating_mul(1000) / elapsed_ms;
            let redundant_pct = if per_sec > 60 {
                (per_sec - 60) * 100 / per_sec
            } else {
                0
            };
            crate::println!(
                "[PRESENT_RATE] calls={} window={} / {}ms = {}/s redundant_vs_60hz={}%",
                self.present_calls,
                self.rate_window_calls,
                elapsed_ms,
                per_sec,
                redundant_pct
            );
            self.rate_window_calls = 0;
            self.last_rate_ms = now_ms;
            self.last_rate_cycles = end_cycles;
        }

        if self.copy_sample_calls >= 100 {
            let tsc_per_us = self.tsc_per_us_est.max(1);
            let avg_cycles = self.copy_total_cycles / self.copy_sample_calls;
            let avg_us = avg_cycles / tsc_per_us;
            let max_us = self.copy_max_cycles / tsc_per_us;
            crate::println!(
                "[PRESENT_COPY] calls={} sample={} {}x{} pixels={} avg={}cyc/{}us max={}cyc/{}us",
                self.present_calls,
                self.copy_sample_calls,
                self.width,
                self.height,
                self.pixels,
                avg_cycles,
                avg_us,
                self.copy_max_cycles,
                max_us
            );
            self.copy_sample_calls = 0;
            self.copy_total_cycles = 0;
            self.copy_max_cycles = 0;
        }
    }
}

/// Adapts the boot-initialized PS/2 keyboard and mouse drivers to
/// `you-shell-core` input events.
struct Ps2MouseInput {
    last_x: i32,
    last_y: i32,
    moves: u32,
    last_left: bool,
    last_right: bool,
    last_super: bool,
    btn_events: u32,
}

impl Ps2MouseInput {
    fn new() -> Self {
        let (x, y) = crate::drivers::ps2_mouse::get_mouse_pos();
        let (left, right) = crate::drivers::ps2_mouse::get_mouse_buttons();
        let last_super = crate::drivers::keyboard::get_compositor_mods()
            & crate::drivers::keyboard::MOD_SUPER
            != 0;
        Self {
            last_x: x,
            last_y: y,
            moves: 0,
            last_left: left,
            last_right: right,
            last_super,
            btn_events: 0,
        }
    }
}

fn shell_scancode(keycode: u8) -> Option<i64> {
    let first_digit = KeyCode::Key1 as u8;
    let last_digit = KeyCode::Key0 as u8;
    if keycode >= first_digit && keycode <= last_digit {
        return Some(SCANCODE_NUM_1 + i64::from(keycode - first_digit));
    }

    match keycode {
        code if code == KeyCode::Tab as u8 => Some(SCANCODE_TAB),
        code if code == KeyCode::H as u8 => Some(SCANCODE_H),
        code if code == KeyCode::J as u8 => Some(SCANCODE_J),
        code if code == KeyCode::K as u8 => Some(SCANCODE_K),
        code if code == KeyCode::L as u8 => Some(SCANCODE_L),
        code if code == KeyCode::Spacebar as u8 => Some(SCANCODE_SPACE),
        _ => None,
    }
}

fn key_event(scancode: i64, down: bool) -> ZiqaInputEvent {
    ZiqaInputEvent {
        kind: EVENT_KEY,
        code: scancode,
        a: scancode,
        b: down as i64,
        c: 0,
        timestamp_ns: crate::timer::uptime_ms().saturating_mul(1_000_000),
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
                    self.moves,
                    dx,
                    dy,
                    x,
                    y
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

        // The keyboard ISR stores the latest physical key plus modifier state.
        // Replay the modifier transition before the key so Super+<key> remains
        // ordered even when both arrive between two 60 Hz frames.
        let packed = crate::drivers::keyboard::poll_compositor_key();
        if packed != 0 {
            let mods = ((packed >> 8) & 0xFF) as u8;
            let event_super = mods & crate::drivers::keyboard::MOD_SUPER != 0;
            if event_super != self.last_super {
                self.last_super = event_super;
                events.push(key_event(SCANCODE_LEFT_GUI, event_super));
            }

            let keycode = (packed & 0xFF) as u8;
            if let Some(scancode) = shell_scancode(keycode) {
                crate::println!("[INPUT] key scancode={} down=true", scancode);
                events.push(key_event(scancode, true));
            }
        }

        let current_super = crate::drivers::keyboard::get_compositor_mods()
            & crate::drivers::keyboard::MOD_SUPER
            != 0;
        if current_super != self.last_super {
            self.last_super = current_super;
            events.push(key_event(SCANCODE_LEFT_GUI, current_super));
        }

        events
    }
}
fn run_bg_shell(_arg: *const ()) {
    let mut shell = crate::shell::Shell::new();
    shell.run();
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

    let now_ms = crate::timer::uptime_ms();
    let mut display = BgaDisplay {
        ptr: fb_virt as *mut u32,
        width,
        height,
        pixels,
        backbuffer: vec![0u32; pixels],
        present_calls: 0,
        copy_sample_calls: 0,
        copy_total_cycles: 0,
        copy_max_cycles: 0,
        rate_window_calls: 0,
        last_rate_ms: now_ms,
        last_rate_cycles: unsafe { _rdtsc() },
        tsc_per_us_est: crate::timer::TSC_PER_US.load(Ordering::Relaxed),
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

    // Enable preemption and spawn the background shell thread
    crate::process::scheduler::enable_preemption();
    crate::process::scheduler::spawn_kthread(run_bg_shell, core::ptr::null());

    crate::println!("[KERNEL_CHECKPOINT] entering continuous input loop (PS/2 mouse)");
    let mut frames: u32 = 0;
    // ponytail: FPS probe — uptime_ms() is a read-only counter read, so this
    // touches no timer/scheduler code, only this checkpoint file.
    let mut fps_window: u32 = 0;
    let mut last_fps_ms: u64 = crate::timer::uptime_ms();
    let mut run_frame_sample_calls: u64 = 0;
    let mut run_frame_total_cycles: u64 = 0;
    let mut run_frame_max_cycles: u64 = 0;
    const FRAME_INTERVAL_NS: u64 = 1_000_000_000 / 60;
    let mut next_frame_ns = time.now_ns();
    let mut last_console_len = 0;
    loop {
        // Split CONSOLE_OUT into lines and update Terminal window when it changes
        {
            let current_len = crate::drivers::uart::CONSOLE_OUT.lock().len();
            if current_len != last_console_len {
                last_console_len = current_len;
                let out_bytes = crate::drivers::uart::CONSOLE_OUT.lock().clone();
                if let Ok(out_str) = core::str::from_utf8(&out_bytes) {
                    let lines: Vec<alloc::string::String> = out_str
                        .lines()
                        .filter(|l| {
                            // Filter out kernel diagnostic noise from terminal display
                            !l.starts_with("[PRESENT_") && !l.starts_with("[FPS]")
                            && !l.starts_with("[RUN_FRAME]") && !l.starts_with("[LOOP]")
                            && !l.starts_with("T[Diag") && !l.starts_with("[Diag")
                            && !l.starts_with("[SCHED_") && !l.starts_with("[KBD]")
                            && !l.starts_with("[RMM]") && !l.starts_with("[pci]")
                            && !l.starts_with("[acpi]") && !l.starts_with("[VirtIO")
                            && !l.starts_with("[ATA]") && !l.starts_with("[HDA]")
                            && !l.starts_with("[BGA]") && !l.starts_with("[block]")
                            && !l.starts_with("[KERNEL_") && !l.starts_with("===")
                            && !l.starts_with(" ~ ") && !l.starts_with("[SYS_")
                            && !l.starts_with("[DIAG_")
                        })
                        .map(alloc::string::String::from)
                        .collect();
                    // Find terminal window and update its lines
                    if let Some(term_win) = shell.windows.iter_mut().find(|w| w.kind == you_shell_core::window::Kind::Terminal) {
                        term_win.terminal_lines = lines;
                    }
                }
            }
        }
        let now_ns = time.now_ns();
        if now_ns < next_frame_ns {
            x86_64::instructions::hlt();
            continue;
        }
        next_frame_ns = next_frame_ns.saturating_add(FRAME_INTERVAL_NS);
        if now_ns >= next_frame_ns {
            // Do not burst through missed deadlines after a long IRQ or stall.
            next_frame_ns = now_ns.saturating_add(FRAME_INTERVAL_NS);
        }
        let run_frame_start = unsafe { _rdtsc() };
        shell.run_frame(&mut display, &mut input, &time);
        let run_frame_cycles = unsafe { _rdtsc() }.wrapping_sub(run_frame_start);
        run_frame_sample_calls = run_frame_sample_calls.wrapping_add(1);
        run_frame_total_cycles = run_frame_total_cycles.wrapping_add(run_frame_cycles);
        run_frame_max_cycles = run_frame_max_cycles.max(run_frame_cycles);
        if run_frame_sample_calls >= 100 {
            let tsc_per_us = display.tsc_per_us_est.max(1);
            let avg_cycles = run_frame_total_cycles / run_frame_sample_calls;
            let avg_us = avg_cycles / tsc_per_us;
            let max_us = run_frame_max_cycles / tsc_per_us;
            crate::println!(
                "[RUN_FRAME] frames={} sample={} avg={}cyc/{}us max={}cyc/{}us",
                frames.wrapping_add(1),
                run_frame_sample_calls,
                avg_cycles,
                avg_us,
                run_frame_max_cycles,
                max_us
            );
            run_frame_sample_calls = 0;
            run_frame_total_cycles = 0;
            run_frame_max_cycles = 0;
        }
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
