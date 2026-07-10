//! Integer fixed-point math for cursor physics & shape geometry.
//!
//! No floats, no alloc, `no_std`. All tables are `const` (compile-time, zero
//! runtime cost). Angles are represented as `a` in `[0,256)` ≡ `[0, 2π)`:
//! `a == 0` is +x (east), `a == 64` is +y, advancing like `sin`.
//!
//! Trig values are Q15: `isin(a) / 32768 ≈ sin(a)`. We use a 256-entry table
//! generated from the true sine (clamped to `i16` range so the 90° peak sits
//! at 32767 — within 1 of 32768, negligible for rendering).

/// 256-entry sine table in Q15 fixed point: `value/32768 ≈ sin(angle)`.
/// Built from `round(sin(a·2π/256) · 32768)`, clamped to `i16` range.
const SIN_LUT: [i16; 256] = [
    0, 804, 1608, 2411, 3212, 4011, 4808, 5602, 6393, 7180, 7962, 8740, 9512, 10279, 11039, 11793,
    12540, 13279, 14010, 14733, 15447, 16151, 16846, 17531, 18205, 18868, 19520, 20160, 20788,
    21403, 22006, 22595, 23170, 23732, 24279, 24812, 25330, 25833, 26320, 26791, 27246, 27684,
    28106, 28511, 28899, 29269, 29622, 29957, 30274, 30572, 30853, 31114, 31357, 31581, 31786,
    31972, 32138, 32286, 32413, 32522, 32610, 32679, 32729, 32758, 32767, 32758, 32729, 32679,
    32610, 32522, 32413, 32286, 32138, 31972, 31786, 31581, 31357, 31114, 30853, 30572, 30274,
    29957, 29622, 29269, 28899, 28511, 28106, 27684, 27246, 26791, 26320, 25833, 25330, 24812,
    24279, 23732, 23170, 22595, 22006, 21403, 20788, 20160, 19520, 18868, 18205, 17531, 16846,
    16151, 15447, 14733, 14010, 13279, 12540, 11793, 11039, 10279, 9512, 8740, 7962, 7180, 6393,
    5602, 4808, 4011, 3212, 2411, 1608, 804, 0, -804, -1608, -2411, -3212, -4011, -4808, -5602,
    -6393, -7180, -7962, -8740, -9512, -10279, -11039, -11793, -12540, -13279, -14010, -14733,
    -15447, -16151, -16846, -17531, -18205, -18868, -19520, -20160, -20788, -21403, -22006, -22595,
    -23170, -23732, -24279, -24812, -25330, -25833, -26320, -26791, -27246, -27684, -28106, -28511,
    -28899, -29269, -29622, -29957, -30274, -30572, -30853, -31114, -31357, -31581, -31786, -31972,
    -32138, -32286, -32413, -32522, -32610, -32679, -32729, -32758, -32768, -32758, -32729, -32679,
    -32610, -32522, -32413, -32286, -32138, -31972, -31786, -31581, -31357, -31114, -30853, -30572,
    -30274, -29957, -29622, -29269, -28899, -28511, -28106, -27684, -27246, -26791, -26320, -25833,
    -25330, -24812, -24279, -23732, -23170, -22595, -22006, -21403, -20788, -20160, -19520, -18868,
    -18205, -17531, -16846, -16151, -15447, -14733, -14010, -13279, -12540, -11793, -11039, -10279,
    -9512, -8740, -7962, -7180, -6393, -5602, -4808, -4011, -3212, -2411, -1608, -804,
];

/// Arctan ratio table: `ARCTAN[r] ≈ atan(r/63)·256/(2π)` in `[0,32]` (0..45°).
/// Indexed by `r = min(|dx|,|dy|)·64 / max(|dx|,|dy|)` clamped to `[0,63]`.
const ARCTAN_LUT: [i32; 64] = [
    0, 1, 1, 2, 3, 3, 4, 5, 5, 6, 6, 7, 8, 8, 9, 10, 10, 11, 11, 12, 13, 13, 14, 14, 15, 15, 16,
    16, 17, 18, 18, 19, 19, 20, 20, 21, 21, 22, 22, 23, 23, 24, 24, 24, 25, 25, 26, 26, 27, 27, 27,
    28, 28, 28, 29, 29, 30, 30, 30, 31, 31, 31, 32, 32,
];

/// Table length for sine lookups.
pub const SIN_LUT_LEN: usize = 256;

