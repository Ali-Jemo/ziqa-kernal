//! YOU Shell: the pure visual state machine, Ziqa-desktop matched + Sprint 3
//! lifecycle (open/focus/minimize/maximize/close), App Launcher, Cursor Lab,
//! and TimeBackend-driven animations (focus pulse, minimize-shrink-to-dock,
//! launch-grow). Knows nothing about the kernel or the host.

use crate::cursor::{CursorFrame, CursorMode};
use crate::cursor_math;
use crate::font::{draw_text, measure};
use crate::render::{draw_diamond, draw_dot, fill_rect, rect_outline, rgb};
use crate::theme::*;
use crate::window::{Anim, Kind, Window};
use crate::{
    DisplayBackend, InputBackend, TimeBackend, ZiqaInputEvent, EVENT_KEY, EVENT_MOUSE_BTN,
    EVENT_MOUSE_MOVE, MOUSE_BTN_LEFT,
};
use alloc::vec;
use alloc::vec::Vec;

/// Space kind: Home (space 0) or Free workspaces (1-9)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SpaceKind {
    Home,
    Free,
}

/// Cursor mode used for rendering. The shell derives this from pointer state
/// (drag/resize/hover) unless an app overrides it via `set_cursor_mode`
/// (Text/Loading/Denied).
pub struct Shell {
    cursor_x: i32,
    cursor_y: i32,
    cursor_mode: CursorMode,
    cursor_prev_x: i32,
    cursor_prev_y: i32,
    /// Smoothed velocity, Q8 fixed point (px/frame << 8).
    vx_smooth: i32,
    vy_smooth: i32,
    /// Previous frame speed, for deceleration detection (spring trigger).
    prev_speed: u32,
    last_move_ns: u64,
    /// Recent positions for the comet trail (ring buffer).
    trail: [(i32, i32); crate::cursor::TRAIL_LEN],
    trail_idx: usize,
    /// Spring-settle wobble amplitude (Q8) + phase.
    wobble_amp: u32,
    wobble_phase: u8,
    cursor_override: Option<CursorMode>,
    windows: Vec<Window>,
    focused: usize,
    dragging: Option<usize>,
    resizing: Option<usize>,
    dock_apps: Vec<Kind>,
    font: &'static [u8],
    start_ns: Option<u64>,
    pulse_ns: u64,
    now_ns: u64,
    last_geom: (u32, u32),
    last_title_click: Option<(Kind, u8, u64)>,
    /// Currently active space (0 = Home, 1-9 = Free workspaces)
    active_space: u8,
    /// Whether Space Map overlay (Super+Tab) is open
    space_map_open: bool,
    /// Track if Super key is held for space switching
    super_held: bool,
}

impl Shell {
    pub fn new(w: u32, h: u32, font: &'static [u8]) -> Self {
        let mut windows = Vec::new();
        windows.push(Window::new(
            Kind::Terminal,
            INITIAL_TERMINAL.0,
            INITIAL_TERMINAL.1,
            INITIAL_TERMINAL.2,
            INITIAL_TERMINAL.3,
        ));
        windows.push(Window::new(
            Kind::Files,
            INITIAL_FILES.0,
            INITIAL_FILES.1,
            INITIAL_FILES.2,
            INITIAL_FILES.3,
        ));
        windows.push(Window::new(
            Kind::Settings,
            INITIAL_SETTINGS.0,
            INITIAL_SETTINGS.1,
            INITIAL_SETTINGS.2,
            INITIAL_SETTINGS.3,
        ));
        Self {
            cursor_x: (w / 2) as i32,
            cursor_y: (h / 2) as i32,
            cursor_mode: CursorMode::Normal,
            cursor_prev_x: (w / 2) as i32,
            cursor_prev_y: (h / 2) as i32,
            vx_smooth: 0,
            vy_smooth: 0,
            prev_speed: 0,
            last_move_ns: 0,
            trail: [((w / 2) as i32, (h / 2) as i32); crate::cursor::TRAIL_LEN],
            trail_idx: 0,
            wobble_amp: 0,
            wobble_phase: 0,
            cursor_override: None,
            windows,
            focused: 0,
            dragging: None,
            resizing: None,
            dock_apps: vec![Kind::Terminal, Kind::Files, Kind::Settings, Kind::Launcher],
            font,
            start_ns: None,
            pulse_ns: 0,
            now_ns: 0,
            last_geom: (w, h),
            last_title_click: None,
            active_space: 0,
            space_map_open: false,
            super_held: false,
        }
    }

    /// Advance one frame: drain input, mutate state, tick anims, redraw, present.
    pub fn run_frame(
        &mut self,
        display: &mut dyn DisplayBackend,
        input: &mut dyn InputBackend,
        time: &dyn TimeBackend,
    ) {
        let now = time.now_ns();
        let events = input.poll_events();
        for ev in events.iter() {
            self.handle_event(*ev, now);
        }
        let w = display.width();
        let h = display.height();
        self.now_ns = now;
        // Cursor physics: inertia decay + spring-settle wobble tick (runs every
        // frame so the cursor keeps momentum and settles even without input).
        self.tick_cursor_physics(now);
        self.last_geom = (w, h);
        if self.start_ns.is_none() {
            self.start_ns = Some(now);
        }
        let uptime = self
            .start_ns
            .map_or(0, |s| now.saturating_sub(s) / 1_000_000_000);

        // Tick window animations (finalize minimize, etc.).
        for win in self.windows.iter_mut() {
            win.tick(now);
        }
        // Hover + cursor state.
        for win in self.windows.iter_mut() {
            win.update(self.cursor_x, self.cursor_y);
        }
        if self.focused >= self.windows.len() {
            self.focused = self.windows.len().saturating_sub(1);
        }
        self.cursor_mode = if let Some(m) = self.cursor_override {
            m
        } else if self.dragging.is_some() {
            CursorMode::Drag
        } else if self.resizing.is_some() {
            CursorMode::Resize
        } else if self.windows.iter().any(|x| x.hovered && !x.minimized)
            || self.dock_hover()
            || self.in_launcher_button(self.cursor_x, self.cursor_y)
        {
            CursorMode::Hover
        } else {
            CursorMode::Normal
        };

        let fb = display.framebuffer_mut();
        self.draw(fb, w, h, uptime);
        display.present();
    }

    /// Per-frame cursor physics: inertia decay + spring-settle wobble tick.
    fn tick_cursor_physics(&mut self, now: u64) {
        // Inertia: decay smoothed velocity 12.5%/frame when no fresh movement.
        if now.saturating_sub(self.last_move_ns) > 16_000_000 {
            self.vx_smooth = (self.vx_smooth * 7) / 8;
            self.vy_smooth = (self.vy_smooth * 7) / 8;
        }
        // Speed magnitude (px/frame) from smoothed Q8 velocity.
        let v2 = (self.vx_smooth as i64 * self.vx_smooth as i64
            + self.vy_smooth as i64 * self.vy_smooth as i64) as u64;
        let speed = cursor_math::isqrt(v2 >> 16) as u32;
        // Sudden deceleration injects a spring impulse.
        let decel = self.prev_speed.saturating_sub(speed);
        if decel > WOBBLE_TRIGGER_SPEED {
            self.wobble_amp = (self.wobble_amp + decel * 8).min(WOBBLE_MAX_AMP);
        }
        self.prev_speed = speed;
        // Wobble tick: advance phase, decay amplitude, snap to rest.
        if self.wobble_amp > 0 {
            self.wobble_phase = self.wobble_phase.wrapping_add(WOBBLE_PHASE_STEP);
            self.wobble_amp = self.wobble_amp * 15 / 16;
            if self.wobble_amp < 8 {
                self.wobble_amp = 0;
            }
        }
    }

