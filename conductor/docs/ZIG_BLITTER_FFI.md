# Rust-Zig FFI Blitter Interface Specification

This document specifies the FFI boundary, function signatures, and memory contracts between the Rust kernel/compositor and the freestanding Zig blitter library.

## 1. Framebuffer Memory Layout

The blitter operates on a linear framebuffer memory region representing pixel data in the **XRGB8888** format:
- **Pixel size**: 4 bytes (32-bit).
- **Channels**: 8 bits red, 8 bits green, 8 bits blue, 8 bits unused/alpha (0x00RRGGBB).
- **Pitch (stride)**: Byte width of a single row of pixels (`width * 4`).

Because Zig operates on raw pointers without safety checks, the caller (Rust) must ensure pointers are aligned and fit within allocated page bounds.

## 2. FFI Declarations and Signatures

Functions are compiled under the C calling convention (`export` in Zig, `extern "C"` in Rust):

### Rectangle Operations

```zig
export fn zig_fill_rect(fb: [*]u8, pitch: u32, x: u32, y: u32, w: u32, h: u32, color: u32) void
```
Fills a rectangle at `(x, y)` of size `(w, h)` with `color`.

```zig
export fn zig_blend_rect(fb: [*]u8, pitch: u32, x: u32, y: u32, w: u32, h: u32, color: u32, alpha: u32) void
```
Blends a rectangle at `(x, y)` of size `(w, h)` with `color` using Porter-Duff alpha blending (`alpha` ranges 0-255).

```zig
export fn zig_gradient_fill(fb: [*]u8, pitch: u32, x: u32, y: u32, w: u32, h: u32, color_top: u32, color_bottom: u32) void
```
Fills a rectangle with a vertical linear gradient from `color_top` to `color_bottom`.

### Copy & Memory Operations

```zig
export fn zig_blit_bitmap(dst: [*]u8, dst_pitch: u32, src: [*]const u8, src_pitch: u32, sx: u32, sy: u32, sw: u32, sh: u32, dx: u32, dy: u32) void
```
Copies a rectangular sprite of size `(sw, sh)` from source `(sx, sy)` to destination `(dx, dy)`.

```zig
export fn zig_scroll_up(fb: [*]u8, pitch: u32, w: u32, h: u32, lines: u32, fill_color: u32) void
```
Scrolls the framebuffer up by `lines` rows. Fills bottom rows with `fill_color`.

```zig
export fn zig_clear(fb: [*]u8, size: usize, color: u32) void
```
Fills `size` bytes of memory with repeating `color` word.

```zig
export fn zig_memset32(dst: [*]u32, val: u32, count: usize) void
```
Sets `count` 32-bit words at `dst` to `val`.

```zig
export fn zig_memcpy(dst: [*]u8, src: [*]const u8, len: usize) void
```
Fast word-level memory copy of `len` bytes from `src` to `dst`.

### Advanced Graphic FX

```zig
export fn zig_shake_fb(fb: [*]u8, pitch: u32, x: u32, y: u32, w: u32, h: u32, magnitude: u32, phase: u32) void
```
Applies horizontal vibration/shake of `magnitude` to a region.

```zig
export fn zig_draw_embers(fb: [*]u8, pitch: u32, fb_w: u32, fb_h: u32, particles: [*]const u8, count: u32, global_alpha: u32) void
```
Draws animated firefly/ember particles from a packed particle array buffer.

### Effects & Demos

```zig
export fn zig_doom_fire_step(fb: [*]u8, pitch: u32, w: u32, h: u32, ...) void
export fn zig_doom_fire_step_seeded(fb: [*]u8, pitch: u32, w: u32, h: u32, ..., seed: u64) void
export fn zig_doom_fire_to_ascii(fire_buf: [*]const u8, w: u32, h: u32, ...) void
export fn zig_fireworks_burst(fb: [*]u8, pitch: u32, fb_w: u32, fb_h: u32, ...) void
export fn zig_fireworks_update(fb: [*]u8, pitch: u32, fb_w: u32, fb_h: u32, ..., dt: u32) void
export fn zig_trail_blur(fb: [*]mut u8, pitch: u32, w: u32, h: u32, ghost: [*]mut u8, decay: u32) void
export fn zig_save_ghost(fb: [*]const u8, pitch: u32, w: u32, h: u32, ghost: [*]mut u8) void
export fn zig_scanline_overlay(fb: [*]mut u8, pitch: u32, w: u32, h: u32, strength: u32, phase: u32) void
export fn zig_vignette(fb: [*]mut u8, pitch: u32, w: u32, h: u32, radius: u32, strength: u32) void
export fn zig_draw_line(fb: [*]mut u8, pitch: u32, x0: u32, y0: u32, x1: u32, y1: u32, color: u32) void
```

Exact parameter lists are authoritative in `src/zig_ffi.rs` (`unsafe extern "C"` block); the signatures above are abbreviated where the demo helpers take packed state buffers.

## 3. Memory Safety & Validation Contracts

Since the Zig library compiled with `-O ReleaseFast` performs no bounds checking:

1. **Caller responsibility**: Bounds checks are required before calling the raw FFI functions. The unsafe wrappers in `src/zig_ffi.rs` do not themselves establish that all pointers and dimensions are valid; callers must enforce the contract.
2. **Buffer Overrun Prevention**:
   ```rust
   // Example validation check in Rust wrapper
   assert!(x + w <= screen_width);
   assert!(y + h <= screen_height);
   ```
3. **No Pointer Aliasing**: When using `zig_blit_bitmap`, ensure `src` and `dst` do not overlap, as the copy logic assumes separate memory buffers.
