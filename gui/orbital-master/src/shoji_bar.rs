//! Shoji-bar-4 (Material 3 Expressive) top bar, ported onto native_shell
//! primitives: a frosted bar with floating islands — launcher, workspaces and
//! the focused window on the left, the clock in the center, system status on
//! the right. No wgpu/wayland/D-Bus here, so media/tray/battery islands are
//! omitted rather than faked; everything shown reads real state.

use std::time::{SystemTime, UNIX_EPOCH};

use orbclient::{Color, Mode, Renderer, image::Image, rect::Rect};
use orbfont::Font;

use crate::core::display::Display;
use crate::native_shell::NativeShell;

// ── Material 3 Expressive "TonalSpot" dark scheme, seed 0x6750a4 ──
// Generated offline with anti-webui-md3e (Shoji's default palette).
pub mod m3e {
    use orbclient::Color;
    /// Bar frost tint (Shoji uses `surface` at ~34% alpha over content).
    pub const SURFACE: Color = Color::rgb(0x14, 0x12, 0x18);
    /// Island fill (`surface_container`).
    pub const SURFACE_CONTAINER: Color = Color::rgb(0x21, 0x1F, 0x24);
    pub const ON_SURFACE: Color = Color::rgb(0xE6, 0xE0, 0xE9);
    pub const ON_SURFACE_VARIANT: Color = Color::rgb(0xCA, 0xC4, 0xCF);
    pub const PRIMARY: Color = Color::rgb(0xCF, 0xBD, 0xFE);
    pub const OUTLINE_VARIANT: Color = Color::rgb(0x49, 0x45, 0x4E);
}

/// Shoji metrics: 38px layer, 32px islands, 14px side padding, 10px gaps.
pub const BAR_H: u32 = 38;
pub const ISLAND_H: u32 = 32;
const PAD: i32 = 14;
const GAP: i32 = 10;
const ISLAND_PAD_X: i32 = 12;

/// Frosted-glass approximation: alpha-blend the surface tint over the
/// desktop gradient (Orbital has no backdrop blur).
const FROST_ALPHA: u8 = 90; // ~35%

/// Where each island sits, in screen coordinates. `draw` paints these and
/// `NativeShell` caches them for `hit_test`, so clicks match the last frame.
#[derive(Clone, Copy)]
pub struct BarIslands {
    pub launcher: Rect,
    pub workspaces: Rect,
    pub window: Rect,
    pub clock: Rect,
    /// Running-app tray pill, right of the clock. Empty rect when no apps run.
    pub tray: Rect,
    pub status: Rect,
}

fn text_w(font: &Font, s: &str, size: f32) -> i32 {
    font.render(s, size).width() as i32
}

/// Island width from content width plus horizontal padding (min = square).
fn island_w(content: i32) -> u32 {
    (content + ISLAND_PAD_X * 2).max(ISLAND_H as i32) as u32
}

/// `tray_apps` = deduplicated running native-app kinds (tray diamonds);
/// `link_up` = NIC carrier (wifi glyph in the status island).
pub fn layout(
    screen: &Rect,
    font: &Font,
    focused_title: &str,
    volume: i32,
    tray_count: usize,
    link_up: bool,
) -> BarIslands {
    let island_y = screen.top() + ((BAR_H - ISLAND_H) / 2) as i32;

    // Left group: launcher (fixed square), workspaces, window.
    let mut x = screen.left() + PAD;
    let launcher = Rect::new(x, island_y, ISLAND_H, ISLAND_H);
    x += ISLAND_H as i32 + GAP;

    // Workspaces: single workspace — one active dot in a small pill.
    let workspaces = Rect::new(x, island_y, island_w(16), ISLAND_H);
    x += workspaces.width() as i32 + GAP;

    // Window island: focused window title, or "Desktop". Clamped so the left
    // group can't run into the centered clock.
    let win_text = if focused_title.is_empty() {
        "Desktop".to_string()
    } else {
        focused_title.to_string()
    };
    let win_content = 28 + GAP + text_w(font, &win_text, 16.0);
    let max_win_w = (screen.width() as i32 / 3).max(140);
    let window = Rect::new(
        x,
        island_y,
        island_w(win_content).min(max_win_w as u32),
        ISLAND_H,
    );

    // Center: clock island — "HH:MM" over "Mon DD".
    let (time_s, date_s) = clock_strings();
    let clock_content = text_w(font, &time_s, 15.0).max(text_w(font, &date_s, 10.0));
    let clock_w = island_w(clock_content + 8);
    let clock = Rect::new(
        screen.left() + (screen.width() as i32 - clock_w as i32) / 2,
        island_y,
        clock_w,
        ISLAND_H,
    );

    // Right group, right-aligned: status island (wifi + volume + %) is
    // rightmost; the running-app tray sits to its left when apps run.
    let status_content = (if link_up { 18 + GAP } else { 0 })
        + 34
        + GAP
        + text_w(font, &format!("{}%", volume), 14.0);
    let status_w = island_w(status_content);
    let status = Rect::new(
        screen.right() - PAD - status_w as i32,
        island_y,
        status_w,
        ISLAND_H,
    );

    let tray = if tray_count > 0 {
        // One 10px diamond + 4px gap per app, plus padding.
        let tray_w = island_w(tray_count as i32 * 14 + 10);
        Rect::new(
            status.left() - GAP - tray_w as i32,
            island_y,
            tray_w,
            ISLAND_H,
        )
    } else {
        Rect::new(0, 0, 0, 0)
    };

    BarIslands {
        launcher,
        workspaces,
        window,
        clock,
        tray,
        status,
    }
}

