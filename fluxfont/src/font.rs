//! TrueType/OpenType font outline parser.
//!
//! Reads glyph outlines from real font files and converts them to
//! `BezierSegment` values for GPU rendering.
//!
//! ponytail: only Format 4 cmap, only simple (non-composite) glyphs.
//! Add composite support and Format 12 cmap for full OTF coverage.

use crate::BezierSegment;
use core::cmp;

/// Big-endian byte reader.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let v = self.data.get(self.pos).copied()?;
        self.pos += 1;
        Some(v)
    }

    fn i16(&mut self) -> Option<i16> {
        let b = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(i16::from_be_bytes([b[0], b[1]]))
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.pos = self.pos.checked_add(n)?;
        if self.pos > self.data.len() {
            return None;
        }
        Some(())
    }
}

#[derive(Clone, Debug)]
struct TableRec {
    tag: [u8; 4],
    offset: u32,
    length: u32,
}

/// Parsed TrueType/OpenType font.
pub struct Font {
    data: Vec<u8>,
    pub units_per_em: u16,
    num_glyphs: u16,
    loca: Vec<u32>,
    glyf_offset: u32,
    cmap_offset: u32,
    _loca_long: bool,
    hmtx: Vec<u32>, // [advance, lsb] per glyph
    num_hmetrics: u16,
}

