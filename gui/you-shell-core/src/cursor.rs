//! Ziqa Living Nucleus cursor renderer.
//!
//! Pure pixel drawing, no kernel deps, no PNG assets, no hit-testing side
//! effects. A bright center dot is the explicit click hotspot (drawn with a
//! pixel-centered circle so it sits exactly on the pointer); a faint diamond
//! "skeleton" carries the Ziqa nucleus identity; a directional energy field
//! (visual only) reacts to motion/hover. All colors come from `theme`.

use crate::cursor_math;
use crate::render::{draw_circle_outline, draw_dot, fill_circle, line, put_pixel};
use crate::theme::*;

/// Calm "alive" breathing period (ns).
const BREATHE_NS: u64 = 900_000_000;
/// Number of recent positions kept for the comet trail.
pub const TRAIL_LEN: usize = 8;

/// Cursor visual mode. `Text`/`Loading`/`Denied` are app-driven (set through
/// `Shell::set_cursor_mode`); the rest are derived from pointer state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorMode {
    Normal,
    Hover,
    Drag,
    Resize,
    Text,
    Loading,
    Denied,
}

/// Everything `draw_cursor` needs for one frame.
pub struct CursorFrame {
    pub x: i32,
    pub y: i32,
    pub mode: CursorMode,
    pub now_ns: u64,
    /// Timestamp of the last pointer movement (drives the field fade).
    pub last_move_ns: u64,
    /// Smoothed velocity, Q8 fixed point (px/frame << 8). Replaces move_dx/dy.
    pub vx: i32,
    pub vy: i32,
    /// Speed magnitude in px/frame (integer), from `isqrt(vx²+vy²) >> 8`.
    pub speed: u32,
    /// Recent positions for the comet trail (ring buffer, oldest first).
    /// All entries equal `(x,y)` when stationary (no trail).
    pub trail: [(i32, i32); TRAIL_LEN],
    /// Spring-settle wobble amplitude, Q8 (0 = no wobble).
    pub wobble_amp: u32,
    /// Spring-settle wobble phase, in `[0,256)` ≡ `[0, 2π)`.
    pub wobble_phase: u8,
    /// Timestamp of the last press (drives the short pulse).
    pub pulse_ns: u64,
    /// When true, we're hovering over an app window body (not chrome).
    pub in_app: bool,
}

impl CursorFrame {
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            x,
            y,
            mode: CursorMode::Normal,
            now_ns: 0,
            last_move_ns: 0,
            vx: 0,
            vy: 0,
            speed: 0,
            trail: [(x, y); TRAIL_LEN],
            wobble_amp: 0,
            wobble_phase: 0,
            pulse_ns: u64::MAX, // no active press by default
            in_app: false,
        }
    }
}

