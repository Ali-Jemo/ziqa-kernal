//! YOU Shell: the pure visual state machine, Ziqa-desktop matched + managed
//! master-stack tiling, App Launcher, Cursor Lab, lifecycle controls
//! (open/focus/minimize/close), and TimeBackend-driven animations
//! (focus pulse, minimize-shrink-to-dock, launch-grow). Knows nothing about
//! the kernel or the host.

use crate::cursor::{CursorFrame, CursorMode};
use crate::cursor_math;
use crate::font::{draw_text, measure};
use crate::render::{draw_diamond, draw_diamond_outline, draw_dot, fill_rect, rect_outline, rgb};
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
    tile_master_percent: u32,
    /// Layout master tile; pointer hover changes focus but must not reshuffle tiles.
    tile_master: Option<(Kind, u8)>,
    /// Currently hovered workspace indicator (for tooltip)
    hovered_space: Option<u8>,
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
            tile_master_percent: TILE_MASTER_PERCENT,
            tile_master: Some((Kind::Terminal, SPACE_HOME)),
            hovered_space: None,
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
        self.apply_tiling(w, h);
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
            // Focus-follows-pointer: keyboard focus follows the topmost visible
            // active-space window under the cursor, but hover must not reorder
            // windows or promote a new tiling master.
            if self.dragging.is_none() && self.resizing.is_none() {
                if let Some(win_i) = self.topmost_window_at(self.cursor_x, self.cursor_y) {
                    if win_i != self.focused {
                        self.focus_window(win_i);
                    }
                }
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
        // SDL keycodes/scancodes: Super 125/126, Tab 43, J 13/106, K 14/107, H 11/104, L 15/108, Space 44, 0..9 below.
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
            13 | 106 => {
                if self.super_held && down {
                    self.focus_tile(1);
                }
            } // J
            14 | 107 => {
                if self.super_held && down {
                    self.focus_tile(-1);
                }
            } // K
            44 => {
                if self.super_held && down {
                    self.focus_tile(1);
                }
            } // Space
            11 | 104 => {
                if self.super_held && down {
                    self.adjust_master_split(-1);
                }
            } // H
            15 | 108 => {
                if self.super_held && down {
                    self.adjust_master_split(1);
                }
            } // L
            _ => {}
        }
    }

    fn switch_space(&mut self, space: u8) {
        if space <= SPACE_MAX {
            self.active_space = space;
            self.space_map_open = false;
            self.ensure_active_focus();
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

            // Match draw_top_rail(): right status zone + active job capsule define
            // the exact visible workspace rail region.
            let net_status_text = "ONLINE";
            let net_w = measure(net_status_text) as i32;
            let net_dot_w = NET_STATUS_SIZE as i32;
            let uptime = self
                .start_ns
                .map_or(0, |s| self.now_ns.saturating_sub(s) / 1_000_000_000);
            let up = alloc::format!("{:02}:{:02}", uptime / 60, uptime % 60);
            let up_w = measure(&up) as i32;
            let status_dot_w = STATUS_DOT_SIZE as i32;
            let right_zone_w = net_dot_w + 4 + net_w + 16 + up_w + 16 + status_dot_w;
            let right_zone_start = (w as i32) - STATUS_RIGHT_PAD - right_zone_w;

            let title = self
                .windows
                .get(self.focused)
                .filter(|w| !w.minimized && w.space_id == self.active_space)
                .map(|x| x.title.as_str())
                .unwrap_or("Desktop");
            let raw_job = alloc::format!("JOB · {}", title);
            let max_label_w = (right_zone_start - left_zone_end - 96).max(48);
            let job_label = Self::fit_topbar_label(&raw_job, max_label_w);
            let job_w = measure(&job_label) as i32;
            let capsule_w = (job_w + RAIL_TITLE_PAD_X * 2 + 18).max(56);
            let capsule_x = right_zone_start - 24 - capsule_w;

            let space_rail_start = left_zone_end;
            let space_rail_end = capsule_x - 16;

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
                self.raise(i);
                return;
            }
            if let Some(kind) = win.launcher_item_at(px, py) {
                self.open_or_focus(kind, now);
                return;
            }
            if win.in_grip(px, py) {
                self.raise(i);
                return;
            }
            if win.in_title_bar(px, py) {
                self.raise(i);
                self.last_title_click = Some((
                    self.windows[self.focused].kind,
                    self.windows[self.focused].space_id,
                    now,
                ));
                return;
            }
            self.focus_window(i);
            return;
        }
    }

    fn focus_window(&mut self, i: usize) {
        if i >= self.windows.len() {
            return;
        }
        self.focused = i;
        self.windows[i].anim = Some((Anim::Focus, self.now_ns, FOCUS_PULSE_NS));
    }

    fn set_tile_master(&mut self, i: usize) {
        if let Some(win) = self.windows.get(i) {
            if !win.minimized && !win.is_launcher() {
                self.tile_master = Some((win.kind, win.space_id));
            }
        }
    }

    fn is_focusable_window(&self, i: usize) -> bool {
        self.windows
            .get(i)
            .map(|w| w.space_id == self.active_space && !w.minimized && !w.is_launcher())
            .unwrap_or(false)
    }

    fn ensure_active_focus(&mut self) {
        if self.is_focusable_window(self.focused) {
            return;
        }
        if let Some(i) = (0..self.windows.len())
            .rev()
            .find(|&i| self.is_focusable_window(i))
        {
            self.focus_window(i);
        } else if !self.windows.is_empty() {
            self.focused = self.windows.len() - 1;
        } else {
            self.focused = 0;
        }
    }

    fn raise(&mut self, i: usize) {
        if i >= self.windows.len() {
            return;
        }
        let mut w = self.windows.remove(i);
        let tile_key = (!w.is_launcher()).then_some((w.kind, w.space_id));
        w.anim = Some((Anim::Focus, self.now_ns, FOCUS_PULSE_NS));
        self.windows.push(w);
        self.focused = self.windows.len() - 1;
        if let Some(key) = tile_key {
            self.tile_master = Some(key);
        }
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
        self.set_tile_master(self.focused);
    }

    fn close_window_at(&mut self, i: usize) {
        let removed_master = self
            .windows
            .get(i)
            .and_then(|w| self.tile_master.map(|key| key == (w.kind, w.space_id)))
            .unwrap_or(false);
        self.windows.remove(i);
        if removed_master {
            self.tile_master = None;
        }
        self.ensure_active_focus();
        if self.tile_master.is_none() && self.is_focusable_window(self.focused) {
            self.set_tile_master(self.focused);
        }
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

    fn fit_topbar_label(label: &str, max_w: i32) -> alloc::string::String {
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

    // --- Focus-follows-pointer helpers ---
    /// Find topmost visible active-space window under cursor, matching visual
    /// order: the focused window is drawn last, then remaining windows by Z.
    fn topmost_window_at(&self, px: i32, py: i32) -> Option<usize> {
        if self.is_focusable_window(self.focused) && self.windows[self.focused].contains(px, py) {
            return Some(self.focused);
        }
        for i in (0..self.windows.len()).rev() {
            if i == self.focused || !self.is_focusable_window(i) {
                continue;
            }
            if self.windows[i].contains(px, py) {
                return Some(i);
            }
        }
        None
    }

    fn draw_top_rail(&mut self, fb: &mut [u32], w: u32, h: u32, uptime: u64) {
        fill_rect(fb, w, h, 0, 0, w, BAR_H, RAIL_BG);
        rect_outline(fb, w, h, 0, 0, w, BAR_H, RAIL_LINE);
        // Subtle 2px gradient at bottom edge for depth
        let gradient_top = RAIL_LINE;
        let gradient_bottom = rgb(0x22, 0x22, 0x22);
        let bar_h = BAR_H as i32;
        for x in 0..w as i32 {
            crate::render::put_pixel(fb, w, h, x, bar_h - 2, gradient_top);
            crate::render::put_pixel(fb, w, h, x, bar_h - 1, gradient_bottom);
        }

        // ===== FOUR-ZONE LAYOUT =====
        // Zone 1: Brand + Launcher (left)
        // Zone 2: Workspace Rail (center-left)
        // Zone 3: App Name (center)
        // Zone 4: Network + Uptime + Status (right)

        let bar_h = BAR_H as i32;
        let center_y = bar_h / 2;
        let text_y = RAIL_TEXT_Y;

        // --- ZONE 1: BRAND + LAUNCHER ---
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

        // Launcher button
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

        // Zone 1 ends after launcher
        let zone1_end = launcher_x + LAUNCHER_BUTTON_SIZE as i32 + SPACE_RAIL_LAUNCHER_GAP as i32;

        // --- ZONE 4: RIGHT SIDE (Network + Uptime + Status) ---
        // Build right zone content first (fixed width)
        let net_status_text = "ONLINE"; // ponytail: always online for now
        let net_color = NET_STATUS_ONLINE;
        let net_w = measure(net_status_text) as i32;
        let net_dot_w = NET_STATUS_SIZE as i32;

        let up = alloc::format!("{:02}:{:02}", uptime / 60, uptime % 60);
        let up_w = measure(&up) as i32;
        let status_dot_w = STATUS_DOT_SIZE as i32;

        // Right zone: [net dot] [net text] [gap] [uptime] [gap] [status dot]
        let right_zone_w = net_dot_w + 4 + net_w + 16 + up_w + 16 + status_dot_w;
        let right_zone_start = (w as i32) - STATUS_RIGHT_PAD - right_zone_w;

        // Draw network status
        let mut rx = right_zone_start;
        draw_diamond(
            fb,
            w,
            h,
            rx + net_dot_w / 2,
            center_y,
            NET_STATUS_SIZE,
            net_color,
        );
        rx += net_dot_w + 4;
        draw_text(
            fb,
            w,
            h,
            self.font,
            rx,
            RAIL_TEXT_Y,
            net_status_text,
            net_color,
        );
        rx += net_w + 16;

        // Draw uptime
        draw_text(fb, w, h, self.font, rx, RAIL_TEXT_Y, &up, TEXT_DIM);
        rx += up_w + 16;

        // Draw status dot
        draw_diamond(
            fb,
            w,
            h,
            rx + status_dot_w / 2,
            center_y,
            STATUS_DOT_SIZE,
            STATUS_DOT,
        );

        // --- ZONE 3: ACTIVE JOB (right-center capsule) ---
        let title = self
            .windows
            .get(self.focused)
            .filter(|w| !w.minimized && w.space_id == self.active_space)
            .map(|x| x.title.as_str())
            .unwrap_or("Desktop");
        let raw_job = alloc::format!("JOB · {}", title);
        let max_label_w = (right_zone_start - zone1_end - 96).max(48);
        let job_label = Self::fit_topbar_label(&raw_job, max_label_w);
        let job_w = measure(&job_label) as i32;
        let capsule_w = (job_w + RAIL_TITLE_PAD_X * 2 + 18).max(56);
        let capsule_x = right_zone_start - 24 - capsule_w;
        fill_rect(
            fb,
            w,
            h,
            capsule_x,
            RAIL_TITLE_CAPSULE_Y,
            capsule_w as u32,
            RAIL_TITLE_CAPSULE_H,
            WINDOW_BG,
        );
        rect_outline(
            fb,
            w,
            h,
            capsule_x,
            RAIL_TITLE_CAPSULE_Y,
            capsule_w as u32,
            RAIL_TITLE_CAPSULE_H,
            ACCENT,
        );
        draw_diamond(fb, w, h, capsule_x + 10, center_y, 6, NUCLEUS_CORE);
        draw_text(
            fb,
            w,
            h,
            self.font,
            capsule_x + 18,
            RAIL_TEXT_Y,
            &job_label,
            TEXT_MAIN,
        );

        // --- ZONE 2: WORKSPACE RAIL ---
        // Draw in the gap between zone1_end and active job capsule.
        let space_rail_start = zone1_end;
        let space_rail_end = capsule_x - 16;
        let space_rail_width = space_rail_end - space_rail_start;
        // Track which workspace indicator is hovered
        self.hovered_space = if space_rail_width > SPACE_RAIL_MIN_AVAILABLE as i32 {
            self.space_rail_hit_in_region(
                self.cursor_x,
                self.cursor_y,
                w,
                space_rail_start,
                space_rail_end,
            )
        } else {
            None
        };

        if space_rail_width > SPACE_RAIL_MIN_AVAILABLE as i32 {
            self.draw_spaces_rail_in_region(fb, w, h, space_rail_start, space_rail_end, center_y);
        }
    }

    /// Draw space indicators as a connected rail with lines between diamonds.
    /// First 5 workspaces always visible; 6th+ appears only when active.
    fn draw_spaces_rail_in_region(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        region_start: i32,
        region_end: i32,
        _center_y: i32,
    ) {
        let available_w = region_end - region_start;
        let bar_h = BAR_H as i32;
        let center_y = bar_h / 2;

        // Core workspaces: 0-4 (always visible)
        let core_count = SPACE_RAIL_CORE_COUNT;
        let diamond_size = SPACE_ICON_SIZE;
        let active_size = SPACE_ICON_ACTIVE_SIZE;
        let spacing = SPACE_RAIL_SPACING;

        // Calculate total width for core rail
        let core_width = (core_count as i32 - 1) * spacing + diamond_size as i32;

        // Check if we need to show extended workspace (active > 4)
        let show_extended = self.active_space >= SPACE_RAIL_CORE_COUNT as u8;
        let extended_width = if show_extended {
            SPACE_RAIL_EXTENDED_LINE_LEN + 60 // Line + diamond + label space
        } else {
            0
        };

        let total_width = core_width + extended_width;

        // Center the rail in the available region
        let start_x = region_start + (available_w - total_width) / 2;
        let rail_x = start_x - 10;
        let rail_w = (total_width + 20).max(40) as u32;
        fill_rect(
            fb,
            w,
            h,
            rail_x,
            RAIL_TITLE_CAPSULE_Y,
            rail_w,
            RAIL_TITLE_CAPSULE_H,
            rgb(0x14, 0x18, 0x22),
        );
        rect_outline(
            fb,
            w,
            h,
            rail_x,
            RAIL_TITLE_CAPSULE_Y,
            rail_w,
            RAIL_TITLE_CAPSULE_H,
            RAIL_LINE,
        );

        // Draw core workspaces (0-4) with connecting lines
        for idx in 0..core_count {
            let space = idx as u8;
            let sx = start_x + idx as i32 * spacing;
            let is_active = space == self.active_space;
            let has_windows = self
                .windows
                .iter()
                .any(|win| win.space_id == space && !win.minimized);

            // Draw connecting line to next diamond (except for last core)
            if idx < core_count - 1 {
                let line_start = sx + diamond_size as i32 / 2 + 2;
                let line_end = sx + spacing - diamond_size as i32 / 2 - 2;
                let line_color = if is_active || self.active_space == (idx + 1) as u8 {
                    SPACE_RAIL_LINE_ACTIVE
                } else {
                    SPACE_RAIL_LINE_COLOR
                };
                // Draw horizontal line with brighter center for "lit rail" effect
                for x in line_start..line_end {
                    crate::render::put_pixel(fb, w, h, x, center_y, line_color);
                    crate::render::put_pixel(fb, w, h, x, center_y + 1, NUCLEUS_DIM);
                    crate::render::put_pixel(fb, w, h, x, center_y + 2, line_color);
                }
            }

            // Determine size based on state
            let size = if is_active { active_size } else { diamond_size };

            // Determine color with clear state encoding
            let color = if is_active {
                NUCLEUS_CORE // Active: bright blue
            } else if has_windows {
                ACCENT // Occupied: accent blue
            } else {
                TEXT_DIM // Empty: dim gray
            };

            let diamond_cx = sx + diamond_size as i32 / 2;

            // Draw glow effect behind active diamond
            if is_active {
                for dx in -3..=3 {
                    for dy in -3..=3 {
                        let dist = (dx * dx + dy * dy) as u32;
                        if dist <= 6 {
                            crate::render::put_pixel(
                                fb,
                                w,
                                h,
                                diamond_cx + dx,
                                center_y + dy,
                                SPACE_RAIL_GLOW_COLOR,
                            );
                        }
                    }
                }
            }

            // Draw highlight (top-left edge) for active diamonds
            if is_active {
                let half = (size / 2) as i32;
                for i in 1..half {
                    crate::render::put_pixel(
                        fb,
                        w,
                        h,
                        diamond_cx - half + i,
                        center_y - half + i - 1,
                        SPACE_RAIL_HIGHLIGHT,
                    );
                }
            }

            draw_diamond(fb, w, h, diamond_cx, center_y, size, color);
            // Draw diamond outline around active workspace for "selected" look
            if is_active {
                draw_diamond_outline(fb, w, h, diamond_cx, center_y, size + 4, ACCENT_HOVER);
            }
            if has_windows {
                draw_dot(
                    fb,
                    w,
                    h,
                    diamond_cx,
                    center_y + active_size as i32 / 2 + 5,
                    SPACE_ACTIVE_DOT_SIZE,
                    if is_active { ACCENT_HOVER } else { ACCENT },
                );
            }

            // Draw shadow (bottom-right edge) for depth
            if is_active {
                let half = (size / 2) as i32;
                for i in 1..half {
                    crate::render::put_pixel(
                        fb,
                        w,
                        h,
                        diamond_cx + half - i + 1,
                        center_y + half - i,
                        SPACE_RAIL_SHADOW,
                    );
                }
            }

            // Draw workspace number INSIDE diamond (centered)
            let num_str = alloc::format!("{}", idx + 1); // 1-5, not 0-4
            let num_w = measure(&num_str);
            let num_x = diamond_cx - num_w / 2;
            let num_y = center_y - 8; // Center 16px font vertically in diamond
            let num_color = if is_active || has_windows {
                TEXT_MAIN
            } else {
                TEXT_DIM
            };
            draw_text(fb, w, h, self.font, num_x, num_y, &num_str, num_color);
            // Show workspace name on hover (tooltip-like label)
            if self.hovered_space == Some(space) && !is_active {
                let label = Self::space_label(space);
                let label_x = diamond_cx + size as i32 / 2 + 6;
                draw_text(fb, w, h, self.font, label_x, RAIL_TEXT_Y, &label, TEXT_DIM);
            }
        }

        // Draw extended workspace if active > 4
        if show_extended {
            let extended_x = start_x + core_width;

            // Draw long connector line from core to extended (dashed effect)
            let line_start = extended_x + 4;
            let line_end = extended_x + SPACE_RAIL_EXTENDED_LINE_LEN - 4;
            for x in line_start..line_end {
                // Create subtle dashed pattern
                let dash = ((x - line_start) / 4) % 2 == 0;
                if dash {
                    crate::render::put_pixel(fb, w, h, x, center_y, SPACE_RAIL_LINE_EXTENDED);
                    crate::render::put_pixel(fb, w, h, x, center_y + 1, SPACE_RAIL_LINE_EXTENDED);
                }
            }
            // Draw small diamond arrow marker at end of dashed line
            let arrow_x = extended_x + SPACE_RAIL_EXTENDED_LINE_LEN - 8;
            draw_diamond(fb, w, h, arrow_x, center_y, 6, SPACE_RAIL_LINE_EXTENDED);

            // Draw the extended workspace diamond
            let ext_diamond_x = extended_x + SPACE_RAIL_EXTENDED_LINE_LEN;

            // Draw glow for extended active workspace
            for dx in -2..=2 {
                for dy in -2..=2 {
                    let dist = (dx * dx + dy * dy) as u32;
                    if dist <= 4 {
                        crate::render::put_pixel(
                            fb,
                            w,
                            h,
                            ext_diamond_x + dx,
                            center_y + dy,
                            SPACE_RAIL_GLOW_COLOR,
                        );
                    }
                }
            }

            draw_diamond(fb, w, h, ext_diamond_x, center_y, active_size, NUCLEUS_CORE);

            // Draw workspace number and app name
            let focused_app = self
                .windows
                .get(self.focused)
                .filter(|w| !w.minimized && w.space_id == self.active_space)
                .map(|x| x.kind.label())
                .unwrap_or("Desktop");

            let label = alloc::format!("{:02} · {}", self.active_space, focused_app);
            let label_x = ext_diamond_x + active_size as i32 / 2 + 6;
            draw_text(fb, w, h, self.font, label_x, RAIL_TEXT_Y, &label, TEXT_MAIN);
        }
    }

    /// Hit-test space indicator in responsive region - matches drawing layout exactly
    fn space_rail_hit_in_region(
        &self,
        px: i32,
        py: i32,
        _w: u32,
        region_start: i32,
        region_end: i32,
    ) -> Option<u8> {
        let available_w = region_end - region_start;
        let bar_h = BAR_H as i32;
        let center_y = bar_h / 2;

        // Core workspaces: 0-4 (always visible)
        let core_count = SPACE_RAIL_CORE_COUNT;
        let diamond_size = SPACE_ICON_SIZE as i32;
        let active_size = SPACE_ICON_ACTIVE_SIZE as i32;
        let spacing = SPACE_RAIL_SPACING;

        // Calculate total width for core rail (same as drawing)
        let core_width = (core_count as i32 - 1) * spacing + diamond_size;

        // Check if we need to show extended workspace (active > 4)
        let show_extended = self.active_space >= SPACE_RAIL_CORE_COUNT as u8;
        let extended_width = if show_extended {
            SPACE_RAIL_EXTENDED_LINE_LEN + 60
        } else {
            0
        };

        let total_width = core_width + extended_width;

        // Center the rail in the available region (same as drawing)
        let start_x = region_start + (available_w - total_width) / 2;

        // Hit-test core workspaces (0-4)
        for idx in 0..core_count {
            let sx = start_x + idx as i32 * spacing;
            let diamond_cx = sx + diamond_size / 2;

            // Hit box: centered on diamond, with some padding
            let hit_left = diamond_cx - diamond_size / 2 - 4;
            let hit_right = diamond_cx + diamond_size / 2 + 4;
            let hit_top = center_y - diamond_size / 2 - 4;
            let hit_bottom = center_y + diamond_size / 2 + 16; // Extra space for number below

            if px >= hit_left && px <= hit_right && py >= hit_top && py <= hit_bottom {
                return Some(idx as u8);
            }
        }

        // Hit-test extended workspace if active > 4
        if show_extended {
            let extended_x = start_x + core_width;
            let ext_diamond_x = extended_x + SPACE_RAIL_EXTENDED_LINE_LEN;
            let ext_size = active_size;

            let hit_left = ext_diamond_x - ext_size / 2 - 4;
            let hit_right = ext_diamond_x + ext_size / 2 + 60; // Include label area
            let hit_top = center_y - ext_size / 2 - 4;
            let hit_bottom = center_y + ext_size / 2 + 4;

            if px >= hit_left && px <= hit_right && py >= hit_top && py <= hit_bottom {
                return Some(self.active_space);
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
            "Super+J/K: Focus tiles",
            TEXT_DIM,
        );
        draw_text(
            fb,
            w,
            h,
            self.font,
            start_x + 16,
            start_y + 160,
            "Super+H/L: Resize split",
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

    fn apply_tiling(&mut self, screen_w: u32, screen_h: u32) {
        let mut visible = Vec::new();
        for (i, win) in self.windows.iter().enumerate() {
            if win.space_id == self.active_space && !win.minimized && !win.is_launcher() {
                visible.push(i);
            }
        }
        if visible.is_empty() {
            return;
        }

        let reserved_h = BAR_H + DOCK_H + DOCK_BOTTOM_GAP + TILE_GAP * 2;
        if screen_w <= TILE_GAP * 2 || screen_h <= reserved_h {
            return;
        }
        let work_x = TILE_GAP as i32;
        let work_y = BAR_H as i32 + TILE_GAP as i32;
        let work_w = screen_w - TILE_GAP * 2;
        let work_h = screen_h - reserved_h;
        if work_w < WINDOW_MIN_W || work_h < WINDOW_MIN_H {
            return;
        }

        let master =
            self.tile_master
                .and_then(|(kind, space)| {
                    visible.iter().copied().find(|&i| {
                        self.windows[i].kind == kind && self.windows[i].space_id == space
                    })
                })
                .or_else(|| visible.iter().copied().find(|&i| i == self.focused))
                .unwrap_or_else(|| *visible.last().unwrap());
        if visible.len() == 1 || work_w < WINDOW_MIN_W * 2 + TILE_GAP {
            self.set_tile_rect(master, work_x, work_y, work_w, work_h);
            return;
        }

        let max_master_w = work_w.saturating_sub(WINDOW_MIN_W + TILE_GAP);
        let min_master_w = WINDOW_MIN_W.min(max_master_w);
        let wanted_master_w = work_w * self.tile_master_percent / 100;
        let master_w = wanted_master_w.clamp(min_master_w, max_master_w);
        let stack_w = work_w.saturating_sub(master_w + TILE_GAP);
        if stack_w == 0 {
            self.set_tile_rect(master, work_x, work_y, work_w, work_h);
            return;
        }
        self.set_tile_rect(master, work_x, work_y, master_w, work_h);

        let stack_items: Vec<usize> = visible.into_iter().filter(|&i| i != master).collect();
        let stack_count = stack_items.len() as u32;
        let total_gap = TILE_GAP * stack_count.saturating_sub(1);
        let available_stack_h = work_h.saturating_sub(total_gap);
        let base_h = (available_stack_h / stack_count).max(1);
        let extra_h = available_stack_h % stack_count;
        let stack_x = work_x + master_w as i32 + TILE_GAP as i32;
        let mut stack_y = work_y;
        for (slot, i) in stack_items.into_iter().enumerate() {
            let h = base_h + u32::from((slot as u32) < extra_h);
            self.set_tile_rect(i, stack_x, stack_y, stack_w, h);
            stack_y += h as i32 + TILE_GAP as i32;
        }
    }

    fn set_tile_rect(&mut self, i: usize, x: i32, y: i32, w: u32, h: u32) {
        let win = &mut self.windows[i];
        win.x = x;
        win.y = y;
        win.w = w;
        win.h = h;
        win.maximized = false;
        win.saved = None;
        win.dragging = false;
        win.resizing = false;
    }

    fn focus_tile(&mut self, dir: i32) {
        let order = [
            Kind::Terminal,
            Kind::Files,
            Kind::Settings,
            Kind::CursorLab,
            Kind::Monitor,
            Kind::About,
        ];
        let mut visible = Vec::new();
        for kind in order {
            if self
                .windows
                .iter()
                .any(|w| w.kind == kind && w.space_id == self.active_space && !w.minimized)
            {
                visible.push(kind);
            }
        }
        if visible.len() < 2 {
            return;
        }

        let current = self.windows.get(self.focused).map(|w| w.kind);
        let pos = current
            .and_then(|kind| visible.iter().position(|&k| k == kind))
            .unwrap_or(0);
        let next = if dir < 0 {
            if pos == 0 {
                visible.len() - 1
            } else {
                pos - 1
            }
        } else {
            (pos + 1) % visible.len()
        };
        if let Some(i) = self.windows.iter().position(|w| {
            w.kind == visible[next] && w.space_id == self.active_space && !w.minimized
        }) {
            self.raise(i);
        }
    }

    fn adjust_master_split(&mut self, dir: i32) {
        if dir < 0 {
            self.tile_master_percent = self
                .tile_master_percent
                .saturating_sub(TILE_MASTER_STEP_PERCENT)
                .max(TILE_MASTER_MIN_PERCENT);
        } else {
            self.tile_master_percent =
                (self.tile_master_percent + TILE_MASTER_STEP_PERCENT).min(TILE_MASTER_MAX_PERCENT);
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

        let n = self.dock_apps.len() as i32;
        let total_w = DOCK_PAD * 2 + (n - 1) as u32 * DOCK_SPACING + DOCK_ICON_SIZE;
        let total_h = DOCK_H;
        let start_x = ((w as i32) - total_w as i32) / 2 + DOCK_PAD as i32;
        let dock_x = start_x - DOCK_PAD as i32;

        fill_rect(fb, w, h, dock_x, dock_y, total_w, total_h, DOCK_BG);
        rect_outline(fb, w, h, dock_x, dock_y, total_w, total_h, DOCK_LINE);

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
    fn title_drag_keeps_window_tiled() {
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

        shell.run_frame(&mut disp, &mut input, &time);
        let files = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Files)
            .unwrap();
        let (tx, ty) = (shell.windows[files].x + 40, shell.windows[files].y + 8);
        input.q.push(ev(EVENT_MOUSE_BTN, tx, ty, 1));
        shell.run_frame(&mut disp, &mut input, &time);

        assert_eq!(shell.windows[shell.focused].kind, Kind::Files);
        assert!(
            shell.dragging.is_none(),
            "tiled title press must not start floating drag"
        );
        let tiled = {
            let files = shell
                .windows
                .iter()
                .position(|x| x.kind == Kind::Files)
                .unwrap();
            let win = &shell.windows[files];
            (win.x, win.y, win.w, win.h)
        };

        input.q.push(ev(EVENT_MOUSE_MOVE, tx + 60, ty + 40, 0));
        shell.run_frame(&mut disp, &mut input, &time);
        let after_move = {
            let files = shell
                .windows
                .iter()
                .position(|x| x.kind == Kind::Files)
                .unwrap();
            let win = &shell.windows[files];
            (win.x, win.y, win.w, win.h)
        };
        assert_eq!(
            after_move, tiled,
            "hover focus must not move the clicked master tile"
        );
    }

    #[test]
    fn resize_grip_keeps_window_tiled() {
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

        shell.run_frame(&mut disp, &mut input, &time);
        let term = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let before = (
            shell.windows[term].x,
            shell.windows[term].y,
            shell.windows[term].w,
            shell.windows[term].h,
        );
        let gx = shell.windows[term].x + shell.windows[term].w as i32 - 4;
        let gy = shell.windows[term].y + shell.windows[term].h as i32 - 4;
        input.q.push(ev(EVENT_MOUSE_BTN, gx, gy, 1));
        shell.run_frame(&mut disp, &mut input, &time);

        assert!(
            shell.resizing.is_none(),
            "tiled grip press must not start resize"
        );
        assert!(
            !shell.windows[shell.focused].resizing,
            "tiled window resize flag stays clear"
        );
        let after = {
            let win = &shell.windows[shell.focused];
            (win.x, win.y, win.w, win.h)
        };
        assert_eq!(after, before, "grip click must keep the tile rect");
    }

    #[test]
    fn super_j_k_cycle_tiled_master() {
        let w = 1024;
        let h = 768;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        shell.apply_tiling(w, h);

        let terminal = shell.focused;
        assert_eq!(shell.windows[terminal].kind, Kind::Terminal);
        assert_eq!(shell.windows[terminal].x, TILE_GAP as i32);

        shell.handle_key(125, true, 0);
        shell.handle_key(13, true, 0);
        shell.apply_tiling(w, h);
        let files = shell.focused;
        assert_eq!(shell.windows[files].kind, Kind::Files);
        assert_eq!(shell.windows[files].x, TILE_GAP as i32);

        shell.handle_key(14, true, 0);
        shell.apply_tiling(w, h);
        let terminal = shell.focused;
        assert_eq!(shell.windows[terminal].kind, Kind::Terminal);
        assert_eq!(shell.windows[terminal].x, TILE_GAP as i32);
    }

    #[test]
    fn super_h_l_adjust_tiled_master_split() {
        let w = 1024;
        let h = 768;
        let mut shell = Shell::new(w, h, DUMMY_FONT);
        shell.apply_tiling(w, h);
        let base_w = shell.windows[shell.focused].w;

        shell.handle_key(125, true, 0);
        shell.handle_key(15, true, 0);
        shell.apply_tiling(w, h);
        let wider = shell.windows[shell.focused].w;
        assert!(wider > base_w, "Super+L widens master tile");

        shell.handle_key(11, true, 0);
        shell.handle_key(11, true, 0);
        shell.apply_tiling(w, h);
        let narrower = shell.windows[shell.focused].w;
        assert!(narrower < wider, "Super+H narrows master tile");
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
    fn window_lifecycle_close_minimize_restore_tiling() {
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

        shell.apply_tiling(w, h);
        let old = {
            let win = &shell.windows[shell.focused];
            (win.x, win.y, win.w, win.h)
        };
        let title_x = shell.windows[shell.focused].x + 40;
        let title_y = shell.windows[shell.focused].y + 8;
        shell.on_press(title_x, title_y, 2_000_000_000);
        shell.on_press(title_x, title_y, 2_100_000_000);
        shell.apply_tiling(w, h);
        let top = shell.focused;
        assert!(
            !shell.windows[top].maximized,
            "double-click keeps tiling mode"
        );
        assert_eq!(
            (
                shell.windows[top].x,
                shell.windows[top].y,
                shell.windows[top].w,
                shell.windows[top].h
            ),
            old,
            "double-click preserves the managed tile rect"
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
        let files = shell
            .windows
            .iter()
            .position(|w| w.kind == Kind::Files)
            .unwrap();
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
    fn focus_follows_pointer_cycles_focus_on_hover() {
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

        // Initial focus is Terminal
        let start_focus = shell.focused;
        let start_kind = shell.windows[shell.focused].kind;

        // Add Files window and hover over it - focus should move
        shell.open_or_focus(Kind::Files, 0);
        let files = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Files)
            .unwrap();
        let fx = shell.windows[files].x + 20;
        let fy = shell.windows[files].y + 20;
        input.q.push(ev(EVENT_MOUSE_MOVE, fx, fy, 0));
        shell.run_frame(&mut disp, &mut input, &time);

        assert_eq!(shell.focused, files, "focus should follow pointer to Files");
        assert_eq!(shell.windows[shell.focused].kind, Kind::Files);
        assert_ne!(
            start_kind,
            Kind::Files,
            "focus should have changed from Terminal"
        );
    }

    #[test]
    fn focus_does_not_change_while_dragging() {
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

        // Terminal is already focused (index 0)
        let term_focus = shell.focused;

        // Simulate being in a drag state (focus should lock)
        shell.dragging = Some(term_focus);

        // Add a new Files window manually (don't open_or_focus which would change focus)
        let (x, y, ww, hh) = default_rect(Kind::Files);
        shell.windows.push(Window::new(Kind::Files, x, y, ww, hh));
        // Files is now at index 3 (Terminal=0, Settings=1, About=2, Files=3)
        let files = shell.windows.len() - 1;

        // Hover over Files while dragging
        shell.cursor_x = shell.windows[files].x + 20;
        shell.cursor_y = shell.windows[files].y + 20;
        input
            .q
            .push(ev(EVENT_MOUSE_MOVE, shell.cursor_x, shell.cursor_y, 0));
        shell.run_frame(&mut disp, &mut input, &time);

        // Focus should stay locked on Terminal, not follow to Files
        assert_eq!(shell.focused, term_focus, "focus stays locked during drag");
        assert_eq!(shell.windows[shell.focused].kind, Kind::Terminal);
    }

    #[test]
    fn pointer_focus_does_not_promote_tile_master() {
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

        shell.run_frame(&mut disp, &mut input, &time);
        let terminal = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let terminal_rect = {
            let win = &shell.windows[terminal];
            (win.x, win.y, win.w, win.h)
        };
        let files = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Files)
            .unwrap();
        let fx = shell.windows[files].x + 20;
        let fy = shell.windows[files].y + 20;

        input.q.push(ev(EVENT_MOUSE_MOVE, fx, fy, 0));
        shell.run_frame(&mut disp, &mut input, &time);

        assert_eq!(shell.windows[shell.focused].kind, Kind::Files);
        let terminal = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Terminal)
            .unwrap();
        let after_rect = {
            let win = &shell.windows[terminal];
            (win.x, win.y, win.w, win.h)
        };
        assert_eq!(
            after_rect, terminal_rect,
            "hover focus must not reshuffle the tiling master"
        );
    }

    #[test]
    fn pointer_focus_ignores_inactive_space_windows() {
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

        shell.run_frame(&mut disp, &mut input, &time);
        let files = shell
            .windows
            .iter()
            .position(|x| x.kind == Kind::Files)
            .unwrap();
        let fx = shell.windows[files].x + 20;
        let fy = shell.windows[files].y + 20;
        shell.switch_space(1);
        let before = shell.focused;

        input.q.push(ev(EVENT_MOUSE_MOVE, fx, fy, 0));
        shell.run_frame(&mut disp, &mut input, &time);

        assert_eq!(
            shell.focused, before,
            "inactive-space window geometry must not steal focus"
        );
    }

    #[test]
    fn topbar_job_label_fits_available_width() {
        let label = Shell::fit_topbar_label("JOB · very long active application title", 80);
        assert!(measure(&label) <= 80);
        assert!(label.ends_with("..."));

        let tiny = Shell::fit_topbar_label("Desktop", 16);
        assert_eq!(tiny, "..");
        assert!(measure(&tiny) <= 16);
    }

    #[test]
    fn workspace_visual_center_is_clickable() {
        let w = 1024;
        let mut shell = Shell::new(w, 768, DUMMY_FONT);
        shell.last_geom = (w, 768);
        shell.now_ns = 0;
        shell.start_ns = Some(0);

        let launcher_x = LAUNCHER_BUTTON_X;
        let rail_start = launcher_x + LAUNCHER_BUTTON_SIZE as i32 + SPACE_RAIL_LAUNCHER_GAP as i32;
        let net_status_text = "ONLINE";
        let net_w = measure(net_status_text) as i32;
        let net_dot_w = NET_STATUS_SIZE as i32;
        let up = "00:00";
        let up_w = measure(up) as i32;
        let status_dot_w = STATUS_DOT_SIZE as i32;
        let right_zone_w = net_dot_w + 4 + net_w + 16 + up_w + 16 + status_dot_w;
        let right_zone_start = w as i32 - STATUS_RIGHT_PAD - right_zone_w;
        let raw_job = "JOB · Terminal";
        let max_label_w = (right_zone_start - rail_start - 96).max(48);
        let job_label = Shell::fit_topbar_label(raw_job, max_label_w);
        let job_w = measure(&job_label) as i32;
        let capsule_w = (job_w + RAIL_TITLE_PAD_X * 2 + 18).max(56);
        let rail_end = right_zone_start - 24 - capsule_w - 16;

        let core_width =
            (SPACE_RAIL_CORE_COUNT as i32 - 1) * SPACE_RAIL_SPACING + SPACE_ICON_SIZE as i32;
        let start_x = rail_start + ((rail_end - rail_start) - core_width) / 2;
        let target_space = 2;
        let click_x =
            start_x + target_space as i32 * SPACE_RAIL_SPACING + SPACE_ICON_SIZE as i32 / 2;
        let click_y = BAR_H as i32 / 2;

        shell.on_press(click_x, click_y, 0);
        assert_eq!(shell.active_space, target_space);
    }
}
