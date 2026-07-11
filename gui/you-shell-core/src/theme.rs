//! Central theme + spacing tokens for YOU Shell. One file controls the whole
//! visual identity — change a token here, the whole desktop changes. Every
//! color used by `shell.rs`/`window.rs` must come from here (no hardcoded RGB).

use crate::render::rgb;

// --- Background ----------------------------------------------------------
pub const BACKGROUND_TOP: u32 = rgb(0x13, 0x1f, 0x2e);
pub const BACKGROUND_BOTTOM: u32 = rgb(0x0b, 0x13, 0x1e);
pub const GRID_LINE: u32 = rgb(0x17, 0x24, 0x35);

// --- Brand / accent ------------------------------------------------------
pub const NUCLEUS_CORE: u32 = rgb(0x7d, 0xbd, 0xff); // Ziqa Nucleus diamond
pub const NUCLEUS_DIM: u32 = rgb(0x2a, 0x44, 0x66);
pub const ACCENT: u32 = rgb(0x7d, 0xbd, 0xff); // alias of nucleus core
pub const ACCENT_HOVER: u32 = rgb(0xb6, 0xe0, 0xff);
pub const ACCENT_PULSE: u32 = rgb(0x39, 0x4a, 0x5e); // soft glow / click ring

// --- Chrome bars ---------------------------------------------------------
pub const RAIL_BG: u32 = rgb(0x1b, 0x1b, 0x1b);
pub const RAIL_LINE: u32 = rgb(0x36, 0x36, 0x36);
pub const DOCK_BG: u32 = rgb(0x1b, 0x1b, 0x1b);
pub const DOCK_LINE: u32 = rgb(0x36, 0x36, 0x36);

// --- Text ----------------------------------------------------------------
pub const TEXT_MAIN: u32 = rgb(0xe7, 0xe7, 0xe7);
pub const TEXT_DIM: u32 = rgb(0x9a, 0x9a, 0x9a);
pub const STATUS_DOT: u32 = rgb(0x9a, 0xc6, 0xe0);
pub const TEXT: u32 = TEXT_MAIN;
pub const NUCLEUS: u32 = NUCLEUS_CORE;

// --- Windows -------------------------------------------------------------
pub const WINDOW_BG: u32 = rgb(0x1e, 0x27, 0x38);
pub const WINDOW_BG_FOCUS: u32 = rgb(0x24, 0x30, 0x45);
pub const WINDOW_BAR: u32 = rgb(0x13, 0x1b, 0x29);
pub const WINDOW_BAR_HOVER: u32 = rgb(0x1c, 0x27, 0x3b);
pub const WINDOW_BORDER: u32 = rgb(0x36, 0x3e, 0x52);
pub const WINDOW_BORDER_FOCUS: u32 = rgb(0x7d, 0xbd, 0xff);
pub const WINDOW_SHADOW: u32 = rgb(0x05, 0x09, 0x12);

// --- Buttons / danger ----------------------------------------------------
pub const DANGER: u32 = rgb(0xf0, 0x5a, 0x6e);
pub const DANGER_HOVER: u32 = rgb(0xff, 0x8a, 0x9c);
pub const BTN_MIN: u32 = rgb(0x3a, 0x46, 0x5e);
pub const WINDOW_CTRL_IDLE: u32 = BTN_MIN;
pub const WINDOW_CTRL_HOVER: u32 = TEXT_MAIN;
pub const BTN_CLOSE: u32 = WINDOW_CTRL_IDLE;
pub const GRIP: u32 = rgb(0x46, 0x56, 0x74);

// --- Cursor: Ziqa Living Nucleus ----------------------------------------
// Center-hotspot cursor: a precise bright dot is the click point; a faint
// diamond "skeleton" carries the Ziqa nucleus identity; a directional energy
// field (visual only, never in hit-testing) reacts to motion/hover. No PNG.
// Colors below must be the ONLY cursor colors used in rendering.
pub const CURSOR_HOTSPOT: u32 = rgb(0xF4, 0xFB, 0xFF); // bright center dot = click point
pub const CURSOR_CORE: u32 = rgb(0x7d, 0xbd, 0xff); // nucleus diamond skeleton
pub const CURSOR_FIELD: u32 = rgb(0x4f, 0x78, 0xa8); // dim energy field (normal)
pub const CURSOR_FIELD_STRONG: u32 = rgb(0xb6, 0xe0, 0xff); // hover / interaction field
pub const CURSOR_DRAG: u32 = rgb(0x57, 0xe3, 0xc2); // drag nucleus accent
pub const CURSOR_DENIED: u32 = rgb(0xFF, 0x64, 0x7C); // denied flash
pub const CURSOR_SHADOW: u32 = rgb(0x05, 0x09, 0x12); // dark contrast backing
                                                      // Aliases for Cursor Lab window