pub fn draw_cursor(fb: &mut [u32], w: u32, h: u32, f: &CursorFrame) {
    let (cx, cy) = (f.x, f.y);

    // Smooth sinusoidal breathing brightness over one BREATHE_NS period
    // (replaces the old binary on/off flicker). `breathe` ∈ [0, 65536].
    let breathe_phase = ((f.now_ns / (BREATHE_NS / 256)) % 256) as i32;
    let breathe = (cursor_math::isin(breathe_phase) + 32768) as u32;

    // Spring-settle wobble jitters the decorative skeleton only; the click
    // hotspot stays pixel-exact at (f.x, f.y).
    let (wox, woy) = wobble_offset(f);
    let (sx, sy) = (cx + wox, cy + woy);

    // Comet trail first (Normal/Hover/Drag) so the bright core draws on top.
    if matches!(
        f.mode,
        CursorMode::Normal | CursorMode::Hover | CursorMode::Drag
    ) {
        draw_trail(fb, w, h, f);
    }

    // Centered dark backing keeps the bright dot legible on light surfaces.
    fill_circle(fb, w, h, cx, cy, 2, CURSOR_SHADOW);
    // Click hotspot; stretches into a streamlined ellipse along velocity.
    draw_stretched_core(fb, w, h, cx, cy, f.vx, f.vy, f.speed, CURSOR_HOTSPOT);

    // Skeleton aligns with the travel direction once moving; axis-aligned at rest.
    let angle = if f.speed >= ROTATE_SPEED_THRESHOLD {
        cursor_math::iatan2(f.vy, f.vx)
    } else {
        0
    };

    match f.mode {
        CursorMode::Normal => {
            // Hidden skeleton: only faint tip hints that breathe smoothly.
            let tip = dim(CURSOR_FIELD, 170 + breathe * 86 / 65536);
            skeleton_tips(fb, w, h, sx, sy, CURSOR_DIAMOND_NORMAL, angle, tip);
            draw_circle_outline(fb, w, h, cx, cy, 2, dim(CURSOR_FIELD, 110));
        }
        CursorMode::Hover => {
            // Circle around the nucleus + smoothly breathing core.
            draw_circle_outline(fb, w, h, cx, cy, 2, CURSOR_FIELD_STRONG);
            let nucleus = dim(CURSOR_HOTSPOT, 220 + breathe * 36 / 65536);
            fill_circle(fb, w, h, cx, cy, 1, nucleus);
            // In-app upward accent.
            if f.in_app {
                let d = (CURSOR_DIAMOND_HOVER as i32) / 2;
                draw_dot(fb, w, h, cx, cy - d, 2, dim(CURSOR_CORE, 230));
            }
        }
        CursorMode::Drag => {
            draw_rotated_diamond_outline(
                fb,
                w,
                h,
                sx,
                sy,
                CURSOR_DIAMOND_NORMAL,
                angle,
                CURSOR_DRAG,
            );
            drag_comet(fb, w, h, f);
        }
        CursorMode::Resize => {
            draw_rotated_diamond_outline(
                fb,
                w,
                h,
                sx,
                sy,
                CURSOR_DIAMOND_NORMAL,
                angle,
                CURSOR_FIELD_STRONG,
            );
            resize_ticks(fb, w, h, cx, cy, f.now_ns);
        }
        CursorMode::Text => text_gate(fb, w, h, cx, cy),
        CursorMode::Loading => loading_ring(fb, w, h, cx, cy, f.now_ns),
        CursorMode::Denied => denied_shake(fb, w, h, cx, cy, f.now_ns),
    }

    // Directional energy field only on pointer-driven modes.
    if matches!(
        f.mode,
        CursorMode::Normal | CursorMode::Hover | CursorMode::Drag
    ) {
        move_field(fb, w, h, f);
    }
    press_effect(fb, w, h, cx, cy, f);
}

/// Four diamond tips, optionally rotated by `angle` (Q15 trig). Normal state.
fn skeleton_tips(
    fb: &mut [u32],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    size: u32,
    angle: i32,
    color: u32,
) {
    let d = (size as i32) / 2;
    let ca = cursor_math::icos(angle);
    let sa = cursor_math::isin(angle);
    for &(px, py) in &[(0, -d), (d, 0), (0, d), (-d, 0)] {
        let rx = (px * ca - py * sa) >> 15;
        let ry = (px * sa + py * ca) >> 15;
        draw_dot(fb, w, h, cx + rx, cy + ry, 1, color);
    }
}

/// Diamond outline whose 4 vertices are rotated by `angle` and connected
/// with Bresenham lines. Lets the skeleton point in the travel direction.
fn draw_rotated_diamond_outline(
    fb: &mut [u32],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    size: u32,
    angle: i32,
    color: u32,
) {
    let d = (size as i32) / 2;
    let ca = cursor_math::icos(angle);
    let sa = cursor_math::isin(angle);
    let verts = [(d, 0), (0, d), (-d, 0), (0, -d)];
    let mut prev = {
        let (px, py) = verts[3];
        (
            cx + ((px * ca - py * sa) >> 15),
            cy + ((px * sa + py * ca) >> 15),
        )
    };
    for &(px, py) in &verts {
        let cur = (
            cx + ((px * ca - py * sa) >> 15),
            cy + ((px * sa + py * ca) >> 15),
        );
        line(fb, w, h, prev.0, prev.1, cur.0, cur.1, color);
        prev = cur;
    }
}

/// Drag: a fading comet trail opposite the movement direction + faint link.
fn drag_comet(fb: &mut [u32], w: u32, h: u32, f: &CursorFrame) {
    if f.speed == 0 {
        return;
    }
    let (ux, uy) = unit_q8(f.vx, f.vy);
    for i in 1..=4u32 {
        draw_dot(
            fb,
            w,
            h,
            f.x - (ux * i as i32 >> 8),
            f.y - (uy * i as i32 >> 8),
            1,
            dim(CURSOR_DRAG, 256 - i * 55),
        );
    }
    line(
        fb,
        w,
        h,
        f.x,
        f.y,
        f.x - (ux * 4 >> 8),
        f.y - (uy * 4 >> 8),
        dim(CURSOR_DRAG, 110),
    );
}