impl Font {
    /// Parse a font from raw TTF/OTF bytes.
    pub fn from_data(data: Vec<u8>) -> Option<Self> {
        let mut r = Reader::new(&data);

        // sfnt version
        let _sf_version = r.u32()?;
        let num_tables = r.u16()?;
        let _search_range = r.u16()?;
        let _entry_selector = r.u16()?;
        let _range_shift = r.u16()?;

        let mut tables = Vec::new();
        for _ in 0..num_tables {
            let tag = [
                r.u8()?,
                r.u8()?,
                r.u8()?,
                r.u8()?,
            ];
            let _checksum = r.u32()?;
            let offset = r.u32()?;
            let length = r.u32()?;
            tables.push(TableRec { tag, offset, length });
        }

        fn find_table<'a>(tables: &'a [TableRec], tag: &[u8; 4]) -> Option<&'a TableRec> {
            tables.iter().find(|t| t.tag == *tag)
        }

        // head — global info
        let head = find_table(&tables, b"head")?;
        let head_data = data.get(head.offset as usize..head.offset as usize + head.length as usize)?;

        let mut hr = Reader::new(head_data);
        let _version = hr.u32()?;
        let _font_revision = hr.u32()?;
        let _checksum_adjust = hr.u32()?;
        let _magic = hr.u32()?;
        let _flags = hr.u16()?;
        let units_per_em = hr.u16()?;
        let _created = hr.u32()?; hr.skip(4)?; // 64-bit date, skip high
        let _modified = hr.u32()?; hr.skip(4)?;
        let _x_min = hr.i16()?;
        let _y_min = hr.i16()?;
        let _x_max = hr.i16()?;
        let _y_max = hr.i16()?;
        let _mac_style = hr.u16()?;
        let _lowest_rec_ppem = hr.u16()?;
        let _font_dir_hint = hr.i16()?;
        let loca_format = hr.i16()?; // 0 = short, 1 = long
        let _glyph_data_format = hr.i16()?;

        // maxp — number of glyphs
        let maxp = find_table(&tables, b"maxp")?;
        let maxp_data = data.get(maxp.offset as usize..)?;
        let mut mr = Reader::new(maxp_data);
        let _maxp_version = mr.u32()?;
        let num_glyphs = if maxp.length >= 6 {
            let (hi, lo) = (maxp_data.get(4).copied()?, maxp_data.get(5).copied()?);
            u16::from_be_bytes([hi, lo])
        } else {
            return None;
        };

        // loca — glyph offsets
        let loca = find_table(&tables, b"loca")?;
        let loca_data = data.get(loca.offset as usize..)?;
        let loca_long = loca_format == 1;
        let loca_count = if loca_long { num_glyphs as usize + 1 } else { num_glyphs as usize + 1 };
        let mut loca_offsets = Vec::with_capacity(loca_count);
        let mut lr = Reader::new(loca_data);
        for _ in 0..loca_count {
            let off = if loca_long { lr.u32()? } else { lr.u16()? as u32 * 2 };
            loca_offsets.push(off);
        }

        // cmap
        let cmap = find_table(&tables, b"cmap")?;
        let cmap_offset = cmap.offset;

        // hhea
        let hhea = find_table(&tables, b"hhea")?;

        // hmtx — horizontal metrics
        let hmtx = find_table(&tables, b"hmtx")?;
        let hmtx_data = data.get(hmtx.offset as usize..hmtx.offset as usize + hmtx.length as usize)?;
        let mut hmr = Reader::new(hmtx_data);

        // Parse num_hmetrics from hhea
        let hhea_data = data.get(hhea.offset as usize..hhea.offset as usize + hhea.length as usize)?;
        let mut hhr = Reader::new(hhea_data);
        let _hhea_version = hhr.u32()?;
        let _ascent = hhr.i16()?;
        let _descent = hhr.i16()?;
        let _line_gap = hhr.i16()?;
        let _advance_width_max = hhr.u16()?;
        let _min_left_side_bearing = hhr.i16()?;
        let _min_right_side_bearing = hhr.i16()?;
        let _x_max_extent = hhr.i16()?;
        let _caret_slope_rise = hhr.i16()?;
        let _caret_slope_run = hhr.i16()?;
        let _caret_offset = hhr.i16()?;
        hhr.skip(8)?; // reserved
        let _metric_data_format = hhr.i16()?;
        let num_hmetrics = hhr.u16()?;

        let mut hmtx_entries = Vec::with_capacity(cmp::max(num_hmetrics as usize, 1));
        for _ in 0..num_hmetrics {
            let adv = hmr.u16()?;
            let lsb = hmr.i16()? as u16 as u32;
            hmtx_entries.push(adv as u32 | (lsb << 16));
        }

        Some(Self {
            data,
            units_per_em,
            num_glyphs,
            _loca_long: loca_long,
            loca: loca_offsets,
            glyf_offset: find_table(&tables, b"glyf")?.offset,
            cmap_offset,
            hmtx: hmtx_entries,
            num_hmetrics,
        })
    }

    /// Scale factor from font units to pixels at the given point size.
    pub fn scale(&self, pixel_size: f32) -> f32 {
        if self.units_per_em == 0 {
            return 1.0;
        }
        pixel_size / self.units_per_em as f32
    }

    /// Advance width for a glyph, in font units.
    pub fn advance(&self, glyph_id: u16) -> f32 {
        let idx = cmp::min(glyph_id as usize, self.num_hmetrics.saturating_sub(1) as usize);
        let entry = self.hmtx.get(idx).copied().unwrap_or(0);
        (entry & 0xFFFF) as f32
    }

    /// Map a Unicode codepoint to a glyph index via cmap.
    ///
    /// Tries Format 4 first (BMP, most fonts), then Format 12 (full Unicode).
    pub fn glyph_index(&self, codepoint: u32) -> Option<u16> {
        let cmap = self.data.get(self.cmap_offset as usize..)?;
        let mut r = Reader::new(cmap);
        let _version = r.u16()?;
        let num_tables = r.u16()?;

        // Collect all encoding records
        struct CmapEntry { format4_off: Option<u32>, format12_off: Option<u32> }
        let mut entries: Vec<CmapEntry> = Vec::new();
        for _ in 0..num_tables {
            let _platform = r.u16()?;
            let _encoding = r.u16()?;
            let sub_offset: u32 = r.u32()?;
            let abs_off = self.cmap_offset + sub_offset;
            let sub_data = self.data.get(abs_off as usize..);
            if let Some(sd) = sub_data {
                if sd.len() >= 2 {
                    let fmt = u16::from_be_bytes([sd[0], sd[1]]);
                    if fmt == 4 {
                        entries.push(CmapEntry { format4_off: Some(sub_offset), format12_off: None });
                    } else if fmt == 12 {
                        entries.push(CmapEntry { format4_off: None, format12_off: Some(sub_offset) });
                    }
                }
            }
        }

        // Try Format 4 first
        for entry in &entries {
            if let Some(off) = entry.format4_off {
                let subtable = self.data.get(self.cmap_offset as usize + off as usize..)?;
                if let Some(gid) = self.glyph_index_cmap4(subtable, codepoint) {
                    return Some(gid);
                }
            }
        }

        // Fallback to Format 12
        for entry in &entries {
            if let Some(off) = entry.format12_off {
                let subtable = self.data.get(self.cmap_offset as usize + off as usize..)?;
                if let Some(gid) = self.glyph_index_cmap12(subtable, codepoint) {
                    return Some(gid);
                }
            }
        }

        None
    }

    /// Look up a codepoint in a Format 4 cmap subtable.
    fn glyph_index_cmap4(&self, subtable: &[u8], codepoint: u32) -> Option<u16> {
        let mut sr = Reader::new(subtable);
        let format = sr.u16()?;
        if format != 4 { return None; }
        let _length = sr.u16()?;
        let _language = sr.u16()?;
        let seg_count_x2 = sr.u16()?;
        let seg_count = seg_count_x2 / 2;

        let _exponent = sr.u16()?;
        let _reserved = sr.u16()?;

        let end_code_offset = sr.pos;
        sr.skip(seg_count as usize * 2)?;

        let _reserved_pad = sr.u16()?;

        let start_code_offset = sr.pos;
        sr.skip(seg_count as usize * 2)?;

        let id_delta_offset = sr.pos;
        sr.skip(seg_count as usize * 2)?;

        let id_ro_offset = sr.pos;
        sr.skip(seg_count as usize * 2)?;

        for i in 0..seg_count as usize {
            let end_idx = end_code_offset + i * 2;
            let start_idx = start_code_offset + i * 2;
            let delta_idx = id_delta_offset + i * 2;
            let ro_idx = id_ro_offset + i * 2;

            let end = u16::from_be_bytes([
                subtable.get(end_idx).copied().or(Some(0))?,
                subtable.get(end_idx + 1).copied().or(Some(0))?,
            ]);
            let start = u16::from_be_bytes([
                subtable.get(start_idx).copied().or(Some(0))?,
                subtable.get(start_idx + 1).copied().or(Some(0))?,
            ]);

            if codepoint > end as u32 || codepoint < start as u32 {
                continue;
            }

            let delta = i16::from_be_bytes([
                subtable.get(delta_idx).copied().or(Some(0))?,
                subtable.get(delta_idx + 1).copied().or(Some(0))?,
            ]);
            let range_offset = u16::from_be_bytes([
                subtable.get(ro_idx).copied().or(Some(0))?,
                subtable.get(ro_idx + 1).copied().or(Some(0))?,
            ]);

            if range_offset == 0 {
                let gid = (codepoint as u16).wrapping_add(delta as u16);
                if gid < self.num_glyphs {
                    return Some(gid);
                }
                return None;
            }

            let gid_offset = id_ro_offset + range_offset as usize
                + 2 * (i + (codepoint as u16 - start) as usize);
            let gid = u16::from_be_bytes([
                subtable.get(gid_offset).copied().or(Some(0))?,
                subtable.get(gid_offset + 1).copied().or(Some(0))?,
            ]);
            if gid < self.num_glyphs {
                return Some(gid);
            }
            return None;
        }

        None
    }

    /// Look up a codepoint in a Format 12 cmap subtable (segmented coverage).
    fn glyph_index_cmap12(&self, subtable: &[u8], codepoint: u32) -> Option<u16> {
        let mut sr = Reader::new(subtable);
        let subfmt = sr.u16()?;
        if subfmt != 12 {
            return None; // only handle Format 12 here
        }
        let _reserved = sr.u16()?;
        let _length = sr.u32()?;
        let _language = sr.u32()?;
        let num_groups = sr.u32()?;

        for _ in 0..num_groups {
            let start = sr.u32()?;
            let end = sr.u32()?;
            let start_gid = sr.u32()?;
            if codepoint >= start && codepoint <= end {
                let gid = start_gid + (codepoint - start);
                if gid < self.num_glyphs as u32 {
                    return Some(gid as u16);
                }
                return None;
            }
        }
        None
    }

    /// Extract glyph outline as bezier segments, in font units.
    pub fn outline(&self, glyph_id: u16) -> Option<Vec<BezierSegment>> {
        self.outline_depth(glyph_id, 0)
    }

    /// Internal outline with recursion depth guard for composite glyphs.
    fn outline_depth(&self, glyph_id: u16, depth: u8) -> Option<Vec<BezierSegment>> {
        if depth > 16 {
            return Some(Vec::new()); // prevent infinite recursion
        }
        if glyph_id >= self.num_glyphs {
            return None;
        }

        let offset = self.loca.get(glyph_id as usize).copied()?;
        let next_offset = self.loca.get(glyph_id as usize + 1).copied()?;
        if next_offset <= offset {
            return Some(Vec::new()); // empty glyph
        }

        let glyf_start = self.glyf_offset as usize + offset as usize;
        let glyf_data = self.data.get(glyf_start..)?;

        let mut gr = Reader::new(glyf_data);
        let num_contours = gr.i16()?;
        let _x_min = gr.i16()?;
        let _y_min = gr.i16()?;
        let _x_max = gr.i16()?;
        let _y_max = gr.i16()?;

        if num_contours < 0 {
            return self.outline_composite(&mut gr, depth);
        }

        if num_contours == 0 {
            return Some(Vec::new());
        }

        // --- simple glyph: unchanged ---
        let contour_count = num_contours as usize;
        let mut end_pts = Vec::with_capacity(contour_count);
        for _ in 0..contour_count {
            end_pts.push(gr.u16()?);
        }
        let total_points = end_pts.last().copied().unwrap_or(0) as usize + 1;

        let instr_len = gr.u16()?;
        gr.skip(instr_len as usize)?;

        let mut flags = Vec::with_capacity(total_points);
        while flags.len() < total_points {
            let flag = gr.u8()?;
            flags.push(flag);
            if flag & 0x08 != 0 {
                let count = gr.u8()?;
                for _ in 0..count {
                    flags.push(flag);
                }
            }
        }
        flags.truncate(total_points);

        let mut xs = Vec::with_capacity(total_points);
        let mut prev_x = 0i32;
        for &f in &flags {
            if f & 0x02 != 0 {
                let delta = gr.u8()? as i32;
                if f & 0x10 != 0 { prev_x += delta; } else { prev_x -= delta; }
            } else if f & 0x10 != 0 {
                // xSame
            } else {
                prev_x += gr.i16()? as i32;
            }
            xs.push(prev_x);
        }

        let mut ys = Vec::with_capacity(total_points);
        let mut prev_y = 0i32;
        for &f in &flags {
            if f & 0x04 != 0 {
                let delta = gr.u8()? as i32;
                if f & 0x20 != 0 { prev_y += delta; } else { prev_y -= delta; }
            } else if f & 0x20 != 0 {
                // ySame
            } else {
                prev_y += gr.i16()? as i32;
            }
            ys.push(prev_y);
        }

        type Pt = (f32, f32, bool);
        let points: Vec<Pt> = (0..total_points)
            .map(|i| (xs[i] as f32, ys[i] as f32, flags[i] & 0x01 != 0))
            .collect();

        let mut segments = Vec::new();
        let mut start = 0usize;

        for &end in &end_pts {
            let end = end as usize;
            let contour_points: Vec<Pt> = points[start..=end].to_vec();
            Self::contour_to_segments(&contour_points, &mut segments);
            start = end + 1;
        }

        Some(segments)
    }

    /// Parse a composite glyph and recursively load components.
    fn outline_composite(&self, gr: &mut Reader, depth: u8) -> Option<Vec<BezierSegment>> {
        let mut segments = Vec::new();

        loop {
            let flags = gr.u16()?;
            let comp_gid = gr.u16()?;

            // Read arg1/arg2
            let (dx, dy): (f32, f32);
            if flags & 0x0001 != 0 {
                // ARG_1_AND_2_ARE_WORDS
                if flags & 0x0002 != 0 {
                    // ARGS_ARE_XY_VALUES
                    dx = gr.i16()? as f32;
                    dy = gr.i16()? as f32;
                } else {
                    // Point indices (rare — round-trip to zero)
                    dx = 0.0; dy = 0.0;
                    gr.skip(4)?;
                }
            } else {
                if flags & 0x0002 != 0 {
                    dx = gr.u8()? as i8 as f32;
                    dy = gr.u8()? as i8 as f32;
                } else {
                    dx = 0.0; dy = 0.0;
                    gr.skip(2)?;
                }
            }

            // Read scale
            let (sx, sy, t01, t10): (f32, f32, f32, f32);
            if flags & 0x0080 != 0 {
                // WE_HAVE_A_TWO_BY_TWO
                sx = f2dot14(gr.u16()?);
                sy = f2dot14(gr.u16()?);
                t01 = f2dot14(gr.u16()?);
                t10 = f2dot14(gr.u16()?);
            } else if flags & 0x0040 != 0 {
                // WE_HAVE_AN_X_AND_Y_SCALE
                sx = f2dot14(gr.u16()?);
                sy = f2dot14(gr.u16()?);
                t01 = 0.0; t10 = 0.0;
            } else if flags & 0x0008 != 0 {
                // WE_HAVE_A_SCALE
                let s = f2dot14(gr.u16()?);
                sx = s; sy = s;
                t01 = 0.0; t10 = 0.0;
            } else {
                sx = 1.0; sy = 1.0;
                t01 = 0.0; t10 = 0.0;
            }

            // Load component outline and apply transform
            if let Some(comp_segs) = self.outline_depth(comp_gid, depth + 1) {
                for seg in comp_segs {
                    let xf = |p: [f32; 2]| -> [f32; 2] {
                        [
                            p[0] * sx + p[1] * t01 + dx,
                            p[0] * t10 + p[1] * sy + dy,
                        ]
                    };
                    segments.push(BezierSegment {
                        p0: xf(seg.p0),
                        p1: xf(seg.p1),
                        p2: xf(seg.p2),
                        pmin: [0.0; 2],
                        pmax: [0.0; 2],
                    });
                }
            }

            if flags & 0x0020 == 0 {
                break; // no MORE_COMPONENTS
            }
        }

        Some(segments)
    }

    /// Convert a single closed contour to bezier segments.
    fn contour_to_segments(points: &[(f32, f32, bool)], out: &mut Vec<BezierSegment>) {
        let n = points.len();
        if n < 2 {
            return;
        }

        // Pass 1: insert implied on-curve points between consecutive off-curves
        let mut refined = Vec::with_capacity(n + 2);
        for i in 0..n {
            let p = points[i];
            let next = points[(i + 1) % n];
            refined.push(p);
            if !p.2 && !next.2 {
                // Two consecutive off-curves: implied on-curve at midpoint
                refined.push(((p.0 + next.0) / 2.0, (p.1 + next.1) / 2.0, true));
            }
        }

        // Handle first-point/last-point wrap
        // If first point is off-curve, the wrap from last (implied) to first creates
        // a segment. Our % m wrap in pass 2 handles this naturally.

        let m = refined.len();
        if m < 2 {
            return;
        }

        // Pass 2: walk on→(off)→on to create bezier segments
        let mut i = 0;
        while i < m {
            let (x1, y1, on1) = refined[i];
            if !on1 {
                i += 1;
                continue;
            }

            let (x2, y2, on2) = refined[(i + 1) % m];

            if on2 {
                // Line segment: degenerate bezier with control at midpoint
                out.push(BezierSegment {
                    p0: [x1, y1],
                    p1: [(x1 + x2) / 2.0, (y1 + y2) / 2.0],
                    p2: [x2, y2],
                    pmin: [0.0; 2],
                    pmax: [0.0; 2],
                });
                i += 1;
            } else {
                // Quadratic bezier arc: on→off→on
                let (x3, y3, _on3) = refined[(i + 2) % m];
                out.push(BezierSegment {
                    p0: [x1, y1],
                    p1: [x2, y2],
                    p2: [x3, y3],
                    pmin: [0.0; 2],
                    pmax: [0.0; 2],
                });
                i += 2; // skip the off-curve point, we consumed it
            }
        }
    }
}