pub const CURSOR: u32 = CURSOR_HOTSPOT;
pub const CURSOR_HOVER: u32 = CURSOR_FIELD_STRONG;

// Geometry (px). Hotspot is the shell cursor (x,y); bbox is centered on it.
pub const CURSOR_DOT_SIZE: u32 = 2; // hotspot dot diameter
pub const CURSOR_DIAMOND_NORMAL: u32 = 17; // normal skeleton diamond (odd) -> ~18 bbox
pub const CURSOR_DIAMOND_HOVER: u32 = 19; // hover skeleton diamond (<=24 bbox)
pub const CURSOR_FIELD_REACH: i32 = 3; // movement field stretch (px)

// Timing (ns)
pub const CURSOR_PRESS_PULSE_NS: u64 = 130_000_000; // 120-140ms
pub const CURSOR_MOVE_FIELD_NS: u64 = 90_000_000; // field fade 80-100ms
pub const CURSOR_LOAD_TICK_NS: u64 = 83_333_333; // ~12fps orbit
                                                 // --- Enhanced cursor physics & shape math --------------------------------
pub const CURSOR_FIELD_MAX_STRETCH: u32 = 8; // max extra field px at top speed
pub const MORPH_MAX_SPEED: u32 = 6; // speed (px/frame) for full stretch
pub const ROTATE_SPEED_THRESHOLD: u32 = 1; // speed above which skeleton rotates
pub const WOBBLE_TRIGGER_SPEED: u32 = 2; // decel (px/frame) to start wobble
pub const WOBBLE_MAX_AMP: u32 = 32; // Q8 wobble amplitude cap
pub const WOBBLE_PHASE_STEP: u8 = 24; // phase advance/frame (~10 cycle)

// --- App icon colors (dock / cursor lab) ----------------------------------
pub const ICON_TERMINAL: u32 = rgb(0x39, 0x7d, 0xd8);
pub const ICON_FILES: u32 = rgb(0x2f, 0xb3, 0x72);
pub const ICON_SETTINGS: u32 = rgb(0xa8, 0x72, 0xd8);
pub const ICON_CURSOR: u32 = rgb(0x7d, 0xbd, 0xff);
pub const ICON_MONITOR: u32 = rgb(0xe0, 0xaf, 0x68);
pub const ICON_ABOUT: u32 = rgb(0x9a, 0xc6, 0xe0);

// --- Spacing / geometry (px) --------------------------------------------
pub const BAR_H: u32 = 38;
pub const DOCK_H: u32 = 40;
pub const DOCK_PAD: u32 = 24;
pub const DOCK_BOTTOM_GAP: u32 = 16;
pub const DOCK_SPACING: u32 = 80;
pub const DOCK_ICON_SIZE: u32 = 24;
pub const GRID_STEP: i32 = 48;
pub const TITLE_H: u32 = 24;
pub const WINDOW_MIN_W: u32 = 160;
pub const WINDOW_MIN_H: u32 = 120;
pub const GRIP_SIZE: u32 = 14;

pub const INITIAL_TERMINAL: (i32, i32, u32, u32) = (140, 120, 460, 300);
pub const INITIAL_FILES: (i32, i32, u32, u32) = (620, 200, 320, 220);
pub const INITIAL_SETTINGS: (i32, i32, u32, u32) = (300, 380, 300, 200);
pub const INITIAL_CURSOR_LAB: (i32, i32, u32, u32) = (480, 120, 220, 200);
pub const INITIAL_MONITOR: (i32, i32, u32, u32) = (180, 300, 240, 200);
pub const INITIAL_ABOUT: (i32, i32, u32, u32) = (420, 320, 280, 150);
pub const INITIAL_LAUNCHER: (i32, i32, u32, u32) = (400, 160, 280, 220);