/// Resize: Ziqa-style ticks along the diagonal, gently pulsing.
fn resize_ticks(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, now: u64) {
    let d = (CURSOR_DIAMOND_NORMAL as i32) / 2;
    let bright = if (now / 500_000_000) % 2 == 0 {
        CURSOR_FIELD_STRONG
    } else {
        dim(CURSOR_FIELD_STRONG, 170)
    };
    for &s in &[-1, 1] {
        line(
            fb,
            w,
            h,
            cx + s * (d - 3),
            cy + s * (d - 3),
            cx + s * d,
            cy + s * d,
            bright,
        );
    }
}

/// Text: slim vertical gate with a tiny centered nucleus dot.
fn text_gate(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32) {
    let half = 8i32;
    for dy in -half..=half {
        put_pixel(fb, w, h, cx, cy + dy, CURSOR_FIELD_STRONG);
        put_pixel(fb, w, h, cx + 1, cy + dy, CURSOR_FIELD_STRONG);
    }
    fill_circle(fb, w, h, cx, cy, 1, CURSOR_HOTSPOT);
}

/// Loading: a faint orbit ring with a smoothly sweeping lead dot and a dim
/// trailing dot (continuous parametric motion, not 4 fixed positions).
fn loading_ring(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, now: u64) {
    draw_circle_outline(fb, w, h, cx, cy, 6, dim(CURSOR_FIELD, 180));
    let angle = ((now / CURSOR_LOAD_TICK_NS) % 256) as i32;
    let lead_x = cx + (cursor_math::icos(angle) * 6 >> 15);
    let lead_y = cy + (cursor_math::isin(angle) * 6 >> 15);
    draw_dot(fb, w, h, lead_x, lead_y, 2, CURSOR_CORE);
    // trailing dot ~60° behind the lead.
    let trail_angle = angle.wrapping_sub(43);
    let trail_x = cx + (cursor_math::icos(trail_angle) * 6 >> 15);
    let trail_y = cy + (cursor_math::isin(trail_angle) * 6 >> 15);
    draw_dot(fb, w, h, trail_x, trail_y, 1, dim(CURSOR_FIELD, 160));
}

/// Denied: collapse the field, break the diamond, shake, and flash red.
fn denied_shake(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, now: u64) {
    let shake = if (now / 50_000_000) % 2 == 0 { -1 } else { 1 };
    let d = (CURSOR_DIAMOND_NORMAL as i32) / 2;
    // 3 of 4 tips -> visibly "broken", jittered sideways.
    for &(dx, dy) in &[(0, -d), (-d, 0), (0, d)] {
        draw_dot(fb, w, h, cx + dx + shake, cy + dy, 2, CURSOR_DENIED);
    }
    fill_circle(fb, w, h, cx, cy, 1, CURSOR_DENIED);
}

/// Directional energy field: a gradient comet stretched toward smoothed
/// velocity, fading within `CURSOR_MOVE_FIELD_NS`. Visual only — never hit-tests.
fn move_field(fb: &mut [u32], w: u32, h: u32, f: &CursorFrame) {
    if f.speed == 0 {
        return;
    }
    let age = f.now_ns.saturating_sub(f.last_move_ns);
    if age > CURSOR_MOVE_FIELD_NS {
        return;
    }
    let (ux, uy) = unit_q8(f.vx, f.vy);
    let reach = (CURSOR_FIELD_REACH + 1) + f.speed.min(CURSOR_FIELD_MAX_STRETCH) as i32;
    for i in 1..=reach {
        draw_dot(
            fb,
            w,
            h,
            f.x + (ux * i >> 8),
            f.y + (uy * i >> 8),
            1,
            dim(CURSOR_FIELD_STRONG, 256u32.saturating_sub(i as u32 * 30)),
        );
    }
}