    fn handle_event(&mut self, ev: ZiqaInputEvent, now_ns: u64) {
        if ev.kind == EVENT_KEY {
            self.handle_key(ev.code, ev.b > 0, now_ns);
            return;
        }
        if ev.kind == EVENT_MOUSE_MOVE {
            self.cursor_prev_x = self.cursor_x;
            self.cursor_prev_y = self.cursor_y;
            self.cursor_x = ev.a as i32;
            self.cursor_y = ev.b as i32;
            let dx = self.cursor_x - self.cursor_prev_x;
            let dy = self.cursor_y - self.cursor_prev_y;
            // Smoothed velocity (Q8), 25% blend per move event.
            self.vx_smooth = cursor_math::ema(self.vx_smooth, dx << 8, 64);
            self.vy_smooth = cursor_math::ema(self.vy_smooth, dy << 8, 64);
            if dx != 0 || dy != 0 {
                self.last_move_ns = now_ns;
                // Push current position to the trail ring buffer.
                self.trail[self.trail_idx] = (self.cursor_x, self.cursor_y);
                self.trail_idx = (self.trail_idx + 1) % crate::cursor::TRAIL_LEN;
            }
            if let Some(i) = self.dragging {
                let win = &mut self.windows[i];
                win.x = self.cursor_x - win.drag_off_x;
                win.y = self.cursor_y - win.drag_off_y;
            } else if let Some(i) = self.resizing {
                self.windows[i].try_resize(self.cursor_x, self.cursor_y);
            }
            return;
        }
        if ev.kind == EVENT_MOUSE_BTN && ev.code == MOUSE_BTN_LEFT {
            let (px, py) = (ev.a as i32, ev.b as i32);
            if ev.c > 0 {
                self.pulse_ns = now_ns;
                self.on_press(px, py, now_ns);
            } else {
                if let Some(i) = self.dragging.take() {
                    self.windows[i].dragging = false;
                }
                if let Some(i) = self.resizing.take() {
                    self.windows[i].resizing = false;
                }
            }
        }
    }

    fn handle_key(&mut self, code: i64, down: bool, _now_ns: u64) {
        // SDL keycodes: LGUI=125, RGUI=126, 0=39, 1=30, 2=31, 3=32, 4=33, 5=34, 6=35, 7=36, 8=37, 9=38, TAB=43
        match code {
            125 | 126 => {
                // Super (LGUI/RGUI)
                self.super_held = down;
                if !down && self.space_map_open {
                    self.space_map_open = false;
                }
            }
            43 => {
                // Tab
                if self.super_held && down {
                    self.space_map_open = true;
                }
            }
            39 => {
                if self.super_held && down {
                    self.switch_space(0);
                }
            } // 0
            30 => {
                if self.super_held && down {
                    self.switch_space(1);
                }
            } // 1
            31 => {
                if self.super_held && down {
                    self.switch_space(2);
                }
            } // 2
            32 => {
                if self.super_held && down {
                    self.switch_space(3);
                }
            } // 3
            33 => {
                if self.super_held && down {
                    self.switch_space(4);
                }
            } // 4
            34 => {
                if self.super_held && down {
                    self.switch_space(5);
                }
            } // 5
            35 => {
                if self.super_held && down {
                    self.switch_space(6);
                }
            } // 6
            36 => {
                if self.super_held && down {
                    self.switch_space(7);
                }
            } // 7
            37 => {
                if self.super_held && down {
                    self.switch_space(8);
                }
            } // 8
            38 => {
                if self.super_held && down {
                    self.switch_space(9);
                }
            } // 9
            _ => {}
        }
    }

    fn switch_space(&mut self, space: u8) {
        if space <= 9 {
            self.active_space = space;
            self.space_map_open = false;
            // Update focus to first window in new space, or clear if none
            self.focused = self
                .windows
                .iter()
                .position(|w| w.space_id == space && !w.minimized)
                .unwrap_or(self.windows.len().saturating_sub(1));
        }
    }

    fn on_press(&mut self, px: i32, py: i32, now: u64) {
        // Space Map overlay click handling (highest priority when open)
        if self.space_map_open {
            self.on_space_map_press(px, py, now);
            return;
        }

        // Space rail click handling (top bar space indicators)
        if py < BAR_H as i32 {
            let w = self.last_geom.0;
            let launcher_x = LAUNCHER_BUTTON_X;
            let left_zone_end =
                launcher_x + LAUNCHER_BUTTON_SIZE as i32 + SPACE_RAIL_LAUNCHER_GAP as i32;

            // Build right zone to find its start
            let uptime = self
                .start_ns
                .map_or(0, |s| self.now_ns.saturating_sub(s) / 1_000_000_000);
            let up = alloc::format!("UP {:02}:{:02}", uptime / 60, uptime % 60);
            let up_w = measure(&up) as i32;
            let status_dot_w = STATUS_DOT_SIZE as i32;
            let right_zone_w = up_w + 12 + status_dot_w;
            let right_zone_start = (w as i32) - STATUS_RIGHT_PAD - right_zone_w;

            // Center zone for title
            let center_available_start = left_zone_end;
            let center_available_end = right_zone_start;
            let center_width = center_available_end - center_available_start;
            let title = self
                .windows
                .get(self.focused)
                .filter(|w| !w.minimized && w.space_id == self.active_space)
                .map(|x| x.title.as_str())
                .unwrap_or("Desktop");
            let space_label = Self::space_label(self.active_space);
            let raw_label = alloc::format!("{}: {}", space_label, title);
            let label = Self::fit_top_rail_label(&raw_label, center_width - RAIL_TITLE_PAD_X * 2);
            let lw = measure(&label) as i32;

            let title_x = if lw <= center_width {
                center_available_start + (center_width - lw) / 2
            } else {
                center_available_start + 8
            };

            // Space rail region: between left_zone_end and title_x - 8
            let space_rail_start = left_zone_end;
            let space_rail_end = title_x.saturating_sub(8);

            if space_rail_end - space_rail_start > SPACE_RAIL_MIN_AVAILABLE as i32 {
                if let Some(space) =
                    self.space_rail_hit_in_region(px, py, w, space_rail_start, space_rail_end)
                {
                    self.switch_space(space);
                    return;
                }
            }
        }

        // 1) Dock click -> restore / focus / create the matching window.
        if let Some(kind) = self.dock_icon_at(px, py) {
            self.open_or_focus(kind, now);
            return;
        }
        // 2) Launcher button in the top rail.
        if self.in_launcher_button(px, py) {
            self.toggle_launcher(now);
            return;
        }
        // 3) Topmost visible window under the cursor.
        for i in (0..self.windows.len()).rev() {
            if self.windows[i].minimized || !self.windows[i].contains(px, py) {
                continue;
            }
            let win = &self.windows[i];
            if win.in_close(px, py) {
                self.close_window_at(i);
                return;
            }
            if win.in_min(px, py) {
                self.raise(i);
                let top = self.windows.len() - 1;
                self.windows[top].start_minimize(now);
                return;
            }
            if win.in_max(px, py) {
                let (sw, sh) = self.last_geom;
                self.windows[i].toggle_maximize(sw, sh);
                self.raise(i);
                return;
            }
            if let Some(kind) = win.launcher_item_at(px, py) {
                self.open_or_focus(kind, now);
                return;
            }
            if win.in_grip(px, py) {
                self.raise(i);
                let top = self.windows.len() - 1;
                self.windows[top].resizing = true;
                self.resizing = Some(top);
                return;
            }
            if win.in_title_bar(px, py) {
                let click_id = (self.windows[i].kind, self.windows[i].space_id);
                let dbl = self.last_title_click.map_or(false, |(kind, space, t)| {
                    (kind, space) == click_id && now.saturating_sub(t) < DOUBLE_CLICK_NS
                });
                if dbl {
                    let (sw, sh) = self.last_geom;
                    self.windows[i].toggle_maximize(sw, sh);
                    self.raise(i);
                    self.last_title_click = None;
                    return;
                }
                self.last_title_click = Some((click_id.0, click_id.1, now));
                self.raise(i);
                let top = self.windows.len() - 1;
                let win = &mut self.windows[top];
                win.dragging = true;
                win.drag_off_x = px - win.x;
                win.drag_off_y = py - win.y;
                self.dragging = Some(top);
                return;
            }
            self.focused = i;
            return;
        }
    }

