//! A mock window for YOU Shell: Ziqa-style chrome plus a small, TimeBackend-
//! driven animation system. Lifecycle: open/focus/minimize/maximize/close.
//! Animations (focus pulse, minimize-shrink-to-dock, launch-grow) only affect
//! how the window is *drawn*; hit-testing always uses the real rect so input
//! stays stable mid-animation.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::font::{draw_text, measure};
use crate::render::{draw_diamond, draw_dot, fill_circle, fill_rect, put_pixel, rect_outline};
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Terminal,
    Files,
    Settings,
    CursorLab,
    Monitor,
    About,
    Launcher,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Terminal => "Terminal",
            Kind::Files => "Files",
            Kind::Settings => "Settings",
            Kind::CursorLab => "Cursor Lab",
            Kind::Monitor => "System Monitor",
            Kind::About => "About ZiqaOS",
            Kind::Launcher => "Launcher",
        }
    }
    /// Dock/title-bar diamond core color.
    pub fn icon_color(self) -> u32 {
        match self {
            Kind::Terminal => ICON_TERMINAL,
            Kind::Files => ICON_FILES,
            Kind::Settings => ICON_SETTINGS,
            Kind::CursorLab => ICON_CURSOR,
            Kind::Monitor => ICON_MONITOR,
            Kind::About => ICON_ABOUT,
            Kind::Launcher => ACCENT,
        }
    }
}

/// Window animation kinds, all TimeBackend-driven.
#[derive(Clone, Copy, PartialEq)]
pub enum Anim {
    Focus,  // border pulse ring
    Min,    // shrink toward dock then hide
    Launch, // grow from dock then settle
}

#[repr(C)]
pub struct Window {
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub dragging: bool,
    pub resizing: bool,
    pub drag_off_x: i32,
    pub drag_off_y: i32,
    pub title: String,
    // Per-frame hover state (set by `update`).
    pub hovered: bool,
    pub close_hovered: bool,
    pub min_hovered: bool,
    pub max_hovered: bool,
    // Lifecycle
    pub minimized: bool,
    pub maximized: bool,
    pub saved: Option<(i32, i32, u32, u32)>, // saved position/size before maximize
    // Animation: (kind, start_ns, duration_ns)
    pub anim: Option<(Anim, u64, u64)>,
    // Space/workspace this window belongs to
    pub space_id: u8,
    // Dynamic console lines for Terminal
    pub terminal_lines: Vec<String>,
}

impl Window {
    pub fn new(kind: Kind, x: i32, y: i32, w: u32, h: u32) -> Self {
        Self {
            kind,
            x,
            y,
            w,
            h,
            dragging: false,
            resizing: false,
            drag_off_x: 0,
            drag_off_y: 0,
            title: Kind::label(kind).into(),
            hovered: false,
            close_hovered: false,
            min_hovered: false,
            max_hovered: false,
            minimized: false,
            maximized: false,
            saved: None,
            anim: None,
            space_id: 0,
            terminal_lines: Vec::new(),
        }
    }
}

impl Window {
    pub fn is_launcher(&self) -> bool {
        self.kind == Kind::Launcher
    }