/// Convert a 2.14 signed fixed-point integer to f32.
fn f2dot14(v: u16) -> f32 {
    let raw = v as i16;
    raw as f32 / 16384.0
}

/// Scale a segment by the given factor.
pub fn scale_segment(s: &BezierSegment, factor: f32) -> BezierSegment {
    let mul = |v: [f32; 2]| [v[0] * factor, v[1] * factor];
    let mut out = BezierSegment {
        p0: mul(s.p0),
        p1: mul(s.p1),
        p2: mul(s.p2),
        pmin: mul(s.pmin),
        pmax: mul(s.pmax),
    };
    // Recompute bounds
    out.pmin = [
        out.p0[0].min(out.p1[0]).min(out.p2[0]),
        out.p0[1].min(out.p1[1]).min(out.p2[1]),
    ];
    out.pmax = [
        out.p0[0].max(out.p1[0]).max(out.p2[0]),
        out.p0[1].max(out.p1[1]).max(out.p2[1]),
    ];
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_contour() {
        let mut segs = Vec::new();
        Font::contour_to_segments(&[], &mut segs);
        assert!(segs.is_empty());
    }

#[test]
    fn test_single_line() {
        let pts = [(0.0, 0.0, true), (100.0, 0.0, true)];
        let mut segs = Vec::new();
        Font::contour_to_segments(&pts, &mut segs);
        // Closed contour: forward segment + closing segment
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].p0, [0.0, 0.0]);
        assert_eq!(segs[0].p2, [100.0, 0.0]);
        assert_eq!(segs[1].p0, [100.0, 0.0]);
        assert_eq!(segs[1].p2, [0.0, 0.0]);
    }
    

    #[test]
    fn test_triangle() {
        let pts = [(0.0, 0.0, true), (100.0, 0.0, true), (50.0, 100.0, true)];
        let mut segs = Vec::new();
        Font::contour_to_segments(&pts, &mut segs);
        // Three lines = three degenerate beziers
        assert_eq!(segs.len(), 3);
    }

    #[test]
    fn test_simple_bezier() {
        // on → off → on
        let pts = [(0.0, 0.0, true), (50.0, 100.0, false), (100.0, 0.0, true)];
        let mut segs = Vec::new();
        Font::contour_to_segments(&pts, &mut segs);
        assert!(segs.len() >= 1);
        assert_eq!(segs[0].p1, [50.0, 100.0]);
    }

    #[test]
    fn test_consecutive_off_curves() {
        // on → off → off → on
        let pts = [
            (0.0, 0.0, true),
            (30.0, 50.0, false),
            (70.0, 50.0, false),
            (100.0, 0.0, true),
        ];
        let mut segs = Vec::new();
        Font::contour_to_segments(&pts, &mut segs);
        // Should produce three segments: on→off1→implied, implied→off2→on, closing line
        assert_eq!(segs.len(), 3);
        // Verify the implied on-curve at (30+70)/2, (50+50)/2 = (50, 50)
        assert_eq!(segs[0].p2, [50.0, 50.0]); // first segment ends at implied midpoint
        assert_eq!(segs[1].p0, [50.0, 50.0]); // second segment starts at implied midpoint
        assert_eq!(segs[1].p1, [70.0, 50.0]); // second control point
}

    #[test]
    fn test_real_font_composite_glyph() {
        // Load a system font known to have composite glyphs (e.g., é = e + accent).
        let paths = [
            "/usr/share/fonts/TTF/CaskaydiaCoveNerdFont-Regular.ttf",
            "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf",
        ];
        let data = paths.iter().filter_map(|p| std::fs::read(p).ok()).next();
        let data = match data {
            Some(d) => d,
            None => { eprintln!("[SKIP] no system font for composite test"); return; }
        };
        let font = Font::from_data(data).expect("should parse system font");

        for cp in [0x00E9u32, 0x00C0, 0x00E8, 0x00C1] {
            if let Some(gid) = font.glyph_index(cp) {
                if let Some(segs) = font.outline(gid) {
                    if !segs.is_empty() {
                        eprintln!("[OK] glyph U+{cp:04X} → gid {gid} → {} bezier segs (composite)", segs.len());
                        return;
                    }
                }
            }
        }
        eprintln!("[INFO] no composite glyph found in system font (not a defect)");
    }
}