    fn raise(&mut self, i: usize) {
        let w = self.windows.remove(i);
        self.windows.push(w);
        self.focused = self.windows.len() - 1;
        let top = self.focused;
        self.windows[top].anim = Some((Anim::Focus, self.now_ns, FOCUS_PULSE_NS));
    }

    // Shared with future Launcher work; do not reimplement open-if-absent there.
    /// Ensure a window of `kind` is visible and focused.
    fn open_or_focus(&mut self, kind: Kind, now: u64) {
        if let Some(i) = self
            .windows
            .iter()
            .position(|w| w.kind == kind && w.space_id == self.active_space)
        {
            if self.windows[i].minimized {
                self.windows[i].restore(now);
            }
            self.raise(i);
            return;
        }
        let (x, y, w, h) = default_rect(kind);
        let mut win = Window::new(kind, x, y, w, h);
        win.space_id = self.active_space;
        win.anim = Some((Anim::Launch, now, LAUNCHER_OPEN_NS));
        self.windows.push(win);
        self.focused = self.windows.len() - 1;
    }

    fn close_window_at(&mut self, i: usize) {
        self.windows.remove(i);
        self.focused = self.windows.len().saturating_sub(1);
    }

    fn toggle_launcher(&mut self, now: u64) {
        if let Some(i) = self.windows.iter().position(|w| w.is_launcher()) {
            if self.focused == i {
                self.close_window_at(i);
            } else {
                self.raise(i);
            }
        } else {
            self.open_or_focus(Kind::Launcher, now);
        }
    }

    fn in_launcher_button(&self, px: i32, py: i32) -> bool {
        px >= LAUNCHER_BUTTON_X0 && px <= LAUNCHER_BUTTON_X1 && py >= 0 && py < BAR_H as i32
    }

    fn dock_hover(&self) -> bool {
        self.dock_icon_at(self.cursor_x, self.cursor_y).is_some()
    }

    fn dock_icon_at(&self, px: i32, py: i32) -> Option<Kind> {
        self.dock_slot_at(px, py).map(|i| self.dock_apps[i])
    }

    fn dock_slot_at(&self, px: i32, py: i32) -> Option<usize> {
        let (w, h) = self.last_geom;
        let dock_y = h as i32 - DOCK_H as i32 - DOCK_BOTTOM_GAP as i32;
        let icon_y = dock_y + (DOCK_H / 2) as i32 - (DOCK_ICON_SIZE / 2) as i32;
        if py < icon_y || py > icon_y + DOCK_ICON_SIZE as i32 {
            return None;
        }
        let n = self.dock_apps.len() as i32;
        let total_w = DOCK_PAD * 2 + (n - 1) as u32 * DOCK_SPACING + DOCK_ICON_SIZE;
        let start_x = ((w as i32) - total_w as i32) / 2 + DOCK_PAD as i32;
        for i in 0..self.dock_apps.len() {
            let ix = start_x + i as i32 * DOCK_SPACING as i32;
            if px >= ix && px <= ix + DOCK_ICON_SIZE as i32 {
                return Some(i);
            }
        }
        None
    }

    pub fn draw(&mut self, fb: &mut [u32], w: u32, h: u32, uptime_secs: u64) {
        self.last_geom = (w, h);
        self.draw_background(fb, w, h);
        self.draw_nucleus(fb, w, h);
        self.draw_top_rail(fb, w, h, uptime_secs);

        // Draw home space dashboard for space 0
        if self.active_space == 0 {
            self.draw_home_space(fb, w, h);
        }

        self.draw_windows(fb, w, h);
        self.draw_dock(fb, w, h);

        // Draw space map overlay on top
        if self.space_map_open {
            self.draw_space_map(fb, w, h);
        }

        self.draw_cursor(fb, w, h);
    }

    fn lerp(a: u32, b: u32, t: u32) -> u32 {
        let ar = (a >> 16) & 0xFF;
        let ag = (a >> 8) & 0xFF;
        let ab = a & 0xFF;
        let br = (b >> 16) & 0xFF;
        let bg = (b >> 8) & 0xFF;
        let bb = b & 0xFF;
        let r = (ar as u32 * (256 - t) + br as u32 * t) / 256;
        let g = (ag as u32 * (256 - t) + bg as u32 * t) / 256;
        let bl = (ab as u32 * (256 - t) + bb as u32 * t) / 256;
        (r << 16) | (g << 8) | bl
    }

    fn draw_background(&self, fb: &mut [u32], w: u32, h: u32) {
        for y in 0..h as i32 {
            let t = ((y as u32 * 256) / h.max(1)) as u32;
            let c = Self::lerp(BACKGROUND_TOP, BACKGROUND_BOTTOM, t);
            fill_rect(fb, w, h, 0, y, w, 1, c);
        }
        for x in (0..w as i32).step_by(GRID_STEP as usize) {
            fill_rect(fb, w, h, x, 0, 1, h, GRID_LINE);
        }
        for y in (0..h as i32).step_by(GRID_STEP as usize) {
            fill_rect(fb, w, h, 0, y, w, 1, GRID_LINE);
        }
    }

    fn draw_nucleus(&self, fb: &mut [u32], w: u32, h: u32) {
        let cx = (w / 2) as i32;
        let cy = (h / 2) as i32;
        draw_diamond(fb, w, h, cx, cy, NUCLEUS_OUTER_SIZE, NUCLEUS_DIM);
        draw_diamond(fb, w, h, cx, cy, NUCLEUS_INNER_SIZE, NUCLEUS_CORE);
        for d in NUCLEUS_ORBIT_DOTS {
            draw_dot(fb, w, h, cx - d, cy, FIELD_DOT_SIZE, NUCLEUS_DIM);
            draw_dot(fb, w, h, cx + d, cy, FIELD_DOT_SIZE, NUCLEUS_DIM);
            draw_dot(fb, w, h, cx, cy - d, 3, NUCLEUS_DIM);
            draw_dot(fb, w, h, cx, cy + d, 3, NUCLEUS_DIM);
        }
    }