    // --- hit testing (always on the real rect) ---
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w as i32 && py < self.y + self.h as i32
    }
    pub fn in_title_bar(&self, px: i32, py: i32) -> bool {
        self.contains(px, py) && py < self.y + TITLE_H as i32
    }
    pub fn in_close(&self, px: i32, py: i32) -> bool {
        px >= self.x + self.w as i32 - WINDOW_CLOSE_X0_FROM_RIGHT
            && px <= self.x + self.w as i32 - WINDOW_CLOSE_X1_FROM_RIGHT
            && py >= self.y + WINDOW_CLOSE_Y0
            && py <= self.y + WINDOW_CLOSE_Y1
    }
    pub fn in_min(&self, px: i32, py: i32) -> bool {
        px >= self.x + self.w as i32 - WINDOW_MIN_X0_FROM_RIGHT
            && px <= self.x + self.w as i32 - WINDOW_MIN_X1_FROM_RIGHT
            && py >= self.y + WINDOW_MIN_Y0
            && py <= self.y + WINDOW_MIN_Y1
    }
    pub fn in_max(&self, px: i32, py: i32) -> bool {
        px >= self.x + self.w as i32 - WINDOW_MAX_X0_FROM_RIGHT
            && px <= self.x + self.w as i32 - WINDOW_MAX_X1_FROM_RIGHT
            && py >= self.y + WINDOW_MAX_Y0
            && py <= self.y + WINDOW_MAX_Y1
    }
    pub fn in_grip(&self, px: i32, py: i32) -> bool {
        let gx = self.x + self.w as i32 - GRIP_SIZE as i32;
        let gy = self.y + self.h as i32 - GRIP_SIZE as i32;
        px >= gx && py >= gy
    }

    pub fn update(&mut self, cx: i32, cy: i32) {
        self.hovered = self.contains(cx, cy);
        self.close_hovered = self.in_close(cx, cy);
        self.min_hovered = self.in_min(cx, cy);
        self.max_hovered = self.in_max(cx, cy);
    }

    // ----- window lifecycle methods -----
    // Close button removes this window from the shell
    pub fn close(&mut self, shell_windows: &mut Vec<Window>, focused_index: &mut usize) {
        if let Some(pos) = shell_windows.iter().position(|w| w.kind == self.kind) {
            shell_windows.remove(pos);
            if *focused_index >= shell_windows.len() {
                *focused_index = shell_windows.len().saturating_sub(1);
            }
        }
    }
    // Minimize button hides window (animation)
    pub fn minimize(&mut self, now: u64) {
        if self.minimized {
            return;
        }
        self.anim = Some((Anim::Min, now, MINIMIZE_NS));
    }
    pub fn start_minimize(&mut self, now: u64) {
        self.minimize(now);
    }
    // Restore from minimized (via dock icon click)
    pub fn restore(&mut self, now: u64) {
        self.minimized = false;
        self.anim = Some((Anim::Launch, now, LAUNCHER_OPEN_NS));
    }
    // Toggle maximize/restore
    pub fn toggle_maximize(&mut self, screen_w: u32, screen_h: u32) {
        if self.maximized {
            if let Some((x, y, w, h)) = self.saved.take() {
                self.x = x;
                self.y = y;
                self.w = w;
                self.h = h;
            }
            self.maximized = false;
        } else {
            self.saved = Some((self.x, self.y, self.w, self.h));
            self.x = 0;
            self.y = BAR_H as i32;
            self.w = screen_w;
            self.h = screen_h - BAR_H - (DOCK_H + DOCK_BOTTOM_GAP);
            self.maximized = true;
        }
    }
    pub fn is_maximized(&self) -> bool {
        self.maximized
    }

    pub fn try_resize(&mut self, cx: i32, cy: i32) {
        let nw = (cx - self.x).max(WINDOW_MIN_W as i32) as u32;
        let nh = (cy - self.y).max(WINDOW_MIN_H as i32) as u32;
        self.w = nw;
        self.h = nh;
    }

    // --- animation lifecycle ---
    pub fn tick(&mut self, now: u64) -> bool {
        if let Some((kind, start, dur)) = self.anim {
            let age = now.saturating_sub(start);
            if age >= dur {
                match kind {
                    Anim::Min => {
                        self.anim = None;
                        self.minimized = true;
                        return true;
                    }
                    Anim::Launch | Anim::Focus => self.anim = None,
                }
            }
        }
        false
    }

    /// 0..1 progress of the current rect animation (0 = small/dock, 1 = full).
    fn rect_progress(&self, now: u64) -> f32 {
        if let Some((kind, start, dur)) = self.anim {
            let age = now.saturating_sub(start);
            let t = (age as f32 / dur as f32).clamp(0.0, 1.0);
            match kind {
                Anim::Launch => t,
                Anim::Min => 1.0 - t,
                Anim::Focus => 1.0,
            }
        } else {
            1.0
        }
    }

    /// Draw using the (possibly animated) rect. `screen` is the framebuffer size
    /// so we can anchor the minimize/launch scale at the dock.
    pub fn draw(&self, fb: &mut [u32], w: u32, h: u32, font: &[u8], focused: bool, now: u64) {
        if self.minimized {
            // Minized window is hidden from view, but dock icon remains
            return;
        }
        let (dx, dy, dw, dh) = self.animated_rect(w, h, now);
        self.draw_at(fb, w, h, font, focused, dx, dy, dw, dh);
        // Focus pulse ring around the focused window border.
        if focused {
            if let Some((Anim::Focus, start, dur)) = self.anim {
                let age = now.saturating_sub(start);
                if age < dur {
                    let t = age as f32 / dur as f32;
                    let inset = (t * FOCUS_PULSE_INSET) as i32;
                    let col =
                        lerp_color(WINDOW_BORDER_FOCUS, WINDOW_BG, (t * FOCUS_PULSE_MIX) as u32);
                    let _ = col;
                    rect_outline(
                        fb,
                        w,
                        h,
                        dx - inset,
                        dy - inset,
                        dw + inset as u32 * 2,
                        dh + inset as u32 * 2,
                        ACCENT_PULSE,
                    );
                }
            }
        }
    }

    fn animated_rect(&self, w: u32, h: u32, now: u64) -> (i32, i32, u32, u32) {
        let p = self.rect_progress(now);
        if p >= 1.0 {
            return (self.x, self.y, self.w, self.h);
        }
        // Anchor at dock center (bottom middle).
        let ax = (w / 2) as i32;
        let ay = (h - (DOCK_H / 2) - DOCK_BOTTOM_GAP) as i32;
        let cx = self.x + self.w as i32 / 2;
        let cy = self.y + self.h as i32 / 2;
        let nx = lerp_i32(cx, ax, 1.0 - p);
        let ny = lerp_i32(cy, ay, 1.0 - p);
        let nw = ((self.w as f32 * (MINIMIZE_SCALE_START + MINIMIZE_SCALE_RANGE * p)) as u32)
            .max(ANIM_MIN_SIDE);
        let nh = ((self.h as f32 * (MINIMIZE_SCALE_START + MINIMIZE_SCALE_RANGE * p)) as u32)
            .max(ANIM_MIN_SIDE);
        (nx - nw as i32 / 2, ny - nh as i32 / 2, nw, nh)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_at(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        focused: bool,
        x: i32,
        y: i32,
        ww: u32,
        hh: u32,
    ) {
        if self.dragging {
            fill_rect(
                fb,
                w,
                h,
                x + WINDOW_SHADOW_OFFSET,
                y + WINDOW_SHADOW_OFFSET,
                ww,
                hh,
                WINDOW_SHADOW,
            );
        }
        let body = if focused { WINDOW_BG_FOCUS } else { WINDOW_BG };
        fill_rect(fb, w, h, x, y, ww, hh, body);
        let border = if focused {
            WINDOW_BORDER_FOCUS
        } else {
            WINDOW_BORDER
        };
        rect_outline(fb, w, h, x, y, ww, hh, border);

        // Title bar
        let bar = if self.hovered {
            WINDOW_BAR_HOVER
        } else {
            WINDOW_BAR
        };
        fill_rect(fb, w, h, x, y, ww, TITLE_H, bar);
        rect_outline(fb, w, h, x, y, ww, TITLE_H, border);

        let label = self.title.as_str();
        let tw = measure(label);
        let tx = x + (ww as i32 - tw) / 2;
        draw_text(
            fb,
            w,
            h,
            font,
            tx,
            y + WINDOW_TITLE_TEXT_Y,
            label,
            TEXT_MAIN,
        );

        self.draw_controls(fb, w, h, x, y, ww);

        match self.kind {
            Kind::Terminal => self.draw_terminal(fb, w, h, font, x, y, ww, hh),
            Kind::Files => self.draw_files(fb, w, h, font, x, y, ww, hh),
            Kind::Settings => self.draw_settings(fb, w, h, font, x, y, ww, hh),
            Kind::CursorLab => self.draw_cursor_lab(fb, w, h, font, x, y, ww, hh),
            Kind::Monitor => self.draw_monitor(fb, w, h, font, x, y, ww, hh),
            Kind::About => self.draw_about(fb, w, h, font, x, y, ww, hh),
            Kind::Launcher => self.draw_launcher(fb, w, h, font, x, y, ww, hh),
        }

        // Resize grip
        let gx = x + ww as i32 - GRIP_SIZE as i32;
        let gy = y + hh as i32 - GRIP_SIZE as i32;
        for i in 0..GRIP_DOTS {
            draw_dot(
                fb,
                w,
                h,
                gx + GRIP_DOT_START + i * GRIP_DOT_STEP,
                gy + GRIP_SIZE as i32 - GRIP_DOT_START - i * GRIP_DOT_STEP,
                GRIP_DOT_SIZE,
                GRIP,
            );
        }
    }

    fn draw_controls(&self, fb: &mut [u32], w: u32, h: u32, x: i32, y: i32, ww: u32) {
        let min_x = x + ww as i32 - ((WINDOW_MIN_X0_FROM_RIGHT + WINDOW_MIN_X1_FROM_RIGHT) / 2);
        let min_y = y + ((WINDOW_MIN_Y0 + WINDOW_MIN_Y1) / 2);
        let max_x = x + ww as i32 - ((WINDOW_MAX_X0_FROM_RIGHT + WINDOW_MAX_X1_FROM_RIGHT) / 2);
        let max_y = y + ((WINDOW_MAX_Y0 + WINDOW_MAX_Y1) / 2);
        let close_x =
            x + ww as i32 - ((WINDOW_CLOSE_X0_FROM_RIGHT + WINDOW_CLOSE_X1_FROM_RIGHT) / 2);
        let close_y = y + ((WINDOW_CLOSE_Y0 + WINDOW_CLOSE_Y1) / 2);

        self.draw_min_control(fb, w, h, min_x, min_y);
        self.draw_max_control(fb, w, h, max_x, max_y);
        self.draw_close_control(fb, w, h, close_x, close_y);
    }

    fn draw_min_control(&self, fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32) {
        let pressed = matches!(self.anim, Some((Anim::Min, _, _)));
        let cy = cy + if pressed { WINDOW_CTRL_PRESS_DY } else { 0 };
        let col = if self.min_hovered {
            WINDOW_CTRL_HOVER
        } else {
            WINDOW_CTRL_IDLE
        };
        if pressed {
            Self::diamond_outline(fb, w, h, cx, cy, WINDOW_CTRL_PRESS_RING_SIZE, ACCENT_PULSE);
        } else if self.min_hovered {
            Self::diamond_outline(fb, w, h, cx, cy, WINDOW_CTRL_HOVER_RING_SIZE, ACCENT_PULSE);
        }
        fill_circle(fb, w, h, cx, cy, WINDOW_CTRL_DOT_R, col);
    }

    fn draw_max_control(&self, fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32) {
        let col = if self.max_hovered {
            WINDOW_CTRL_HOVER
        } else {
            WINDOW_CTRL_IDLE
        };
        Self::diamond_outline(fb, w, h, cx, cy, WINDOW_CTRL_ICON_SIZE, col);
        Self::corner_ticks(fb, w, h, cx, cy, self.maximized, col);
    }

    fn draw_close_control(&self, fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32) {
        if self.close_hovered {
            draw_diamond(fb, w, h, cx, cy, WINDOW_CTRL_ICON_SIZE, DANGER);
            Self::diag(fb, w, h, cx - 3, cy - 3, cx + 3, cy + 3, WINDOW_CTRL_HOVER);
            Self::diag(fb, w, h, cx - 3, cy + 3, cx + 3, cy - 3, WINDOW_CTRL_HOVER);
        } else {
            Self::diamond_outline(fb, w, h, cx, cy, WINDOW_CTRL_ICON_SIZE, WINDOW_CTRL_IDLE);
        }
    }

    fn diamond_outline(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, size: u32, col: u32) {
        let half = (size / 2) as i32;
        for d in 0..=half {
            put_pixel(fb, w, h, cx + d, cy - half + d, col);
            put_pixel(fb, w, h, cx + half - d, cy + d, col);
            put_pixel(fb, w, h, cx - d, cy + half - d, col);
            put_pixel(fb, w, h, cx - half + d, cy - d, col);
        }
    }

    fn corner_ticks(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, inward: bool, col: u32) {
        let o = WINDOW_CTRL_TICK_OUTER;
        let i = WINDOW_CTRL_TICK_INNER;
        if inward {
            Self::hline(fb, w, h, cx - i, cx - 1, cy - i, col);
            Self::vline(fb, w, h, cx - i, cy - i, cy - 1, col);
            Self::hline(fb, w, h, cx + 1, cx + i, cy - i, col);
            Self::vline(fb, w, h, cx + i, cy - i, cy - 1, col);
            Self::hline(fb, w, h, cx - i, cx - 1, cy + i, col);
            Self::vline(fb, w, h, cx - i, cy + 1, cy + i, col);
            Self::hline(fb, w, h, cx + 1, cx + i, cy + i, col);
            Self::vline(fb, w, h, cx + i, cy + 1, cy + i, col);
        } else {
            Self::hline(fb, w, h, cx - o, cx - i, cy - o, col);
            Self::vline(fb, w, h, cx - o, cy - o, cy - i, col);
            Self::hline(fb, w, h, cx + i, cx + o, cy - o, col);
            Self::vline(fb, w, h, cx + o, cy - o, cy - i, col);
            Self::hline(fb, w, h, cx - o, cx - i, cy + o, col);
            Self::vline(fb, w, h, cx - o, cy + i, cy + o, col);
            Self::hline(fb, w, h, cx + i, cx + o, cy + o, col);
            Self::vline(fb, w, h, cx + o, cy + i, cy + o, col);
        }
    }

    fn hline(fb: &mut [u32], w: u32, h: u32, x0: i32, x1: i32, y: i32, col: u32) {
        for x in x0..=x1 {
            put_pixel(fb, w, h, x, y, col);
        }
    }

    fn vline(fb: &mut [u32], w: u32, h: u32, x: i32, y0: i32, y1: i32, col: u32) {
        for y in y0..=y1 {
            put_pixel(fb, w, h, x, y, col);
        }
    }

    fn diag(fb: &mut [u32], w: u32, h: u32, x0: i32, y0: i32, x1: i32, y1: i32, col: u32) {
        let dx = if x1 >= x0 { 1 } else { -1 };
        let dy = if y1 >= y0 { 1 } else { -1 };
        let mut x = x0;
        let mut y = y0;
        loop {
            put_pixel(fb, w, h, x, y, col);
            if x == x1 && y == y1 {
                break;
            }
            x += dx;
            y += dy;
        }
    }

    // --- content renderers (all take the animated rect) ---
    fn draw_terminal(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        let max_chars = ((_ww - 16) / 8).max(1) as usize;

        let mut lines_to_draw = Vec::new();
        if self.terminal_lines.is_empty() {
            let lines = [
                "ziqa> status",
                "Shell: YOU Shell",
                "Backend: framebuffer",
                "Input: connected",
                "Display: XRGB8888",
            ];
            for l in lines {
                lines_to_draw.push(l.to_string());
            }
        } else {
            for line in self.terminal_lines.iter() {
                let mut s = line.as_str();
                while !s.is_empty() {
                    let mut len = s.len().min(max_chars);
                    // Ensure we don't slice in the middle of a multi-byte UTF-8 char
                    while len > 0 && !s.is_char_boundary(len) {
                        len -= 1;
                    }
                    if len == 0 { break; }
                    lines_to_draw.push(s[..len].to_string());
                    s = &s[len..];
                }
            }
        }

        // Only draw the last N lines that fit in the window height
        let max_visible_lines = ((_hh - TITLE_H - 16) as i32 / CONTENT_LINE_H).max(1) as usize;
        let len = lines_to_draw.len();
        let start_idx = if len > max_visible_lines { len - max_visible_lines } else { 0 };

        for l in &lines_to_draw[start_idx..] {
            draw_text(fb, w, h, font, x + CONTENT_PAD_X, yy, l, TEXT_MAIN);
            yy += CONTENT_LINE_H;
        }

        // Draw cursor at the end of the last line
        let last_line = lines_to_draw.last().map(|s| s.as_str()).unwrap_or("");
        draw_text(
            fb,
            w,
            h,
            font,
            x + CONTENT_PAD_X + (last_line.len() * 8) as i32,
            yy - CONTENT_LINE_H,
            "_",
            CURSOR,
        );
    }

    fn draw_files(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let lines = ["home/", "system/", "apps/", "desktop/", "kernel/"];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for l in lines {
            draw_diamond(
                fb,
                w,
                h,
                x + LIST_ICON_X,
                yy + LIST_ICON_Y,
                FILE_ICON_SIZE,
                ICON_FILES,
            );
            draw_text(fb, w, h, font, x + LIST_TEXT_X, yy, l, TEXT_DIM);
            yy += CONTENT_LINE_H;
        }
    }

    fn draw_settings(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let lines = [
            "Appearance",
            "Cursor",
            "Dock",
            "Performance",
            "Kernel",
            "About",
        ];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for l in lines {
            draw_dot(
                fb,
                w,
                h,
                x + LIST_ICON_X,
                yy + LIST_ICON_Y,
                SETTINGS_DOT_SIZE,
                NUCLEUS_CORE,
            );
            draw_text(fb, w, h, font, x + LIST_TEXT_X, yy, l, TEXT_DIM);
            yy += CONTENT_LINE_H;
        }
    }

    fn draw_cursor_lab(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let states = [
            ("Normal", CURSOR),
            ("Hover", CURSOR_HOVER),
            ("Pressed", STATUS_DOT),
            ("Drag", NUCLEUS_CORE),
            ("Resize", ACCENT),
            ("Text", TEXT_MAIN),
            ("Loading", ICON_MONITOR),
            ("Denied", DANGER),
        ];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for (name, col) in states {
            draw_diamond(
                fb,
                w,
                h,
                x + APP_ICON_X,
                yy + APP_ICON_Y,
                APP_ICON_SIZE,
                col,
            );
            draw_text(fb, w, h, font, x + APP_TEXT_X, yy, name, TEXT_DIM);
            yy += CONTENT_LINE_H;
        }
    }

    fn draw_monitor(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let lines = ["CPU: mock 0%", "MEM: mock 0 KB", "Tasks: 3", "Uptime: host"];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for l in lines {
            draw_text(fb, w, h, font, x + CONTENT_PAD_X, yy, l, TEXT_DIM);
            yy += CONTENT_LINE_H;
        }
    }

    fn draw_about(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let lines = ["YOU OS / ZiqaKernel", "Host preview build", "Nucleus UI"];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for l in lines {
            draw_text(fb, w, h, font, x + CONTENT_PAD_X, yy, l, TEXT_MAIN);
            yy += CONTENT_LINE_H;
        }
    }

    fn draw_launcher(
        &self,
        fb: &mut [u32],
        w: u32,
        h: u32,
        font: &[u8],
        x: i32,
        y: i32,
        _ww: u32,
        _hh: u32,
    ) {
        let apps = [
            ("Terminal", ICON_TERMINAL),
            ("Files", ICON_FILES),
            ("Settings", ICON_SETTINGS),
            ("Cursor Lab", ICON_CURSOR),
            ("System Monitor", ICON_MONITOR),
            ("About ZiqaOS", ICON_ABOUT),
        ];
        let mut yy = y + TITLE_H as i32 + CONTENT_PAD_Y;
        for (name, col) in apps {
            draw_diamond(
                fb,
                w,
                h,
                x + APP_ICON_X,
                yy + APP_ICON_Y,
                APP_ICON_SIZE,
                col,
            );
            draw_text(fb, w, h, font, x + APP_TEXT_X, yy, name, TEXT_MAIN);
            yy += LAUNCHER_ROW_H;
        }
    }

    pub fn launcher_item_at(&self, px: i32, py: i32) -> Option<Kind> {
        if self.kind != Kind::Launcher
            || !self.contains(px, py)
            || py < self.y + TITLE_H as i32 + CONTENT_PAD_Y
        {
            return None;
        }
        let row = ((py - (self.y + TITLE_H as i32 + CONTENT_PAD_Y)) / LAUNCHER_ROW_H) as usize;
        [
            Kind::Terminal,
            Kind::Files,
            Kind::Settings,
            Kind::CursorLab,
            Kind::Monitor,
            Kind::About,
        ]
        .get(row)
        .copied()
    }
}

fn lerp_i32(a: i32, b: i32, t: f32) -> i32 {
    a + ((b - a) as f32 * t) as i32
}

fn lerp_color(a: u32, b: u32, t: u32) -> u32 {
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
