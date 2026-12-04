//! Native shell for `ziqa-bga-direct` — desktop, dock, cursor, and built-in apps.

#![cfg(feature = "ziqa-bga-direct")]

use std::collections::BTreeMap;

use crate::config::Config;
use crate::core::display::Display;
use crate::window::{Window, WindowId};
use orbclient::{
    Color, Mode, Renderer,
    image::{Image, ImageAligned},
    rect::{Rect, RectEdge},
};
use orbfont::Font;

use super::shoji_bar;

// Desktop chrome geometry, in screen-pixel coordinates. Shared by draw_desktop
// and hit_test so the bar/dock layout the user sees and the layout click
// detection uses cannot drift apart. The top bar is the Shoji-bar-4 port in
// `shoji_bar` (38px layer, 32px islands); sizes are `u32` (matching `Rect`'s
// w/h); cast to `i32` where added to a position.
const BAR_H: u32 = shoji_bar::BAR_H;
const DOCK_H: u32 = 40;
const DOCK_PAD: u32 = 24;
const DOCK_BOTTOM_GAP: u32 = 16;
const DOCK_SPACING: u32 = 80;
const DOCK_ICON_SIZE: u32 = 24;

pub fn workspace_rect(screen: &Rect) -> Rect {
    Rect::new(
        screen.left(),
        screen.top() + BAR_H as i32,
        screen.width(),
        screen
            .height()
            .saturating_sub(BAR_H + DOCK_H + DOCK_BOTTOM_GAP),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum NativeAppKind {
    Terminal,
    Files,
    Settings,
    Launcher,
    Calendar,
    QuickSettings,
}

/// What a click inside a native app's content area did, if anything.
pub enum NativeClick {
    /// Launcher tile → open that app.
    LaunchApp(NativeAppKind),
    /// Quick-settings volume button → delta percent.
    VolumeDelta(i32),
}

pub enum ShellAction {
    None,
    Launch(NativeAppKind),
}

struct NativeAppState {
    kind: NativeAppKind,
    lines: Vec<String>,
    input: String,
}
pub struct NativeShell {
    apps: BTreeMap<WindowId, NativeAppState>,
    /// Island geometry from the last `draw_desktop`, for `hit_test`.
    bar_islands: Option<shoji_bar::BarIslands>,
    /// Last volume seen by draw_desktop, for the Quick Settings window.
    volume: i32,
    /// Cached `proc:net` link state — polled at most once per second.
    net_link: Option<(std::time::Instant, bool)>,
}

impl NativeShell {
    pub fn new() -> Self {
        Self {
            apps: BTreeMap::new(),
            bar_islands: None,
            volume: 50,
            net_link: None,
        }
    }

    /// NIC carrier state from `proc:net`, cached for one second. Absent or
    /// unreadable → false (the wifi glyph simply doesn't draw).
    pub(crate) fn net_link_up(&mut self) -> bool {
        if let Some((at, up)) = self.net_link {
            if at.elapsed() < std::time::Duration::from_secs(1) {
                return up;
            }
        }
        let up = std::fs::read_to_string("proc:net")
            .map(|s| s.contains("operstate: up"))
            .unwrap_or(false);
        self.net_link = Some((std::time::Instant::now(), up));
        up
    }

    /// Unique running app kinds (one entry per kind, dock/tray semantics).
    pub fn running_apps(&self) -> Vec<NativeAppKind> {
        let mut kinds: Vec<NativeAppKind> = Vec::new();
        for app in self.apps.values() {
            if !kinds.contains(&app.kind) {
                kinds.push(app.kind);
            }
        }
        kinds
    }

    pub fn draw_desktop(
        &mut self,
        display: &mut Display,
        clip: &Rect,
        screen: &Rect,
        font: &Font,
        config: &Config,
        cursor_x: i32,
        cursor_y: i32,
        focused_title: &str,
        running_apps: &[NativeAppKind],
        focused_app_kind: Option<NativeAppKind>,
        volume: i32,
    ) {
        #[cfg(feature = "ziqa-bga-direct")]
        {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            if n < 5 {
                println!(
                    "ORB draw_desktop {} clip={},{} {}x{} screen={},{} {}x{}",
                    n,
                    clip.left(),
                    clip.top(),
                    clip.width(),
                    clip.height(),
                    screen.left(),
                    screen.top(),
                    screen.width(),
                    screen.height()
                );
            }
        }
        // Desktop chrome (bar/dock/icons) is positioned in SCREEN-absolute
        // coordinates, then every primitive is clipped to `clip` so only the
        // damaged region is written. Anchoring at `clip` (the dirty rect) was
        // the old bug: every small redraw (e.g. a cursor move) repainted the
        // bar/dock at the cursor's position, smearing the screen. The damaged
        // region is cleared to the desktop background by the caller
        // (OrbitalScheme::redraw) before this is invoked.
        // Nucleus desktop background (gradient + faint grid + nucleus mark +
        // field dots), painted before chrome so bar/dock/windows sit on top.
        Self::draw_desktop_background(display, clip, screen);

        // ── Shoji-bar-4 top bar: frosted strip + floating islands ──
        // Launcher/workspaces/window on the left, clock center, tray +
        // status right. Geometry is cached for hit_test so clicks match
        // the painted frame.
        self.volume = volume;
        let link_up = self.net_link_up();
        let islands = shoji_bar::draw(
            display,
            clip,
            screen,
            font,
            focused_title,
            volume,
            running_apps,
            link_up,
        );
        self.bar_islands = Some(islands);
        let text_color = Color::from(config.text_color);

        // ── Bottom Dock: Nucleus Dock ──
        let dock = Rect::new(
            screen.left() + DOCK_PAD as i32,
            screen.top() + screen.height().saturating_sub(DOCK_BOTTOM_GAP + DOCK_H) as i32,
            screen.width().saturating_sub(DOCK_PAD * 2),
            DOCK_H,
        );
        Self::draw_rect(display, clip, dock, Color::from(config.bar_color));
        Self::draw_border_rect(
            display,
            clip,
            dock,
            Color::from(config.bar_highlight_color),
            1,
        );

        let hovered = match self.hit_test(cursor_x, cursor_y, screen) {
            ShellAction::Launch(kind) => Some(kind),
            ShellAction::None => None,
        };

        let icon_y = dock.top() + 8;
        let start_x = dock.left() + 14;
        let icon_x = |i: i32| {
            start_x + DOCK_SPACING as i32 * i + ((DOCK_SPACING - DOCK_ICON_SIZE) / 2) as i32
        };

        let term_icon = Rect::new(icon_x(0), icon_y, DOCK_ICON_SIZE, DOCK_ICON_SIZE);
        let files_icon = Rect::new(icon_x(1), icon_y, DOCK_ICON_SIZE, DOCK_ICON_SIZE);
        let settings_icon = Rect::new(icon_x(2), icon_y, DOCK_ICON_SIZE, DOCK_ICON_SIZE);

        // Dock icon data for unified iteration
        let app_icons: [(NativeAppKind, Rect, Color, &str); 3] = [
            (
                NativeAppKind::Terminal,
                term_icon,
                Color::rgb(0x39, 0x7D, 0xD8),
                "Terminal",
            ),
            (
                NativeAppKind::Files,
                files_icon,
                Color::rgb(0x2F, 0xB3, 0x72),
                "Files",
            ),
            (
                NativeAppKind::Settings,
                settings_icon,
                Color::rgb(0xA8, 0x72, 0xD8),
                "Settings",
            ),
        ];

        for &(kind, icon_rect, icon_color, label) in &app_icons {
            let is_hovered = hovered == Some(kind);
            let is_running = running_apps.contains(&kind);
            let is_focused = focused_app_kind == Some(kind);

            let icon_cx = icon_rect.left() + (DOCK_ICON_SIZE as i32 / 2);
            let icon_cy = icon_rect.top() + (DOCK_ICON_SIZE as i32 / 2);

            // Hover field: ◌◆◌ pattern for nucleus magnetic field feel
            if is_hovered {
                // Left dot ◌
                Self::draw_dot(display, clip, icon_cx - 10, icon_cy, 3, icon_color);
                // Center diamond ◆ (the icon itself)
                // Right dot ◌
                Self::draw_dot(display, clip, icon_cx + 10, icon_cy, 3, icon_color);
            }

            // Icon core: colored rect background
            Self::draw_rect(display, clip, icon_rect, icon_color);
            // Icon nucleus: diamond ◈ in center
            Self::draw_diamond(
                display,
                clip,
                icon_cx,
                icon_cy,
                9,
                Color::rgb(
                    icon_color.r().saturating_add(0x40).min(0xFF),
                    icon_color.g().saturating_add(0x40).min(0xFF),
                    icon_color.b().saturating_add(0x40).min(0xFF),
                ),
            );

            // Label
            Self::draw_label_centered(
                display,
                clip,
                font,
                label,
                icon_cx,
                icon_rect.bottom() + 2,
                text_color,
            );

            // Running nucleus dot or focused diamond
            let dot_cx = icon_rect.left() + (DOCK_ICON_SIZE as i32 / 2);
            let dot_cy = icon_rect.bottom() + 6;
            if is_focused {
                // Focused app: diamond ◆ below icon
                Self::draw_diamond(display, clip, dot_cx, dot_cy, 5, icon_color);
            } else if is_running {
                // Running app: dot • below icon
                Self::draw_dot(display, clip, dot_cx, dot_cy, 3, icon_color);
            }
        }
    }

    /// Nucleus desktop background — calm, technical, low-contrast. Painted
    /// over the caller's flat clear, anchored to `screen`, clipped to `clip`
    /// so a tiny dirty rect (e.g. a cursor move) only touches the few
    /// primitives that intersect it. All tones are opaque pre-mixed colors
    /// (no alpha blending), so every layer is a cheap solid fill.
    fn draw_desktop_background(display: &mut Display, clip: &Rect, screen: &Rect) {
        let w = screen.width();
        let h = screen.height();
        let left = screen.left();
        let top = screen.top();

        // Layer 1 — subtle vertical gradient, 8px bands. Only the bands
        // overlapping the dirty region are visited.
        let band_h: i32 = 8;
        let n_bands = ((h as i32) + band_h - 1) / band_h;
        let bg_top = (0x13i32, 0x1fi32, 0x2ei32);
        let bg_bot = (0x0bi32, 0x13i32, 0x1ei32);
        let band0 = (((clip.top() - top) / band_h).max(0)).min(n_bands.max(1));
        let band1 = (((clip.bottom() - top + band_h - 1) / band_h).max(0)).min(n_bands.max(1));
        for i in band0..band1 {
            let r = (bg_top.0 + ((bg_bot.0 - bg_top.0) * i) / n_bands) as u8;
            let g = (bg_top.1 + ((bg_bot.1 - bg_top.1) * i) / n_bands) as u8;
            let b = (bg_top.2 + ((bg_bot.2 - bg_top.2) * i) / n_bands) as u8;
            Self::draw_rect(
                display,
                clip,
                Rect::new(left, top + i * band_h, w, band_h as u32),
                Color::rgb(r, g, b),
            );
        }

        // Layer 2 — faint grid every 48px. Only the lines crossing the dirty
        // region are visited.
        let grid = Color::rgb(0x17, 0x24, 0x35);
        let spacing: i32 = 48;
        let mut j = ((clip.left() - left) / spacing).max(0);
        let x_max = (clip.right() - 1 - left).max(0);
        while left + j * spacing <= x_max {
            Self::draw_rect(
                display,
                clip,
                Rect::new(left + j * spacing, top, 1, h),
                grid,
            );
            j += 1;
        }
        let mut k = ((clip.top() - top) / spacing).max(0);
        let y_max = (clip.bottom() - 1 - top).max(0);
        while top + k * spacing <= y_max {
            Self::draw_rect(
                display,
                clip,
                Rect::new(left, top + k * spacing, w, 1),
                grid,
            );
            k += 1;
        }

        // Layer 3 — large low-contrast nucleus mark, centered.
        // ponytail: draw_diamond loops `size` bands per frame even for tiny
        // dirty rects; at 150 bands this is ~9k trivial intersection tests/sec
        // — fine. Band-range-clamp if it ever shows in profiling.
        let cx = left + (w as i32) / 2;
        let cy = top + (h as i32) / 2;
        Self::draw_diamond(display, clip, cx, cy, 150, Color::rgb(0x16, 0x30, 0x4a));
        Self::draw_diamond(display, clip, cx, cy, 64, Color::rgb(0x1d, 0x3c, 0x5c));

        // Layer 4 — static, deterministic field dots (no randomness).
        let dot = Color::rgb(0x1f, 0x33, 0x54);
        const DOTS: [(i32, i32); 11] = [
            (120, 90),
            (310, 160),
            (520, 70),
            (700, 210),
            (900, 120),
            (1080, 200),
            (180, 360),
            (1050, 420),
            (260, 540),
            (820, 600),
            (640, 720),
        ];
        for &(dx, dy) in &DOTS {
            Self::draw_dot(display, clip, left + dx, top + dy, 2, dot);
        }
    }

    pub fn hit_test(&self, x: i32, y: i32, screen: &Rect) -> ShellAction {
        // Shoji bar islands first — geometry cached from the last draw.
        if let Some(islands) = &self.bar_islands {
            match islands.hit(x, y) {
                shoji_bar::BarHit::Launcher => return ShellAction::Launch(NativeAppKind::Launcher),
                shoji_bar::BarHit::Calendar => return ShellAction::Launch(NativeAppKind::Calendar),
                shoji_bar::BarHit::QuickSettings => {
                    return ShellAction::Launch(NativeAppKind::QuickSettings);
                }
                shoji_bar::BarHit::None => {}
            }
        }
        // Dock geometry must match draw_desktop exactly (same consts).
        let dock_left = screen.left() + DOCK_PAD as i32;
        let dock_top =
            screen.top() + screen.height().saturating_sub(DOCK_BOTTOM_GAP + DOCK_H) as i32;
        let start_x = dock_left + 14;
        let slot_y = dock_top;
        let slot_h = DOCK_H + 16; // icon plus its label row

        let in_slot = |i: i32| {
            Rect::new(
                start_x + DOCK_SPACING as i32 * i,
                slot_y,
                DOCK_SPACING,
                slot_h,
            )
            .contains(x, y)
        };
        if in_slot(0) {
            ShellAction::Launch(NativeAppKind::Terminal)
        } else if in_slot(1) {
            ShellAction::Launch(NativeAppKind::Files)
        } else if in_slot(2) {
            ShellAction::Launch(NativeAppKind::Settings)
        } else {
            ShellAction::None
        }
    }

    pub fn register_app(&mut self, id: WindowId, kind: NativeAppKind) {
        self.apps.insert(
            id,
            NativeAppState {
                kind,
                lines: Vec::new(),
                input: String::new(),
            },
        );
    }

    pub fn remove_app(&mut self, id: WindowId) {
        self.apps.remove(&id);
    }

    pub fn has_app(&self, id: WindowId) -> bool {
        self.apps.contains_key(&id)
    }

    pub fn render_app(&mut self, id: WindowId, window: &mut Window, font: &Font) {
        let Some(app) = self.apps.get_mut(&id) else {
            return;
        };
        let image = window.image_mut();
        Self::clear_image(image, Color::rgb(0x18, 0x18, 0x20));

        match app.kind {
            NativeAppKind::Terminal => Self::render_terminal(app, image, font),
            NativeAppKind::Files => Self::render_files(image, font),
            NativeAppKind::Settings => Self::render_settings(image, font),
            NativeAppKind::Launcher => Self::render_launcher(image, font),
            NativeAppKind::Calendar => Self::render_calendar(image, font),
            NativeAppKind::QuickSettings => Self::render_quick_settings(image, font, self.volume),
        }
    }

    pub fn handle_key(
        &mut self,
        id: WindowId,
        event: orbclient::KeyEvent,
        _window: &mut Window,
        _font: &Font,
    ) -> bool {
        let changed = {
            let Some(app) = self.apps.get_mut(&id) else {
                return false;
            };
            if app.kind != NativeAppKind::Terminal || !event.pressed {
                return false;
            }

            match event.character {
                '\n' | '\r' => {
                    app.lines.push(format!("ziqa> {}", app.input));
                    let cmd = app.input.trim().to_string();
                    Self::exec_terminal_command(app, &cmd);
                    app.input.clear();
                    true
                }
                '\x08' | '\x7f' => app.input.pop().is_some(),
                '\0' => false,
                c => {
                    app.input.push(c);
                    true
                }
            }
        };

        changed
    }

    fn render_terminal(app: &NativeAppState, image: &mut ImageAligned, font: &Font) {
        let mut y = 8;
        for line in app
            .lines
            .iter()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            Self::draw_label_image(image, font, line, 8, y, Color::rgb(0xE7, 0xE7, 0xE7));
            y += 20;
        }
        Self::draw_label_image(
            image,
            font,
            &format!("ziqa> {}", app.input),
            8,
            y,
            Color::rgb(0xE7, 0xE7, 0xE7),
        );
    }

    /// Minimal in-process command interpreter for the Terminal app.
    ///
    /// This is *not* a real shell — there is no userspace shell binary in this
    /// tree, and wiring one up requires spawning a shell ELF plus a PTY
    /// (`src/scheme/pty.rs`) back to this window. As an interim it handles a
    /// small built-in command set so the Terminal is interactive rather than a
    /// dead stub. TODO: replace with a spawned shell once a shell ELF exists.
    fn exec_terminal_command(app: &mut NativeAppState, cmd: &str) {
        let mut parts = cmd.split_whitespace();
        let name = parts.next().unwrap_or("");
        let args: Vec<&str> = parts.collect();
        let out = match name {
            "" => return,
            "help" => String::from("commands: help, echo <text>, ver, whoami, clear"),
            "echo" => args.join(" "),
            "ver" => String::from("ZiqaKernel 0.1.0 — native desktop (BGA direct)"),
            "whoami" => String::from("root"),
            "clear" => {
                app.lines.clear();
                return;
            }
            other => format!("ziqa: {}: command not found (try 'help')", other),
        };
        app.lines.push(out);
    }

    fn render_files(image: &mut ImageAligned, font: &Font) {
        let rows = ["/", "/bin/orbital", "/fat", "/etc/motd"];
        for (i, row) in rows.iter().enumerate() {
            Self::draw_label_image(
                image,
                font,
                row,
                8,
                8 + (i as i32 * 20),
                Color::rgb(0xE7, 0xE7, 0xE7),
            );
        }
    }

    fn render_settings(image: &mut ImageAligned, font: &Font) {
        let rows = [
            "Resolution: 1280x960",
            "Backend: BGA direct",
            "Input path: input:",
        ];
        for (i, row) in rows.iter().enumerate() {
            Self::draw_label_image(
                image,
                font,
                row,
                8,
                8 + (i as i32 * 20),
                Color::rgb(0xE7, 0xE7, 0xE7),
            );
        }
    }

    // ── Launcher (Shoji app grid) ─────────────────────────────────────────
    const LAUNCHER_TILE: i32 = 96;
    const LAUNCHER_CELL_H: i32 = 120;
    const LAUNCHER_GAP: i32 = 24;

    /// Accent color per app kind — dock, launcher tiles, and tray diamonds
    /// all share it so an app looks the same everywhere.
    pub(crate) fn kind_color(kind: NativeAppKind) -> Color {
        match kind {
            NativeAppKind::Terminal => Color::rgb(0x39, 0x7D, 0xD8),
            NativeAppKind::Files => Color::rgb(0x2F, 0xB3, 0x72),
            NativeAppKind::Settings => Color::rgb(0xA8, 0x72, 0xD8),
            NativeAppKind::Launcher => Color::rgb(0xD8, 0xA0, 0x4F),
            NativeAppKind::Calendar => Color::rgb(0xD8, 0x6C, 0x4F),
            NativeAppKind::QuickSettings => Color::rgb(0x39, 0xC5, 0xD8),
        }
    }

    /// Apps the launcher offers, with the same accent colors the dock uses.
    fn launcher_apps() -> [(NativeAppKind, Color, &'static str); 5] {
        [
            (
                NativeAppKind::Terminal,
                Self::kind_color(NativeAppKind::Terminal),
                "Terminal",
            ),
            (
                NativeAppKind::Files,
                Self::kind_color(NativeAppKind::Files),
                "Files",
            ),
            (
                NativeAppKind::Settings,
                Self::kind_color(NativeAppKind::Settings),
                "Settings",
            ),
            (
                NativeAppKind::Calendar,
                Self::kind_color(NativeAppKind::Calendar),
                "Calendar",
            ),
            (
                NativeAppKind::QuickSettings,
                Self::kind_color(NativeAppKind::QuickSettings),
                "Quick Settings",
            ),
        ]
    }

    /// Tile rects in window-image coordinates, centered as a row.
    fn launcher_cells(image_w: i32, image_h: i32) -> Vec<(NativeAppKind, Rect)> {
        let apps = Self::launcher_apps();
        let total_w =
            apps.len() as i32 * Self::LAUNCHER_TILE + (apps.len() as i32 - 1) * Self::LAUNCHER_GAP;
        let start_x = (image_w - total_w) / 2;
        let start_y = (image_h - Self::LAUNCHER_CELL_H) / 2;
        apps.iter()
            .enumerate()
            .map(|(i, &(kind, _, _))| {
                (
                    kind,
                    Rect::new(
                        start_x + i as i32 * (Self::LAUNCHER_TILE + Self::LAUNCHER_GAP),
                        start_y,
                        Self::LAUNCHER_TILE as u32,
                        Self::LAUNCHER_TILE as u32,
                    ),
                )
            })
            .collect()
    }

    /// Which interactive element a click at image-local (x, y) hit, if any.
    /// `image_w`/`image_h` are the window's pixel-buffer size so hit areas
    /// match what the renderers painted.
    pub fn content_click(
        &self,
        id: WindowId,
        x: i32,
        y: i32,
        image_w: i32,
        image_h: i32,
    ) -> Option<NativeClick> {
        let app = self.apps.get(&id)?;
        match app.kind {
            NativeAppKind::Launcher => {
                Self::launcher_cells(image_w, image_h)
                    .iter()
                    .find_map(|&(kind, r)| {
                        // Cell includes its label row below the tile.
                        Rect::new(r.left(), r.top(), r.width(), (r.height() + 24) as u32)
                            .contains(x, y)
                            .then_some(NativeClick::LaunchApp(kind))
                    })
            }
            NativeAppKind::QuickSettings => {
                let (down, up) = Self::qs_buttons(image_w, image_h);
                if down.contains(x, y) {
                    Some(NativeClick::VolumeDelta(-5))
                } else if up.contains(x, y) {
                    Some(NativeClick::VolumeDelta(5))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn render_launcher(image: &mut ImageAligned, font: &Font) {
        let w = image.width() as i32;
        let h = image.height() as i32;
        let cells = Self::launcher_cells(w, h);
        for (i, &(_, color, label)) in Self::launcher_apps().iter().enumerate() {
            let tile = cells[i].1;
            let cx = tile.left() + tile.width() as i32 / 2;
            let cy = tile.top() + tile.height() as i32 / 2;

            // Tile: accent fill + lighter nucleus diamond (same motif as dock).
            Self::fill_image_rect(image, tile, color);
            Self::fill_image_diamond(
                image,
                cx,
                cy,
                30,
                Color::rgb(
                    color.r().saturating_add(0x40).min(0xFF),
                    color.g().saturating_add(0x40).min(0xFF),
                    color.b().saturating_add(0x40).min(0xFF),
                ),
            );
            // Label under the tile
            let label_w = font.render(label, 14.0).width() as i32;
            Self::draw_label_image(
                image,
                font,
                label,
                cx - label_w / 2,
                tile.bottom() as i32 + 8,
                Color::rgb(0xE7, 0xE7, 0xE7),
            );
        }
    }

    // ── Calendar (clock-island popup) ─────────────────────────────────────

    fn days_in_month(year: i64, month: u32) -> u32 {
        const DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        DAYS[(month - 1) as usize] + u32::from(month == 2 && leap)
    }

    /// Real month grid for the current UTC month; today is highlighted.
    fn render_calendar(image: &mut ImageAligned, font: &Font) {
        let w = image.width() as i32;
        let (days, year, month, today) = shoji_bar::now_civil();

        // Title: "November 2026"
        let title = format!("{} {}", shoji_bar::MONTHS[(month - 1) as usize], year);
        let tw = font.render(&title, 20.0).width() as i32;
        Self::draw_label_image(
            image,
            font,
            &title,
            (w - tw) / 2,
            14,
            Color::rgb(0xE7, 0xE7, 0xE7),
        );

        // Weekday header: M T W T F S S (ISO week, Monday first)
        let header_y = 48;
        for (i, label) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
            let cw = w / 7;
            let lw = font.render(label, 13.0).width() as i32;
            Self::draw_label_image(
                image,
                font,
                label,
                cw * i as i32 + (cw - lw) / 2,
                header_y,
                Color::rgb(0x9A, 0x9A, 0xA8),
            );
        }

        // Day cells. First weekday: epoch day 0 = Thursday → Mon=0 offset 3.
        let first_wd = ((days + 3).rem_euclid(7)) as u32; // weekday of the 1st
        let grid_top = header_y + 26;
        let cell_h = 34;
        let dim = Self::days_in_month(year, month);
        let mut day = 1u32;
        for week in 0..6 {
            if day > dim {
                break;
            }
            for wd in 0..7 {
                if wd < first_wd && week == 0 {
                    continue;
                }
                if day > dim {
                    break;
                }
                let cx = w / 7 * wd as i32 + w / 14;
                let cy = grid_top + week * cell_h + cell_h / 2;
                let label = day.to_string();
                let lw = font.render(&label, 14.0).width() as i32;
                let is_today = day == today;
                if is_today {
                    Self::fill_image_rect(
                        image,
                        Rect::new(cx - 13, cy - 12, 26, 24),
                        shoji_bar::m3e::PRIMARY,
                    );
                }
                Self::draw_label_image(
                    image,
                    font,
                    &label,
                    cx - lw / 2,
                    cy - 8,
                    if is_today {
                        Color::rgb(0x18, 0x18, 0x20)
                    } else {
                        Color::rgb(0xE7, 0xE7, 0xE7)
                    },
                );
                day += 1;
            }
        }
    }

    // ── Quick Settings (status-island popup) ──────────────────────────────

    /// [-] and [+] button rects in window-image coordinates, anchored to the
    /// bottom-right (the window opens under the status island, so the
    /// buttons land where the pointer already is). Shared by render and
    /// hit-testing so they can't drift.
    fn qs_buttons(image_w: i32, image_h: i32) -> (Rect, Rect) {
        let bw = 72;
        let bh = 44;
        let gap = 12;
        let y = image_h - 40 - bh / 2;
        let up = Rect::new(image_w - bw - 12, y, bw as u32, bh as u32);
        let down = Rect::new(up.left() - bw - gap, y, bw as u32, bh as u32);
        (down, up)
    }

    /// Volume readout + working [-]/[+] buttons (clicks routed by scheme.rs
    /// through `content_click` → `NativeClick::VolumeDelta`).
    fn render_quick_settings(image: &mut ImageAligned, font: &Font, volume: i32) {
        let w = image.width() as i32;

        Self::draw_label_image(image, font, "Volume", 16, 14, Color::rgb(0x9A, 0x9A, 0xA8));
        let pct = format!("{}%", volume);
        let pw = font.render(&pct, 34.0).width() as i32;
        Self::draw_label_image(image, font, &pct, (w - pw) / 2, 52, shoji_bar::m3e::PRIMARY);

        let (down, up) = Self::qs_buttons(w, image.height() as i32);
        for (rect, label) in [(down, "−"), (up, "+")] {
            Self::fill_image_rect(image, rect, Color::rgb(0x2A, 0x2A, 0x34));
            let lw = font.render(label, 26.0).width() as i32;
            let lh = font.render(label, 26.0).height() as i32;
            Self::draw_label_image(
                image,
                font,
                label,
                rect.left() + (rect.width() as i32 - lw) / 2,
                rect.top() + (rect.height() as i32 - lh) / 2,
                Color::rgb(0xE7, 0xE7, 0xE7),
            );
        }
    }

    /// Fill an axis-aligned rect in an ImageAligned with a solid color.
    fn fill_image_rect(image: &mut ImageAligned, rect: Rect, color: Color) {
        let iw = image.width() as i32;
        let ih = image.height() as i32;
        let data = image.data_mut();
        let x0 = rect.left().max(0);
        let y0 = rect.top().max(0);
        let x1 = rect.right().min(iw);
        let y1 = rect.bottom().min(ih);
        for y in y0..y1 {
            for x in x0..x1 {
                data[(y * iw + x) as usize] = color;
            }
        }
    }

    /// Diamond in an ImageAligned, same band algorithm as draw_diamond.
    fn fill_image_diamond(image: &mut ImageAligned, cx: i32, cy: i32, size: u32, color: Color) {
        let half = (size / 2) as i32;
        let top = cy - half;
        let iw = image.width() as i32;
        let ih = image.height() as i32;
        let data = image.data_mut();
        for row in 0..size as i32 {
            let offset = if row <= half { half - row } else { row - half };
            let line_w = size as i32 - offset * 2;
            if line_w <= 0 {
                continue;
            }
            let y = top + row;
            if y < 0 || y >= ih {
                continue;
            }
            let x0 = (cx - half + offset).max(0);
            let x1 = (cx - half + offset + line_w).min(iw);
            for x in x0..x1 {
                data[(y * iw + x) as usize] = color;
            }
        }
    }

    fn clear_image(image: &mut ImageAligned, color: Color) {
        for pixel in image.data_mut() {
            *pixel = color;
        }
    }

    fn draw_rect(display: &mut Display, clip: &Rect, rect: Rect, color: Color) {
        let clipped = clip.intersection(&rect);
        if !clipped.is_empty() {
            display.rect(&clipped, color);
        }
    }

    /// Draw a 1px-style border around `rect`, clipped to `clip`. Unlike
    /// `Display::border_rect` (which writes all four edges unconditionally),
    /// this only touches pixels inside the dirty region.
    fn draw_border_rect(
        display: &mut Display,
        clip: &Rect,
        rect: Rect,
        color: Color,
        thickness: u32,
    ) {
        Self::draw_rect(display, clip, rect.edge(thickness, 0, RectEdge::Top), color);
        Self::draw_rect(
            display,
            clip,
            rect.edge(thickness, 0, RectEdge::Bottom),
            color,
        );
        Self::draw_rect(
            display,
            clip,
            rect.edge(thickness, 0, RectEdge::Left),
            color,
        );
        Self::draw_rect(
            display,
            clip,
            rect.edge(thickness, 0, RectEdge::Right),
            color,
        );
    }

    fn draw_label_centered(
        display: &mut Display,
        clip: &Rect,
        font: &Font,
        text: &str,
        center_x: i32,
        y: i32,
        color: Color,
    ) {
        let label = font.render(text, 16.0);
        let x = center_x - label.width() as i32 / 2;
        let mut image = Image::from_color(label.width(), label.height(), Color::rgba(0, 0, 0, 0));
        image.mode().set(Mode::Overwrite);
        label.draw(&mut image, 0, 0, color);
        let label_rect = Rect::new(x, y, image.width(), image.height());
        let clipped = clip.intersection(&label_rect);
        if !clipped.is_empty() {
            display
                .roi_mut(&clipped)
                .blend(&image.roi(&clipped.translate(-label_rect.left(), -label_rect.top())));
        }
    }

    fn draw_label_image(
        image: &mut ImageAligned,
        font: &Font,
        text: &str,
        x: i32,
        y: i32,
        color: Color,
    ) {
        let label = font.render(text, 14.0);
        let mut text_image =
            Image::from_color(label.width(), label.height(), Color::rgba(0, 0, 0, 0));
        text_image.mode().set(Mode::Overwrite);
        label.draw(&mut text_image, 0, 0, color);
        let label_rect = Rect::new(x, y, text_image.width(), text_image.height());
        let bounds = Rect::new(0, 0, image.width(), image.height());
        let clipped = bounds.intersection(&label_rect);
        if !clipped.is_empty() {
            image
                .roi_mut(&clipped)
                .blend(&text_image.roi(&clipped.translate(-label_rect.left(), -label_rect.top())));
        }
    }

    /// Draw a small dot (circle approximation via filled rect — at ≤4px it
    /// looks like a dot at screen resolution).
    fn draw_dot(display: &mut Display, clip: &Rect, cx: i32, cy: i32, size: u32, color: Color) {
        let half = (size / 2) as i32;
        Self::draw_rect(
            display,
            clip,
            Rect::new(cx - half, cy - half, size, size),
            color,
        );
    }

    /// Draw a small diamond shape using horizontal rect bands.
    /// Size should be odd (3 or 5). With size=5 it's a clear diamond ◆.
    pub(crate) fn draw_diamond(
        display: &mut Display,
        clip: &Rect,
        cx: i32,
        cy: i32,
        size: u32,
        color: Color,
    ) {
        let half = (size / 2) as i32;
        let top = cy - half;
        let row_start = (clip.top() - top).max(0).min(size as i32);
        let row_end = (clip.bottom() - top).max(0).min(size as i32);
        if row_start >= row_end {
            return;
        }
        for row in row_start..row_end {
            let offset = if row <= half { half - row } else { row - half };
            let line_w = (size as i32) - offset * 2;
            if line_w > 0 {
                Self::draw_rect(
                    display,
                    clip,
                    Rect::new(cx - half + offset, top + row, line_w as u32, 1),
                    color,
                );
            }
        }
    }

    pub fn app_kind_for_window(&self, id: WindowId) -> Option<NativeAppKind> {
        self.apps.get(&id).map(|a| a.kind)
    }

    pub fn window_for_app(&self, kind: NativeAppKind) -> Option<WindowId> {
        self.apps
            .iter()
            .find_map(|(&id, app)| (app.kind == kind).then_some(id))
    }
}

#[cfg(test)]
mod test {
    use super::workspace_rect;
    use orbclient::rect::Rect;

    #[test]
    fn workspace_rect_reserves_shell_chrome() {
        let rect = workspace_rect(&Rect::new(0, 0, 1280, 960));
        assert_eq!(rect.left(), 0);
        assert_eq!(rect.top(), 38);
        assert_eq!(rect.width(), 1280);
        assert_eq!(rect.height(), 866);
    }
}