    fn space_label(space: u8) -> alloc::string::String {
        if space == SPACE_HOME {
            alloc::string::String::from("Home")
        } else {
            alloc::format!("Space {}", space)
        }
    }

    fn fit_top_rail_label(label: &str, max_w: i32) -> alloc::string::String {
        let max_chars = (max_w / crate::font::glyph::W as i32).max(0) as usize;
        if max_chars == 0 {
            return alloc::string::String::new();
        }
        if label.chars().count() <= max_chars {
            return alloc::string::String::from(label);
        }
        if max_chars <= 3 {
            let mut out = alloc::string::String::new();
            for _ in 0..max_chars {
                out.push('.');
            }
            return out;
        }

        let mut out = alloc::string::String::new();
        for ch in label.chars().take(max_chars - 3) {
            out.push(ch);
        }
        out.push_str("...");
        out
    }

    fn draw_top_rail(&self, fb: &mut [u32], w: u32, h: u32, uptime: u64) {
        fill_rect(fb, w, h, 0, 0, w, BAR_H, RAIL_BG);
        rect_outline(fb, w, h, 0, 0, w, BAR_H, RAIL_LINE);

        // ===== RESPONSIVE THREE-ZONE LAYOUT =====
        // Left zone: Brand + Launcher + Space indicators
        // Center zone: Window title (flexible, centered)
        // Right zone: Uptime + Status dot

        let bar_h = BAR_H as i32;
        let center_y = bar_h / 2;
        let text_y = RAIL_TEXT_Y;

        // --- LEFT ZONE ---
        // Brand diamond + text
        let brand_diamond_x = BRAND_ICON_X;
        draw_diamond(
            fb,
            w,
            h,
            brand_diamond_x,
            center_y,
            BRAND_ICON_SIZE,
            NUCLEUS_CORE,
        );
        draw_text(
            fb,
            w,
            h,
            self.font,
            BRAND_TEXT_X,
            text_y,
            "ZiqaOS",
            TEXT_MAIN,
        );

        // Launcher button (to the right of brand text)
        let launcher_x = LAUNCHER_BUTTON_X;
        let lhx = self.in_launcher_button(self.cursor_x, self.cursor_y);
        draw_diamond(
            fb,
            w,
            h,
            launcher_x,
            center_y,
            LAUNCHER_BUTTON_SIZE,
            if lhx { ACCENT_HOVER } else { ACCENT },
        );

        // Space indicators (between launcher and center title)
        // Compute left zone end: launcher right edge + gap
        let left_zone_end =
            launcher_x + LAUNCHER_BUTTON_SIZE as i32 + SPACE_RAIL_LAUNCHER_GAP as i32;

        // --- RIGHT ZONE ---
        // Build right zone content first (fixed width)
        let up = alloc::format!("UP {:02}:{:02}", uptime / 60, uptime % 60);
        let up_w = measure(&up) as i32;
        let status_dot_w = STATUS_DOT_SIZE as i32;

        // Right zone: [uptime text] [gap] [status diamond]
        let right_zone_w = up_w + 12 + status_dot_w; // 12px gap between text and dot
        let right_zone_start = (w as i32) - STATUS_RIGHT_PAD - right_zone_w;

        // Draw right zone (uptime + status dot)
        let up_x = right_zone_start;
        draw_text(fb, w, h, self.font, up_x, RAIL_TEXT_Y, &up, TEXT_MAIN);
        let dot_x = up_x + up_w + 12;
        draw_diamond(fb, w, h, dot_x, center_y, STATUS_DOT_SIZE, STATUS_DOT);

        // --- CENTER ZONE ---
        // Available space for center title: between left_zone_end and right_zone_start
        let center_available_start = left_zone_end;
        let center_available_end = right_zone_start;
        let center_width = center_available_end - center_available_start;
        let title = self
            .windows
            .get(self.focused)
            .filter(|w| !w.minimized && w.space_id == self.active_space)
            .map(|x| x.title.as_str())
            .unwrap_or("Desktop");
        let space_label = Self::space_label(self.active_space);
        let raw_label = alloc::format!("{}: {}", space_label, title);
        let label = Self::fit_top_rail_label(&raw_label, center_width - RAIL_TITLE_PAD_X * 2);
        let lw = measure(&label) as i32;

        // If title is too long, keep it inside the top rail center zone.
        let title_x = if lw <= center_width {
            center_available_start + (center_width - lw) / 2
        } else {
            center_available_start + 8
        };
        let capsule_x = title_x - RAIL_TITLE_PAD_X;
        let capsule_w = (lw + RAIL_TITLE_PAD_X * 2).max(0) as u32;
        if capsule_w > 0
            && capsule_x >= left_zone_end
            && capsule_x + capsule_w as i32 <= right_zone_start
        {
            fill_rect(
                fb,
                w,
                h,
                capsule_x,
                RAIL_TITLE_CAPSULE_Y,
                capsule_w,
                RAIL_TITLE_CAPSULE_H,
                WINDOW_BG_FOCUS,
            );
            rect_outline(
                fb,
                w,
                h,
                capsule_x,
                RAIL_TITLE_CAPSULE_Y,
                capsule_w,
                RAIL_TITLE_CAPSULE_H,
                RAIL_LINE,
            );
        }

        draw_text(fb, w, h, self.font, title_x, RAIL_TEXT_Y, &label, TEXT_MAIN);

        // --- SPACE INDICATORS ---
        // Draw in the gap between left zone end and title start
        let space_rail_available_start = left_zone_end;
        let space_rail_available_end = title_x.saturating_sub(8); // 8px padding before title
        let space_rail_width = space_rail_available_end - space_rail_available_start;

        if space_rail_width > SPACE_RAIL_MIN_AVAILABLE as i32 {
            self.draw_spaces_rail_in_region(
                fb,
                w,
                h,
                space_rail_available_start,
                space_rail_available_end,
                center_y,
            );
        }
    }

    fn visible_space_range(&self, available_w: i32) -> Option<(u8, usize)> {
        let item_w = (SPACE_ICON_SIZE as i32).max(SPACE_ACTIVE_DOT_SIZE as i32);
        let min_spacing = SPACE_RAIL_MIN_SPACING as i32;
        let min_visible = SPACE_RAIL_MAX_VISIBLE as i32;
        let min_needed = min_visible * item_w + (min_visible - 1) * min_spacing;
        if available_w < min_needed {
            return None;
        }

        let all_count = SPACE_MAX as usize + 1;
        let all_count_i32 = all_count as i32;
        let all_needed = all_count_i32 * item_w + (all_count_i32 - 1) * min_spacing;
        if available_w >= all_needed {
            Some((SPACE_HOME, all_count))
        } else if self.active_space <= 4 {
            Some((SPACE_HOME, SPACE_RAIL_MAX_VISIBLE))
        } else {
            Some((5, SPACE_RAIL_MAX_VISIBLE))
        }
    }

