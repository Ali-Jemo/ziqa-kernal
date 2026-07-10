//! Text layout: string → positioned, scaled bezier segments.
//!
//! Maps a string of Unicode codepoints to glyphs from a `Font`, positions them
//! along a baseline with advance widths, and produces flattened bezier segments
//! ready for GPU rendering.
//!
//! ponytail: no shaping (no ligatures, reordering, or complex script support).
//! Add a shaping engine (HarfBuzz-like) for Arabic, Devanagari, etc.

use crate::font::{self, Font};
use crate::BezierSegment;
use std::vec::Vec;

/// A positioned glyph instance.
#[derive(Clone, Debug)]
pub struct GlyphPos {
    /// Glyph index in the font.
    pub glyph_id: u16,
    /// Advance width in font units.
    pub advance: f32,
    /// X position of the glyph origin in pixels.
    pub x: f32,
    /// Y position of the glyph origin (baseline) in pixels.
    pub y: f32,
}

/// Layout of a text string: positioned glyphs ready for rendering.
#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Scaled bezier segments for all glyphs, positioned in pixel space.
    pub segments: Vec<BezierSegment>,
    /// Total advance width in pixels.
    pub width: f32,
    /// Total advance height (ascent + descent) in pixels.
    pub height: f32,
    /// Number of glyphs laid out.
    pub glyph_count: usize,
}

impl TextLayout {
    /// Lay out a string at the given point size.
    ///
    /// `x`, `y` is the baseline origin in pixel coordinates.
    pub fn new(font: Option<&Font>, text: &str, px: f32, x: f32, y: f32) -> Self {
        let font = match font {
            Some(f) => f,
            None => return Self { segments: Vec::new(), width: 0.0, height: 0.0, glyph_count: 0 },
        };
        let scale = font.scale(px);
        let mut cursor_x = x;
        let mut segments = Vec::new();
        let mut glyph_count = 0usize;
        // Process each UTF-8 character
        for ch in text.chars() {
            let codepoint = ch as u32;
            if let Some(gid) = font.glyph_index(codepoint) {
                if let Some(glyph_segs) = font.outline(gid) {
                    let adv = font.advance(gid) * scale;

                    // Scale and position each segment
                    for s in &glyph_segs {
                        let mut scaled = font::scale_segment(s, scale);
                        // Offset to cursor position
                        scaled.p0[0] += cursor_x;
                        scaled.p0[1] = y - scaled.p0[1]; // flip Y: font up → screen down
                        scaled.p1[0] += cursor_x;
                        scaled.p1[1] = y - scaled.p1[1];
                        scaled.p2[0] += cursor_x;
                        scaled.p2[1] = y - scaled.p2[1];
                        // Recompute bounds after transform
                        scaled.pmin = [
                            scaled.p0[0].min(scaled.p1[0]).min(scaled.p2[0]),
                            scaled.p0[1].min(scaled.p1[1]).min(scaled.p2[1]),
                        ];
                        scaled.pmax = [
                            scaled.p0[0].max(scaled.p1[0]).max(scaled.p2[0]),
                            scaled.p0[1].max(scaled.p1[1]).max(scaled.p2[1]),
                        ];
                        segments.push(scaled);
                    }
                    cursor_x += adv;
                    glyph_count += 1;
                }
            }
        }

        // Estimate height from units_per_em scale (ascent ≈ 0.8em, descent ≈ 0.2em)
        let height = px * 1.0; // full em height
        let width = cursor_x - x;

        Self { segments, width, height, glyph_count }
    }

    /// Total advance width in pixels.
    pub fn width(&self) -> f32 { self.width }

    /// Total em height in pixels (ascent + descent).
    pub fn height(&self) -> f32 { self.height }

    /// Number of glyphs in the layout.
    pub fn glyph_count(&self) -> usize { self.glyph_count }

    /// Tight pixel bounding box from segment data.
    ///
    /// Returns `(min_x, min_y, max_x, max_y)` in pixel coordinates.
    /// More accurate than `width()/height()` (which are advance-based).
    pub fn tight_bounds(&self) -> (f32, f32, f32, f32) {
        if self.segments.is_empty() {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for s in &self.segments {
            min_x = min_x.min(s.pmin[0]).min(s.pmax[0]);
            min_y = min_y.min(s.pmin[1]).min(s.pmax[1]);
            max_x = max_x.max(s.pmin[0]).max(s.pmax[0]);
            max_y = max_y.max(s.pmin[1]).max(s.pmax[1]);
        }
        (min_x, min_y, max_x, max_y)
    }

    /// Tight bounding box as integer pixel dimensions, suitable for texture creation.
    ///
    /// Returns `(width, height, offset_x, offset_y)` where offset is from the layout origin.
    pub fn bounding_box(&self) -> (u32, u32, i32, i32) {
        let (min_x, min_y, max_x, max_y) = self.tight_bounds();
        let w = (max_x - min_x).ceil() as u32;
        let h = (max_y - min_y).ceil() as u32;
        let ox = min_x.floor() as i32;
        let oy = min_y.floor() as i32;
        (w.max(1), h.max(1), ox, oy)
    }

    /// Render this layout into the rasterizer (paths have precomputed bounds).
    pub fn render_to(&self, rasterizer: &mut crate::Rasterizer) {
        rasterizer.add_paths_raw(&self.segments);
    }

    /// Render this layout to an R8 coverage buffer using the CPU rasterizer.
    ///
    /// `output` must have length `width * height`. Use `bounding_box()` to get
    /// the required dimensions and origin offset for compositing.
    pub fn render_to_buffer(&self, width: u32, height: u32, output: &mut [u8]) {
        crate::cpu_raster::rasterize(&self.segments, width, height, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_layout() {
        let layout = {
            let font = Font::from_data(vec![0u8; 12]);
            TextLayout::new(font.as_ref(), "", 32.0, 0.0, 0.0)
        };
        assert_eq!(layout.glyph_count, 0);
        assert!(layout.segments.is_empty());
    }

    #[test]
    fn test_bounds() {
        // Empty layout → degenerate bounds
        let layout = TextLayout::new(None, "hello", 32.0, 10.0, 50.0);
        assert_eq!(layout.width(), 0.0);
        assert_eq!(layout.height(), 0.0);
        assert_eq!(layout.glyph_count(), 0);
        let (w, h, _ox, _oy) = layout.bounding_box();
        assert!(w >= 1 && h >= 1);
        let (empty_min_x, _empty_min_y, empty_max_x, _empty_max_y) = layout.tight_bounds();
        assert!(empty_min_x <= empty_max_x);

        // Explicit segment at (10,50)-(50,90)
        let mut seg2 = BezierSegment::default();
        seg2.p0 = [10.0, 50.0]; seg2.p2 = [50.0, 90.0];
        seg2.pmin = [10.0, 50.0]; seg2.pmax = [50.0, 90.0];
        let mut l2 = TextLayout::new(None, "", 0.0, 0.0, 0.0);
        l2.segments.push(seg2);
        let (w2, h2, ox2, oy2) = l2.bounding_box();
        assert_eq!(w2, 40);
        assert_eq!(h2, 40);
        assert_eq!(ox2, 10);
        assert_eq!(oy2, 50);
        let (seg_min_x, seg_min_y, seg_max_x, seg_max_y) = l2.tight_bounds();
        assert!((seg_min_x - 10.0).abs() < 1e-6);
        assert!((seg_min_y - 50.0).abs() < 1e-6);
        assert!((seg_max_x - 50.0).abs() < 1e-6);
        assert!((seg_max_y - 90.0).abs() < 1e-6);
    }
}
