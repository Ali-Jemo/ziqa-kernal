// FluxFont GPU rasterizer — analytical quadratic Bezier signed distance field.
//
// Each workgroup processes a 16×16 tile. Per pixel we find the closest point
// on any segment (unsigned distance) AND determine inside/outside using the
// even-odd rule via ray casting. The signed distance then drives coverage.

struct BezierSegment {
    p0: vec2<f32>,
    p1: vec2<f32>,
    p2: vec2<f32>,
    pmin: vec2<f32>,
    pmax: vec2<f32>,
};

@group(0) @binding(0) var<storage, read> paths: array<BezierSegment>;
@group(0) @binding(1) var output: texture_storage_2d<r8unorm, write>;

const EPS: f32 = 1e-10;

/// Unsigned distance from p to line segment ab.
fn sdSegment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let ap = p - a;
    let denom = dot(ab, ab);
    if denom < EPS { return length(ap); }
    let t = clamp(dot(ap, ab) / denom, 0.0, 1.0);
    return length(ap - ab * t);
}

/// Unsigned distance from p to quadratic Bezier a—b—c.
fn sdBezier(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>) -> f32 {
    let A = a - 2.0 * b + c;
    let B = 2.0 * (b - a);
    let Cp = a - p;

    let aa = dot(A, A);
    let bb = 3.0 * dot(A, B);
    let cc = dot(Cp, A) + 2.0 * dot(B, B);
    let dd = dot(Cp, B);

    var best = min(length(Cp), length(p - c));

    if aa > EPS {
        var t = 0.5;
        for (var i = 0u; i < 5u; i++) {
            let f = ((aa * t + bb) * t + cc) * t + dd;
            let df = (3.0 * aa * t + 2.0 * bb) * t + cc;
            if abs(df) > EPS {
                t = clamp(t - f / df, 0.0, 1.0);
            }
        }
        best = min(best, length(a + B * t + A * t * t - p));
    } else if dot(B, B) > EPS {
        best = min(best, sdSegment(p, a, c));
    }

    return best;
}

/// Count times a quadratic bezier segment crosses a horizontal ray
/// from (ox, oy) going right (+x). Used for even-odd inside test.
fn rayCrossings(seg: BezierSegment, ox: f32, oy: f32) -> u32 {
    // Bounding box quick reject
    if oy < seg.pmin.y || oy > seg.pmax.y { return 0u; }

    let A = seg.p0 - 2.0 * seg.p1 + seg.p2;
    let B = 2.0 * (seg.p1 - seg.p0);
    let C = seg.p0;

    // Solve A.y·t² + B.y·t + (C.y - oy) = 0 for t in [0, 1]
    let a = A.y;
    let b = B.y;
    let c = C.y - oy;

    var count: u32 = 0u;

    if abs(a) < EPS {
        // Nearly linear in y
        if abs(b) > EPS {
            let t = -c / b;
            if t > EPS && t < 1.0 - EPS {
                let x = (A.x * t + B.x) * t + C.x;
                if x > ox { count = 1u; }
            }
        }
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc > EPS {
            let sd = sqrt(disc);
            // Use robust quadratic formula to avoid cancellation
            let q = -0.5 * (b + sign(b) * sd);
            let t1 = q / a;
            let t2 = c / q;

            if t1 > EPS && t1 < 1.0 - EPS {
                let x = (A.x * t1 + B.x) * t1 + C.x;
                if x > ox { count++; }
            }
            if t2 > EPS && t2 < 1.0 - EPS {
                // Avoid double-counting if both roots are the same
                if abs(t1 - t2) > EPS {
                    let x = (A.x * t2 + B.x) * t2 + C.x;
                    if x > ox { count++; }
                }
            }
        }
    }

    return count;
}

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    // Cast ray from the pixel center to avoid integer-position degeneracy
    let pos = vec2<f32>(id.xy) + vec2<f32>(0.5, 0.5);
    var min_dist = 1e6;
    var winding: u32 = 0u;

    for (var i = 0u; i < arrayLength(&paths); i++) {
        let seg = paths[i];

        // Bounding box cull
        if any(pos < seg.pmin) || any(pos > seg.pmax) {
            continue;
        }

        let d = sdBezier(pos, seg.p0, seg.p1, seg.p2);
        min_dist = min(min_dist, d);

        winding += rayCrossings(seg, pos.x, pos.y);
    }

    // Even-odd rule: odd = inside, even = outside
    let inside = winding % 2u == 1u;
    let signed_dist = select(min_dist, -min_dist, inside);

    // Coverage with 1-pixel antialiased transition
    // signed_dist ∈ [-0.5, 0.5] maps to coverage ∈ [1, 0]
    let coverage = 1.0 - smoothstep(-0.5, 0.5, signed_dist);
    textureStore(output, id.xy, vec4<f32>(coverage, 0.0, 0.0, 1.0));
}