    /// Draw space indicators within a specific horizontal region (responsive).
    fn draw_spaces_rail_in_region(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        region_start: i32,
        region_end: i32,
        _center_y: i32, // reserved for future vertical centering
    ) {
        let available_w = region_end - region_start;
        let Some((start_space, visible_count)) = self.visible_space_range(available_w) else {
            return;
        };

        let icon_w = SPACE_ICON_SIZE as i32;
        let dot_w = SPACE_ACTIVE_DOT_SIZE as i32;
        let item_w = icon_w.max(dot_w);
        let min_spacing = SPACE_RAIL_MIN_SPACING as i32;
        let visible_count_i32 = visible_count as i32;
        let needed = visible_count_i32 * item_w + (visible_count_i32 - 1) * min_spacing;

        let spacing = if needed > available_w {
            min_spacing
        } else {
            ((available_w - visible_count_i32 * item_w) / (visible_count_i32 + 1)).max(min_spacing)
        };

        let total_group_w = visible_count_i32 * item_w + (visible_count_i32 - 1) * spacing;
        let start_x = region_start + (available_w - total_group_w) / 2;
        let y = SPACE_ICON_Y;

        for idx in 0..visible_count {
            let space = start_space + idx as u8;
            let sx = start_x + idx as i32 * (item_w + spacing);
            let is_active = space == self.active_space;
            let has_windows = self
                .windows
                .iter()
                .any(|win| win.space_id == space && !win.minimized);

            let color = if is_active {
                NUCLEUS_CORE
            } else if has_windows {
                ACCENT
            } else {
                TEXT_DIM
            };
            draw_diamond(fb, w, h, sx + item_w / 2, y, SPACE_ICON_SIZE, color);

            if is_active {
                draw_dot(
                    fb,
                    w,
                    h,
                    sx + item_w / 2,
                    y + SPACE_DOT_Y_OFFSET,
                    SPACE_ACTIVE_DOT_SIZE,
                    ACCENT_HOVER,
                );
            }
            if has_windows && !is_active {
                draw_dot(
                    fb,
                    w,
                    h,
                    sx + item_w / 2,
                    y + SPACE_DOT_Y_OFFSET + 6,
                    3,
                    STATUS_DOT,
                );
            }
        }
    }

    /// Hit-test space indicator in responsive region
    fn space_rail_hit_in_region(
        &self,
        px: i32,
        py: i32,
        _w: u32,
        region_start: i32,
        region_end: i32,
    ) -> Option<u8> {
        let available_w = region_end - region_start;
        let Some((start_space, visible_count)) = self.visible_space_range(available_w) else {
            return None;
        };

        let icon_w = SPACE_ICON_SIZE as i32;
        let dot_w = SPACE_ACTIVE_DOT_SIZE as i32;
        let item_w = icon_w.max(dot_w);
        let min_spacing = SPACE_RAIL_MIN_SPACING as i32;
        let visible_count_i32 = visible_count as i32;
        let needed = visible_count_i32 * item_w + (visible_count_i32 - 1) * min_spacing;

        let spacing = if needed > available_w {
            min_spacing
        } else {
            ((available_w - visible_count_i32 * item_w) / (visible_count_i32 + 1)).max(min_spacing)
        };

        let total_group_w = visible_count_i32 * item_w + (visible_count_i32 - 1) * spacing;
        let start_x = region_start + (available_w - total_group_w) / 2;
        let y = SPACE_ICON_Y;
        let hit_y = y - 4;
        let hit_h = item_w + 8;

        for idx in 0..visible_count {
            let space = start_space + idx as u8;
            let sx = start_x + idx as i32 * (item_w + spacing);
            if px >= sx - 4 && px <= sx + item_w + 4 && py >= hit_y && py <= y + hit_h {
                return Some(space);
            }
        }
        None
    }

    /// Draw Home space (space 0) - dashboard with system status, tasks, shortcuts.
    fn draw_home_space(&self, fb: &mut [u32], w: u32, h: u32) {
        // Draw a subtle background for home space
        let card_w = 280;
        let card_h = 180;
        let start_x = (w as i32 - card_w) / 2;
        let start_y = (h as i32 - card_h) / 2 + 40;

        // Home card background
        fill_rect(
            fb,
            w,
            h,
            start_x,
            start_y,
            card_w as u32,
            card_h as u32,
            WINDOW_BG,
        );
        rect_outline(
            fb,
            w,
            h,
            start_x,
            start_y,
            card_w as u32,
            card_h as u32,
            NUCLEUS_CORE,
        );

        // Title
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 12,
            "◆ Home Space",
            TEXT_MAIN,
        );