/// Days since epoch → (year, month, day). Howard Hinnant's civil_from_days.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// (days since epoch, year, month, day) for the current UTC instant — shared
/// by the clock island and the Calendar app.
pub(crate) fn now_civil() -> (i64, i64, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (days, y, m, d)
}

/// "HH:MM" (UTC — kernel RTC has no timezone) and "Mon DD".
fn clock_strings() -> (String, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (_y, m, d) = civil_from_days(days);
    (
        format!("{:02}:{:02}", tod / 3600, (tod % 3600) / 60),
        format!("{} {:02}", MONTHS[(m - 1) as usize], d),
    )
}

/// Fill a stadium (fully-rounded) rect, scanline by scanline, clipped.
fn fill_island(display: &mut Display, clip: &Rect, rect: Rect, color: Color) {
    let h = rect.height() as i32;
    let w = rect.width() as i32;
    if h <= 0 || w <= 0 {
        return;
    }
    let r = h as f32 / 2.0;
    let flat = ((w - h) as f32 / 2.0).max(0.0);
    let cx = rect.left() as f32 + w as f32 / 2.0;
    let cy = rect.top() as f32 + h as f32 / 2.0;

    let y0 = clip.top().max(rect.top());
    let y1 = clip.bottom().min(rect.bottom());
    for y in y0..y1 {
        let v = ((y as f32 + 0.5) - cy).abs();
        if v >= r {
            continue;
        }
        let cap = (r * r - v * v).sqrt();
        let half = flat + cap;
        let row = Rect::new(
            (cx - half).round() as i32,
            y,
            (half * 2.0).round() as u32,
            1,
        );
        let c = clip.intersection(&row);
        if !c.is_empty() {
            display.rect(&c, color);
        }
    }
}

/// Draw `text` clipped to `clip` ∩ `bounds`, optically centered.
fn draw_text(
    display: &mut Display,
    clip: &Rect,
    font: &Font,
    text: &str,
    bounds: Rect,
    size: f32,
    color: Color,
    center: bool,
) {
    let label = font.render(text, size);
    let x = if center {
        bounds.left() + (bounds.width() as i32 - label.width() as i32) / 2
    } else {
        bounds.left()
    };
    let y = bounds.top() + (bounds.height() as i32 - label.height() as i32) / 2;
    let mut img = Image::from_color(label.width(), label.height(), Color::rgba(0, 0, 0, 0));
    img.mode().set(Mode::Overwrite);
    label.draw(&mut img, 0, 0, color);
    let label_rect = Rect::new(x, y, img.width(), img.height());
    let area = clip.intersection(&bounds).intersection(&label_rect);
    if !area.is_empty() {
        display
            .roi_mut(&area)
            .blend(&img.roi(&area.translate(-label_rect.left(), -label_rect.top())));
    }
}

fn dot(display: &mut Display, clip: &Rect, cx: i32, cy: i32, size: u32, color: Color) {
    let r = Rect::new(cx - (size / 2) as i32, cy - (size / 2) as i32, size, size);
    let c = clip.intersection(&r);
    if !c.is_empty() {
        display.rect(&c, color);
    }
}

