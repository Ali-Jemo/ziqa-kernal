# Rust-Zig FFI Interface Contracts

This contract specifies the FFI boundaries and signatures between the Rust kernel/compositor and the static Zig blitter library.

## 1. Type Mappings

To ensure cross-language alignment, types are mapped as follows:

| Rust Type | Zig Type | Description |
| --------- | -------- | ----------- |
| `*mut u8` | `[*]u8` | Mutable raw byte pointer |
| `*const u8` | `[*]const u8` | Constant raw byte pointer |
| `u32` | `u32` | 32-bit unsigned integer |
| `usize` | `usize` | Platform-native word size (64-bit on x86_64) |
| `i32` | `i32` | 32-bit signed integer |

## 2. Core Blitter FFI Functions

### `zig_fill_rect`
* **Signature**: `fn zig_fill_rect(fb: [*]u8, pitch: u32, x: u32, y: u32, w: u32, h: u32, color: u32) void`
* **Pre-conditions**:
  - `fb` must point to a valid mapped memory region of at least `y * pitch + (x + w) * 4` bytes.
  - `color` is in XRGB8888 format (`0x00RRGGBB`).
* **Post-conditions**:
  - Fills the specified rectangular area with `color`.

### `zig_blit_bitmap`
* **Signature**: `fn zig_blit_bitmap(dst: [*]u8, dst_pitch: u32, src: [*]const u8, src_pitch: u32, sx: u32, sy: u32, sw: u32, sh: u32, dx: u32, dy: u32) void`
* **Pre-conditions**:
  - `dst` and `src` must be valid non-overlapping framebuffer memory regions.
* **Post-conditions**:
  - Copies the sub-rectangle `(sw, sh)` from `src` at `(sx, sy)` to `dst` at `(dx, dy)`.

### `zig_scroll_up`
* **Signature**: `fn zig_scroll_up(fb: [*]u8, pitch: u32, w: u32, h: u32, lines: u32, fill_color: u32) void`
* **Behavior**:
  - Moves all pixel rows up by `lines` count. Fills bottom `lines` with `fill_color`.