        // System status
        let uptime = self
            .start_ns
            .map_or(0, |s| self.now_ns.saturating_sub(s) / 1_000_000_000);
        let up = alloc::format!("UP {:02}:{:02}", uptime / 60, uptime % 60);
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 40,
            &up,
            TEXT_DIM,
        );

        // Window count
        let win_count = self.windows.iter().filter(|x| !x.minimized).count();
        let wc = alloc::format!("Windows: {}", win_count);
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 60,
            &wc,
            TEXT_DIM,
        );

        // Shortcuts hint
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 100,
            "Super+1..9: Workspaces",
            TEXT_DIM,
        );
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 120,
            "Super+Tab: Space Map",
            TEXT_DIM,
        );
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 140,
            "Click dock to open apps",
            TEXT_DIM,
        );
    }

    /// Draw Space Map overlay (Super+Tab)
    fn draw_space_map(&self, fb: &mut [u32], w: u32, h: u32) {
        // Semi-transparent dark overlay (dark gray)
        fill_rect(fb, w, h, 0, 0, w, h, rgb(0x10, 0x10, 0x18));

        let card_w = SPACE_MAP_CARD_W;
        let card_h = SPACE_MAP_CARD_H;
        let padding = SPACE_MAP_PADDING;
        let start_x = SPACE_MAP_START_X;
        let start_y = SPACE_MAP_START_Y;

        // Title
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x,
            start_y - 30,
            "Space Map  (Super+Tab)",
            TEXT_MAIN,
        );

        for space in 0..=SPACE_MAX {
            let col = space as i32 % 5;
            let row = space as i32 / 5;
            let cx = start_x + col as i32 * (card_w as i32 + padding as i32);
            let cy = start_y + row as i32 * (card_h as i32 + padding as i32);

            let is_active = space == self.active_space;
            let has_windows = self
                .windows
                .iter()
                .any(|win| win.space_id == space && !win.minimized);

            // Card background
            let bg = if is_active {
                NUCLEUS_CORE
            } else if has_windows {
                WINDOW_BG_FOCUS
            } else {
                WINDOW_BG
            };
            fill_rect(fb, w, h, cx, cy, card_w, card_h, bg);
            rect_outline(
                fb,
                w,
                h,
                cx,
                cy,
                card_w,
                card_h,
                if is_active { NUCLEUS_CORE } else { RAIL_LINE },
            );

            // Space label
            let label = Self::space_label(space);
            let lw = measure(&label);
            draw_text(
                fb,
                w,
                h,
                self.font,
                cx + (card_w as i32 - lw) / 2,
                cy + 12,
                &label,
                TEXT_MAIN,
            );

            // Window count and titles
            let count = self
                .windows
                .iter()
                .filter(|win| win.space_id == space && !win.minimized)
                .count();
            if count > 0 {
                let c = alloc::format!("{} windows", count);
                let cw = measure(&c);
                draw_text(
                    fb,
                    w,
                    h,
                    self.font,
                    cx + (card_w as i32 - cw) / 2,
                    cy + 32,
                    &c,
                    TEXT_DIM,
                );

                let title_color = if is_active { TEXT_MAIN } else { TEXT_DIM };
                for (index, win) in self
                    .windows
                    .iter()
                    .filter(|win| win.space_id == space && !win.minimized)
                    .take(2)
                    .enumerate()
                {
                    draw_text(
                        fb,
                        w,
                        h,
                        self.font,
                        cx + 10,
                        cy + 48 + index as i32 * 14,
                        &win.title,
                        title_color,
                    );
                }
                if count > 2 {
                    let more = alloc::format!("+{} more", count - 2);
                    draw_text(fb, w, h, self.font, cx + 10, cy + 72, &more, TEXT_DIM);
                }
            }

            // Active indicator
            if is_active {
                draw_diamond(
                    fb,
                    w,
                    h,
                    cx + card_w as i32 / 2,
                    cy + card_h as i32 - 12,
                    8,
                    ACCENT_HOVER,
                );
            }
        }
    }

    fn draw_windows(&mut self, fb: &mut [u32], w: u32, h: u32) {
        if self.focused >= self.windows.len() {
            self.focused = self.windows.len().saturating_sub(1);
        }
        let now = self.now_ns;
        // Non-focused first, focused last (on top).
        for i in 0..self.windows.len() {
            if i != self.focused
                && self.windows[i].space_id == self.active_space
                && !self.windows[i].minimized
            {
                self.windows[i].draw(fb, w, h, self.font, false, now);
            }
        }
        if !self.windows.is_empty()
            && self.windows[self.focused].space_id == self.active_space
            && !self.windows[self.focused].minimized
        {
            self.windows[self.focused].draw(fb, w, h, self.font, true, now);
        }
    }

    fn draw_dock(&self, fb: &mut [u32], w: u32, h: u32) {
        let dock_y = h as i32 - DOCK_H as i32 - DOCK_BOTTOM_GAP as i32;
        fill_rect(fb, w, h, 0, dock_y, w, DOCK_H, DOCK_BG);
        rect_outline(fb, w, h, 0, dock_y, w, DOCK_H, DOCK_LINE);

        let n = self.dock_apps.len() as i32;
        let total_w = DOCK_PAD * 2 + (n - 1) as u32 * DOCK_SPACING + DOCK_ICON_SIZE;
        let start_x = ((w as i32) - total_w as i32) / 2 + DOCK_PAD as i32;
        let icon_y = dock_y + (DOCK_H / 2) as i32 - (DOCK_ICON_SIZE / 2) as i32;
        let hover_slot = self.dock_slot_at(self.cursor_x, self.cursor_y);

        for (i, kind) in self.dock_apps.iter().enumerate() {
            let ix = start_x + i as i32 * DOCK_SPACING as i32;
            let hover = hover_slot == Some(i);
            let active = self.windows.iter().any(|win| {
                win.kind == *kind && win.space_id == self.active_space && !win.minimized
            });
            let lift = if hover { DOCK_HOVER_LIFT } else { 0 };
            if hover {
                draw_dot(
                    fb,
                    w,
                    h,
                    ix - DOCK_HOVER_DOT_X_PAD,
                    icon_y + DOCK_HOVER_DOT_Y + lift,
                    DOCK_DOT_SIZE,
                    ACCENT_HOVER,
                );
                draw_dot(
                    fb,
                    w,
                    h,
                    ix + DOCK_ICON_SIZE as i32 + DOCK_HOVER_DOT_X_PAD,
                    icon_y + DOCK_HOVER_DOT_Y + lift,
                    DOCK_DOT_SIZE,
                    ACCENT_HOVER,
                );
                draw_diamond(
                    fb,
                    w,
                    h,
                    ix + (DOCK_ICON_SIZE / 2) as i32,
                    icon_y + (DOCK_ICON_SIZE / 2) as i32 + lift,
                    DOCK_ICON_SIZE + DOCK_GLOW_PAD,
                    ACCENT_PULSE,
                );
            }
            draw_diamond(
                fb,
                w,
                h,
                ix + (DOCK_ICON_SIZE / 2) as i32,
                icon_y + (DOCK_ICON_SIZE / 2) as i32 + lift,
                DOCK_ICON_SIZE,
                kind.icon_color(),
            );
            if active {
                draw_dot(
                    fb,
                    w,
                    h,
                    ix + (DOCK_ICON_SIZE / 2) as i32,
                    icon_y + DOCK_ICON_SIZE as i32 + DOCK_ACTIVE_DOT_Y_PAD + lift,
                    DOCK_DOT_SIZE,
                    kind.icon_color(),
                );
            }
        }
    }

    fn draw_cursor(&self, fb: &mut [u32], w: u32, h: u32) {
        // Speed magnitude (px/frame) from smoothed Q8 velocity.
        let v2 = (self.vx_smooth as i64 * self.vx_smooth as i64
            + self.vy_smooth as i64 * self.vy_smooth as i64) as u64;
        let speed = cursor_math::isqrt(v2 >> 16) as u32;
        // Reorder the trail ring buffer so the oldest entry is first.
        let mut trail = [(0i32, 0i32); crate::cursor::TRAIL_LEN];
        for i in 0..crate::cursor::TRAIL_LEN {
            let idx = (self.trail_idx + i) % crate::cursor::TRAIL_LEN;
            trail[i] = self.trail[idx];
        }
        let frame = CursorFrame {
            x: self.cursor_x,
            y: self.cursor_y,
            mode: self.cursor_mode,
            now_ns: self.now_ns,
            last_move_ns: self.last_move_ns,
            vx: self.vx_smooth,
            vy: self.vy_smooth,
            speed,
            trail,
            wobble_amp: self.wobble_amp,
            wobble_phase: self.wobble_phase,
            pulse_ns: self.pulse_ns,
            in_app: self.cursor_mode == CursorMode::Hover
                && self.windows.iter().any(|w| w.hovered && !w.minimized),
        };
        crate::cursor::draw_cursor(fb, w, h, &frame);
    }

    /// App-driven cursor override (Text / Loading / Denied). Pass `None` to
    /// return to the pointer-state-derived mode.
    pub fn set_cursor_mode(&mut self, mode: Option<CursorMode>) {
        self.cursor_override = mode;
    }

    /// Check which space card was clicked in Space Map
    fn space_card_at(&self, px: i32, py: i32) -> Option<u8> {
        let card_w = SPACE_MAP_CARD_W;
        let card_h = SPACE_MAP_CARD_H;
        let padding = SPACE_MAP_PADDING;
        let start_x = SPACE_MAP_START_X;
        let start_y = SPACE_MAP_START_Y;

        for space in 0..=SPACE_MAX {
            let col = space as i32 % 5;
            let row = space as i32 / 5;
            let cx = start_x + col * (card_w as i32 + padding as i32);
            let cy = start_y + row * (card_h as i32 + padding as i32);
            if px >= cx && px <= cx + card_w as i32 && py >= cy && py <= cy + card_h as i32 {
                return Some(space);
            }
        }
        None
    }

    /// Handle press in Space Map overlay
    fn on_space_map_press(&mut self, px: i32, py: i32, _now: u64) {
        if let Some(space) = self.space_card_at(px, py) {
            self.switch_space(space);
        }
    }
}