/// 2×2 launcher glyph (Shoji's app-grid icon).
fn launcher_glyph(display: &mut Display, clip: &Rect, cx: i32, cy: i32) {
    let s = 7i32;
    let g = 3i32;
    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let r = Rect::new(
            cx - s + dx * (s + g),
            cy - s + dy * (s + g),
            s as u32,
            s as u32,
        );
        let c = clip.intersection(&r);
        if !c.is_empty() {
            display.rect(&c, m3e::ON_SURFACE);
        }
    }
}

/// Speaker + level bars for the status island.
fn volume_glyph(display: &mut Display, clip: &Rect, x: i32, cy: i32, volume: i32) {
    let mut fill = |r: Rect, color: Color| {
        let c = clip.intersection(&r);
        if !c.is_empty() {
            display.rect(&c, color);
        }
    };
    // Speaker box + cone
    fill(Rect::new(x, cy - 5, 4, 10), m3e::ON_SURFACE_VARIANT);
    fill(Rect::new(x + 4, cy - 4, 4, 8), m3e::ON_SURFACE_VARIANT);
    fill(Rect::new(x + 8, cy - 3, 3, 6), m3e::ON_SURFACE_VARIANT);
    // Level: up to 3 bars, lit count ∝ volume
    let lit = ((volume.clamp(0, 100) + 25) / 34).min(3);
    for i in 0..3i32 {
        let bh = [4, 8, 12][i as usize];
        let r = Rect::new(x + 16 + i * 4, cy + 6 - bh / 2, 3, bh as u32);
        fill(
            r,
            if i < lit {
                m3e::PRIMARY
            } else {
                m3e::OUTLINE_VARIANT
            },
        );
    }
}

/// Wifi glyph: three arc bands + dot, drawn per-pixel into a small image.
/// Shown only when the NIC reports carrier-up (honest: no link → no glyph).
fn wifi_glyph(display: &mut Display, clip: &Rect, x: i32, cy: i32) {
    const S: u32 = 18;
    let mut img = Image::from_color(S, S, Color::rgba(0, 0, 0, 0));
    img.mode().set(Mode::Overwrite);
    let data = img.data_mut();
    let cx = 9.0f32;
    let cy_f = 15.0f32; // arcs sit above the baseline dot
    for py in 0..S {
        for px in 0..S {
            let dx = px as f32 + 0.5 - cx;
            let dy = py as f32 + 0.5 - cy_f;
            if dy > 0.5 {
                continue; // upper half only
            }
            let r = (dx * dx + dy * dy).sqrt();
            let on = (3.5..4.5).contains(&r) || (6.5..7.5).contains(&r) || (9.5..10.5).contains(&r);
            if on {
                data[(py * S + px) as usize] = m3e::ON_SURFACE_VARIANT;
            }
        }
    }
    // Baseline dot
    for py in 13..16u32 {
        for px in 8..11u32 {
            data[(py * S + px) as usize] = m3e::ON_SURFACE_VARIANT;
        }
    }
    let at = Rect::new(x, cy - (S / 2) as i32, S, S);
    let area = clip.intersection(&at);
    if !area.is_empty() {
        display
            .roi_mut(&area)
            .blend(&img.roi(&area.translate(-at.left(), -at.top())));
    }
}