/// Returns `sin(a) * 32768` as `i32`, for `a` in `[0,256)` ≡ `[0, 2π)`.
/// Any `a` (negative or ≥ 256) wraps correctly.
#[inline]
pub fn isin(a: i32) -> i32 {
    // Euclidean-style remainder into [0,256).
    let idx = a.rem_euclid(SIN_LUT_LEN as i32) as usize;
    SIN_LUT[idx] as i32
}

/// Returns `cos(a) * 32768` as `i32` (cos = sin shifted by 90° = 64 units).
#[inline]
pub fn icos(a: i32) -> i32 {
    isin(a + 64)
}

/// Integer `atan2`: angle of vector `(dx,dy)` as `a` in `[0,256)` ≡ `[0, 2π)`.
/// Accuracy ≈ 1/256 of a circle (1.4°) — ample for cursor rotation. Octant
/// reduction + ratio lookup; `(0,0)` returns 0 (no division by zero).
pub fn iatan2(dy: i32, dx: i32) -> i32 {
    let ay = dy.unsigned_abs();
    let ax = dx.unsigned_abs();
    if ax == 0 && ay == 0 {
        return 0;
    }
    let mn = if ax < ay { ax } else { ay };
    let mx = if ax >= ay { ax } else { ay };
    if mx == 0 {
        return 0;
    }
    let r = ((mn as i32) * 64 / mx as i32).min(63);
    let ang = ARCTAN_LUT[r as usize]; // angle from the dominant axis, 0..32 (0..45°)
                                      // `base` is the angle of the dominant axis itself.
    let base_dominant_x = ang; // dominant = x-axis (|dx| >= |dy|)
    let base_dominant_y = 64 - ang; // dominant = y-axis
    let from_dominant = if ax >= ay {
        base_dominant_x
    } else {
        base_dominant_y
    };
    let a = if dy >= 0 {
        if dx >= 0 {
            from_dominant
        } else {
            128 - from_dominant
        }
    } else if dx < 0 {
        128 + from_dominant
    } else {
        256 - from_dominant
    };
    a.rem_euclid(SIN_LUT_LEN as i32)
}

/// Integer square root (Newton's method). Returns `floor(sqrt(n))`.
pub fn isqrt(n: u64) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x as u32
}

/// Exponential moving average update in Q8 fixed point:
/// `(smoothed·(256-alpha) + raw·alpha) / 256`.
/// `alpha` in `[0,256]`; lower = smoother/slower.
#[inline]
pub fn ema(smoothed: i32, raw: i32, alpha: i32) -> i32 {
    (smoothed * (256 - alpha) + raw * alpha) / 256
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isqrt_known_values() {
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(1), 1);
        assert_eq!(isqrt(16), 4);
        assert_eq!(isqrt(1_000_000), 1000);
        assert_eq!(isqrt(255), 15); // floor(sqrt(255))
    }

    #[test]
    fn sin_quadrants() {
        assert!((isin(0) - 0).abs() <= 1, "sin(0)~=0");
        assert!((isin(64) - 32768).abs() <= 1, "sin(90deg)~=32768");
        assert!((isin(128) - 0).abs() <= 1, "sin(180deg)~=0");
        assert!(isin(192) < 0, "sin(270deg)<0");
        assert!(
            isin(256).abs() <= 1 || isin(-256).abs() <= 1,
            "wraps full circle"
        );
    }

    #[test]
    fn cos_is_sin_shifted() {
        assert!((icos(0) - 32768).abs() <= 1, "cos(0)~=32768");
        assert!((icos(64) - 0).abs() <= 1, "cos(90deg)~=0");
        assert!(icos(128) < 0, "cos(180deg)<0");
    }

    #[test]
    fn iatan2_cardinal_directions() {
        assert_eq!(iatan2(0, 1), 0, "east");
        assert_eq!(iatan2(1, 0), 64, "north (+y)");
        assert_eq!(iatan2(0, -1), 128, "west");
        assert_eq!(iatan2(-1, 0), 192, "south (-y)");
        // diagonals land within 1 of 45deg multiples.
        assert!((iatan2(1, 1) - 32).abs() <= 1, "NE ~= 45deg");
        assert_eq!(iatan2(0, 0), 0, "origin -> 0");
    }

    #[test]
    fn ema_smoothing() {
        assert_eq!(ema(0, 256, 256), 256, "alpha=256 -> raw");
        assert_eq!(ema(256, 0, 0), 256, "alpha=0 -> smoothed");
        assert_eq!(ema(0, 100, 64), 25, "25% blend of raw");
    }
}