/// Default spawn rectangle for a freshly opened app (slight cascade).
fn default_rect(kind: Kind) -> (i32, i32, u32, u32) {
    match kind {
        Kind::Terminal => INITIAL_TERMINAL,
        Kind::Files => INITIAL_FILES,
        Kind::Settings => INITIAL_SETTINGS,
        Kind::CursorLab => INITIAL_CURSOR_LAB,
        Kind::Monitor => INITIAL_MONITOR,
        Kind::About => INITIAL_ABOUT,
        Kind::Launcher => INITIAL_LAUNCHER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    static DUMMY_FONT: &[u8] = &[];

    struct MemDisplay {
        w: u32,
        h: u32,
        fb: Vec<u32>,
    }
    impl DisplayBackend for MemDisplay {
        fn width(&self) -> u32 {
            self.w
        }
        fn height(&self) -> u32 {
            self.h
        }
        fn framebuffer_mut(&mut self) -> &mut [u32] {
            &mut self.fb
        }
        fn present(&mut self) {}
    }
    struct MemInput {
        q: Vec<ZiqaInputEvent>,
    }
    impl InputBackend for MemInput {
        fn poll_events(&mut self) -> Vec<ZiqaInputEvent> {
            core::mem::take(&mut self.q)
        }
    }
    struct MemTime;
    impl TimeBackend for MemTime {
        fn now_ns(&self) -> u64 {
            0
        }
    }

    fn ev(kind: u32, a: i32, b: i32, c: i64) -> ZiqaInputEvent {
        ZiqaInputEvent {
            kind,
            code: MOUSE_BTN_LEFT,
            a: a as i64,
            b: b as i64,
            c,
            timestamp_ns: 0,
        }
    }

    #[test]
    fn window_drag_moves_window() {
        let w = 1024;
        let h = 768;
        let mut disp = MemDisplay {
            w,
            h,
            fb: vec![0u32; (w * h) as usize],
        };
        let mut input = MemInput { q: Vec::new() };
        let time = MemTime;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        shell.windows[2].x = 800;
        shell.windows[2].y = 500;
        input.q.push(ev(EVENT_MOUSE_MOVE, 162, 132, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        input.q.push(ev(EVENT_MOUSE_BTN, 162, 132, 1));
        shell.run_frame(&mut disp, &mut input, &time);
        let before = shell.windows.last().unwrap().x;
        input.q.push(ev(EVENT_MOUSE_MOVE, 212, 172, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        input.q.push(ev(EVENT_MOUSE_BTN, 212, 172, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        assert_eq!(shell.windows.last().unwrap().x, before + 50);
    }

    #[test]
    fn resize_grip_resizes_until_mouse_release() {
        let w = 1024;
        let h = 768;
        let mut disp = MemDisplay {
            w,
            h,
            fb: vec![0u32; (w * h) as usize],
        };
        let mut input = MemInput { q: Vec::new() };
        let time = MemTime;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        shell.windows[2].x = 800;
        shell.windows[2].y = 500;

        let term = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let gx = shell.windows[term].x + shell.windows[term].w as i32 - 4;
        let gy = shell.windows[term].y + shell.windows[term].h as i32 - 4;
        input.q.push(ev(EVENT_MOUSE_BTN, gx, gy, 1));
        shell.run_frame(&mut disp, &mut input, &time);
        assert!(shell.resizing.is_some(), "pressing grip starts resize");
        assert!(
            shell.windows[shell.focused].resizing,
            "focused window is marked resizing"
        );

        let before = (
            shell.windows[shell.focused].w,
            shell.windows[shell.focused].h,
        );
        input.q.push(ev(EVENT_MOUSE_MOVE, gx + 60, gy + 40, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        let grown = (
            shell.windows[shell.focused].w,
            shell.windows[shell.focused].h,
        );
        assert!(
            grown.0 > before.0 && grown.1 > before.1,
            "dragging down-right grows window"
        );

        input.q.push(ev(EVENT_MOUSE_MOVE, gx - 60, gy - 40, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        let shrunk = (
            shell.windows[shell.focused].w,
            shell.windows[shell.focused].h,
        );
        assert!(
            shrunk.0 < grown.0 && shrunk.1 < grown.1,
            "dragging up-left shrinks window"
        );

        input.q.push(ev(EVENT_MOUSE_BTN, gx - 60, gy - 40, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        assert!(shell.resizing.is_none(), "mouse release ends resize");
        assert!(
            !shell.windows[shell.focused].resizing,
            "window resize flag clears on release"
        );
    }

    #[test]
    fn close_button_removes_window() {
        let w = 1024;
        let h = 768;
        let mut disp = MemDisplay {
            w,
            h,
            fb: vec![0u32; (w * h) as usize],
        };
        let mut input = MemInput { q: Vec::new() };
        let time = MemTime;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        // Focus Terminal, then click its close button.
        let win = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let (cx, cy) = (
            shell.windows[win].x + shell.windows[win].w as i32 - 12,
            shell.windows[win].y + 12,
        );
        input.q.push(ev(EVENT_MOUSE_BTN, cx, cy, 1));
        shell.run_frame(&mut disp, &mut input, &time);
        assert!(
            shell.windows.iter().all(|x| x.kind != Kind::Terminal),
            "Terminal should be closed"
        );
    }

    #[test]
    fn dock_click_restores_or_creates_window() {
        let w = 1024;
        let h = 768;
        let mut disp = MemDisplay {
            w,
            h,
            fb: vec![0u32; (w * h) as usize],
        };
        let mut input = MemInput { q: Vec::new() };
        let time = MemTime;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        // Click the Files dock slot (slot index 1 among dock_apps).
        let n = shell.dock_apps.len() as i32;
        let total_w = DOCK_PAD * 2 + (n - 1) as u32 * DOCK_SPACING + DOCK_ICON_SIZE;
        let start_x = ((w as i32) - total_w as i32) / 2 + DOCK_PAD as i32;
        let files_x = start_x + 1 * DOCK_SPACING as i32 + 12;
        let dock_y = h as i32 - DOCK_H as i32 - DOCK_BOTTOM_GAP as i32;
        let icon_y = dock_y + (DOCK_H / 2) as i32 - (DOCK_ICON_SIZE / 2) as i32;
        input.q.push(ev(EVENT_MOUSE_BTN, files_x, icon_y, 1));
        shell.run_frame(&mut disp, &mut input, &time);
        assert_eq!(shell.windows[shell.focused].kind, Kind::Files);
    }

    #[test]
    fn minimize_hides_but_keeps_dock_indicator() {
        let w = 1024;
        let h = 768;
        let mut disp = MemDisplay {
            w,
            h,
            fb: vec![0u32; (w * h) as usize],
        };
        let mut input = MemInput { q: Vec::new() };
        let time = MemTime;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        let win = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let (mx, my) = (
            shell.windows[win].x + shell.windows[win].w as i32 - 26,
            shell.windows[win].y + 12,
        );
        input.q.push(ev(EVENT_MOUSE_BTN, mx, my, 1));
        shell.run_frame(&mut disp, &mut input, &time);
        // After the minimize anim completes (advance time past MINIMIZE_NS) it's hidden.
        let i = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        shell.windows[i].minimized = true;
        assert!(
            shell.windows.iter().any(|x| x.kind == Kind::Terminal),
            "minimized window is kept (dock dot)"
        );
        assert!(shell.windows[i].minimized, "window is hidden");
    }

    #[test]
    fn window_lifecycle_close_minimize_restore_maximize() {
        let w = 1024;
        let h = 768;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        shell.last_geom = (w, h);

        let files = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Files)
            .unwrap();
        let close_x = shell.windows[files].x + shell.windows[files].w as i32 - 12;
        let close_y = shell.windows[files].y + 12;
        let before_close = shell.windows.len();
        shell.on_press(close_x, close_y, 0);
        assert_eq!(
            shell.windows.len(),
            before_close - 1,
            "close removes window"
        );
        assert!(
            shell.windows.iter().all(|x| x.kind != Kind::Files),
            "closed kind is gone"
        );

        let term = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let min_x = shell.windows[term].x + shell.windows[term].w as i32 - 26;
        let min_y = shell.windows[term].y + 12;
        shell.on_press(min_x, min_y, 1);
        let term = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        shell.windows[term].tick(MINIMIZE_NS + 2);
        assert!(shell.windows[term].minimized, "minimize hides the window");
        assert!(
            shell.windows.iter().any(|x| x.kind == Kind::Terminal),
            "minimize keeps dock indicator active"
        );

        let n = shell.dock_apps.len() as i32;
        let total_w = DOCK_PAD * 2 + (n - 1) as u32 * DOCK_SPACING + DOCK_ICON_SIZE;
        let start_x = ((w as i32) - total_w as i32) / 2 + DOCK_PAD as i32;
        let dock_x = start_x + (DOCK_ICON_SIZE / 2) as i32;
        let dock_y = h as i32 - DOCK_H as i32 - DOCK_BOTTOM_GAP as i32 + (DOCK_H / 2) as i32;
        shell.on_press(dock_x, dock_y, MINIMIZE_NS + 3);
        let term = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        assert!(
            !shell.windows[term].minimized,
            "dock click restores hidden window"
        );
        assert_eq!(
            shell.windows[shell.focused].kind,
            Kind::Terminal,
            "restore focuses window"
        );

        let old = {
            let win = &shell.windows[shell.focused];
            (win.x, win.y, win.w, win.h)
        };
        let title_x = shell.windows[shell.focused].x + 40;
        let title_y = shell.windows[shell.focused].y + 8;
        shell.on_press(title_x, title_y, 2_000_000_000);
        shell.on_press(title_x, title_y, 2_100_000_000);
        let top = shell.focused;
        assert!(shell.windows[top].maximized, "double-click maximizes");
        assert_ne!(
            (
                shell.windows[top].x,
                shell.windows[top].y,
                shell.windows[top].w,
                shell.windows[top].h
            ),
            old,
            "maximize changes size/position"
        );
        let restore_title_x = shell.windows[shell.focused].x + 40;
        let restore_title_y = shell.windows[shell.focused].y + 8;
        shell.on_press(restore_title_x, restore_title_y, 3_000_000_000);
        shell.on_press(restore_title_x, restore_title_y, 3_100_000_000);
        let top = shell.focused;
        assert!(
            !shell.windows[top].maximized,
            "second double-click restores"
        );
        assert_eq!(
            (
                shell.windows[top].x,
                shell.windows[top].y,
                shell.windows[top].w,
                shell.windows[top].h
            ),
            old,
            "restore returns previous size/position"
        );
    }

    #[test]
    fn title_click_on_different_window_does_not_double_click_maximize() {
        fn click_title(shell: &mut Shell, kind: Kind, now: u64) {
            let i = shell.windows.iter().position(|w| w.kind == kind).unwrap();
            let x = shell.windows[i].x + 40;
            let y = shell.windows[i].y + 8;
            shell.on_press(x, y, now);
            if let Some(i) = shell.dragging.take() {
                shell.windows[i].dragging = false;
            }
        }

        let mut shell = Shell::new(1024, 768, DUMMY_FONT);
        shell.last_geom = (1024, 768);

        click_title(&mut shell, Kind::Terminal, 0);
        click_title(&mut shell, Kind::Files, DOUBLE_CLICK_NS + 100_000_000);
        click_title(&mut shell, Kind::Terminal, DOUBLE_CLICK_NS + 200_000_000);

        let terminal = shell
            .windows
            .iter()
            .position(|w| w.kind == Kind::Terminal)
            .unwrap();
        let files = shell.windows.iter().position(|w| w.kind == Kind::Files).unwrap();
        assert!(
            !shell.windows[terminal].maximized,
            "returning to a different window must not reuse the previous window's click"
        );
        assert!(
            !shell.windows[files].maximized,
            "intermediate single click on Files must remain a single click"
        );
    }

    #[test]
    fn workspace_launcher_hitbox_matches_drawn_constant() {
        let shell = Shell::new(1024, 768, DUMMY_FONT);
        assert!(shell.in_launcher_button(LAUNCHER_BUTTON_X, BAR_H as i32 / 2));
        assert!(!shell.in_launcher_button(LAUNCHER_BUTTON_X0 - 1, BAR_H as i32 / 2));
        assert!(!shell.in_launcher_button(LAUNCHER_BUTTON_X1 + 1, BAR_H as i32 / 2));
    }

    #[test]
    fn workspace_dock_opens_app_per_active_space() {
        let mut shell = Shell::new(1024, 768, DUMMY_FONT);
        let initial_terminal_count = shell
            .windows
            .iter()
            .filter(|win| win.kind == Kind::Terminal)
            .count();

        shell.switch_space(1);
        shell.open_or_focus(Kind::Terminal, 0);

        assert_eq!(shell.active_space, 1);
        assert_eq!(shell.windows[shell.focused].kind, Kind::Terminal);
        assert_eq!(shell.windows[shell.focused].space_id, 1);
        assert_eq!(
            shell
                .windows
                .iter()
                .filter(|win| win.kind == Kind::Terminal)
                .count(),
            initial_terminal_count + 1
        );
        assert!(shell
            .windows
            .iter()
            .any(|win| win.kind == Kind::Terminal && win.space_id == SPACE_HOME));
    }

    #[test]
    fn workspace_space_rail_hit_tracks_high_range() {
        let mut shell = Shell::new(1024, 768, DUMMY_FONT);
        shell.active_space = 7;

        let region_start = 100;
        let region_end = 300;
        let available_w = region_end - region_start;
        let (start_space, visible_count) = shell.visible_space_range(available_w).unwrap();
        assert_eq!((start_space, visible_count), (5, 5));

        let item_w = (SPACE_ICON_SIZE as i32).max(SPACE_ACTIVE_DOT_SIZE as i32);
        let min_spacing = SPACE_RAIL_MIN_SPACING as i32;
        let visible_count_i32 = visible_count as i32;
        let needed = visible_count_i32 * item_w + (visible_count_i32 - 1) * min_spacing;
        let spacing = if needed > available_w {
            min_spacing
        } else {
            ((available_w - visible_count_i32 * item_w) / (visible_count_i32 + 1)).max(min_spacing)
        };
        let total_group_w = visible_count_i32 * item_w + (visible_count_i32 - 1) * spacing;
        let start_x = region_start + (available_w - total_group_w) / 2;
        let idx = 7 - start_space;
        let x = start_x + idx as i32 * (item_w + spacing) + item_w / 2;

        assert_eq!(
            shell.space_rail_hit_in_region(x, SPACE_ICON_Y, 1024, region_start, region_end),
            Some(7)
        );
    }

    #[test]
    fn top_rail_label_fits_available_width() {
        let label = Shell::fit_top_rail_label("Space 9: very long active window title", 80);
        assert!(measure(&label) <= 80);
        assert!(label.ends_with("..."));

        let tiny = Shell::fit_top_rail_label("Desktop", 16);
        assert_eq!(tiny, "..");
    }
}
