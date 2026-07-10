//! Minimal software rasterizer: draws into a `&mut [u32]` XRGB8888 buffer
//! (0x00RRGGBB, little-endian in memory). Integer-only, no float, no alloc.

/// Pack 8-bit channels into XRGB8888. Alpha fixed 0xFF so the buffer is
/// opaque on both the host surface and a BGA framebuffer.
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[inline]
fn in_bounds(w: u32, h: u32, x: i32, y: i32) -> bool {
    x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h
}

#[inline]
pub fn put_pixel(fb: &mut [u32], w: u32, h: u32, x: i32, y: i32, color: u32) {
    if in_bounds(w, h, x, y) {
        fb[(y as u32 * w + x as u32) as usize] = color;
    }
}

/// Fill a rectangle, clipped to the framebuffer.
pub fn fill_rect(fb: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: u32, rh: u32, color: u32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + rw as i32).min(w as i32);
    let y1 = (y + rh as i32).min(h as i32);
    for yy in y0..y1 {
        let row = yy as u32 * w;
        for xx in x0..x1 {
            fb[(row + xx as u32) as usize] = color;
        }
    }
}

/// 1px outline rectangle.
pub fn rect_outline(fb: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: u32, rh: u32, color: u32) {
    let x1 = x + rw as i32 - 1;
    let y1 = y + rh as i32 - 1;
    for xx in x..=x1 {
        put_pixel(fb, w, h, xx, y, color);
        put_pixel(fb, w, h, xx, y1, color);
    }
    for yy in y..=y1 {
        put_pixel(fb, w, h, xx_clamp(yy, x, x1), yy, color);
        put_pixel(fb, w, h, x1, yy, color);
    }
}

#[inline]
fn xx_clamp(_y: i32, x: i32, _x1: i32) -> i32 {
    x
}

/// Filled circle (used for the Ziqa Nucleus Cursor core).
pub fn fill_circle(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, r: i32, color: u32) {
    for yy in -r..=r {
        for xx in -r..=r {
            if xx * xx + yy * yy <= r * r {
                put_pixel(fb, w, h, cx + xx, cy + yy, color);
            }
        }
    }
}

/// Draw a diamond (◆) using horizontal bands — `size` should be odd (3/5/9).
/// Mirrors the kernel's `draw_diamond` (nucleus mark + cursor hotspot).
pub fn draw_diamond(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, size: u32, color: u32) {
    let half = (size / 2) as i32;
    for row in 0..size as i32 {
        let offset = if row <= half { half - row } else { row - half };
        let line_w = size as i32 - offset * 2;
        if line_w > 0 {
            let x0 = cx - half + offset;
            let y = cy - half + row;
            for x in 0..line_w {
                put_pixel(fb, w, h, x0 + x, y, color);
            }
        }
    }
}
/// Diamond *outline* (◆ edges only) — the Living Nucleus "skeleton".
pub fn draw_diamond_outline(
    fb: &mut [u32],
    w: u32,
    h: u32,
    cx: i32,
    cy: i32,
    size: u32,
    color: u32,
) {
    let half = (size / 2) as i32;
    for row in 0..size as i32 {
        let offset = if row <= half { half - row } else { row - half };
        let x0 = cx - half + offset;
        let y = cy - half + row;
        let x1 = x0 + (size as i32 - offset * 2) - 1;
        put_pixel(fb, w, h, x0, y, color);
        if x1 != x0 {
            put_pixel(fb, w, h, x1, y, color);
        }
    }
}

/// Bresenham line (used for resize ticks + drag trails).
pub fn line(fb: &mut [u32], w: u32, h: u32, mut x0: i32, mut y0: i32, x1: i32, y1: i32, col: u32) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        put_pixel(fb, w, h, x0, y0, col);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// Circle outline (press pulse ring).
pub fn draw_circle_outline(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, r: i32, color: u32) {
    if r <= 0 {
        return;
    }
    let mut x = r;
    let mut y = 0;
    let mut err = 1 - r;
    while x >= y {
        put_pixel(fb, w, h, cx + x, cy + y, color);
        put_pixel(fb, w, h, cx + y, cy + x, color);
        put_pixel(fb, w, h, cx - y, cy + x, color);
        put_pixel(fb, w, h, cx - x, cy + y, color);
        put_pixel(fb, w, h, cx - x, cy - y, color);
        put_pixel(fb, w, h, cx - y, cy - x, color);
        put_pixel(fb, w, h, cx + y, cy - x, color);
        put_pixel(fb, w, h, cx + x, cy - y, color);
        y += 1;
        if err < 0 {
            err += 2 * y + 1;
        } else {
            x -= 1;
            err += 2 * (y - x) + 1;
        }
    }
}

/// Draw a small square dot (used for the status indicator and field dots).
pub fn draw_dot(fb: &mut [u32], w: u32, h: u32, cx: i32, cy: i32, size: u32, color: u32) {
    let half = (size / 2) as i32;
    fill_rect(fb, w, h, cx - half, cy - half, size, size, color);
}
