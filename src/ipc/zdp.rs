//! Ziqa Display Protocol (ZDP) — native, scheme-oriented display protocol.
//!
//! Novel goals (Ziqa-native, not libwayland-compatible):
//! - `zdp:` scheme sessions: open/read/write/close, capability-checkable like any resource.
//! - Buffer leases are copied into compositor-owned storage; no client frame is retained.
//! - Damage/commit carry client sequence numbers. PresentAck follows a real presented frame.
//! - Seat routing: input/focus events delivered as framed records on the session.
//! - Future hooks (not faked here): dma-buf import handles, scene-graph nodes,
//!   capability-scoped global registries, explicit fences via compositor ring acks.
//!
//! Wire: a 16-byte little-endian header (magic, version, kind, payload length,
//! sequence), followed by a fixed-size payload. Payload fields are encoded in
//! declaration order; 32-bit integers are little-endian, and the seat event's
//! three explicit padding bytes are transmitted as bytes. Rust layout is not
//! the wire format. Commands are written to the session; responses/events are read.

use crate::abi::AbiError;

pub const ZDP_MAGIC: u32 = 0x3150_445A; // "ZDP1" LE
pub const ZDP_VERSION: u16 = 1;

/// Message kinds (client->server commands, server->client events/acks).
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZdpKind {
    // session
    Hello = 1,
    Ack = 2,
    Error = 3,
    // surface lifecycle
    SurfaceCreate = 10,
    SurfaceDestroy = 11,
    SurfaceSetRole = 12, // floating/tiled/dialog/popup kind hint
    BufferLease = 13,    // attach SHM id (lease)
    BufferRelease = 14,  // detach pixels from a surface
    Damage = 15,
    Commit = 16,     // flush request acknowledged when queued
    PresentAck = 17, // sent after a real compositor frame presentation
    SetPosition = 18,
    SetSize = 19,
    // discovery / novel capability negotiation
    GetCaps = 20,    // client -> server; server replies with Caps
    Caps = 21,       // server -> client
    GetOutput = 22,  // client -> server; server replies with OutputInfo
    OutputInfo = 23, // server -> client
    SceneHint = 24,  // client -> server; scene-graph policy intent (novel hook)
    // seat/input
    SeatEvent = 30, // key/pointer/focus payload
    Focus = 31,
}

impl ZdpKind {
    pub fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            1 => Self::Hello,
            2 => Self::Ack,
            3 => Self::Error,
            10 => Self::SurfaceCreate,
            11 => Self::SurfaceDestroy,
            12 => Self::SurfaceSetRole,
            13 => Self::BufferLease,
            14 => Self::BufferRelease,
            15 => Self::Damage,
            16 => Self::Commit,
            17 => Self::PresentAck,
            18 => Self::SetPosition,
            19 => Self::SetSize,
            20 => Self::GetCaps,
            21 => Self::Caps,
            22 => Self::GetOutput,
            23 => Self::OutputInfo,
            24 => Self::SceneHint,
            30 => Self::SeatEvent,
            31 => Self::Focus,
            _ => return None,
        })
    }
}

/// Common header for every framed message.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ZdpHeader {
    pub magic: u32,
    pub version: u16,
    pub kind: u16,
    pub len: u32, // payload bytes following header
    pub seq: u32, // client sequence/fence id (echoed in acks)
}