pub const WINDOW_BUTTON_SIZE: u32 = 8;
pub const WINDOW_CLOSE_X0_FROM_RIGHT: i32 = 16;
pub const WINDOW_CLOSE_X1_FROM_RIGHT: i32 = 8;
pub const WINDOW_CLOSE_Y0: i32 = 8;
pub const WINDOW_CLOSE_Y1: i32 = 16;
pub const WINDOW_MIN_X0_FROM_RIGHT: i32 = 30;
pub const WINDOW_MIN_X1_FROM_RIGHT: i32 = 22;
pub const WINDOW_MIN_Y0: i32 = 11;
pub const WINDOW_MIN_Y1: i32 = 13;
pub const WINDOW_MIN_BUTTON_H: u32 = 2;
pub const WINDOW_MAX_X0_FROM_RIGHT: i32 = 44;
pub const WINDOW_MAX_X1_FROM_RIGHT: i32 = 36;
pub const WINDOW_MAX_Y0: i32 = 8;
pub const WINDOW_MAX_Y1: i32 = 16;
pub const WINDOW_CTRL_ICON_SIZE: u32 = 11;
pub const WINDOW_CTRL_HOVER_RING_SIZE: u32 = 17;
pub const WINDOW_CTRL_PRESS_RING_SIZE: u32 = 21;
pub const WINDOW_CTRL_DOT_R: i32 = 3;
pub const WINDOW_CTRL_PRESS_DY: i32 = 2;
pub const WINDOW_CTRL_TICK_OUTER: i32 = 7;
pub const WINDOW_CTRL_TICK_INNER: i32 = 4;
pub const WINDOW_SHADOW_OFFSET: i32 = 6;
pub const WINDOW_TITLE_TEXT_Y: i32 = 6;
pub const FOCUS_PULSE_INSET: f32 = 6.0;
pub const FOCUS_PULSE_MIX: f32 = 200.0;
pub const MINIMIZE_SCALE_START: f32 = 0.25;
pub const MINIMIZE_SCALE_RANGE: f32 = 0.75;
pub const ANIM_MIN_SIDE: u32 = 8;
pub const GRIP_DOTS: i32 = 3;
pub const GRIP_DOT_START: i32 = 4;
pub const GRIP_DOT_STEP: i32 = 3;
pub const GRIP_DOT_SIZE: u32 = 2;

pub const CONTENT_PAD_X: i32 = 8;
pub const CONTENT_PAD_Y: i32 = 8;
pub const CONTENT_LINE_H: i32 = 16;
pub const LIST_ICON_X: i32 = 10;
pub const LIST_TEXT_X: i32 = 20;
pub const LIST_ICON_Y: i32 = 6;
pub const FILE_ICON_SIZE: u32 = 7;
pub const SETTINGS_DOT_SIZE: u32 = 4;
pub const APP_ICON_X: i32 = 14;
pub const APP_TEXT_X: i32 = 28;
pub const APP_ICON_Y: i32 = 6;
pub const APP_ICON_SIZE: u32 = 9;
pub const LAUNCHER_ROW_H: i32 = 18;

// --- Animation timing (ns) ----------------------------------------------
pub const CLICK_PULSE_NS: u64 = 160_000_000;
pub const FOCUS_PULSE_NS: u64 = 220_000_000;
pub const LAUNCHER_OPEN_NS: u64 = 140_000_000;
pub const MINIMIZE_NS: u64 = 180_000_000;

// --- Top rail / branding constants ---------------------------------------
pub const BRAND_ICON_X: i32 = 8;
pub const BRAND_ICON_SIZE: u32 = 16;
pub const BRAND_TEXT_X: i32 = 28;
pub const RAIL_TEXT_Y: i32 = 10;

pub const LAUNCHER_BUTTON_X: i32 = 92;
pub const LAUNCHER_BUTTON_X0: i32 = 86;
pub const LAUNCHER_BUTTON_X1: i32 = 98;
pub const LAUNCHER_BUTTON_SIZE: u32 = 12;
pub const RAIL_TITLE_PAD_X: i32 = 8;
pub const RAIL_TITLE_CAPSULE_Y: i32 = 5;
pub const RAIL_TITLE_CAPSULE_H: u32 = 22;

pub const STATUS_RIGHT_PAD: i32 = 16;
pub const STATUS_DOT_RIGHT_PAD: i32 = 8;
pub const STATUS_DOT_SIZE: u32 = 8;

