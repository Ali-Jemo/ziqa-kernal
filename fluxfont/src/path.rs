use zerocopy::{FromBytes, Immutable, IntoBytes};
use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes, Pod, Zeroable)]
pub struct BezierSegment {
    pub p0: [f32; 2],
    pub p1: [f32; 2],
    pub p2: [f32; 2],
    pub pmin: [f32; 2],
    pub pmax: [f32; 2],
}

#[derive(Clone, Debug, Default)]
pub struct Glyph {
    pub segments: Vec<BezierSegment>,
}
