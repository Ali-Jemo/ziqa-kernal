# YOU OS / ZiqaOS — GUI Architecture Report

> **Date:** 2026-07-14 (ground-truth pass)  
> **Kernel:** ZiqaKernel v0.1.0 (Rust nightly, `no_std`)  
> **Resolution:** 1280x960 @ 60 Hz (QEMU/VNC), XRGB8888  
> **Status:** YOU Shell path stable — measured full-frame present; no GPF/panics on that path  
> **Live path canon:** [`LIVE_PATH.md`](LIVE_PATH.md) — if this report conflicts, `LIVE_PATH.md` wins

---

## Table of Contents

0. [Live Path Ground Truth](#0-live-path-ground-truth)
1. [Executive Summary](#1-executive-summary)
2. [System Architecture Overview](#2-system-architecture-overview)
3. [GUI Component Inventory](#3-gui-component-inventory)
4. [Rendering Pipeline](#4-rendering-pipeline)
5. [Window Management](#5-window-management)
6. [Cursor System — "Living Nucleus"](#6-cursor-system--living-nucleus)
7. [Theme and Visual Identity](#7-theme-and-visual-identity)
8. [Font Rendering](#8-font-rendering)
9. [Desktop Chrome — Top Bar, Dock, Workspaces](#9-desktop-chrome--top-bar-dock-workspaces)
10. [Window Types](#10-window-types)
11. [Input System](#11-input-system)
12. [Kernel-Side GUI Infrastructure](#12-kernel-side-gui-infrastructure)
13. [IPC: Compositor Event Ring](#13-ipc-compositor-event-ring)
14. [Shared Memory (SHM)](#14-shared-memory-shm)
15. [Orbital Compositor (alternate stack)](#15-orbital-compositor-alternate-stack)
16. [Host-Side Preview (SDL2)](#16-host-side-preview-sdl2)
17. [Animation System](#17-animation-system)
18. [Tiling Layout Engine](#18-tiling-layout-engine)
19. [Technical Techniques Summary](#19-technical-techniques-summary)
20. [File Inventory](#20-file-inventory)
21. [Screenshots](#21-screenshots)
22. [Bug Fixes and Lessons Learned](#22-bug-fixes-and-lessons-learned)
23. [Future Roadmap](#23-future-roadmap)

---

## 0. Live Path Ground Truth

**Canonical doc:** [`LIVE_PATH.md`](LIVE_PATH.md).

| Stack | Feature / entry | Owns framebuffer? | Damage tracking? |
|-------|-----------------|-------------------|------------------|
| **YOU Shell** (product spine) | `you-shell-checkpoint` → `you_shell_checkpoint::run_shell_loop` | Yes, exclusively when enabled | **No** — full-frame draw + full-frame present |
| **Orbital** | `orbital` / `make run-gui` | Yes, exclusively when enabled | **Yes** — `Compositor::schedule` dirty rects |
| **Kernel compositor** | VirtIO GPU path without orbital / you-shell | Yes, when spawned alone | Surface dirty regions |

**Do not conflate stacks.** Orbital damage ≠ YOU Shell capability.  
**Boot note:** `make run-gui` currently builds **Orbital**, not YOU Shell. Screenshots and sections below describe the **YOU Shell** product UI unless labeled Orbital.

---

## 1. Executive Summary

The ZiqaOS **product desktop** is a **fully software-rendered** UI in Rust `no_std` (`you-shell-core`). On the checkpoint path it runs inside the kernel, drawing into a BGA framebuffer (typically 1280×960). That path includes:

- **YOU Shell** state machine (not a damage-based compositor on this path)
- **7 window types** (Terminal, Files, Settings, Cursor Lab, System Monitor, About, Launcher)
- **Animated "Living Nucleus" cursor** — integer-only physics (no floats)
- **Master-stack tiling** with 10 workspaces (Home + 9 free)
- **FPS / present-copy diagnostics** (full-frame blit timing)
- **Host-side SDL2 preview** (`you-shell-host`) for iteration without QEMU

**Render model on the live YOU Shell path:** every frame redraws the full scene and `present()` copies the entire backbuffer to scanout. Measured present-copy can be sub-millisecond (~750µs class) at full frame size — that is **not** partial dirty-region present.

**Separate stack:** Orbital (`gui/orbital-master`) implements real damage tracking. It is feature-gated and must not share the framebuffer with YOU Shell.

---

## 2. System Architecture Overview

### YOU Shell product path (spine)

```
┌─────────────────────────────────────────────────────────────┐
│                    ZiqaKernel (Rust no_std)                  │
│  feature: you-shell-checkpoint                              │
│  ┌──────────┐                              ┌────────────┐  │
│  │Scheduler │                              │ Framebuf   │  │
│  │ / kthread│                              │ BGA driver │  │
│  └────┬─────┘                              └─────┬──────┘  │
│       │                                            │         │
│       ▼                                            │         │
│  ┌─────────────────────────────────────────────────────────┐ │
│  │ you_shell_checkpoint + YOU Shell (you-shell-core)       │ │
│  │ Shell ←→ Window ←→ Cursor ←→ Render ←→ Font ←→ Theme  │ │
│  └──────────────────────┬──────────────────────────────────┘ │
│                         │ full-frame draw → full-frame present│
│                         ▼                                     │
│  ┌─────────────────────────────────────────────────────────┐ │
│  │           BGA Framebuffer (1280x960, XRGB8888)          │ │
│  └─────────────────────────────────────────────────────────┘ │
└─────────────────────────────────────────────────────────────┘
                          │
                          ▼
                    QEMU display
```

SHM / IPC compositor ring / Orbital bridge exist in the kernel for **other** stacks; they are **not** on the YOU Shell draw path today.

### Key Design Decisions

| Decision | Rationale |
|---|---|
| **Pure software rendering** | No GPU driver needed; works in QEMU without virtio-gpu |
| **`no_std` throughout** | Kernel-space compatible; same code runs on host (with std) or kernel (with alloc) |
| **Backend traits** | `DisplayBackend`, `InputBackend`, `TimeBackend` abstract I/O; swap host↔kernel |
| **Integer-only math** | Q15 trig, Q8 fixed-point velocity, no floats — safe for `no_std`, no FPU dependency |
| **Centralized theme** | Single `theme.rs` file controls all colors/spacing; one edit reskins the entire desktop |
| **Diamond motif** | ◆ (nucleus) used for cursor, dock icons, workspace indicators — consistent brand identity |
| **Single FB owner** | Feature gates: YOU Shell **or** Orbital **or** kernel compositor — never two at once |

---

## 3. GUI Component Inventory

### Core Modules (`gui/you-shell-core/src/`)

| File | Size | Purpose |
|---|---|---|
| `lib.rs` | 2.2 KB | Crate root; defines backend traits, input events, scancode constants |
| `shell.rs` | 79.4 KB | **Main state machine**: event handling, window management, tiling, dock, top bar, workspace rail, drawing |
| `window.rs` | 24.3 KB | Window struct, chrome rendering (title bar, close/min/max buttons, grip, shadow), terminal content |
| `cursor.rs` | 14.4 KB | Living Nucleus cursor renderer: 7 visual modes, comet trail, breathing, wobble, energy field |
| `cursor_math.rs` | 6.8 KB | Integer fixed-point math: sine/cosine LUTs, arctan, sqrt, EMA smoothing |
| `render.rs` | 4.9 KB | Primitives: put_pixel, fill_rect, rect_outline, fill_circle, draw_diamond, draw_dot, line |
| `font.rs` | 1.8 KB | 1bpp bitmap text renderer (8×16 glyphs, MSB-first) |
| `theme.rs` | 11.5 KB | **All visual tokens**: colors, spacing, geometry, animation timing, workspace constants |

### Orbital Compositor (`gui/orbital-master/src/`)

| File | Size | Purpose |
|---|---|---|
| `main.rs` | 3.1 KB | Entry point, event loop |
| `compositor.rs` | 18.4 KB | **Orbital-only** compositor: damage tracking, dirty regions, cursor, display management |
| `scheme.rs` | 81.6 KB | Orbital scheme handler: window lifecycle, title, focus, input forwarding |
| `native_shell.rs` | 26.0 KB | Native shell integration: desktop chrome, dock, cursor, built-in apps |
| `window.rs` | 22.6 KB | Orbital window: rendering, title bar, content, resize |
| `window_order.rs` | 2.3 KB | Z-order management: front/normal/back, focus tracking |
| `config.rs` | 6.1 KB | Configuration: colors, fonts, scaling |
| `visual_gov.rs` | 13.8 KB | Visual governor: frame pacing, FPS measurement |
| `prof.rs` | 6.8 KB | Performance profiling: TSC-based cycle counting |
| `widget/fps.rs` | 3.7 KB | FPS OSD widget |

### Host-Side Preview (`gui/you-shell-host/src/`)

| File | Purpose |
|---|---|
| `main.rs` | SDL2-based host runner: 1024×768 desktop window, XRGB8888 texture upload |
| `examples/render_check.rs` | Automated render verification |
| `examples/cursor_check.rs` | Automated cursor rendering verification |

### Kernel-Side GUI Infrastructure

| File | Purpose |
|---|---|
| `src/you_shell_checkpoint.rs` | Kernel GUI integration: spawns PID 2, runs shell loop, feeds terminal content |
| `src/scheme/orbital_bridge.rs` | Orbital compatibility scheme: bridges display_v2 to Ziqa compositor IPC |
| `src/ipc/compositor_ring.rs` | Shared Memory Event Ring (SMER): SPSC ring buffer for kernel→compositor events |
| `src/ipc/shm.rs` | Shared memory manager: create/attach/physical-frame mapping |
| `src/drivers/fb_console.rs` | Early boot framebuffer console (8×16 bitmap font) |
| `src/drivers/bga.rs` | BGA framebuffer driver: mode setting, pixel buffer access |

---

## 4. Rendering Pipeline

### Frame Lifecycle

```
Shell::run_frame()
  ├─ 1. input.poll_events()          // Drain input queue
  ├─ 2. handle_event() for each      // Process keyboard/mouse
  ├─ 3. tick_cursor_physics()        // Inertia decay, wobble tick
  ├─ 4. win.tick(now) for each       // Finalize animations
  ├─ 5. apply_tiling(w, h)          // Master-stack layout
  ├─ 6. win.update(cx, cy) for each  // Hover detection
  ├─ 7. Determine cursor mode        // Normal/Hover/Drag/Resize
  ├─ 8. draw(fb, w, h, uptime)      // FULL frame render (no dirty skip)
  │     ├─ draw_background()         // Gradient + grid (entire screen)
  │     ├─ draw_top_rail()           // Brand, workspace rail, job capsule, status
  │     ├─ draw_dock()              // Diamond icons with hover glow
  │     ├─ draw_windows()           // Each window: chrome + content
  │     │     ├─ draw_title()       // Title bar, close/min/max buttons
  │     │     ├─ draw_content()     // Window-specific content
  │     │     └─ draw_grip()        // Resize handle
  │     ├─ draw_launcher()          // App launcher overlay
  │     ├─ draw_space_map()         // Super+Tab workspace overlay
  │     └─ draw_cursor()            // Living Nucleus cursor
  └─ 9. display.present()           // FULL backbuffer → BGA scanout (not partial)
```

> **Not damage-based.** Partial dirty-region redraw exists on the **Orbital** stack only
> (`gui/orbital-master`), not in `you-shell-core`. See §0 and `LIVE_PATH.md`.

### Pixel Format

- **XRGB8888**: 32-bit pixels, `0xFFRRGGBB`
- Alpha channel fixed to `0xFF` (opaque)
- `rgb(r, g, b)` constant function packs channels
- Little-endian: bytes in memory are `BB GG RR FF`

### Primitives

| Primitive | Implementation | Used For |
|---|---|---|
| `put_pixel` | Bounds-checked single pixel | All rendering |
| `fill_rect` | Row-by-row loop, clipped | Windows, bars, backgrounds |
| `rect_outline` | 4 edge lines | Window borders, selection |
| `fill_circle` | Midpoint circle algorithm | Cursor hotspot, dots |
| `draw_circle_outline` | Midpoint circle outline | Cursor hover ring, pulse |
| `draw_diamond` | Horizontal bands | Dock icons, workspace indicators |
| `draw_diamond_outline` | Edge-only diamond | Cursor skeleton, window controls |
| `line` | Bresenham's line algorithm | Resize ticks, drag trails |
| `draw_dot` | Filled square | Status indicators, cursor accents |

---

## 5. Window Management

### Window Struct

```rust
#[repr(C)]
pub struct Window {
    pub kind: Kind,          // Terminal, Files, Settings, etc.
    pub x: i32, pub y: i32, // Position (top-left of content area)
    pub w: u32, pub h: u32, // Dimensions
    pub title: String,       // Title bar text
    pub minimized: bool,
    pub maximized: bool,
    pub hovered: bool,       // Pointer inside?
    pub dragging: bool,
    pub resizing: bool,
    pub space_id: u8,        // Workspace (0=Home, 1-9=Free)
    pub anim: Option<(Anim, u64, u64)>, // (kind, start_ns, duration_ns)
    pub terminal_lines: Vec<String>,     // Dynamic terminal content
    // ... drag/resize offsets, hover state, grip state
}
```

### Window Kinds

| Kind | Label | Icon Color | Default Position |
|---|---|---|---|
| `Terminal` | "Terminal" | Blue `#397DD8` | (140, 120, 460, 300) |
| `Files` | "Files" | Green `#2FB372` | (620, 200, 320, 220) |
| `Settings` | "Settings" | Purple `#A872D8` | (300, 380, 300, 200) |
| `CursorLab` | "Cursor Lab" | Blue `#7DBDFF` | (480, 120, 220, 200) |
| `Monitor` | "System Monitor" | Gold `#E0AF68` | (180, 300, 240, 200) |
| `About` | "About ZiqaOS" | Cyan `#9AC6E0` | (420, 320, 280, 150) |
| `Launcher` | "Launcher" | Accent `#7DBDFF` | (400, 160, 280, 220) |

### Window Lifecycle

- **Open**: `open_or_focus()` — creates window with `Anim::Launch` (grow-from-dock)
- **Focus**: `focus_window()` — raises to top, triggers `Anim::Focus` (border pulse)
- **Minimize**: `start_minimize()` — `Anim::Min` (shrink toward dock)
- **Close**: `close_window_at()` — removes from window list
- **Raise**: `raise()` — moves to end of Vec (top z-order)

### Z-Order

Windows are stored in a `Vec<Window>`. Index 0 = bottom, last = top. `focused` tracks the active index. Click detection iterates in reverse (top-first).

---

## 6. Cursor System — "Living Nucleus"

The cursor is a **procedurally generated, physics-driven visual** — no PNG assets, no bitmaps. It consists of:

### Visual Layers (bottom to top)

1. **Comet Trail** — 8 previous positions, fading opacity
2. **Shadow Circle** — dark backing for legibility on light surfaces
3. **Hotspot Core** — bright `#F4FBFF` dot, stretches into ellipse along velocity
4. **Diamond Skeleton** — 4 diamond tips, rotates to follow travel direction
5. **Energy Field** — directional glow that reacts to movement
6. **Press Pulse** — expanding ring on click

### Cursor Modes

| Mode | Visual | Trigger |
|---|---|---|
| `Normal` | Faint skeleton tips, subtle breathing | Default state |
| `Hover` | Circle around nucleus, breathing core, in-app accent dot | Over window/dock |
| `Drag` | Rotated diamond outline, green drag comet trail | Dragging window |
| `Resize` | Diamond outline, animated resize ticks | Resizing window |
| `Text` | Text cursor gate | App-driven |
| `Loading` | Spinning ring | App-driven |
| `Denied` | Red shake effect | Invalid action |

### Physics System

- **Velocity smoothing**: Q8 fixed-point EMA (25% blend per move event)
- **Inertia decay**: 12.5%/frame when no fresh movement
- **Spring-settle wobble**: Triggered by sudden deceleration > 2 px/frame
  - Phase advances 24 units/frame (~10 Hz oscillation)
  - Amplitude decays 15/16 per frame
  - Snaps to rest below amplitude 8
- **Breathing**: Sinusoidal brightness over 900ms period
- **All math**: Integer-only, Q15 sine/cosine LUTs, integer arctan, integer sqrt

---

## 7. Theme and Visual Identity

All visual tokens are in `theme.rs`. Changing one file reskins the entire desktop.

### Color Palette

| Category | Token | Value | Description |
|---|---|---|---|
| Background | `BACKGROUND_TOP` | `#131F2E` | Desktop gradient top |
| Background | `BACKGROUND_BOTTOM` | `#0B131E` | Desktop gradient bottom |
| Brand | `NUCLEUS_CORE` | `#7DBDFF` | Ziqa diamond, accent blue |
| Brand | `ACCENT_HOVER` | `#B6E0FF` | Hover state |
| Text | `TEXT_MAIN` | `#E7E7E7` | Primary text |
| Text | `TEXT_DIM` | `#9A9A9A` | Secondary text |
| Window | `WINDOW_BG` | `#1E2738` | Window background |
| Window | `WINDOW_BORDER` | `#363E52` | Inactive border |
| Window | `WINDOW_BORDER_FOCUS` | `#7DBDFF` | Active border (blue) |
| Cursor | `CURSOR_HOTSPOT` | `#F4FBFF` | Click point |
| Cursor | `CURSOR_CORE` | `#7DBDFF` | Nucleus skeleton |
| Cursor | `CURSOR_DRAG` | `#57E3C2` | Drag accent (teal) |
| Cursor | `CURSOR_DENIED` | `#FF647C` | Error flash (red) |
| Dock | `DOCK_BG` | `#1B1B1B` | Dock background |

### Geometry Constants

| Constant | Value | Description |
|---|---|---|
| `BAR_H` | 38 px | Top bar height |
| `DOCK_H` | 40 px | Dock height |
| `DOCK_SPACING` | 80 px | Space between dock icons |
| `TITLE_H` | 24 px | Window title bar height |
| `WINDOW_MIN_W/H` | 160/120 px | Minimum window size |
| `GRIP_SIZE` | 14 px | Resize grip area |
| `GRID_STEP` | 48 px | Snap-to-grid step |
| `TILE_GAP` | 8 px | Gap between tiled windows |
| `TILE_MASTER_PERCENT` | 58% | Master window width ratio |

---

## 8. Font Rendering

### Bitmap Font (1bpp)

- **Glyph size**: 8×16 pixels
- **Encoding**: 1 byte per row, 16 rows per glyph, MSB-first
- **Coverage**: Full printable ASCII (0x20–0x7F)
- **Source**: `orbclient::FONT` asset (shared with Redox Orbital)

### Rendering

```rust
pub fn draw_text(fb, w, h, font, x, y, text, color) {
    // For each character:
    //   Look up 16-byte glyph data
    //   For each pixel in 8×16 grid:
    //     If bit set → put_pixel(fb, x+col, y+row, color)
}
```

### Measurement

- `measure(text)` → pixel width = `(char_count - spaces) × 8`
- Used for centering labels, cursor position, button hit-testing

---

## 9. Desktop Chrome — Top Bar, Dock, Workspaces

### Top Bar (38 px)

Layout from left to right:

```
┌──────┬─────┬───◇─◇─◇─◇─◇───┬─────────────┬───● ONLINE 00:04 ───┐
│ ◆    │  ▶  │  workspace rail │ JOB·Terminal │  network status     │
│ brand│launch│  5 diamonds     │ job capsule  │  + uptime           │
└──────┴─────┴─────────────────┴──────────────┴─────────────────────┘
```

- **Brand icon**: ◆ (nucleus diamond, 16px)
- **Launcher button**: ▶ diamond toggle
- **Workspace rail**: 5 diamond indicators connected by lines; active = larger + glow
- **Job capsule**: Shows focused window title ("JOB · Terminal")
- **Status**: Network dot (green = ONLINE) + uptime (MM:SS)

### Dock (40 px, bottom)

- Diamond-shaped app icons with color coding
- **Hover effect**: Icon lifts 4px, glow ring appears, active dot shows
- Click to open/focus the corresponding window
- Layout: `DOCK_PAD` (24px) from left, `DOCK_SPACING` (80px) between icons

### Workspace Switching

- **10 workspaces**: Home (0) + 9 Free (1-9)
- **Switch**: Click diamond in top bar, or Super+1-9
- **Super+Tab**: Opens Space Map overlay (card grid of all workspaces)
- **Per-window**: Each window has `space_id`; only visible in active workspace

---

## 10. Window Types

### Terminal

- Displays dynamic shell output from `CONSOLE_OUT` buffer
- Lines filtered to exclude kernel diagnostic noise (`[FPS]`, `[Diag`, etc.)
- Word-wrapping with UTF-8 character boundary safety
- Cursor blinking at end of last line
- Default content when empty: shell status info

### Files

- Directory listing with diamond icons per entry
- Shows: home/, system/, apps/, desktop/, kernel/
- Green dot icons for each directory

### Settings

- Menu list with diamond bullet points
- Items: Appearance, Cursor, Dock, Performance, Kernel, About
- Purple accent color

### Cursor Lab

- Interactive cursor visualization workspace
- Shows cursor behavior modes

### System Monitor

- Real-time FPS, scheduler state, memory stats
- Diagnostic information display

### About

- ZiqaOS branding and version information

### Launcher

- App launcher overlay (triggered by launcher button or keyboard)
- Lists available applications with icons

---

## 11. Input System

### Event Shape

```rust
#[repr(C)]
pub struct ZiqaInputEvent {
    pub kind: u32,        // 0=key, 1=mouse_move, 2=mouse_btn, 3=wheel
    pub code: i64,        // SDL/USB scancode (key) or button (mouse)
    pub a: i64,           // mouse_x (move) or scancode (key)
    pub b: i64,           // mouse_y (move) or state (key)
    pub c: i64,           // button state (mouse)
    pub timestamp_ns: u64,
}
```

### Event Processing

```
handle_event()
  ├─ EVENT_KEY → handle_key()
  │    ├─ Super key → workspace switching
  │    ├─ Tab → space map toggle
  │    └─ 1-9 → direct workspace switch
  ├─ EVENT_MOUSE_MOVE →
  │    ├─ Update cursor position
  │    ├─ Smooth velocity (Q8 EMA)
  │    └─ Focus-follows-pointer
  └─ EVENT_MOUSE_BTN →
       ├─ Left press → on_press()
       │    ├─ Dock click → open/focus window
       │    ├─ Launcher → toggle launcher
       │    ├─ Window chrome → close/min/max/drag/resize
       │    └─ Window body → focus
       └─ Left release → end drag/resize
```

---

## 12. Kernel-Side GUI Infrastructure

### You Shell Checkpoint (`src/you_shell_checkpoint.rs`)

Kernel integration for the **YOU Shell product path** (`feature = "you-shell-checkpoint"`).  
File header states explicitly: no Orbital/syscall path on this loop.

1. Maps / borrows BGA, allocates a full-screen **backbuffer**
2. **Initializes the Shell** with font data and window layout
3. **Runs the main loop**: polls PS/2 input, calls `shell.run_frame()`
4. **Feeds terminal content** from `CONSOLE_OUT` (with diagnostic filtering)
5. **`present()`** blits the entire backbuffer to live scanout (TSC-timed)

### Key Integration Points

- `Shell::new(w, h, font)` — creates the shell state machine
- `shell.run_frame(&mut display, &mut input, &time)` — one frame
- `BgaDisplay` implements `DisplayBackend`: draw into backbuffer; **only** `present()` writes scanout
- `InputBackend` — keyboard/mouse from kernel PS/2 drivers
- `TimeBackend` — monotonic clock for animations

### Not on this path

- `compositor_ring` / Orbital scheme / SHM window surfaces  
- Damage rectangles  
- `userspace::compositor::compositor_main` (disabled when checkpoint is on)

---

## 13. IPC: Compositor Event Ring

> **Stack note:** SMER is kernel↔**compositor/Orbital** infrastructure.  
> YOU Shell checkpoint does **not** consume this ring for its frame loop.

### Shared Memory Event Ring (SMER)

A **single-producer, single-consumer (SPSC) ring buffer** in shared memory:

```
┌────────────────────────────────────────────┐
│ EventRing (4096 bytes = 1 page)            │
│  ┌──────────────────────────────────────┐  │
│  │ head: AtomicU64 (kernel writes)      │  │
│  │ tail: AtomicU64 (compositor writes)  │  │
│  │ _pad: [u8; 48]                       │  │
│  │ slots: [CompositorEvent; 63]         │  │
│  │   each: { kind, flags, seq, data[48] }│  │
│  └──────────────────────────────────────┘  │
└────────────────────────────────────────────┘
```

### Event Types

| Kind | Value | Purpose |
|---|---|---|
| `Input` | 0 | Keyboard/mouse events |
| `GuiMsg` | 1 | Window management messages |
| `Vsync` | 2 | Vertical sync signals |
| `Timer` | 3 | Timer events |

### Lock-Free Design

- **Atomic acquire/release** ordering (no SeqCst)
- **Lost-wakeup prevention**: `push_event` holds `COMPOSITOR_RING` lock during `unblock()`
- **Interrupt-safe**: `wait_for_events` disables interrupts during check-block window

---

## 14. Shared Memory (SHM)

> **Stack note:** SHM window buffers are for Orbital bridge / kernel compositor clients.  
> YOU Shell draws into a process-local backbuffer, not SHM surfaces.

### ShmManager

```rust
pub struct ShmRegion {
    pub id: u32,
    pub owner: Pid,
    pub phys_frames: Vec<PhysFrame>,
    pub size: usize,
}
```

- **Create**: Allocates physical pages, returns SHM ID
- **Attach**: Maps region into process virtual address space
- **Frame-backed**: Uses kernel frame allocator, not heap
- **Used by**: Compositor event ring, Orbital/kernel-compositor window pixel buffers

---

## 15. Orbital Compositor (alternate stack)

The Orbital compositor is a **Rust fork of Redox OS's Orbital** under `gui/orbital-master`, adapted for ZiqaKernel.  
**Not** the YOU Shell product path. **Has** damage tracking. Enabled via `orbital` / `make run-gui`.

### Features (Orbital only)

- **Damage tracking**: `Compositor::schedule(Rect)` / dirty redraws / optional damage borders
- **Z-order management**: Front/Normal/Back layers, focus ordering
- **Multi-display support**: Maps displays, handles resolution changes
- **Cursor management**: Hardware cursor (Redox) or software cursor (Ziqa BGA-direct)
- **Window scheme**: Orbital-compatible `display_v2` and `input` schemes
- **Profiling**: `prof.rs` dirty-area and per-phase cycle counters

### Orbital Bridge

The kernel's `orbital_bridge.rs` bridges Orbital's scheme protocol to ZiqaKernel's IPC:

- `WindowState` tracks per-window: position, size, title, SHM ID, surface ID
- `handle_request()` dispatches: Open, Close, Read, Write, FMap, Event
- SHM regions back each window's pixel buffer

When `orbital` is enabled, kernel **does not** spawn `compositor_main` (avoids dual paint).  
When `you-shell-checkpoint` is enabled, Orbital is not the owner of BGA.

---

## 16. Host-Side Preview (SDL2)

### Host Runner (`gui/you-shell-host/src/main.rs`)

A **1024×768 SDL2 window** that runs the same `Shell` code without QEMU:

```rust
struct HostDisplay {
    canvas: Canvas<SdlWindow>,
    tc: TextureCreator<WindowContext>,
    fb: Vec<u32>,  // XRGB8888 framebuffer
}

impl DisplayBackend for HostDisplay {
    fn present(&mut self) {
        // Upload fb as RGB888 texture → canvas → window
    }
}

struct HostInput {
    // Translates SDL events → ZiqaInputEvent
}
```

### Verification Tools

- `render_check` — Automated render pipeline test
- `cursor_check` — Cursor rendering verification
- `cargo test` — 22 unit tests passing

---

## 17. Animation System

### Animation Types

| Animation | Duration | Trigger | Visual |
|---|---|---|---|
| `Focus` | 220 ms | Window focused | Border pulse ring (expanding, fading) |
| `Min` | 180 ms | Minimize | Shrink toward dock position |
| `Launch` | 140 ms | Open window | Grow from dock to full size |
| `Click Pulse` | 160 ms | Mouse click | Expanding ring at click point |
| `Breathing` | 900 ms | Continuous | Sinusoidal brightness on cursor |
| `Wobble` | Variable | Deceleration | Spring-settle jitter on cursor skeleton |

### Cursor Physics Timing

| Constant | Value | Description |
|---|---|---|
| `CURSOR_PRESS_PULSE_NS` | 130 ms | Click pulse duration |
| `CURSOR_MOVE_FIELD_NS` | 90 ms | Field fade after movement |
| `CURSOR_LOAD_TICK_NS` | 83 ms | Loading ring orbit speed (~12 FPS) |
| `WOBBLE_PHASE_STEP` | 24 | Wobble phase advance/frame |
| `WOBBLE_MAX_AMP` | 32 (Q8) | Maximum wobble amplitude |

---

## 18. Tiling Layout Engine

### Master-Stack Layout

```
┌──────────────────────────────────────────┐
│                   │                      │
│    Master (58%)   │   Stack (42%)        │
│                   │  ┌────────────────┐  │
│                   │  │  Window 2      │  │
│                   │  ├────────────────┤  │
│                   │  │  Window 3      │  │
│                   │  └────────────────┘  │
└──────────────────────────────────────────┘
```

### Layout Rules

- **Master window**: Takes `TILE_MASTER_PERCENT` (58%) of width
- **Stack windows**: Split remaining width, divided equally vertically
- **Gap**: `TILE_GAP` (8px) between windows
- **Master selection**: Last focused/raised non-minimized window becomes master
- **Adjustable**: Master percent can be changed in 5% steps (35%-75%)

---

## 19. Technical Techniques Summary

| Technique | Stack | Implementation | Why |
|---|---|---|---|
| **Software rendering** | YOU Shell | All pixels drawn in Rust | No GPU driver dependency |
| **XRGB8888** | YOU Shell | 32-bit pixels, alpha=FF | Simple, fast, QEMU-compatible |
| **Full-frame draw** | YOU Shell | `draw()` always paints full scene | Simple correctness; damage not implemented here yet |
| **Full-frame present** | YOU Shell | Entire backbuffer → BGA | Avoids mid-redraw tear; not partial damage blit |
| **Bitmap font** | YOU Shell | 1bpp, 8×16, MSB-first | Tiny footprint, no font engine |
| **Integer trig** | YOU Shell | Q15 sine LUT (256 entries) | No FPU needed in kernel |
| **Q8 fixed-point** | YOU Shell | 8 fractional bits for velocity | Smooth cursor physics |
| **EMA smoothing** | YOU Shell | 25% blend per event | Reduces jitter in cursor |
| **Backend traits** | YOU Shell | `DisplayBackend`, `InputBackend`, `TimeBackend` | Same code host and kernel |
| **`#[repr(C)]`** | YOU Shell | Cross-boundary structs | Prevents field reordering |
| **Diamond motif** | YOU Shell | Procedural diamond primitive | Consistent brand identity |
| **Spring physics** | YOU Shell | Wobble on deceleration | Organic feel, no float math |
| **Damage tracking** | **Orbital only** | Dirty region rectangles / `schedule` | Only redraw changed areas (not on YOU Shell path) |
| **SPSC ring buffer** | Kernel compositor / Orbital IPC | Atomic head/tail | Lock-free kernel↔compositor IPC (not YOU Shell frame loop) |

---

## 20. File Inventory

### GUI Core

```
gui/
├── you-shell-core/
│   ├── Cargo.toml
│   └── src/
│       ├── lib.rs              (2.2 KB)  — Crate root, backend traits
│       ├── shell.rs            (79.4 KB) — Main state machine
│       ├── window.rs           (24.3 KB) — Window struct + chrome
│       ├── cursor.rs           (14.4 KB) — Living Nucleus cursor
│       ├── cursor_math.rs      (6.8 KB)  — Integer trig/physics
│       ├── render.rs           (4.9 KB)  — Drawing primitives
│       ├── font.rs             (1.8 KB)  — Bitmap text renderer
│       └── theme.rs            (11.5 KB) — All visual tokens
├── you-shell-host/
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs             (SDL2 host runner)
│       └── examples/
│           ├── render_check.rs
│           └── cursor_check.rs
├── orbital-master/
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs             — Compositor entry
│       ├── compositor.rs       — Core compositor
│       ├── scheme.rs           — Orbital scheme
│       ├── native_shell.rs     — Native shell integration
│       ├── window.rs           — Orbital window
│       ├── window_order.rs     — Z-order management
│       ├── config.rs           — Configuration
│       ├── visual_gov.rs       — Frame pacing
│       ├── prof.rs             — Performance profiling
│       ├── ziqa_input.rs       — Input bridge
│       ├── ziqa_ring.rs        — Event ring
│       └── widget/fps.rs       — FPS OSD
└── report-screenshot.png       — GUI screenshot
```

### Kernel-Side GUI

```
src/
├── you_shell_checkpoint.rs     — Kernel GUI integration (459 lines)
├── scheme/orbital_bridge.rs    — Orbital scheme bridge (501 lines)
├── ipc/
│   ├── compositor_ring.rs      — SPSC event ring (201 lines)
│   └── shm.rs                  — Shared memory manager (129 lines)
├── drivers/
│   ├── fb_console.rs           — Early boot console (337 lines)
│   └── bga.rs                  — BGA framebuffer driver
└── abi/redox.rs                — FMap handler with SHM attachment
```

---

## 21. Screenshots

### GUI Running in QEMU

![ZiqaOS GUI](report-screenshot.png)

**Visible components:**
- **Top bar**: "ZiqaOS ◆" brand, workspace diamonds (blue = active), "JOB · Terminal" capsule, "● ONLINE 00:04" status
- **Terminal window**: Shell output with filtered diagnostic content, blinking cursor
- **Files window**: Directory listing (home/, system/, apps/, desktop/, kernel/)
- **Settings window**: Menu items with diamond bullet points
- **Dock**: 4 diamond-shaped app icons at bottom
- **Background**: Dark blue gradient with subtle grid pattern
- **Cursor**: Living Nucleus (visible as bright dot with faint diamond skeleton)

---

## 22. Bug Fixes and Lessons Learned

### Bug 1: Struct Layout Mismatch (GPF at `0xb131e000b131e`)

**Symptom**: General Protection Fault in shell thread (PID 2)  
**Root cause**: `Window` and `Shell` structs lacked `#[repr(C)]`. Rust's default `repr` allows field reordering; when `you-shell-core` compiled as a library vs. when the kernel accessed the same struct, field offsets diverged. Writing to `terminal_lines` (offset 24 in library) clobbered a different field (offset 120 in kernel).  
**Fix**: Added `#[repr(C)]` to both structs.  
**Lesson**: Any struct shared across compilation boundaries MUST have `#[repr(C)]`.

### Bug 2: 64KB Stack Buffer Overflow

**Symptom**: GPF at garbage address `0xb131e000b131e`  
**Root cause**: `execute_cmd()` had `let mut buf = [0u8; 65536]` for ELF loading. The compiler inlined `execute_cmd` into `Shell::run()`, placing the 64KB buffer on the stack at function entry — before any command was typed. The kthread stack is only 64KB total.  
**Fix**: Changed to heap allocation: `alloc::vec![0u8; 65536]`.  
**Lesson**: In kernel space, never put large arrays on the stack. Heap-allocate.

### Bug 3: UTF-8 Char Boundary Panic

**Symptom**: `panicked at 'byte index 89 is not a char boundary'` in `window.rs`  
**Root cause**: Terminal line wrapping sliced strings at byte offset `max_chars` without checking UTF-8 boundaries. The `~` separator is 3 bytes; slicing at byte 89 landed mid-character (bytes 87..90).  
**Fix**: Added `while len > 0 && !s.is_char_boundary(len)` backoff loop.  
**Lesson**: Always use `is_char_boundary()` when slicing strings that may contain multi-byte UTF-8.

### Bug 4: Diagnostic Noise in Terminal

**Symptom**: Terminal window showed all kernel `println!` output including `[FPS]`, `[Diag Ticks]`, etc.  
**Root cause**: `CONSOLE_OUT` captures all `println!` output. The terminal window fed directly from this buffer.  
**Fix**: Added line filter to exclude diagnostic prefixes from terminal display.  
**Lesson**: Separate kernel diagnostics from user-facing output buffers.

---

## 23. Future Roadmap

See also: [`ZIQA_GUI_DEV_ROADMAP.md`](ZIQA_GUI_DEV_ROADMAP.md) (ordered product tracks).

### Near-Term (YOU Shell product path)

- [ ] **Shell I/O separation**: Dedicated `SHELL_OUT` buffer instead of filtering `CONSOLE_OUT`
- [ ] **Terminal scrollback**: Historical line buffer with scroll support
- [ ] **Keyboard input in terminal**: Connect PS/2 keyboard to shell `read_line()`
- [ ] **Window resize**: Drag-to-resize with visual feedback
- [ ] **Boot script clarity**: product spine boot ≠ assume `make run-gui` (Orbital today)

### Medium-Term

- [ ] **SHM-backed window surfaces on product path** (or explicit hybrid design) — do not imply YOU Shell already has this
- [ ] **Compositor IPC integration**: Connect `compositor_ring.rs` to chosen owner (Orbital or future shell surface API)
- [ ] **Optional YOU Shell damage / partial present** — only after phase timers prove need
- [ ] **Font anti-aliasing / real text stack**: Upgrade from 1bpp bitmap
- [ ] **Context menu**: Right-click menus on windows and dock

### Long-Term

- [ ] **GPU acceleration**: VirtIO-GPU driver for hardware-accelerated compositing
- [ ] **Multi-monitor**: Multi-display backend
- [ ] **Drag-and-drop**: Inter-window data transfer
- [ ] **Window themes**: User-configurable color schemes
- [ ] **Task manager**: Process monitoring and management GUI

---

*Report revised 2026-07-14: ground-truth pass. YOU Shell = full-frame path. Damage tracking = Orbital-only. Canonical: `LIVE_PATH.md`.*