// --- Nucleus background constants ----------------------------------------
pub const NUCLEUS_OUTER_SIZE: u32 = 48;
pub const NUCLEUS_INNER_SIZE: u32 = 24;
pub const NUCLEUS_ORBIT_DOTS: [i32; 4] = [18, 24, 30, 36];
pub const FIELD_DOT_SIZE: u32 = 3;

// --- Dock constants ------------------------------------------------------
pub const DOCK_HOVER_LIFT: i32 = 4;
pub const DOCK_HOVER_DOT_X_PAD: i32 = 4;
pub const DOCK_HOVER_DOT_Y: i32 = 4;
pub const DOCK_GLOW_PAD: u32 = 4;
pub const DOCK_ACTIVE_DOT_Y_PAD: i32 = 4;
pub const DOCK_DOT_SIZE: u32 = 4;

// --- Interaction timing --------------------------------------------------
pub const DOUBLE_CLICK_NS: u64 = 300_000_000;
// --- Space/Workspace constants -------------------------------------------
pub const SPACE_MAX: u8 = 9;
pub const SPACE_HOME: u8 = 0;
pub const SPACE_RAIL_CORE_COUNT: usize = 5; // First 5 workspaces always visible
pub const SPACE_ICON_SIZE: u32 = 14; // Inactive diamond size
pub const SPACE_ICON_ACTIVE_SIZE: u32 = 18; // Active diamond size
pub const SPACE_ICON_Y: i32 = 8; // Vertical position (upper part of bar)
pub const SPACE_RAIL_LINE_COLOR: u32 = rgb(0x3a, 0x4a, 0x5a); // Connector line color
pub const SPACE_RAIL_LINE_ACTIVE: u32 = rgb(0x5a, 0x7a, 0x9a); // Active connector line
pub const SPACE_RAIL_LINE_EXTENDED: u32 = rgb(0x3a, 0x4a, 0x5a); // Extended line
pub const SPACE_RAIL_SPACING: i32 = 30; // Space between diamonds (wider for clarity)
pub const SPACE_RAIL_EXTENDED_GAP: i32 = 24; // Gap before extended workspace
pub const SPACE_RAIL_EXTENDED_LINE_LEN: i32 = 60; // Length of extended connector line
pub const SPACE_RAIL_GLOW_SIZE: u32 = 18; // Glow effect size for active workspace
pub const SPACE_ACTIVE_DOT_SIZE: u32 = 4;
pub const SPACE_RAIL_GLOW_COLOR: u32 = rgb(0x2a, 0x4a, 0x6a); // Subtle glow color
pub const SPACE_RAIL_HIGHLIGHT: u32 = rgb(0x9a, 0xd0, 0xff); // Diamond highlight color
pub const SPACE_RAIL_SHADOW: u32 = rgb(0x1a, 0x2a, 0x3a); // Diamond shadow color
pub const SPACE_MAP_CARD_W: u32 = 120;
pub const SPACE_MAP_CARD_H: u32 = 80;
pub const SPACE_MAP_PADDING: u32 = 16;
pub const SPACE_MAP_START_X: i32 = 64;
pub const SPACE_MAP_START_Y: i32 = 80;
// --- Space rail responsive layout ----------------------------------------
pub const SPACE_RAIL_MIN_SPACING: u32 = 8; // Minimum px between space indicators
pub const SPACE_RAIL_TITLE_RESERVE: u32 = 200; // Pixels reserved for centered title
pub const SPACE_RAIL_LAUNCHER_GAP: u32 = 8; // Gap after launcher button
pub const SPACE_RAIL_MIN_AVAILABLE: u32 = 20; // Minimum available width to draw
                                              // --- Network status indicator ---------------------------------------------
pub const NET_STATUS_ONLINE: u32 = rgb(0x5a, 0xc6, 0x7a); // Green for online
pub const NET_STATUS_OFFLINE: u32 = rgb(0x9a, 0x9a, 0x9a); // Gray for offline
pub const NET_STATUS_SIZE: u32 = 8; // Status dot size

// --- Tiling layout ---------------------------------------------------------
pub const TILE_GAP: u32 = 8;
pub const TILE_MASTER_PERCENT: u32 = 58;
pub const TILE_MASTER_MIN_PERCENT: u32 = 35;
pub const TILE_MASTER_MAX_PERCENT: u32 = 75;
pub const TILE_MASTER_STEP_PERCENT: u32 = 5;
