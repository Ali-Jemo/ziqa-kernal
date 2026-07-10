//! Minimal 1bpp bitmap text renderer. Glyph layout matches `orbclient::FONT`:
//! 8px wide, 16px tall, one char = 16 bytes, bit `7-col` is the leftmost pixel
//! (MSB-first). The host runner feeds `orbclient::FONT`; a future kernel
//! backend can feed the same asset. `no_std`, no dependencies.

use crate::render::put_pixel;

pub mod glyph {
    /// Width of one glyph in pixels.
    pub const W: u32 = 8;
    /// Height of one glyph in pixels.
    pub const H: u32 = 16;
    /// Bytes per glyph row stride (unused, here for clarity: 1 byte/row).
    pub const BYTES_PER_GLYPH: usize = 16;
}

/// Draw `text` at `(x, y)` (top-left) into the XRGB8888 buffer using `font`.
/// Characters outside the font (or below 0x20) are skipped as a blank cell.
pub fn draw_text(
    fb: &mut [u32],
    w: u32,
    h: u32,
    font: &[u8],
    x: i32,
    y: i32,
    text: &str,
    color: u32,
) {
    let mut cx = x;
    for ch in text.chars() {
        if ch < '\u{20}' {
            cx += glyph::W as i32;
            continue;
        }
        let cp = ch as usize;
        let base = cp * glyph::BYTES_PER_GLYPH;
        if base + glyph::BYTES_PER_GLYPH <= font.len() {
            for row in 0..glyph::H as i32 {
                let row_data = font[base + row as usize];
                for col in 0..glyph::W as i32 {
                    let pixel = (row_data >> (7 - col as usize)) & 1;
                    if pixel != 0 {
                        put_pixel(fb, w, h, cx + col, y + row, color);
                    }
                }
            }
        }
        cx += glyph::W as i32;
    }
}

/// Pixel width `text` would occupy — handy for centering labels.
pub fn measure(text: &str) -> i32 {
    let mut n = 0;
    for ch in text.chars() {
        if ch < '\u{20}' {
            continue;
        }
        n += 1;
    }
    n * glyph::W as i32
}