impl ZdpHeader {
    pub const SIZE: usize = 16;
    pub fn new(kind: ZdpKind, len: usize, seq: u32) -> Self {
        Self {
            magic: ZDP_MAGIC,
            version: ZDP_VERSION,
            kind: kind as u16,
            len: len as u32,
            seq,
        }
    }
    pub fn parse(buf: &[u8]) -> Result<Self, AbiError> {
        if buf.len() < Self::SIZE {
            return Err(AbiError::Other("ZDP: short header"));
        }
        let magic = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let version = u16::from_le_bytes(buf[4..6].try_into().unwrap());
        let kind = u16::from_le_bytes(buf[6..8].try_into().unwrap());
        let len = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        let seq = u32::from_le_bytes(buf[12..16].try_into().unwrap());
        if magic != ZDP_MAGIC || version != ZDP_VERSION {
            return Err(AbiError::Other("ZDP: bad magic/version"));
        }
        if ZdpKind::from_u16(kind).is_none() {
            return Err(AbiError::Other("ZDP: unknown kind"));
        }
        Ok(Self {
            magic,
            version,
            kind,
            len,
            seq,
        })
    }
    pub fn write_to(&self, out: &mut [u8]) -> Result<usize, AbiError> {
        if out.len() < Self::SIZE {
            return Err(AbiError::Other("ZDP: buffer too small"));
        }
        out[0..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.kind.to_le_bytes());
        out[8..12].copy_from_slice(&self.len.to_le_bytes());
        out[12..16].copy_from_slice(&self.seq.to_le_bytes());
        Ok(Self::SIZE)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpSurfaceCreate {
    pub client_surface_id: u32,
    pub width: u32,
    pub height: u32,
    pub flags: u32, // reserved: capability hints/scene intent
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpSurfaceId {
    pub client_surface_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpBufferLease {
    pub client_surface_id: u32,
    pub shm_id: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: u32, // 0 = XRGB8888/BGRA-like kernel path
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpDamage {
    pub client_surface_id: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpRectI32 {
    pub client_surface_id: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpRole {
    pub client_surface_id: u32,
    pub role: u32, // 0=floating, 1=tiled, 2=dialog, 3=popup
}

/// Seat event payload (server->client). Seat kinds include key, pointer and focus;
/// per-seat grabs, gestures and secure input are not part of this payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpSeatEvent {
    pub seat_kind: u8, // 1=key, 2=pointer, 3=focus
    pub _pad: [u8; 3],
    pub global_surface_id: u32, // on wire: session-local surface id (zero is valid)
    pub code: u32,              // key/button code or focus flag
    pub x: i32,
    pub y: i32,
}

/// Output/scanout info (server->client). Novel: explicit capability surface;
/// future: multi-output, HDR/format sets, EDID, direct-scanout leases.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpOutputInfo {
    pub output_id: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32, // milli-hz; 0 means unknown
    pub format: u32,      // 0 = XRGB8888; u32::MAX means unknown
    pub caps: u32,        // bit0=shm-copy; direct-scanout and DMA-BUF are not implemented
}

/// Client hint for compositor window kind. Policy 0 floats, 1 tiles, and 2 selects
/// popup decoration. Layers and flags are rejected; unsupported values are errors.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpSceneHint {
    pub client_surface_id: u32,
    pub layer: i32,  // z/layer intent
    pub policy: u32, // 0=floating, 1=tiled hint, 2=popup decoration; 3 unsupported
    pub flags: u32,
}

/// Present acknowledgment. Header `seq` echoes the client commit request;
/// `present_id` echoes it again and `_reserved` carries the session-local surface id.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ZdpPresentAck {
    pub present_id: u32,
    pub _reserved: u32,
}

mod sealed {
    pub trait Sealed {}
}

/// A fixed-size ZDP payload encoded independently of Rust's in-memory layout.
/// Implementations are restricted to the protocol payloads defined in this module.
pub trait ZdpPayload: sealed::Sealed + Sized {
    const WIRE_SIZE: usize;
    fn decode(buf: &[u8]) -> Result<Self, AbiError>;
    fn encode(&self, out: &mut [u8]) -> Result<usize, AbiError>;
}

macro_rules! zdp_payload {
    ($name:ident { $($field:ident: $ty:ty),+ $(,)? }) => {
        impl sealed::Sealed for $name {}
        impl ZdpPayload for $name {
            const WIRE_SIZE: usize = 0 $(+ core::mem::size_of::<$ty>())+;

            fn decode(buf: &[u8]) -> Result<Self, AbiError> {
                if buf.len() != Self::WIRE_SIZE {
                    return Err(AbiError::Other("ZDP: invalid payload size"));
                }
                let mut rest = buf;
                let value = Self {
                    $($field: {
                        let (bytes, next) = rest.split_at(core::mem::size_of::<$ty>());
                        rest = next;
                        <$ty>::from_le_bytes(bytes.try_into().unwrap())
                    }),+
                };
                let _ = rest;
                Ok(value)
            }

            fn encode(&self, out: &mut [u8]) -> Result<usize, AbiError> {
                if out.len() < Self::WIRE_SIZE {
                    return Err(AbiError::Other("ZDP: buffer too small"));
                }
                let mut rest = out;
                $(
                    let (bytes, next) = rest.split_at_mut(core::mem::size_of::<$ty>());
                    bytes.copy_from_slice(&self.$field.to_le_bytes());
                    rest = next;
                )+
                let _ = rest;
                Ok(Self::WIRE_SIZE)
            }
        }
    };
}

zdp_payload!(ZdpSurfaceCreate {
    client_surface_id: u32,
    width: u32,
    height: u32,
    flags: u32
});
zdp_payload!(ZdpSurfaceId {
    client_surface_id: u32
});
zdp_payload!(ZdpBufferLease {
    client_surface_id: u32,
    shm_id: u32,
    width: u32,
    height: u32,
    stride_bytes: u32,
    format: u32
});
zdp_payload!(ZdpDamage {
    client_surface_id: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32
});
zdp_payload!(ZdpRectI32 {
    client_surface_id: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32
});
zdp_payload!(ZdpRole {
    client_surface_id: u32,
    role: u32
});
zdp_payload!(ZdpOutputInfo {
    output_id: u32,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    format: u32,
    caps: u32
});
zdp_payload!(ZdpSceneHint {
    client_surface_id: u32,
    layer: i32,
    policy: u32,
    flags: u32
});
zdp_payload!(ZdpPresentAck {
    present_id: u32,
    _reserved: u32
});

impl sealed::Sealed for ZdpSeatEvent {}
impl ZdpPayload for ZdpSeatEvent {
    const WIRE_SIZE: usize = 20;

    fn decode(buf: &[u8]) -> Result<Self, AbiError> {
        if buf.len() != Self::WIRE_SIZE {
            return Err(AbiError::Other("ZDP: invalid payload size"));
        }
        Ok(Self {
            seat_kind: buf[0],
            _pad: [buf[1], buf[2], buf[3]],
            global_surface_id: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            code: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
            x: i32::from_le_bytes(buf[12..16].try_into().unwrap()),
            y: i32::from_le_bytes(buf[16..20].try_into().unwrap()),
        })
    }

    fn encode(&self, out: &mut [u8]) -> Result<usize, AbiError> {
        if out.len() < Self::WIRE_SIZE {
            return Err(AbiError::Other("ZDP: buffer too small"));
        }
        out[0] = self.seat_kind;
        out[1..4].copy_from_slice(&self._pad);
        out[4..8].copy_from_slice(&self.global_surface_id.to_le_bytes());
        out[8..12].copy_from_slice(&self.code.to_le_bytes());
        out[12..16].copy_from_slice(&self.x.to_le_bytes());
        out[16..20].copy_from_slice(&self.y.to_le_bytes());
        Ok(Self::WIRE_SIZE)
    }
}

/// Decode exactly one supported fixed-size payload after the header.
pub fn read_pod<T: ZdpPayload>(buf: &[u8]) -> Result<T, AbiError> {
    T::decode(buf)
}

/// Encode a supported payload into the beginning of `out`.
pub fn write_pod<T: ZdpPayload>(val: &T, out: &mut [u8]) -> Result<usize, AbiError> {
    val.encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_roundtrip() {
        let h = ZdpHeader::new(ZdpKind::Commit, 8, 42);
        let mut buf = [0u8; 32];
        h.write_to(&mut buf).unwrap();
        let p = ZdpHeader::parse(&buf).unwrap();
        assert_eq!(p.kind, ZdpKind::Commit as u16);
        assert_eq!(p.len, 8);
        assert_eq!(p.seq, 42);
    }
    #[test]
    fn bad_magic_rejected() {
        let mut buf = [0u8; 16];
        assert!(ZdpHeader::parse(&buf).is_err());
    }
    #[test]
    fn novel_kinds_parse() {
        assert_eq!(ZdpKind::from_u16(20), Some(ZdpKind::GetCaps));
        assert_eq!(ZdpKind::from_u16(23), Some(ZdpKind::OutputInfo));
        assert_eq!(ZdpKind::from_u16(24), Some(ZdpKind::SceneHint));
        assert_eq!(ZdpKind::from_u16(30), Some(ZdpKind::SeatEvent));
        assert_eq!(ZdpKind::from_u16(9999), None);
    }
    #[test]
    fn seat_event_pod_roundtrip() {
        let ev = ZdpSeatEvent {
            seat_kind: 2,
            _pad: [0; 3],
            global_surface_id: 7,
            code: 1,
            x: 10,
            y: -3,
        };
        let mut buf = [0u8; 32];
        let n = write_pod(&ev, &mut buf).unwrap();
        let back: ZdpSeatEvent = read_pod(&buf[..n]).unwrap();
        assert_eq!(back.seat_kind, 2);
        assert_eq!(back.global_surface_id, 7);
        assert_eq!(back.x, 10);
        assert_eq!(back.y, -3);
    }
    // Literal vectors independently cross-checked with Python struct.pack:
    // '<IHHII', '<IiiII', and '<B3sIIii' in wire field order.
    #[test]
    fn known_wire_bytes_and_signed_fields() {
        let mut header = [0u8; 16];
        ZdpHeader::new(ZdpKind::Commit, 4, 0x1234_5678)
            .write_to(&mut header)
            .unwrap();
        assert_eq!(
            header,
            [
                0x5a, 0x44, 0x50, 0x31, 0x01, 0x00, 0x10, 0x00, 0x04, 0x00, 0x00, 0x00, 0x78, 0x56,
                0x34, 0x12,
            ]
        );
        let parsed = ZdpHeader::parse(&header).unwrap();
        assert_eq!((parsed.kind, parsed.len, parsed.seq), (16, 4, 0x1234_5678));

        let rect = ZdpRectI32 {
            client_surface_id: 0x1234_5678,
            x: -2,
            y: i32::MIN,
            w: 0x0102_0304,
            h: 7,
        };
        let expected = [
            0x78, 0x56, 0x34, 0x12, 0xfe, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x80, 0x04, 0x03,
            0x02, 0x01, 0x07, 0x00, 0x00, 0x00,
        ];
        let mut encoded = [0xa5; 24];
        assert_eq!(write_pod(&rect, &mut encoded).unwrap(), expected.len());
        assert_eq!(&encoded[..20], &expected);
        assert_eq!(&encoded[20..], &[0xa5; 4]);
        let decoded: ZdpRectI32 = read_pod(&expected).unwrap();
        assert_eq!(
            (
                decoded.client_surface_id,
                decoded.x,
                decoded.y,
                decoded.w,
                decoded.h
            ),
            (0x1234_5678, -2, i32::MIN, 0x0102_0304, 7)
        );

        let event = ZdpSeatEvent {
            seat_kind: 2,
            _pad: [0xa1, 0xb2, 0xc3],
            global_surface_id: 0x1234_5678,
            code: 0x0102_0304,
            x: -1,
            y: -256,
        };
        let event_bytes = [
            0x02, 0xa1, 0xb2, 0xc3, 0x78, 0x56, 0x34, 0x12, 0x04, 0x03, 0x02, 0x01, 0xff, 0xff,
            0xff, 0xff, 0x00, 0xff, 0xff, 0xff,
        ];
        assert_eq!(write_pod(&event, &mut encoded).unwrap(), 20);
        assert_eq!(&encoded[..20], &event_bytes);
        let decoded: ZdpSeatEvent = read_pod(&event_bytes).unwrap();
        assert_eq!(
            (
                decoded.seat_kind,
                decoded._pad,
                decoded.global_surface_id,
                decoded.code,
                decoded.x,
                decoded.y
            ),
            (2, [0xa1, 0xb2, 0xc3], 0x1234_5678, 0x0102_0304, -1, -256)
        );
    }

    #[test]
    fn fixed_payload_lengths_are_checked() {
        fn check<T: ZdpPayload + Default>() {
            let mut bytes = [0xa5; 32];
            let size = T::WIRE_SIZE;
            assert!(read_pod::<T>(&bytes[..size - 1]).is_err());
            assert!(read_pod::<T>(&bytes[..size + 1]).is_err());
            assert!(write_pod(&T::default(), &mut bytes[..size - 1]).is_err());
            assert_eq!(bytes, [0xa5; 32]);
            assert_eq!(write_pod(&T::default(), &mut bytes).unwrap(), size);
            assert!(read_pod::<T>(&bytes[..size]).is_ok());
        }
        check::<ZdpSurfaceCreate>();
        check::<ZdpSurfaceId>();
        check::<ZdpBufferLease>();
        check::<ZdpDamage>();
        check::<ZdpRectI32>();
        check::<ZdpRole>();
        check::<ZdpSeatEvent>();
        check::<ZdpOutputInfo>();
        check::<ZdpSceneHint>();
        check::<ZdpPresentAck>();
        assert!(ZdpHeader::parse(&[0; 15]).is_err());
        assert!(
            ZdpHeader::new(ZdpKind::Hello, 0, 0)
                .write_to(&mut [0; 15])
                .is_err()
        );
    }

    #[test]
    fn output_and_scene_pod_roundtrip() {
        let out = ZdpOutputInfo {
            output_id: 1,
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            format: 0,
            caps: 1,
        };
        let mut b1 = [0u8; 64];
        let n = write_pod(&out, &mut b1).unwrap();
        let o2: ZdpOutputInfo = read_pod(&b1[..n]).unwrap();
        assert_eq!(o2.width, 1920);
        assert_eq!(o2.refresh_mhz, 60_000);
        let sh = ZdpSceneHint {
            client_surface_id: 3,
            layer: 5,
            policy: 1,
            flags: 0,
        };
        let mut b2 = [0u8; 64];
        let n = write_pod(&sh, &mut b2).unwrap();
        let s2: ZdpSceneHint = read_pod(&b2[..n]).unwrap();
        assert_eq!(s2.layer, 5);
        assert_eq!(s2.policy, 1);
    }
}