pub fn draw(
    display: &mut Display,
    clip: &Rect,
    screen: &Rect,
    font: &Font,
    focused_title: &str,
    volume: i32,
    tray_apps: &[crate::native_shell::NativeAppKind],
    link_up: bool,
) -> BarIslands {
    let islands = layout(
        screen,
        font,
        focused_title,
        volume,
        tray_apps.len(),
        link_up,
    );

    // Frosted bar background: alpha-blend surface tint over the desktop.
    let bar = Rect::new(screen.left(), screen.top(), screen.width(), BAR_H);
    let bar_clip = clip.intersection(&bar);
    if !bar_clip.is_empty() {
        let frost = Image::from_color(
            bar_clip.width(),
            bar_clip.height(),
            Color::rgba(
                m3e::SURFACE.r(),
                m3e::SURFACE.g(),
                m3e::SURFACE.b(),
                FROST_ALPHA,
            ),
        );
        frost.mode().set(Mode::Overwrite);
        let local = Rect::new(0, 0, bar_clip.width(), bar_clip.height());
        display.roi_mut(&bar_clip).blend(&frost.roi(&local));
    }

    for r in [
        islands.launcher,
        islands.workspaces,
        islands.window,
        islands.clock,
        islands.tray,
        islands.status,
    ] {
        if r.width() > 0 {
            fill_island(display, clip, r, m3e::SURFACE_CONTAINER);
        }
    }

    // Launcher glyph
    launcher_glyph(
        display,
        clip,
        islands.launcher.left() + ISLAND_H as i32 / 2,
        islands.launcher.top() + ISLAND_H as i32 / 2,
    );

    // Workspaces: one active workspace dot, centered
    let ws_cx = islands.workspaces.left() + islands.workspaces.width() as i32 / 2;
    let ws_cy = islands.workspaces.top() + ISLAND_H as i32 / 2;
    dot(display, clip, ws_cx, ws_cy, 8, m3e::PRIMARY);

    // Window island: focused-app diamond + title, or "Desktop"
    let wy = islands.window.top() + ISLAND_H as i32 / 2;
    if focused_title.is_empty() {
        draw_text(
            display,
            clip,
            font,
            "Desktop",
            islands.window,
            16.0,
            m3e::ON_SURFACE_VARIANT,
            true,
        );
    } else {
        NativeShell::draw_diamond(
            display,
            clip,
            islands.window.left() + 16,
            wy,
            14,
            m3e::PRIMARY,
        );
        let title_bounds = Rect::new(
            islands.window.left() + 30,
            islands.window.top(),
            islands.window.width().saturating_sub(30),
            ISLAND_H,
        );
        draw_text(
            display,
            clip,
            font,
            focused_title,
            title_bounds,
            16.0,
            m3e::ON_SURFACE,
            false,
        );
    }

    // Clock island: time over date
    let (time_s, date_s) = clock_strings();
    let half = ISLAND_H as i32 / 2;
    draw_text(
        display,
        clip,
        font,
        &time_s,
        Rect::new(
            islands.clock.left(),
            islands.clock.top(),
            islands.clock.width(),
            half as u32,
        ),
        15.0,
        m3e::ON_SURFACE,
        true,
    );
    draw_text(
        display,
        clip,
        font,
        &date_s,
        Rect::new(
            islands.clock.left(),
            islands.clock.top() + half,
            islands.clock.width(),
            half as u32,
        ),
        10.0,
        m3e::ON_SURFACE_VARIANT,
        true,
    );

    // Tray island: one colored diamond per unique running app kind.
    if islands.tray.width() > 0 {
        let mut seen: Vec<crate::native_shell::NativeAppKind> = Vec::new();
        let mut cx = islands.tray.left() + ISLAND_PAD_X + 5;
        let cy = islands.tray.top() + ISLAND_H as i32 / 2;
        for &kind in tray_apps {
            if seen.contains(&kind) {
                continue;
            }
            seen.push(kind);
            NativeShell::draw_diamond(
                display,
                clip,
                cx,
                cy,
                10,
                crate::native_shell::NativeShell::kind_color(kind),
            );
            cx += 14;
        }
    }

    // Status island: wifi glyph (link-up only) + volume glyph + percent
    let sx = islands.status.left() + ISLAND_PAD_X;
    if link_up {
        wifi_glyph(
            display,
            clip,
            sx,
            islands.status.top() + ISLAND_H as i32 / 2,
        );
    }
    let vol_x = sx + if link_up { 20 } else { 0 };
    volume_glyph(
        display,
        clip,
        vol_x,
        islands.status.top() + ISLAND_H as i32 / 2,
        volume,
    );
    let pct_bounds = Rect::new(
        vol_x + 30,
        islands.status.top(),
        islands
            .status
            .width()
            .saturating_sub((30 + (vol_x - sx)) as u32),
        ISLAND_H,
    );
    draw_text(
        display,
        clip,
        font,
        &format!("{}%", volume),
        pct_bounds,
        14.0,
        m3e::ON_SURFACE_VARIANT,
        false,
    );

    islands
}

/// What a click on the bar hit. Uses the cached layout from the last draw.
pub enum BarHit {
    Launcher,
    /// Clock island → Calendar window.
    Calendar,
    /// Status island → Quick Settings window.
    QuickSettings,
    None,
}

impl BarIslands {
    pub fn hit(&self, x: i32, y: i32) -> BarHit {
        if self.launcher.contains(x, y) {
            BarHit::Launcher
        } else if self.clock.contains(x, y) {
            BarHit::Calendar
        } else if self.status.contains(x, y) {
            BarHit::QuickSettings
        } else {
            BarHit::None
        }
    }
}
