//! Headless checker for the Ziqa Living Nucleus Cursor.
//!
//! Renders each mode into an isolated buffer and prints the properties the
//! design contract requires (pixels, bbox, hotspot). Run:
//! `cargo run -p you-shell-host --example cursor_check`

use you_shell_core::cursor::{draw_cursor, CursorFrame, CursorMode, TRAIL_LEN};
use you_shell_core::cursor_math;
use you_shell_core::theme;

const S: u32 = 64;
const BG: u32 = theme::BACKGROUND_TOP;

/// Build a `CursorFrame` for a given movement. `dx,dy` set smoothed velocity,
/// speed, and (when moving) a seeded trail so the comet renders.
fn build_frame(
    mode: CursorMode,
    dx: i32,
    dy: i32,
    moving: bool,
    now_ns: u64,
    in_app: bool,
) -> CursorFrame {
    let c = S as i32 / 2;
    let mut f = CursorFrame::new(c, c);
    f.mode = mode;
    f.now_ns = now_ns;
    f.last_move_ns = if moving { now_ns } else { 0 };
    f.vx = dx << 8;
    f.vy = dy << 8;
    f.speed = cursor_math::isqrt((dx * dx + dy * dy) as u64) as u32;
    f.pulse_ns = u64::MAX; // no active press for the static checks
    f.in_app = in_app;
    // Seed a backward trail when moving so the comet renders.
    if moving && (dx != 0 || dy != 0) {
        for i in 0..TRAIL_LEN {
            f.trail[i] = (c - i as i32 * dx.signum(), c - i as i32 * dy.signum());
        }
    }
    f
}

/// Render `f` and return `(pixel_count, bbox_w, bbox_h, luminance_sum)` over BG.
fn render_frame(f: &CursorFrame) -> (u32, u32, u32, u64) {
    let mut fb = vec![BG; (S * S) as usize];
    draw_cursor(&mut fb, S, S, f);

    let c = S as i32 / 2;
    let mut minx = S as i32;
    let mut maxx = 0i32;
    let mut miny = S as i32;
    let mut maxy = 0i32;
    let mut count = 0u32;
    let mut lum = 0u64;
    for y in (c - 16)..(c + 16) {
        for x in (c - 16)..(c + 16) {
            let p = fb[(y as u32 * S + x as u32) as usize];
            if p != BG {
                count += 1;
                lum += ((p >> 16) & 0xFF) as u64 + ((p >> 8) & 0xFF) as u64 + (p & 0xFF) as u64;
                if x < minx {
                    minx = x;
                }
                if x > maxx {
                    maxx = x;
                }
                if y < miny {
                    miny = y;
                }
                if y > maxy {
                    maxy = y;
                }
            }
        }
    }
    let w = if count == 0 {
        0
    } else {
        (maxx - minx + 1) as u32
    };
    let h = if count == 0 {
        0
    } else {
        (maxy - miny + 1) as u32
    };
    (count, w, h, lum)
}

/// Render `mode` at the buffer center with optional movement, return
/// (pixel_count, bbox_w, bbox_h) of everything drawn over the background.
fn render(mode: CursorMode, dx: i32, dy: i32, moving: bool, in_app: bool) -> (u32, u32, u32) {
    let now_ns = if moving { 1_000_000 } else { 0 };
    let (count, w, h, _) = render_frame(&build_frame(mode, dx, dy, moving, now_ns, in_app));
    (count, w, h)
}

fn hotspot_visible() -> bool {
    let mut fb = vec![BG; (S * S) as usize];
    let f = CursorFrame::new(S as i32 / 2, S as i32 / 2);
    draw_cursor(&mut fb, S, S, &f);
    let c = S as i32 / 2;
    fb[(c as u32 * S + c as u32) as usize] == theme::CURSOR_HOTSPOT
}

fn main() {
    let (n_px, n_w, n_h) = render(CursorMode::Normal, 0, 0, false, false);
    let hotspot = hotspot_visible();
    let (h_px, _h_w, _h_h) = render(CursorMode::Hover, 0, 0, false, false);
    let (h_mv_px, _h_mv_w, _h_mv_h) = render(CursorMode::Hover, 5, 3, true, false); // moving hover
    let (h_app_px, _h_app_w, _h_app_h) = render(CursorMode::Hover, 0, 0, false, true); // in-app hover
    let (d_px, _d_w, _d_h) = render(CursorMode::Drag, 5, 0, true, false);
    let (t_px, _t_w, _t_h) = render(CursorMode::Text, 0, 0, false, false);

    println!("cursor_normal_pixels={n_px}");
    println!("cursor_normal_bbox={n_w}x{n_h}");
    println!("cursor_hotspot_visible={}", if hotspot { 1 } else { 0 });
    println!("cursor_hover_pixels={h_px}");
    println!("cursor_hover_moving_pixels={h_mv_px}");
    println!("cursor_hover_app_pixels={h_app_px}");
    println!("cursor_drag_pixels={d_px}");
    println!("cursor_text_pixels={t_px}");

    assert!(n_px > 8, "normal cursor should draw pixels");
    assert!(hotspot, "hotspot dot must be visible at the click point");
    assert!(n_w <= 20 && n_h <= 20, "normal bbox should stay near 18x18");
    assert!(
        h_app_px > h_px,
        "in-app hover should have energy spike (more pixels)"
    );
    assert!(
        h_mv_px > h_px,
        "moving hover should have forward energy field (more pixels)"
    );
    assert!(d_px > 4, "drag cursor should draw pixels");
    assert!(t_px > 4, "text cursor should draw pixels");

    // Enhanced physics — smooth sinusoidal breathing varies by phase.
    // Compared via luminance: brightness changes the tip color, not the count.
    let brea_ns = 900_000_000u64; // matches BREATHE_NS in cursor.rs
    let lum_peak = render_frame(&build_frame(
        CursorMode::Normal,
        0,
        0,
        false,
        brea_ns / 4,
        false,
    ))
    .3;
    let lum_trough = render_frame(&build_frame(
        CursorMode::Normal,
        0,
        0,
        false,
        brea_ns * 3 / 4,
        false,
    ))
    .3;
    println!("cursor_breathe_lum_peak={lum_peak}");
    println!("cursor_breathe_lum_trough={lum_trough}");
    assert!(
        lum_peak != lum_trough,
        "breathing should be smooth (different brightness at phase peaks)"
    );

    // Enhanced physics — speed-scaled energy field: faster draws more pixels.
    let slow = render_frame(&build_frame(
        CursorMode::Hover,
        1,
        0,
        true,
        1_000_000,
        false,
    ))
    .0;
    let fast = render_frame(&build_frame(
        CursorMode::Hover,
        6,
        0,
        true,
        1_000_000,
        false,
    ))
    .0;
    println!("cursor_field_slow_px={slow}");
    println!("cursor_field_fast_px={fast}");
    assert!(
        fast > slow,
        "faster speed should stretch the field (more pixels)"
    );

    println!("OK: Ziqa Living Nucleus cursor renders per contract");
}