/// Press: first collapse the field inward (compress), then emit a short pulse.
/// Visual only — no click delay.
fn press_effect(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, f: &CursorFrame) {
    let age = f.now_ns.saturating_sub(f.pulse_ns);
    if age >= CURSOR_PRESS_PULSE_NS {
        return;
    }
    let t = age * 256 / CURSOR_PRESS_PULSE_NS; // 0..256
    if t < 80 {
        // compress: a shrinking inward ring
        let r = 3 - (t / 80) as i32;
        draw_circle_outline(fb, w, h, cx, cy, r.max(1), CURSOR_FIELD_STRONG);
    } else {
        // expanding pulse
        let r = 4 + ((t - 80) * 8 / 176) as i32;
        let r = r.min(CURSOR_DIAMOND_HOVER as i32 / 2);
        draw_circle_outline(fb, w, h, cx, cy, r, CURSOR_FIELD_STRONG);
    }
}

/// Glowing comet trail from the recent-position ring buffer. Skipped when
/// stationary (all entries equal the current pos). Older entries fade dimmer.
fn draw_trail(fb: &mut [u32], w: u32, h: u32, f: &CursorFrame) {
    if f.speed == 0 {
        return;
    }
    let n = f.trail.len();
    for (i, &(tx, ty)) in f.trail.iter().enumerate() {
        if tx == f.x && ty == f.y {
            continue;
        }
        let fade = ((i + 1) * 256 / (n + 1)) as u32; // older = dimmer
        draw_dot(fb, w, h, tx, ty, 1, dim(CURSOR_FIELD, 256 - fade));
    }
}

/// Speed-morphed nucleus core. At rest: a circular hotspot. In motion: an
/// ellipse stretched along the velocity vector (a: 1→4, b: 1). Sampled by
/// rotating each candidate pixel into the velocity frame and testing the
/// ellipse equation `(xp/a)² + yp² ≤ 1` ⟺ `xp² + a²·yp² ≤ a²`.
fn draw_stretched_core(
    fb: &mut [u32],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    vx: i32,
    vy: i32,
    speed: u32,
    color: u32,
) {
    if speed == 0 {
        fill_circle(fb, w, h, cx, cy, 1, color);
        return;
    }
    let m = speed.min(MORPH_MAX_SPEED) * 256 / MORPH_MAX_SPEED; // Q8 morph 0..256
    let a: i32 = 1 + ((m as i32) * 3) / 256; // semi-major axis 1..4
    let aa = a * a;
    let (ux, uy) = unit_q8(vx, vy); // Q8 unit vector along velocity
    for ly in -4..=4 {
        for lx in -4..=4 {
            // rotate (lx,ly) into the velocity frame: xp along, yp perpendicular.
            let xp = (lx * ux + ly * uy) >> 8;
            let yp = (-lx * uy + ly * ux) >> 8;
            if xp * xp + aa * yp * yp <= aa {
                put_pixel(fb, w, h, cx + lx, cy + ly, color);
            }
        }
    }
}

/// Damped-spring settle offset (decorative skeleton only). Single-axis
// ponytail: x-axis jitter is enough for a "settle jiggle"; perpendicular
// adds marginal value at this scale.
fn wobble_offset(f: &CursorFrame) -> (i32, i32) {
    if f.wobble_amp == 0 {
        return (0, 0);
    }
    let s = cursor_math::isin(f.wobble_phase as i32); // Q15, [-32768,32767]
                                                      // wobble_amp ∈ [0,32]; scale to ~±2px at peak amplitude.
    let off = (s * f.wobble_amp as i32) >> 19;
    (off, 0)
}

/// Q8 unit vector `(ux,uy)` of a Q8 velocity, with `ux²+uy² ≈ 256²`. Gives
/// true sub-pixel direction (replaces the old 8-way `unit()`).
fn unit_q8(vx: i32, vy: i32) -> (i32, i32) {
    let v2 = (vx as i64 * vx as i64 + vy as i64 * vy as i64) as u64;
    if v2 == 0 {
        return (0, 0);
    }
    let mag = cursor_math::isqrt(v2) as i32; // Q8 magnitude
    if mag == 0 {
        return (0, 0);
    }
    ((vx * 256) / mag, (vy * 256) / mag)
}

/// Scale an XRGB color's RGB channels by `t/256` (t in 0..=256). Alpha stays opaque.
fn dim(c: u32, t: u32) -> u32 {
    let r = (((c >> 16) & 0xFF) * t) / 256;
    let g = (((c >> 8) & 0xFF) * t) / 256;
    let b = ((c & 0xFF) * t) / 256;
    (r << 16) | (g << 8) | b | 0xFF00_0000
}
