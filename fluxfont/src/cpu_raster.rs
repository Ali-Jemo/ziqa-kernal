//! CPU-based bezier rasterizer — even-odd winding rule.
//!
//! Renders bezier segments to an R8 coverage buffer using the same
//! signed-distance field algorithm as the GPU compute shader.
//! This is the fallback path when no GPU is available (bare-metal kernels).

use crate::BezierSegment;

const EPS: f32 = 1e-10;

/// Rasterize bezier segments into an R8 coverage buffer.
///
/// `output` must have length `width * height`. Each byte is coverage
/// 0 (outside) to 255 (fully inside), suitable for alpha compositing.
pub fn rasterize(segments: &[BezierSegment], width: u32, height: u32, output: &mut [u8]) {
    let w = width as usize;
    let h = height as usize;
    if output.len() < w * h {
        return;
    }

    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            let mut min_dist = 1e6f32;
            let mut winding = 0u32;

            for seg in segments {
                // Bounding box cull
                if px < seg.pmin[0] || px > seg.pmax[0] || py < seg.pmin[1] || py > seg.pmax[1] {
                    continue;
                }

                let d = sd_bezier(px, py, seg);
                min_dist = min_dist.min(d);
                winding += ray_crossings(seg, px, py);
            }

            let inside = winding % 2 == 1;
            let signed_dist = if inside { -min_dist } else { min_dist };

            // Coverage with 1-pixel anti-aliased transition
            let cov = 1.0 - smoothstep(-0.5, 0.5, signed_dist);
            output[y * w + x] = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Unsigned distance from (px, py) to a quadratic bezier segment.
fn sd_bezier(px: f32, py: f32, seg: &BezierSegment) -> f32 {
    // A = p0 - 2*p1 + p2, B = 2*(p1 - p0), c = p0 - p
    let a = [seg.p0[0] - 2.0 * seg.p1[0] + seg.p2[0], seg.p0[1] - 2.0 * seg.p1[1] + seg.p2[1]];
    let b = [2.0 * (seg.p1[0] - seg.p0[0]), 2.0 * (seg.p1[1] - seg.p0[1])];
    let c = [seg.p0[0] - px, seg.p0[1] - py];

    let aa = dot(a, a);
    let bb_val = 3.0 * dot(a, b);
    let cc = dot(c, a) + 2.0 * dot(b, b);
    let dd = dot(c, b);

    // Distance to endpoints (cheap lower bound)
    let mut best = length(c).min(length([px - seg.p2[0], py - seg.p2[1]]));

    // Newton-Raphson to find closest point on curve
    if aa > EPS {
        let mut t = 0.5f32;
        for _ in 0..5 {
            let f = ((aa * t + bb_val) * t + cc) * t + dd;
            let df = (3.0 * aa * t + 2.0 * bb_val) * t + cc;
            if df.abs() > EPS {
                t = (t - f / df).clamp(0.0, 1.0);
            }
        }
        // P(t) - p = c + B*t + A*t^2
        let diff = [a[0] * t * t + b[0] * t + c[0], a[1] * t * t + b[1] * t + c[1]];
        best = best.min(length(diff));
    } else if dot(b, b) > EPS {
        // Degenerate (nearly straight) — closest point on chord
        best = best.min(sd_segment(px, py, seg.p0, seg.p2));
    }

    best
}

/// Distance from point to line segment a—b.
fn sd_segment(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [px - a[0], py - a[1]];
    let denom = dot(ab, ab);
    if denom < EPS {
        return length(ap);
    }
    let t = (dot(ap, ab) / denom).clamp(0.0, 1.0);
    length([ap[0] - ab[0] * t, ap[1] - ab[1] * t])
}

/// Count times a quadratic bezier segment crosses a horizontal ray
/// from (ox, oy) going right (+x). Used for even-odd inside test.
fn ray_crossings(seg: &BezierSegment, ox: f32, oy: f32) -> u32 {
    if oy < seg.pmin[1] || oy > seg.pmax[1] {
        return 0;
    }

    let a_y = seg.p0[1] - 2.0 * seg.p1[1] + seg.p2[1];
    let b_y = 2.0 * (seg.p1[1] - seg.p0[1]);
    let c_y = seg.p0[1] - oy;

    let a_x = seg.p0[0] - 2.0 * seg.p1[0] + seg.p2[0];
    let b_x = 2.0 * (seg.p1[0] - seg.p0[0]);
    let c_x = seg.p0[0];

    let mut count = 0u32;

    if a_y.abs() < EPS {
        // Nearly linear in y
        if b_y.abs() > EPS {
            let t = -c_y / b_y;
            if t > EPS && t < 1.0 - EPS {
                let x = (a_x * t + b_x) * t + c_x;
                if x > ox {
                    count = 1;
                }
            }
        }
    } else {
        let disc = b_y * b_y - 4.0 * a_y * c_y;
        if disc > EPS {
            let sd = disc.sqrt();
            // Robust quadratic formula
            let q = -0.5 * (b_y + b_y.signum() * sd);
            let t1 = q / a_y;
            let t2 = c_y / q;

            if t1 > EPS && t1 < 1.0 - EPS {
                let x = (a_x * t1 + b_x) * t1 + c_x;
                if x > ox {
                    count += 1;
                }
            }
            if t2 > EPS && t2 < 1.0 - EPS {
                if (t1 - t2).abs() > EPS {
                    let x = (a_x * t2 + b_x) * t2 + c_x;
                    if x > ox {
                        count += 1;
                    }
                }
            }
        }
    }

    count
}

// --- math helpers ---

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn length(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_triangle() {
        let segs = vec![
            BezierSegment {
                p0: [10.0, 10.0], p1: [30.0, 10.0], p2: [50.0, 10.0],
                pmin: [10.0, 10.0], pmax: [50.0, 10.0],
            },
            BezierSegment {
                p0: [50.0, 10.0], p1: [30.0, 30.0], p2: [10.0, 50.0],
                pmin: [10.0, 10.0], pmax: [50.0, 50.0],
            },
            BezierSegment {
                p0: [10.0, 50.0], p1: [10.0, 30.0], p2: [10.0, 10.0],
                pmin: [10.0, 10.0], pmax: [10.0, 50.0],
            },
        ];

        let mut buf = vec![0u8; 64 * 64];
        rasterize(&segs, 64, 64, &mut buf);

        // Center of triangle is at ~(23, 23) — pixel (23,23) should be inside
        assert!(buf[23 * 64 + 23] > 128, "pixel (23,23) should be inside triangle");

        // Corner pixel should be outside
        assert_eq!(buf[0], 0, "corner (0,0) should be outside");
        assert_eq!(buf[63 * 64 + 63], 0, "corner (63,63) should be outside");
    }

    #[test]
    fn test_empty() {
        let mut buf = [0u8; 16];
        rasterize(&[], 4, 4, &mut buf);
        assert_eq!(buf, [0u8; 16]);
    }

    #[test]
    fn test_single_bezier() {
        // A simple bezier arc through the center
        let segs = vec![BezierSegment {
            p0: [-10.0, 10.0], p1: [32.0, -20.0], p2: [74.0, 10.0],
            pmin: [-10.0, -20.0], pmax: [74.0, 10.0],
        }];
        let mut buf = vec![0u8; 64 * 64];
        rasterize(&segs, 64, 64, &mut buf);
        // Some pixels should have coverage
        let total: u32 = buf.iter().map(|&b| b as u32).sum();
        assert!(total > 0, "bezier arc should produce some coverage");
    }
}
