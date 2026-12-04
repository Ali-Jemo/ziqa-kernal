use crate::println;
use alloc::vec::Vec;
/// DRM (Direct Rendering Manager) / KMS (Kernel Mode Setting) Driver for ZiqaKernel
///
/// Provides the core DRM ioctls needed for Wayland compositors like Hyprland:
/// - DRM_IOCTL_MODE_FB_CREATE/ADDFB2: Create framebuffer objects
/// - DRM_IOCTL_MODE_RMFB/CLOSEFB: Destroy framebuffer objects
/// - DRM_IOCTL_MODE_PAGE_FLIP: Page flipping for vsync
/// - DRM_IOCTL_MODE_GETRESOURCES/GETCRTC/GETCONNECTOR/GETENCODER: mode objects
/// - DRM_IOCTL_MODE_CREATE_DUMB/MAP_DUMB/DESTROY_DUMB: dumb buffers
///
/// The device exposes a single virtual CRTC/connector/encoder/plane at
/// 800x600@60 — matching BGA scanout (`framebuffer::init_bga`). Advertising
/// a larger mode made Weston allocate 1920×1080 FBs while `present()` clipped
/// to 800×600, so screendumps only ever showed the top-left crop.
use spin::Mutex;

pub const DRM_DRIVER_NAME: &str = "card0";

/// DRM ioctl dispatch values.
///
/// The kernel matches ioctls on `(type << 8) | nr` — the low 16 bits of the
/// request word — ignoring the encoded size/direction bits. This keeps the
/// dispatch robust across libdrm versions that may compute _IOC sizes
/// differently for the same command.
pub mod ioctl {
    // ── core ioctls (nr 0x00-0x11) ──────────────────────────────────────────
    pub const VERSION: u32 = 0x6400;
    pub const GET_UNIQUE: u32 = 0x6401;
    pub const GET_MAGIC: u32 = 0x6402;
    pub const IRQ_BUSID: u32 = 0x6403;
    pub const GEM_CLOSE: u32 = 0x6409;
    pub const GEM_FLINK: u32 = 0x640a;
    pub const GEM_OPEN: u32 = 0x640b;
    pub const GET_CAP: u32 = 0x640c;
    pub const GET_CAP2: u32 = 0x640f;
    pub const SET_CLIENT_CAP: u32 = 0x640d;
    pub const AUTH_MAGIC: u32 = 0x6411;
    // Linux: DRM_IOCTL_WAIT_VBLANK = DRM_IOWR(0x3a, union drm_wait_vblank).
    // Was wrongly 0x643e (nr 0x3e) so weston's MSC queries hit Unhandled ioctl
    // 0xc018643a and the repaint loop fell off the vblank path.
    pub const WAIT_VBLANK: u32 = 0x643a;
    pub const PRIME_HANDLE_TO_FD: u32 = 0x642d;
    pub const PRIME_FD_TO_HANDLE: u32 = 0x642e;

    // ── mode ioctls (nr 0xa0-0xd2) ──────────────────────────────────────────
    pub const MODE_GETRESOURCES: u32 = 0x64a0;
    pub const MODE_GETCRTC: u32 = 0x64a1;
    pub const MODE_SETCRTC: u32 = 0x64a2;
    pub const MODE_CURSOR: u32 = 0x64a3;
    pub const MODE_GETGAMMA: u32 = 0x64a4;
    pub const MODE_SETGAMMA: u32 = 0x64a5;
    pub const MODE_GETENCODER: u32 = 0x64a6;
    pub const MODE_GETCONNECTOR: u32 = 0x64a7;
    pub const MODE_GETPROPERTY: u32 = 0x64aa;
    pub const MODE_SETPROPERTY: u32 = 0x64ab;
    pub const MODE_GETPROPBLOB: u32 = 0x64ac;
    pub const MODE_GETFB: u32 = 0x64ad;
    pub const MODE_ADDFB: u32 = 0x64ae;
    pub const MODE_RMFB: u32 = 0x64af;
    pub const MODE_PAGE_FLIP: u32 = 0x64b0;
    pub const MODE_DIRTYFB: u32 = 0x64b1;
    pub const MODE_CREATE_DUMB: u32 = 0x64b2;
    pub const MODE_MAP_DUMB: u32 = 0x64b3;
    pub const MODE_DESTROY_DUMB: u32 = 0x64b4;
    pub const MODE_GETPLANERESOURCES: u32 = 0x64b5;
    pub const MODE_GETPLANE: u32 = 0x64b6;
    pub const MODE_SETPLANE: u32 = 0x64b7;
    pub const MODE_ADDFB2: u32 = 0x64b8;
    pub const MODE_OBJ_GETPROPERTIES: u32 = 0x64b9;
    pub const MODE_OBJ_SETPROPERTY: u32 = 0x64ba;
    pub const MODE_CURSOR2: u32 = 0x64bb;
    pub const MODE_ATOMIC: u32 = 0x64bc;
    pub const MODE_CREATEPROPBLOB: u32 = 0x64bd;
    pub const MODE_DESTROYPROPBLOB: u32 = 0x64be;
    pub const SYNCOBJ_CREATE: u32 = 0x64bf;
    pub const SYNCOBJ_DESTROY: u32 = 0x64c0;
    pub const SYNCOBJ_HANDLE_TO_FD: u32 = 0x64c1;
    pub const SYNCOBJ_FD_TO_HANDLE: u32 = 0x64c2;
    pub const SYNCOBJ_WAIT: u32 = 0x64c3;
    pub const SYNCOBJ_SIGNAL: u32 = 0x64c4;
    pub const SYNCOBJ_RESET: u32 = 0x64c5;
    pub const MODE_CREATE_LEASE: u32 = 0x64c6;
    pub const MODE_LIST_LESSEES: u32 = 0x64c7;
    pub const MODE_GET_LEASE: u32 = 0x64c8;
    pub const MODE_REVOKE_LEASE: u32 = 0x64c9;
    pub const MODE_GETFB2: u32 = 0x64ce;
    pub const MODE_CLOSEFB: u32 = 0x64d0;
    pub const SET_CLIENT_NAME: u32 = 0x64d1;
    pub const GEM_CHANGE_HANDLE: u32 = 0x64d2;
}

/// Framebuffer object identifier
pub type FramebufferId = u32;
pub type CrtcId = u32;

/// Pixel format for framebuffer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrmFormat {
    XRGB8888,
    ARGB8888,
    RGB565,
}

impl DrmFormat {
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            DrmFormat::XRGB8888 | DrmFormat::ARGB8888 => 4,
            DrmFormat::RGB565 => 2,
        }
    }

    /// DRM fourcc code (little-endian packed chars).
    pub fn fourcc(&self) -> u32 {
        match self {
            DrmFormat::XRGB8888 => u32::from_le_bytes(*b"XR24"),
            DrmFormat::ARGB8888 => u32::from_le_bytes(*b"AR24"),
            DrmFormat::RGB565 => u32::from_le_bytes(*b"RG16"),
        }
    }

    fn from_fourcc(code: u32) -> Option<Self> {
        match code {
            c if c == DrmFormat::XRGB8888.fourcc() => Some(DrmFormat::XRGB8888),
            c if c == DrmFormat::ARGB8888.fourcc() => Some(DrmFormat::ARGB8888),
            c if c == DrmFormat::RGB565.fourcc() => Some(DrmFormat::RGB565),
            _ => None,
        }
    }
}

/// A DRM framebuffer object
#[derive(Debug, Clone, Copy)]
pub struct DrmFramebuffer {
    pub id: FramebufferId,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub format: DrmFormat,
    pub vma_addr: u64, // Virtual memory address of backing store
    /// GEM/dumb-buffer handle this fb was created from (0 = none)
    pub gem_handle: u32,
}

/// Display resource enumeration
#[derive(Debug, Clone, Copy)]
pub struct DrmResources {
    pub crtc_id: CrtcId,
    pub connector_id: u32,
    pub width: u32,
    pub height: u32,
}
/// Rectangle used for damage tracking. Mirrors userspace layout.
#[repr(C)]
pub struct DrmRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Damage descriptor passed from userspace.
#[repr(C)]
pub struct DrmDamage {
    pub rects: *const DrmRect,
    pub count: u32,
}

#[derive(Clone, Copy)]
struct DumbBuffer {
    handle: u32,
    size: u64,
    offset: u64,
    memfd: u32,
}

/// DRM device state
pub struct DrmDevice {
    /// Available framebuffers
    framebuffers: [Option<DrmFramebuffer>; MAX_FB],
    /// Current front buffer (for page flipping)
    front_buffer: Option<FramebufferId>,
    /// Display resources
    resources: DrmResources,
    /// Framebuffer counter for IDs
    fb_counter: FramebufferId,
    /// Dumb buffer allocations.
    dumb_buffers: [Option<DumbBuffer>; MAX_FB],
    /// Next dumb buffer handle
    dumb_handle: u32,
    /// Property blobs (MODE_ID mode blobs, EDID) created via CREATEPROPBLOB.
    /// Blob payloads are small (modeinfo ~64B, EDID <=512B); cap at 512B each.
    blobs: [Option<PropBlob>; MAX_BLOBS],
    /// Next property-blob id
    blob_counter: u32,
    /// Committed atomic property values: (obj_id, prop_id, value).
    /// Written by MODE_ATOMIC / OBJ_SETPROPERTY, read back by OBJ_GETPROPERTIES.
    prop_vals: [PropVal; MAX_PROP_VALS],
    prop_vals_len: usize,
    /// Queued drm_event_vblank records (32 bytes each) for PAGE_FLIP_EVENT.
    /// Drained by read() on a /dev/dri fd. Shared across fds — fine for the
    /// single-compositor bringup case.
    flip_events: [u8; 512],
    flip_events_len: usize,
    /// Monotonic vblank/flip sequence counter.
    flip_seq: u32,
    /// HW cursor overlay (ARGB8888). Blitted onto BGA after each present and
    /// on MODE_CURSOR MOVE so the pointer stays visible under idle ~0 fps.
    cursor_argb: [u32; CURSOR_MAX * CURSOR_MAX],
    cursor_w: u32,
    cursor_h: u32,
    cursor_x: i32,
    cursor_y: i32,
    cursor_on: bool,
}

const MAX_FB: usize = 16;
const MAX_BLOBS: usize = 8;
const MAX_PROP_VALS: usize = 128;
const CURSOR_MAX: usize = 64;
const DRM_MODE_CURSOR_BO: u32 = 1 << 0;
const DRM_MODE_CURSOR_MOVE: u32 = 1 << 1;

/// A property blob's kernel-side copy of userspace data.
#[derive(Clone, Copy)]
struct PropBlob {
    id: u32,
    len: u32,
    data: [u8; 512],
}

/// One committed (object, property) -> value entry.
#[derive(Clone, Copy)]
struct PropVal {
    obj_id: u32,
    prop_id: u32,
    value: u64,
}

/// DRM capability IDs (Linux uapi drm.h)
pub mod cap {
    pub const DRM_CAP_DUMB_BUFFER: u32 = 0x01;
    pub const DRM_CAP_VBLANK_HIGH_CRTC: u32 = 0x02;
    pub const DRM_CAP_DUMB_PREFERRED_DEPTH: u32 = 0x03;
    pub const DRM_CAP_DUMB_PREFER_SHADOW: u32 = 0x04;
    /// Bitmask of DRM_PRIME_CAP_* (IMPORT=1, EXPORT=2)
    pub const DRM_CAP_PRIME: u32 = 0x05;
    pub const DRM_CAP_TIMESTAMP_MONOTONIC: u32 = 0x06;
    pub const DRM_CAP_ASYNC_PAGE_FLIP: u32 = 0x07;
    pub const DRM_CAP_CURSOR_WIDTH: u32 = 0x08;
    pub const DRM_CAP_CURSOR_HEIGHT: u32 = 0x09;
    pub const DRM_CAP_ADDFB2_MODIFIERS: u32 = 0x10;
    pub const DRM_CAP_PAGE_FLIP_TARGET: u32 = 0x11;
    pub const DRM_CAP_CRTC_IN_VBLANK_EVENT: u32 = 0x12;
    pub const DRM_CAP_SYNCOBJ: u32 = 0x13;
    pub const DRM_CAP_SYNCOBJ_TIMELINE: u32 = 0x14;
    pub const DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP: u32 = 0x15;
}

/// PRIME capability bits inside DRM_CAP_PRIME
pub mod prime_cap {
    pub const DRM_PRIME_CAP_EXPORT: u64 = 0x1;
    pub const DRM_PRIME_CAP_IMPORT: u64 = 0x2;
}

/// Client capability IDs (Linux uapi drm.h)
pub mod client_cap {
    pub const DRM_CLIENT_CAP_UNIVERSAL_PLANES: u32 = 2;
    pub const DRM_CLIENT_CAP_ATOMIC: u32 = 3;
}

/// Mode object IDs exposed by this virtual device.
///
/// Atomic modesetting resolves objects with `drm_mode_object_find(ANY)`, which
/// searches a single id space across *all* object types (plane/crtc/connector/
/// encoder/fb/blob). Every id below must therefore be unique — the previous
/// all-`1` scheme made atomic lookups ambiguous.
const CRTC_ID: u32 = 1;
const CONNECTOR_ID: u32 = 2;
const ENCODER_ID: u32 = 3;
const PLANE_ID: u32 = 4; // primary plane

/// Base for dynamically-allocated framebuffer ids (kept clear of the static
/// object ids above and of blob ids below).
const FB_ID_BASE: u32 = 0x1000;
/// Base for dynamically-allocated property-blob ids.
const BLOB_ID_BASE: u32 = 0x2000;

// Connector/encoder types (drm_mode.h)
const CONNECTOR_TYPE_VIRTUAL: u32 = 15; // DRM_MODE_CONNECTOR_VIRTUAL
const ENCODER_TYPE_VIRTUAL: u32 = 5; // DRM_MODE_ENCODER_VIRTUAL
const PLANE_TYPE_PRIMARY: u32 = 1; // DRM_PLANE_TYPE_PRIMARY
const CONNECTION_CONNECTED: u32 = 1;

// DRM_FORMAT fourccs for plane format lists
const FMT_XRGB8888: u32 = 0x34325258; // 'XR24'
const FMT_ARGB8888: u32 = 0x34325241; // 'AR24'
const FMT_RGB565: u32 = 0x36314752; // 'RG16'

// ── KMS object-type tags (drm_mode.h DRM_MODE_OBJECT_*) ────────────────────
const OBJ_CRTC: u32 = 0xcccccccc;
const OBJ_CONNECTOR: u32 = 0xc0c0c0c0;
const OBJ_ENCODER: u32 = 0xe0e0e0e0;
const OBJ_FB: u32 = 0xfbfbfbfb;
const OBJ_BLOB: u32 = 0xbbbbbbbb;
const OBJ_PLANE: u32 = 0xeeeeeeee;
const OBJ_PROP: u32 = 0xb0b0b0b0;
const OBJ_ANY: u32 = 0;

// ── Property type/flag bits (drm_mode.h DRM_MODE_PROP_*) ───────────────────
const PROP_RANGE: u32 = 0x2;
const PROP_IMMUTABLE: u32 = 0x4;
const PROP_ENUM: u32 = 0x8;
const PROP_BLOB: u32 = 0x10;
const PROP_BITMASK: u32 = 0x20;
const PROP_OBJECT: u32 = 0x40; // DRM_MODE_PROP_TYPE(1)
const PROP_SIGNED_RANGE: u32 = 0x80; // DRM_MODE_PROP_TYPE(2)
const PROP_ATOMIC: u32 = 0x8000_0000;

// ── Atomic property ids ────────────────────────────────────────────────────
// These are stable within this device; libdrm/aquamarine discover them by name
// via GETPROPERTY, so the numeric ids only need internal consistency.
const PROP_CRTC_ID: u32 = 1;
const PROP_FB_ID: u32 = 2;
const PROP_MODE_ID: u32 = 3;
const PROP_SRC_X: u32 = 4;
const PROP_SRC_Y: u32 = 5;
const PROP_SRC_W: u32 = 6;
const PROP_SRC_H: u32 = 7;
const PROP_CRTC_X: u32 = 8;
const PROP_CRTC_Y: u32 = 9;
const PROP_CRTC_W: u32 = 10;
const PROP_CRTC_H: u32 = 11;
const PROP_FORMAT: u32 = 12;
const PROP_EDID: u32 = 13;
const PROP_TYPE: u32 = 14;
const PROP_HPD: u32 = 15;
/// Weston atomic modeset requires CRTC "ACTIVE"; without it
/// `crtc_add_prop(ACTIVE, 1)` fails and the commit never reaches FB_ID.
const PROP_ACTIVE: u32 = 16;
/// Plane damage hint: blob of `drm_mode_rect` (s32 x1,y1,x2,y2). Weston
/// only emits FB_DAMAGE_CLIPS when this property is advertised.
const PROP_FB_DAMAGE_CLIPS: u32 = 17;

/// Static description of one KMS property.
struct PropDef {
    id: u32,
    name: &'static str,
    flags: u32,
    /// OBJECT props: valid target object ids (empty = unconstrained).
    /// RANGE/SIGNED_RANGE props: [min, max]. Others: empty.
    values: &'static [u64],
    /// ENUM/BITMASK entries as (value, name).
    enums: &'static [(u64, &'static str)],
}

const AT: u32 = PROP_ATOMIC;

/// All properties this device exposes. `find_prop` searches this table.
static PROPS: &[PropDef] = &[
    PropDef {
        id: PROP_CRTC_ID,
        name: "CRTC_ID",
        flags: PROP_OBJECT | AT,
        values: &[0, CRTC_ID as u64],
        enums: &[],
    },
    PropDef {
        id: PROP_FB_ID,
        name: "FB_ID",
        flags: PROP_OBJECT | AT,
        values: &[],
        enums: &[],
    },
    PropDef {
        id: PROP_MODE_ID,
        name: "MODE_ID",
        flags: PROP_BLOB | AT,
        values: &[],
        enums: &[],
    },
    PropDef {
        id: PROP_ACTIVE,
        name: "ACTIVE",
        flags: PROP_RANGE | AT,
        values: &[0, 1],
        enums: &[],
    },
    PropDef {
        id: PROP_SRC_X,
        name: "SRC_X",
        flags: PROP_SIGNED_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_SRC_Y,
        name: "SRC_Y",
        flags: PROP_SIGNED_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_SRC_W,
        name: "SRC_W",
        flags: PROP_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_SRC_H,
        name: "SRC_H",
        flags: PROP_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_CRTC_X,
        name: "CRTC_X",
        flags: PROP_SIGNED_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_CRTC_Y,
        name: "CRTC_Y",
        flags: PROP_SIGNED_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_CRTC_W,
        name: "CRTC_W",
        flags: PROP_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_CRTC_H,
        name: "CRTC_H",
        flags: PROP_RANGE | AT,
        values: &[0, 8192],
        enums: &[],
    },
    PropDef {
        id: PROP_FORMAT,
        name: "FORMAT",
        flags: AT,
        values: &[],
        enums: &[],
    },
    PropDef {
        id: PROP_EDID,
        name: "EDID",
        flags: PROP_BLOB | AT,
        values: &[],
        enums: &[],
    },
    // `type` is overloaded: connectors use the DRM connector-type bits,
    // planes use PLANE_TYPE. Weston resolves a plane's type by matching the
    // value against these enum *names* ("Primary"), so the plane bits must be
    // present; advertising only the connector entry left the primary plane
    // unrecognisable and aborted output enable.
    PropDef {
        id: PROP_TYPE,
        name: "type",
        flags: PROP_ENUM | AT | PROP_IMMUTABLE,
        values: &[],
        enums: &[
            (0, "Overlay"),
            (1, "Primary"),
            (2, "Cursor"),
            (15, "Virtual"),
        ],
    },
    PropDef {
        id: PROP_HPD,
        name: "HPD",
        flags: PROP_ENUM | AT,
        values: &[],
        enums: &[(0, "Off"), (1, "On")],
    },
    PropDef {
        id: PROP_FB_DAMAGE_CLIPS,
        name: "FB_DAMAGE_CLIPS",
        flags: PROP_BLOB | AT,
        values: &[],
        enums: &[],
    },
];

/// Look up a property definition by id.
fn find_prop(id: u32) -> Option<&'static PropDef> {
    PROPS.iter().find(|p| p.id == id)
}

/// Property ids advertised on each object type (drives OBJ_GETPROPERTIES).
fn props_for_obj(obj_type: u32) -> &'static [u32] {
    match obj_type {
        OBJ_PLANE => &[
            PROP_FB_ID,
            PROP_CRTC_ID,
            PROP_SRC_X,
            PROP_SRC_Y,
            PROP_SRC_W,
            PROP_SRC_H,
            PROP_CRTC_X,
            PROP_CRTC_Y,
            PROP_CRTC_W,
            PROP_CRTC_H,
            PROP_FORMAT,
            PROP_TYPE,
            PROP_FB_DAMAGE_CLIPS,
        ],
        OBJ_CRTC => &[PROP_MODE_ID, PROP_ACTIVE],
        OBJ_CONNECTOR => &[PROP_CRTC_ID, PROP_EDID, PROP_TYPE, PROP_HPD],
        _ => &[],
    }
}

/// Resolve an object id (any type) to its type tag, or None if unknown.
/// fb ids live at >=FB_ID_BASE; blob ids at >=BLOB_ID_BASE; the static modeset
/// objects occupy ids 1..=4.
fn obj_type_of(id: u32) -> Option<u32> {
    match id {
        CRTC_ID => Some(OBJ_CRTC),
        CONNECTOR_ID => Some(OBJ_CONNECTOR),
        ENCODER_ID => Some(OBJ_ENCODER),
        PLANE_ID => Some(OBJ_PLANE),
        _ if id >= BLOB_ID_BASE => Some(OBJ_BLOB),
        _ if id >= FB_ID_BASE => Some(OBJ_FB),
        _ => None,
    }
}

/// Sensible default value for a property when none has been committed yet.
/// Used to populate OBJ_GETPROPERTIES before the first atomic commit.
fn default_prop_value(obj_id: u32, prop_id: u32) -> u64 {
    match prop_id {
        PROP_CRTC_ID => CRTC_ID as u64, // objects start bound to the CRTC
        PROP_HPD => 1,                  // connector reports hotplug-on
        // "type" is shared: connectors report a connector type, planes a plane
        // type. The single plane is the primary scanout plane.
        PROP_TYPE => match obj_type_of(obj_id) {
            Some(OBJ_PLANE) => PLANE_TYPE_PRIMARY as u64,
            _ => CONNECTOR_TYPE_VIRTUAL as u64,
        },
        PROP_FORMAT => FMT_XRGB8888 as u64, // 'XR24'
        PROP_SRC_W | PROP_CRTC_W => 800,
        PROP_SRC_H | PROP_CRTC_H => 600,
        PROP_ACTIVE => 0,
        _ => 0,
    }
}

impl DrmDevice {
    pub const fn new() -> Self {
        Self {
            framebuffers: [None; MAX_FB],
            front_buffer: None,
            resources: DrmResources {
                crtc_id: CRTC_ID,
                connector_id: CONNECTOR_ID,
                width: 800,
                height: 600,
            },
            fb_counter: FB_ID_BASE,
            dumb_buffers: [None; MAX_FB],
            dumb_handle: 1,
            blobs: [None; MAX_BLOBS],
            blob_counter: BLOB_ID_BASE,
            prop_vals: [PropVal {
                obj_id: 0,
                prop_id: 0,
                value: 0,
            }; MAX_PROP_VALS],
            prop_vals_len: 0,
            flip_events: [0u8; 512],
            flip_events_len: 0,
            flip_seq: 0,
            cursor_argb: [0u32; CURSOR_MAX * CURSOR_MAX],
            cursor_w: 0,
            cursor_h: 0,
            cursor_x: 0,
            cursor_y: 0,
            cursor_on: false,
        }
    }

    /// Create a new framebuffer
    pub fn create_framebuffer(
        &mut self,
        width: u32,
        height: u32,
        format: DrmFormat,
        vma_addr: u64,
    ) -> Result<FramebufferId, &'static str> {
        self.create_framebuffer_ex(width, height, format, vma_addr, 0, 0)
    }

    /// Create a framebuffer with an associated GEM/dumb handle.
    /// `pitch` 0 → derive from width × bpp (callers that know the dumb
    /// buffer's page-aligned pitch must pass it so present() strides match).
    pub fn create_framebuffer_ex(
        &mut self,
        width: u32,
        height: u32,
        format: DrmFormat,
        vma_addr: u64,
        gem_handle: u32,
        pitch: u32,
    ) -> Result<FramebufferId, &'static str> {
        // Find free slot
        let slot = self
            .framebuffers
            .iter_mut()
            .find(|fb| fb.is_none())
            .ok_or("No framebuffer slots available")?;

        let id = self.fb_counter;
        self.fb_counter = self.fb_counter.wrapping_add(1);
        let pitch = if pitch == 0 {
            width * format.bytes_per_pixel() as u32
        } else {
            pitch
        };

        *slot = Some(DrmFramebuffer {
            id,
            width,
            height,
            pitch,
            format,
            vma_addr,
            gem_handle,
        });

        // First FB becomes front buffer
        if self.front_buffer.is_none() {
            self.front_buffer = Some(id);
        }

        println!("[DRM] Created framebuffer {} ({}x{})", id, width, height);
        Ok(id)
    }

    /// Destroy a framebuffer
    pub fn destroy_framebuffer(&mut self, fb_id: FramebufferId) -> Result<(), &'static str> {
        let removed = self
            .framebuffers
            .iter_mut()
            .find(|fb| fb.as_ref().map(|f| f.id) == Some(fb_id))
            .ok_or("Framebuffer not found")?;

        *removed = None;
        println!("[DRM] Destroyed framebuffer {}", fb_id);
        Ok(())
    }

    /// Get framebuffer by ID
    pub fn get_framebuffer(&self, fb_id: FramebufferId) -> Option<&DrmFramebuffer> {
        self.framebuffers
            .iter()
            .find(|fb| fb.as_ref().map(|f| f.id) == Some(fb_id))
            .and_then(|fb| fb.as_ref())
    }

    /// Count of live framebuffers.
    pub fn framebuffer_count(&self) -> usize {
        self.framebuffers.iter().filter(|fb| fb.is_some()).count()
    }

    /// List live framebuffer IDs (up to `out.len()`).
    pub fn framebuffer_ids(&self, out: &mut [u32]) -> usize {
        let mut n = 0;
        for fb in self.framebuffers.iter().flatten() {
            if n >= out.len() {
                break;
            }
            out[n] = fb.id;
            n += 1;
        }
        n
    }

    /// Queue a page flip to the given framebuffer
    pub fn queue_page_flip(&mut self, fb_id: FramebufferId) -> Result<bool, &'static str> {
        let Some(fb) = self.get_framebuffer(fb_id).copied() else {
            return Err("Framebuffer not found");
        };

        self.front_buffer = Some(fb_id);
        // Present it. Without this the compositor's buffers were allocated and
        // committed but never reached the scanout memory, so the screen kept
        // showing whatever the kernel last drew.
        self.present(&fb);
        Ok(true)
    }

    /// Copy a rectangle of a committed framebuffer into BGA scanout.
    ///
    /// `x0,y0` inclusive, `x1,y1` exclusive, in framebuffer pixel coords.
    /// Clamped to the smaller of (fb geometry, physical display).
    fn blit_region(&mut self, fb: &DrmFramebuffer, x0: usize, y0: usize, x1: usize, y1: usize) {
        // `get_bga_fb_info` returns (virt_addr, width, height, bpp) — same
        // contract the in-kernel compositor uses. Do NOT add phys_offset again,
        // and do NOT treat bpp as bytes-per-scanline.
        let Some((fb_virt, disp_w, disp_h, bpp)) = crate::drivers::framebuffer::get_bga_fb_info()
        else {
            return;
        };
        if fb_virt == 0 || bpp == 0 {
            return;
        }
        let Some(memfd_id) = self.dumb_memfd(fb.gem_handle) else {
            return;
        };

        let bytes_pp = (bpp as usize) / 8;
        if bytes_pp == 0 {
            return;
        }
        let x0 = x0.min(fb.width as usize).min(disp_w as usize);
        let y0 = y0.min(fb.height as usize).min(disp_h as usize);
        let x1 = x1.min(fb.width as usize).min(disp_w as usize);
        let y1 = y1.min(fb.height as usize).min(disp_h as usize);
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        let cols = (x1 - x0) * bytes_pp;
        let x0b = x0 * bytes_pp;
        let dst_base = fb_virt as *mut u8;
        let src_pitch = fb.pitch as usize;
        let dst_pitch = (disp_w as usize) * bytes_pp;

        // Strided memfd→scanout: one lock per strip, only `cols` bytes/row
        // (skips page-aligned dumb pitch padding). No intermediate strip buf.
        // Batch rows so we don't hold MEMFDS across a full 600-line blit.
        const STRIP: usize = 480;
        let mut y = y0;
        while y < y1 {
            let n = (y1 - y).min(STRIP);
            let dst = unsafe { dst_base.add(y * dst_pitch + x0b) };
            if unsafe {
                crate::ipc::memfd::copy_strided(
                    memfd_id,
                    y * src_pitch + x0b,
                    src_pitch,
                    cols,
                    n,
                    dst,
                    dst_pitch,
                )
            }
            .is_err()
            {
                break;
            }
            y += n;
        }
    }

    /// FPS sample + soft cursor after a present (full or damage).
    fn finish_present(&self, fb: &DrmFramebuffer) {
        use core::sync::atomic::{AtomicU64, Ordering};
        // ponytail: 2s FPS sample with tenths (integer 0 hid ~0.7–3 fps).
        static FRAMES: AtomicU64 = AtomicU64::new(0);
        static LAST_MS: AtomicU64 = AtomicU64::new(0);

        let n = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
        let now = crate::timer::uptime_ms();
        let last = LAST_MS.load(Ordering::Relaxed);
        if last == 0 {
            LAST_MS.store(now, Ordering::Relaxed);
            println!("[DRM] present first frame {}x{}", fb.width, fb.height);
        } else if now.saturating_sub(last) >= 2000 {
            let dt = now.saturating_sub(last).max(1);
            let fps10 = (n.saturating_mul(10_000)) / dt;
            let full = PRESENT_FULL_COUNT.swap(0, Ordering::Relaxed);
            let dmg = PRESENT_DAMAGE_COUNT.swap(0, Ordering::Relaxed);
            LAST_MS.store(now, Ordering::Relaxed);
            FRAMES.store(0, Ordering::Relaxed);
            println!(
                "[DRM] present ~{}.{} fps ({} frames / {} ms) full={} dmg={}",
                fps10 / 10,
                fps10 % 10,
                n,
                dt,
                full,
                dmg
            );
        }
        // Re-save underlay from post-blit scanout and draw one arrow.
        // (Clearing live without restore left ghost trails on damage presents.)
        sync_pointer_overlay();
    }

    /// Erase soft cursor via saved underlay before a scanout rewrite.
    fn erase_soft_cursor() {
        let mut soft = SOFT_CURSOR.lock();
        if !soft.live {
            return;
        }
        let Some((fb_virt, disp_w, disp_h, bpp)) = crate::drivers::framebuffer::get_bga_fb_info()
        else {
            soft.live = false;
            return;
        };
        if fb_virt == 0 || bpp < 32 {
            soft.live = false;
            return;
        }
        let pitch = (disp_w as usize) * ((bpp as usize) / 8);
        let base = fb_virt as *mut u8;
        let dw = disp_w as i32;
        let dh = disp_h as i32;
        for cy in 0..SOFT_CUR_H {
            for cx in 0..SOFT_CUR_W {
                let x = soft.x + cx as i32;
                let y = soft.y + cy as i32;
                if x < 0 || y < 0 || x >= dw || y >= dh {
                    continue;
                }
                let off = (y as usize) * pitch + (x as usize) * 4;
                let pix = soft.under[cy * SOFT_CUR_W + cx];
                unsafe {
                    core::ptr::write_unaligned(base.add(off) as *mut u32, pix);
                }
            }
        }
        soft.live = false;
    }

    /// Copy a committed framebuffer into the display's scanout memory.
    fn present(&mut self, fb: &DrmFramebuffer) {
        use core::sync::atomic::Ordering;
        PRESENT_FULL_COUNT.fetch_add(1, Ordering::Relaxed);
        Self::erase_soft_cursor();
        self.blit_region(fb, 0, 0, fb.width as usize, fb.height as usize);
        self.finish_present(fb);
    }

    /// Present only the given damage rectangles (`drm_mode_rect` coords:
    /// x1,y1 inclusive; x2,y2 exclusive). Empty/invalid damage → full blit.
    pub fn present_damage(
        &mut self,
        fb_id: FramebufferId,
        rects: &[(i32, i32, i32, i32)],
    ) -> Result<(), &'static str> {
        use core::sync::atomic::Ordering;
        let Some(fb) = self.get_framebuffer(fb_id).copied() else {
            return Err("Framebuffer not found");
        };
        self.front_buffer = Some(fb_id);
        PRESENT_DAMAGE_COUNT.fetch_add(1, Ordering::Relaxed);
        Self::erase_soft_cursor();
        let mut any = false;
        for &(rx1, ry1, rx2, ry2) in rects {
            let x0 = rx1.max(0) as usize;
            let y0 = ry1.max(0) as usize;
            let x1 = rx2.max(0) as usize;
            let y1 = ry2.max(0) as usize;
            if x1 > x0 && y1 > y0 {
                self.blit_region(&fb, x0, y0, x1, y1);
                any = true;
            }
        }
        if !any {
            self.blit_region(&fb, 0, 0, fb.width as usize, fb.height as usize);
        }
        self.finish_present(&fb);
        Ok(())
    }

    /// Composite HW cursor image (if loaded) or fall back via paint_pointer_on_scanout.
    fn blit_cursor_to_scanout(&self) {
        paint_pointer_on_scanout(self);
    }

    /// MODE_CURSOR / MODE_CURSOR2 — load BO and/or move, then blit.
    fn handle_cursor_ioctl(&mut self, uaddr: u64, is_cursor2: bool) -> Result<(), &'static str> {
        let need = if is_cursor2 { 36 } else { 28 };
        verify_ro(uaddr, need)?;
        let flags = read_u32(uaddr, 0)?;
        let _crtc = read_u32(uaddr, 4)?;
        let x = read_u32(uaddr, 8)? as i32;
        let y = read_u32(uaddr, 12)? as i32;
        let width = read_u32(uaddr, 16)?;
        let height = read_u32(uaddr, 20)?;
        let handle = read_u32(uaddr, 24)?;
        let _hot_x = if is_cursor2 {
            read_u32(uaddr, 28)? as i32
        } else {
            0
        };
        let _hot_y = if is_cursor2 {
            read_u32(uaddr, 32)? as i32
        } else {
            0
        };

        if flags & DRM_MODE_CURSOR_BO != 0 {
            if handle == 0 || width == 0 || height == 0 {
                self.cursor_on = false;
                self.cursor_w = 0;
                self.cursor_h = 0;
            } else {
                let w = (width as usize).min(CURSOR_MAX);
                let h = (height as usize).min(CURSOR_MAX);
                let Some(memfd_id) = self.dumb_memfd(handle) else {
                    return Err("EINVAL: cursor handle");
                };
                let pitch = w * 4;
                let nbytes = h * pitch;
                let mut buf = alloc::vec![0u8; nbytes];
                if crate::ipc::memfd::read_into(memfd_id, 0, &mut buf).is_err() {
                    return Err("EIO: cursor read");
                }
                self.cursor_argb = [0u32; CURSOR_MAX * CURSOR_MAX];
                for row in 0..h {
                    for col in 0..w {
                        let o = row * pitch + col * 4;
                        let pix = u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
                        self.cursor_argb[row * CURSOR_MAX + col] = pix;
                    }
                }
                self.cursor_w = w as u32;
                self.cursor_h = h as u32;
                self.cursor_on = true;
            }
        }
        if flags & DRM_MODE_CURSOR_MOVE != 0 || flags & DRM_MODE_CURSOR_BO != 0 {
            self.cursor_x = x;
            self.cursor_y = y;
        }
        {
            use core::sync::atomic::{AtomicBool, Ordering};
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                println!(
                    "[DRM] cursor ioctl flags={:#x} {}x{} at {},{} on={}",
                    flags,
                    self.cursor_w,
                    self.cursor_h,
                    self.cursor_x,
                    self.cursor_y,
                    self.cursor_on as u8
                );
            }
        }
        self.blit_cursor_to_scanout();
        Ok(())
    }

    /// Get display resources
    pub fn get_resources(&self) -> &DrmResources {
        &self.resources
    }

    /// Query a DRM capability value.
    pub fn get_cap(&self, cap_id: u32) -> u64 {
        match cap_id {
            cap::DRM_CAP_DUMB_BUFFER => 1,
            cap::DRM_CAP_VBLANK_HIGH_CRTC => 1,
            cap::DRM_CAP_DUMB_PREFERRED_DEPTH => 24,
            cap::DRM_CAP_DUMB_PREFER_SHADOW => 0,
            cap::DRM_CAP_PRIME => prime_cap::DRM_PRIME_CAP_IMPORT | prime_cap::DRM_PRIME_CAP_EXPORT,
            cap::DRM_CAP_TIMESTAMP_MONOTONIC => 1,
            cap::DRM_CAP_ASYNC_PAGE_FLIP => 0,
            cap::DRM_CAP_CURSOR_WIDTH => CURSOR_MAX as u64,
            cap::DRM_CAP_CURSOR_HEIGHT => CURSOR_MAX as u64,
            cap::DRM_CAP_ADDFB2_MODIFIERS => 0,
            cap::DRM_CAP_PAGE_FLIP_TARGET => 0,
            cap::DRM_CAP_CRTC_IN_VBLANK_EVENT => 1,
            cap::DRM_CAP_SYNCOBJ => 0,
            cap::DRM_CAP_SYNCOBJ_TIMELINE => 0,
            cap::DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP => 0,
            _ => 0,
        }
    }

    /// Accept a client capability. Atomic and universal planes are both
    /// supported: the device exposes a primary plane plus the legacy CRTC path.
    pub fn set_client_cap(&mut self, cap_id: u32, _value: u64) -> Result<(), &'static str> {
        match cap_id {
            client_cap::DRM_CLIENT_CAP_UNIVERSAL_PLANES | client_cap::DRM_CLIENT_CAP_ATOMIC => {
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Allocate a dumb buffer backed by real shared pages. Returns (handle, pitch, size).
    pub fn create_dumb(
        &mut self,
        width: u32,
        height: u32,
        bpp: u32,
    ) -> Result<(u32, u32, u64), &'static str> {
        if width == 0 || height == 0 || bpp == 0 {
            return Err("EINVAL: invalid dumb buffer parameters");
        }
        let pitch = (((width as u64) * (bpp as u64) / 8) + 4095) & !4095;
        let size = pitch * (height as u64);

        let slot_idx = self
            .dumb_buffers
            .iter()
            .position(|b| b.is_none())
            .ok_or("ENOMEM: no dumb buffer slots")?;

        let handle = self.dumb_handle;
        self.dumb_handle = self.dumb_handle.wrapping_add(1);
        if self.dumb_handle == 0 {
            self.dumb_handle = 1;
        }

        let memfd = crate::ipc::memfd::create(0).map_err(|_| "ENOMEM: memfd_create failed")?;
        if crate::ipc::memfd::truncate(memfd, size as usize).is_err() {
            crate::ipc::memfd::release_fd(memfd);
            return Err("ENOMEM: memfd_truncate failed");
        }

        // Stable, page-aligned mmap offset unique for live handles.
        let offset = 0x4000_0000u64 + (handle as u64) * 0x0100_0000u64;
        self.dumb_buffers[slot_idx] = Some(DumbBuffer {
            handle,
            size,
            offset,
            memfd,
        });

        println!(
            "[DRM] Created dumb buffer {} ({}x{} bpp={} pitch={} size={} off={:#x})",
            handle, width, height, bpp, pitch, size, offset
        );
        Ok((handle, pitch as u32, size))
    }

    /// Map a dumb buffer to an mmap offset for the DRM device fd.
    pub fn map_dumb(&self, handle: u32) -> Result<u64, &'static str> {
        for buf in self.dumb_buffers.iter().flatten() {
            if buf.handle == handle {
                return Ok(buf.offset);
            }
        }
        Err("EINVAL: unknown dumb buffer handle")
    }

    /// Destroy a dumb buffer handle. Existing mappings keep backing pages alive.
    pub fn destroy_dumb(&mut self, handle: u32) -> Result<(), &'static str> {
        for slot in self.dumb_buffers.iter_mut() {
            if slot.as_ref().map(|b| b.handle) == Some(handle) {
                if let Some(buf) = slot.take() {
                    // Drop DRM's ownership ref; map refs (if any) keep backing alive.
                    crate::ipc::memfd::release_fd(buf.memfd);
                }
                println!("[DRM] Destroyed dumb buffer {}", handle);
                return Ok(());
            }
        }
        Err("EINVAL: unknown dumb buffer handle")
    }

    /// Resolve a DRM mmap offset to the backing memfd and object size.
    pub fn lookup_mmap(&self, offset: u64) -> Option<(u32, u64)> {
        for buf in self.dumb_buffers.iter().flatten() {
            if buf.offset == offset {
                return Some((buf.memfd, buf.size));
            }
        }
        None
    }

    /// Look up a dumb buffer's memfd by GEM handle.
    pub fn dumb_memfd(&self, handle: u32) -> Option<u32> {
        self.dumb_buffers
            .iter()
            .flatten()
            .find(|b| b.handle == handle)
            .map(|b| b.memfd)
    }

    // ── atomic property state ──────────────────────────────────────────────

    /// Current committed value for (obj_id, prop_id), or None.
    pub fn prop_value(&self, obj_id: u32, prop_id: u32) -> Option<u64> {
        self.prop_vals
            .iter()
            .find(|v| v.obj_id == obj_id && v.prop_id == prop_id)
            .map(|v| v.value)
    }

    /// Set (or overwrite) a committed property value.
    pub fn set_prop_value(&mut self, obj_id: u32, prop_id: u32, value: u64) {
        if let Some(slot) = self
            .prop_vals
            .iter_mut()
            .find(|v| v.obj_id == obj_id && v.prop_id == prop_id)
        {
            slot.value = value;
            return;
        }
        if self.prop_vals_len < MAX_PROP_VALS {
            let i = self.prop_vals_len;
            self.prop_vals[i] = PropVal {
                obj_id,
                prop_id,
                value,
            };
            self.prop_vals_len += 1;
        }
    }

    /// Does `obj_id` name a live modeset object of the given type?
    /// FBs must exist in `framebuffers`; blobs in `blobs`.
    pub fn obj_exists(&self, obj_id: u32, obj_type: u32) -> bool {
        match obj_type {
            OBJ_CRTC => obj_id == CRTC_ID,
            OBJ_CONNECTOR => obj_id == CONNECTOR_ID,
            OBJ_ENCODER => obj_id == ENCODER_ID,
            OBJ_PLANE => obj_id == PLANE_ID,
            OBJ_FB => self.get_framebuffer(obj_id).is_some(),
            OBJ_BLOB => self.blobs.iter().flatten().any(|b| b.id == obj_id),
            _ => false,
        }
    }

    // ── property blobs ─────────────────────────────────────────────────────

    /// Create a blob, copying `len` bytes from userspace `data_ptr`.
    /// Returns the new blob id.
    pub fn create_blob(&mut self, data_ptr: u64, len: usize) -> Result<u32, &'static str> {
        if len > 512 {
            return Err("EINVAL: blob too large");
        }
        let slot = self
            .blobs
            .iter_mut()
            .position(|b| b.is_none())
            .ok_or("ENOMEM: no blob slots")?;
        let id = self.blob_counter;
        self.blob_counter = self.blob_counter.wrapping_add(1);
        if self.blob_counter == 0 {
            self.blob_counter = BLOB_ID_BASE;
        }
        let mut data = [0u8; 512];
        if len > 0 {
            if data_ptr == 0 {
                return Err("EFAULT: null blob data");
            }
            crate::abi::usercopy::UserSliceRo::ro(data_ptr, len)
                .map_err(|_| "EFAULT: invalid blob data pointer")?
                .copy_to_slice(&mut data[..len])
                .map_err(|_| "EFAULT: invalid blob data pointer")?;
        }
        self.blobs[slot] = Some(PropBlob {
            id,
            len: len as u32,
            data,
        });
        Ok(id)
    }

    /// Look up a blob's (data_ptr_in_kernel_not_needed, len). Returns the stored
    /// bytes slice for GETPROPBLOB to copy out.
    pub fn get_blob(&self, blob_id: u32) -> Option<(&[u8], u32)> {
        self.blobs
            .iter()
            .flatten()
            .find(|b| b.id == blob_id)
            .map(|b| (&b.data[..b.len as usize], b.len))
    }

    /// Destroy a blob by id.
    pub fn destroy_blob(&mut self, blob_id: u32) -> Result<(), &'static str> {
        for slot in self.blobs.iter_mut() {
            if slot.as_ref().map(|b| b.id) == Some(blob_id) {
                *slot = None;
                return Ok(());
            }
        }
        Err("EINVAL: no such blob")
    }

    // ── page-flip / vblank events ──────────────────────────────────────────

    /// Number of bytes of queued flip events (for poll readiness).
    pub fn pending_events(&self) -> usize {
        self.flip_events_len
    }

    /// Queue a 32-byte `struct drm_event_vblank` (`type` = FLIP_COMPLETE).
    pub fn queue_flip_event(&mut self, user_data: u64) {
        self.queue_drm_vblank_event(0x02, user_data);
    }

    /// Queue a 32-byte `struct drm_event_vblank` (`type` = VBLANK) for
    /// `DRM_IOCTL_WAIT_VBLANK` with `DRM_VBLANK_EVENT`.
    pub fn queue_vblank_event(&mut self, user_data: u64) {
        self.queue_drm_vblank_event(0x01, user_data);
    }

    fn queue_drm_vblank_event(&mut self, ev_type: u32, user_data: u64) {
        const EV_LEN: u32 = 32; // sizeof(struct drm_event_vblank)
        if self.flip_events_len + EV_LEN as usize > self.flip_events.len() {
            return; // queue full — drop rather than corrupt
        }
        self.flip_seq = self.flip_seq.wrapping_add(1);
        let ms = crate::timer::uptime_ms();
        let mut ev = [0u8; 32];
        ev[0..4].copy_from_slice(&ev_type.to_ne_bytes());
        ev[4..8].copy_from_slice(&EV_LEN.to_ne_bytes());
        ev[8..16].copy_from_slice(&user_data.to_ne_bytes());
        ev[16..20].copy_from_slice(&((ms / 1000) as u32).to_ne_bytes());
        ev[20..24].copy_from_slice(&(((ms % 1000) * 1000) as u32).to_ne_bytes());
        ev[24..28].copy_from_slice(&self.flip_seq.to_ne_bytes());
        ev[28..32].copy_from_slice(&CRTC_ID.to_ne_bytes());
        let off = self.flip_events_len;
        self.flip_events[off..off + 32].copy_from_slice(&ev);
        self.flip_events_len += 32;
    }

    /// Drain queued flip events into `buf`, returning bytes written.
    /// Consumes the events (a read() dequeues them, like real DRM).
    pub fn drain_events(&mut self, buf: &mut [u8]) -> usize {
        let n = self.flip_events_len.min(buf.len());
        if n == 0 {
            return 0;
        }
        buf[..n].copy_from_slice(&self.flip_events[..n]);
        // shift remaining down
        let rem = self.flip_events_len - n;
        if rem > 0 {
            self.flip_events.copy_within(n..self.flip_events_len, 0);
        }
        self.flip_events_len = rem;
        n
    }
}

pub static DRM: Mutex<DrmDevice> = Mutex::new(DrmDevice::new());

const SOFT_CUR_W: usize = 32;
const SOFT_CUR_H: usize = 32;

struct SoftCursorState {
    under: [u32; SOFT_CUR_W * SOFT_CUR_H],
    x: i32,
    y: i32,
    live: bool,
}

static SOFT_CURSOR: Mutex<SoftCursorState> = Mutex::new(SoftCursorState {
    under: [0; SOFT_CUR_W * SOFT_CUR_H],
    x: 0,
    y: 0,
    live: false,
});

/// Attributed present counts for the 2s FPS sample (full vs damage).
static PRESENT_FULL_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PRESENT_DAMAGE_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Classic left_ptr glyph (32×32): white fill, black outline, soft tip.
fn soft_arrow_argb(cx: usize, cy: usize) -> Option<u32> {
    if cx >= SOFT_CUR_W || cy >= SOFT_CUR_H {
        return None;
    }
    // Triangular tip (rows 0..24, col ≤ row, capped width).
    if cy < 24 && cx <= cy && cx < 17 {
        let edge = cx == 0 || cx == cy || (cy < 24 && cx + 1 == 17 && cx == cy);
        // Slight blue-white fill so it reads on dark Tokyo Night chrome.
        return Some(if edge { 0xff0b0d16 } else { 0xfff5f5ff });
    }
    // Stem / tail.
    if (16..30).contains(&cy) && (5..=11).contains(&cx) {
        let edge = cx == 5 || cx == 11 || cy == 29;
        return Some(if edge { 0xff0b0d16 } else { 0xfff5f5ff });
    }
    None
}

fn scanout_put_argb(
    base: *mut u8,
    pitch: usize,
    disp_w: i32,
    disp_h: i32,
    x: i32,
    y: i32,
    pix: u32,
) {
    if x < 0 || y < 0 || x >= disp_w || y >= disp_h {
        return;
    }
    let a = (pix >> 24) & 0xff;
    if a == 0 {
        return;
    }
    let off = (y as usize) * pitch + (x as usize) * 4;
    unsafe {
        if a == 0xff {
            core::ptr::write_unaligned(base.add(off) as *mut u32, pix);
        } else {
            let dst = core::ptr::read_unaligned(base.add(off) as *const u32);
            let inv = 255 - a;
            let r = (((pix >> 16) & 0xff) * a + ((dst >> 16) & 0xff) * inv) / 255;
            let g = (((pix >> 8) & 0xff) * a + ((dst >> 8) & 0xff) * inv) / 255;
            let b = ((pix & 0xff) * a + (dst & 0xff) * inv) / 255;
            core::ptr::write_unaligned(
                base.add(off) as *mut u32,
                0xff00_0000 | (r << 16) | (g << 8) | b,
            );
        }
    }
}

fn paint_pointer_on_scanout(drm: &DrmDevice) {
    let Some((fb_virt, disp_w, disp_h, bpp)) = crate::drivers::framebuffer::get_bga_fb_info()
    else {
        return;
    };
    if fb_virt == 0 || bpp < 32 {
        return;
    }
    let pitch = (disp_w as usize) * ((bpp as usize) / 8);
    let base = fb_virt as *mut u8;
    let dw = disp_w as i32;
    let dh = disp_h as i32;

    if drm.cursor_on && drm.cursor_w > 0 && drm.cursor_h > 0 {
        let cw = drm.cursor_w as i32;
        let ch = drm.cursor_h as i32;
        for cy in 0..ch {
            for cx in 0..cw {
                let pix = drm.cursor_argb[(cy as usize) * CURSOR_MAX + (cx as usize)];
                scanout_put_argb(
                    base,
                    pitch,
                    dw,
                    dh,
                    drm.cursor_x + cx,
                    drm.cursor_y + cy,
                    pix,
                );
            }
        }
        return;
    }

    let (mx, my) = crate::drivers::ps2_mouse::get_mouse_pos();
    for cy in 0..SOFT_CUR_H {
        for cx in 0..SOFT_CUR_W {
            if let Some(pix) = soft_arrow_argb(cx, cy) {
                scanout_put_argb(base, pitch, dw, dh, mx + cx as i32, my + cy as i32, pix);
            }
        }
    }
}

/// Trail-safe pointer overlay for mouse IRQs between presents (idle ~0 fps).
pub fn sync_pointer_overlay() {
    let Some((fb_virt, disp_w, disp_h, bpp)) = crate::drivers::framebuffer::get_bga_fb_info()
    else {
        return;
    };
    if fb_virt == 0 || bpp < 32 {
        return;
    }
    let pitch = (disp_w as usize) * ((bpp as usize) / 8);
    let base = fb_virt as *mut u8;
    let dw = disp_w as i32;
    let dh = disp_h as i32;
    let (mx, my) = crate::drivers::ps2_mouse::get_mouse_pos();

    let mut soft = SOFT_CURSOR.lock();
    // Skip no-op redraws (button-only packets / duplicate IRQs).
    if soft.live && soft.x == mx && soft.y == my {
        return;
    }
    // Restore pixels under the previous overlay.
    if soft.live {
        for cy in 0..SOFT_CUR_H {
            for cx in 0..SOFT_CUR_W {
                let x = soft.x + cx as i32;
                let y = soft.y + cy as i32;
                if x < 0 || y < 0 || x >= dw || y >= dh {
                    continue;
                }
                let off = (y as usize) * pitch + (x as usize) * 4;
                let pix = soft.under[cy * SOFT_CUR_W + cx];
                unsafe {
                    core::ptr::write_unaligned(base.add(off) as *mut u32, pix);
                }
            }
        }
    }
    // Save underlay at the new position, then draw.
    for cy in 0..SOFT_CUR_H {
        for cx in 0..SOFT_CUR_W {
            let x = mx + cx as i32;
            let y = my + cy as i32;
            let idx = cy * SOFT_CUR_W + cx;
            if x < 0 || y < 0 || x >= dw || y >= dh {
                soft.under[idx] = 0;
                continue;
            }
            let off = (y as usize) * pitch + (x as usize) * 4;
            soft.under[idx] = unsafe { core::ptr::read_unaligned(base.add(off) as *const u32) };
        }
    }
    soft.x = mx;
    soft.y = my;
    soft.live = true;
    drop(soft);

    // Soft arrow only — never lock DRM here (present holds DRM; IRQ would deadlock).
    for cy in 0..SOFT_CUR_H {
        for cx in 0..SOFT_CUR_W {
            if let Some(pix) = soft_arrow_argb(cx, cy) {
                scanout_put_argb(base, pitch, dw, dh, mx + cx as i32, my + cy as i32, pix);
            }
        }
    }
}

// ── userspace memory helpers ─────────────────────────────────────────────────

fn verify_ro(uaddr: u64, len: usize) -> Result<(), &'static str> {
    crate::abi::usercopy::UserSliceRo::ro(uaddr, len)
        .map(|_| ())
        .map_err(|_| "EFAULT: invalid user pointer")
}

fn verify_wo(uaddr: u64, len: usize) -> Result<(), &'static str> {
    crate::abi::usercopy::UserSliceWo::wo(uaddr, len)
        .map(|_| ())
        .map_err(|_| "EFAULT: invalid user pointer")
}

fn read_u32(uaddr: u64, off: usize) -> Result<u32, &'static str> {
    let mut raw = [0u8; 4];
    crate::abi::usercopy::UserSliceRo::ro(uaddr + off as u64, raw.len())
        .map_err(|_| "EFAULT: invalid user pointer")?
        .copy_to_slice(&mut raw)
        .map_err(|_| "EFAULT: invalid user pointer")?;
    Ok(u32::from_ne_bytes(raw))
}

fn read_u64(uaddr: u64, off: usize) -> Result<u64, &'static str> {
    let mut raw = [0u8; 8];
    crate::abi::usercopy::UserSliceRo::ro(uaddr + off as u64, raw.len())
        .map_err(|_| "EFAULT: invalid user pointer")?
        .copy_to_slice(&mut raw)
        .map_err(|_| "EFAULT: invalid user pointer")?;
    Ok(u64::from_ne_bytes(raw))
}

fn write_u32(uaddr: u64, off: usize, v: u32) -> Result<(), &'static str> {
    crate::abi::usercopy::UserSliceWo::wo(uaddr + off as u64, 4)
        .map_err(|_| "EFAULT: invalid user pointer")?
        .copy_from_slice(&v.to_ne_bytes())
        .map_err(|_| "EFAULT: invalid user pointer")
}

fn write_u64(uaddr: u64, off: usize, v: u64) -> Result<(), &'static str> {
    crate::abi::usercopy::UserSliceWo::wo(uaddr + off as u64, 8)
        .map_err(|_| "EFAULT: invalid user pointer")?
        .copy_from_slice(&v.to_ne_bytes())
        .map_err(|_| "EFAULT: invalid user pointer")
}

fn write_bytes(uaddr: u64, bytes: &[u8]) -> Result<(), &'static str> {
    verify_wo(uaddr, bytes.len())?;
    crate::abi::usercopy::UserSliceWo::wo(uaddr, bytes.len())
        .map_err(|_| "EFAULT: invalid user pointer")?
        .copy_from_slice(bytes)
        .map_err(|_| "EFAULT: invalid user pointer")
}

/// drm_mode_modeinfo for the single 800x600@60 mode (68 bytes: fields to
/// offset 36, then char name[32]). Timings are VESA-ish; the virtual device
/// ignores pixel clock and only uses hdisplay/vdisplay for FB geometry.
fn mode_info_bytes() -> [u8; 68] {
    let mut m = [0u8; 68];
    fn put32(m: &mut [u8], off: usize, v: u32) {
        m[off..off + 4].copy_from_slice(&v.to_ne_bytes());
    }
    fn put16(m: &mut [u8], off: usize, v: u16) {
        m[off..off + 2].copy_from_slice(&v.to_ne_bytes());
    }
    put32(&mut m, 0, 40500); // clock (40.5 MHz)
    put16(&mut m, 4, 800); // hdisplay
    put16(&mut m, 6, 840); // hsync_start
    put16(&mut m, 8, 968); // hsync_end
    put16(&mut m, 10, 1056); // htotal
    put16(&mut m, 12, 0); // hskew
    put16(&mut m, 14, 600); // vdisplay
    put16(&mut m, 16, 601); // vsync_start
    put16(&mut m, 18, 605); // vsync_end
    put16(&mut m, 20, 628); // vtotal
    put16(&mut m, 22, 0); // vscan
    put32(&mut m, 24, 60); // vrefresh
    put32(&mut m, 28, 0); // flags
    put32(&mut m, 32, 0); // type
    m[36..36 + 8].copy_from_slice(b"800x600\0");
    m
}

/// Write a C string into a fixed 32-byte userspace field, NUL-padded like the
/// kernel's `strncpy(dst, src, DRM_PROP_NAME_LEN)`.
fn write_name32(uaddr: u64, s: &str) -> Result<(), &'static str> {
    let mut buf = [0u8; 32];
    let n = s.len().min(31);
    buf[..n].copy_from_slice(&s.as_bytes()[..n]);
    write_bytes(uaddr, &buf)
}

/// Write `n` u32 ids to a user array pointer (no-op when ptr is 0).
fn write_id_array(ptr: u64, ids: &[u32]) -> Result<(), &'static str> {
    if ptr == 0 {
        return Ok(());
    }
    let mut bytes = Vec::with_capacity(ids.len() * 4);
    for id in ids {
        bytes.extend_from_slice(&id.to_ne_bytes());
    }
    write_bytes(ptr, &bytes)
}

// drm_mode_atomic flag bits we accept (drm_mode.h).
const ATOMIC_FLAG_PAGE_FLIP_EVENT: u32 = 0x01;
const ATOMIC_FLAG_PAGE_FLIP_ASYNC: u32 = 0x02;
const ATOMIC_FLAG_PAGE_FLIP_TARGET: u32 = 0x04;
const ATOMIC_FLAG_PAGE_FLIP_WRITEBACK: u32 = 0x08;
const ATOMIC_FLAG_TEST_ONLY: u32 = 0x0100;
const ATOMIC_FLAG_NONBLOCK: u32 = 0x0200;
const ATOMIC_FLAG_ALLOW_MODESET: u32 = 0x0400;
const ATOMIC_FLAGS_ALLOWED: u32 = ATOMIC_FLAG_PAGE_FLIP_EVENT
    | ATOMIC_FLAG_PAGE_FLIP_ASYNC
    | ATOMIC_FLAG_PAGE_FLIP_TARGET
    | ATOMIC_FLAG_PAGE_FLIP_WRITEBACK
    | ATOMIC_FLAG_TEST_ONLY
    | ATOMIC_FLAG_NONBLOCK
    | ATOMIC_FLAG_ALLOW_MODESET;

/// Handle DRM_IOCTL_MODE_ATOMIC (nr 0xbc).
///
/// The kernel UAPI is a *flat-array* encoding (see drm_mode_atomic):
///   objs_ptr        -> u32[count_objs]              object ids
///   count_props_ptr -> u32[count_objs]              per-object prop counts
///   props_ptr       -> u32[total_props]             prop ids, concatenated
///   prop_values_ptr -> u64[total_props]             values, same order
///
/// For each (obj, prop, value) we validate the object exists and the property
/// is registered on it, then commit: store the value and, when the primary
/// plane's FB_ID names a live framebuffer, scan it out via queue_page_flip.
fn mode_atomic(uaddr: u64, drm: &mut DrmDevice) -> Result<i64, &'static str> {
    const MAX_OBJS: usize = 32;
    const MAX_PEND: usize = 256;

    verify_ro(uaddr, 56)?;
    let flags = read_u32(uaddr, 0)?;
    let count_objs = read_u32(uaddr, 4)? as usize;
    let objs_ptr = read_u64(uaddr, 8)?;
    let count_props_ptr = read_u64(uaddr, 16)?;
    let props_ptr = read_u64(uaddr, 24)?;
    let prop_values_ptr = read_u64(uaddr, 32)?;
    let reserved = read_u64(uaddr, 40)?;
    let user_data = read_u64(uaddr, 48)?;

    if flags & !ATOMIC_FLAGS_ALLOWED != 0 {
        return Err("EINVAL: unsupported atomic flags");
    }
    if reserved != 0 {
        return Err("EINVAL: atomic reserved must be 0");
    }
    if count_objs > MAX_OBJS {
        return Err("EINVAL: too many atomic objects");
    }
    let test_only = flags & ATOMIC_FLAG_TEST_ONLY != 0;

    // First pass: validate everything, collect pending prop writes.
    let mut pending: [(u32, u32, u64); MAX_PEND] = [(0, 0, 0); MAX_PEND];
    let mut pending_len = 0usize;
    let mut prop_index = 0usize;
    let mut plane_fb: Option<u32> = None;
    let mut plane_damage_blob: u32 = 0;
    let mut crtc_mode_blob: Option<u32> = None;

    for i in 0..count_objs {
        let obj_id = read_u32(objs_ptr, i * 4)?;
        let obj_type = obj_type_of(obj_id).ok_or("ENOENT: unknown atomic object")?;
        if !drm.obj_exists(obj_id, obj_type) {
            return Err("ENOENT: atomic object not found");
        }
        let nprops = read_u32(count_props_ptr, i * 4)? as usize;
        for _ in 0..nprops {
            let prop_id = read_u32(props_ptr, prop_index * 4)?;
            let value = read_u64(prop_values_ptr, prop_index * 8)?;
            prop_index += 1;

            let pdef = find_prop(prop_id).ok_or("ENOENT: no such property")?;
            // The property must be advertised on this object type.
            if !props_for_obj(obj_type).contains(&prop_id) {
                return Err("ENOENT: property not valid for object");
            }
            // Non-zero OBJECT-typed prop values must reference a live object.
            if pdef.flags & PROP_OBJECT != 0
                && value != 0
                && match obj_type_of(value as u32) {
                    Some(t) => !drm.obj_exists(value as u32, t),
                    None => true,
                }
            {
                return Err("EINVAL: dangling object reference");
            }
            // BLOB-typed MODE_ID must reference a live blob.
            if prop_id == PROP_MODE_ID && value != 0 && drm.get_blob(value as u32).is_none() {
                return Err("EINVAL: MODE_ID is not a live blob");
            }

            if pending_len < MAX_PEND {
                pending[pending_len] = (obj_id, prop_id, value);
                pending_len += 1;
            }
            if obj_id == PLANE_ID && prop_id == PROP_FB_ID {
                plane_fb = Some(value as u32);
            }
            if obj_id == PLANE_ID && prop_id == PROP_FB_DAMAGE_CLIPS {
                plane_damage_blob = value as u32;
            }
            if obj_id == CRTC_ID && prop_id == PROP_MODE_ID {
                crtc_mode_blob = Some(value as u32);
            }
        }
    }

    if test_only {
        return Ok(0);
    }

    // Commit: record every property value, then scan out the plane's fb.
    for k in 0..pending_len {
        let (o, p, v) = pending[k];
        drm.set_prop_value(o, p, v);
    }
    if let Some(fb) = plane_fb {
        if fb != 0 {
            let mut used_damage = false;
            if plane_damage_blob != 0 {
                // drm_mode_rect = s32 x1,y1,x2,y2 (16 B); layout-matches pixman_box32.
                let mut rects = [(0i32, 0i32, 0i32, 0i32); 32];
                let mut nrects = 0usize;
                if let Some((bytes, len)) = drm.get_blob(plane_damage_blob) {
                    let count = (len as usize / 16).min(rects.len());
                    for i in 0..count {
                        let b = &bytes[i * 16..i * 16 + 16];
                        rects[i] = (
                            i32::from_ne_bytes(b[0..4].try_into().unwrap()),
                            i32::from_ne_bytes(b[4..8].try_into().unwrap()),
                            i32::from_ne_bytes(b[8..12].try_into().unwrap()),
                            i32::from_ne_bytes(b[12..16].try_into().unwrap()),
                        );
                        nrects += 1;
                    }
                }
                if nrects > 0 {
                    drm.present_damage(fb, &rects[..nrects])?;
                    used_damage = true;
                }
            }
            if !used_damage {
                // Full flip: validates fb exists and sets front_buffer.
                drm.queue_page_flip(fb)?;
            }
            // Deliver a flip-complete event per flipped CRTC when requested.
            if flags & ATOMIC_FLAG_PAGE_FLIP_EVENT != 0 {
                drm.queue_flip_event(user_data);
            }
        }
    }
    let _ = crtc_mode_blob; // mode blob validated above; timing is a no-op here
    Ok(0)
}

/// Handle DRM ioctl from userspace.
///
/// Dispatch is on `(cmd & 0xFFFF)` = (type 'd' << 8) | nr. Userspace passes a
/// pointer to the ioctl struct; we validate user memory and read/write fields
/// directly. `ctx` is needed for ioctls that vend new fds (MODE_CREATE_LEASE).
pub fn handle_ioctl(
    cmd: u64,
    arg: *mut u8,
    ctx: &mut crate::abi::syscall::SyscallContext,
) -> Result<i64, &'static str> {
    if arg.is_null() {
        return Err("NULL arg");
    }
    let uaddr = arg as u64;
    // Linux compares only the low 32 bits of the request.
    let cmd32 = cmd & 0xFFFF_FFFF;
    let nr = (cmd32 & 0xFFFF) as u32;
    // Sanity: only accept DRM type ('d' = 0x64).
    if nr & 0xFF00 != 0x6400 {
        println!("[DRM Gateway] Non-DRM ioctl routed here: 0x{:x}", cmd32);
        return Err("ENOTTY: not a DRM ioctl");
    }

    let mut drm = DRM.lock();

    match nr {
        // ── DRM_IOCTL_VERSION (nr 0x00) ─────────────────────────────────────
        // struct drm_version: major/minor/patch/pad u32s then three (len,ptr)
        // string fields. drm_copy_field copies min(input len, strlen) bytes
        // without NUL and reports strlen.
        ioctl::VERSION => {
            let mut ver = [0u8; 64];
            verify_ro(uaddr, 64)?;
            crate::abi::usercopy::UserSliceRo::ro(uaddr, 64)
                .map_err(|_| "EFAULT: invalid user pointer")?
                .copy_to_slice(&mut ver)
                .map_err(|_| "EFAULT: invalid user pointer")?;
            drop(drm);

            const STRINGS: [&[u8]; 3] = [b"kms_swrast", b"20261114", b"ZiqaKernel DRM"];

            for (idx, value) in STRINGS.iter().enumerate() {
                let field = 16 + idx * 16;
                let len = usize::try_from(u64::from_ne_bytes(
                    ver[field..field + 8].try_into().unwrap(),
                ))
                .unwrap_or(usize::MAX);
                let ptr = u64::from_ne_bytes(ver[field + 8..field + 16].try_into().unwrap());
                ver[field..field + 8].copy_from_slice(&(value.len() as u64).to_ne_bytes());
                let n = len.min(value.len());
                if ptr != 0 && n != 0 {
                    write_bytes(ptr, &value[..n])?;
                }
            }

            ver[0..4].copy_from_slice(&1u32.to_ne_bytes()); // major
            ver[4..8].copy_from_slice(&0u32.to_ne_bytes()); // minor
            ver[8..12].copy_from_slice(&0u32.to_ne_bytes()); // patch
            write_bytes(uaddr, &ver)?;
            Ok(0)
        }

        // ── DRM_IOCTL_GET_UNIQUE (nr 0x01) ──────────────────────────────────
        // struct drm_unique { char unique[64]; }
        ioctl::GET_UNIQUE => {
            drop(drm);
            let mut buf = [0u8; 64];
            buf[..8].copy_from_slice(b"ziqa-gpu");
            verify_wo(uaddr, 64)?;
            crate::abi::usercopy::UserSliceWo::wo(uaddr, 64)
                .map_err(|_| "EFAULT: invalid user pointer")?
                .copy_from_slice(&buf)
                .map_err(|_| "EFAULT: invalid user pointer")?;
            Ok(0)
        }

        // ── DRM_IOCTL_GET_MAGIC (nr 0x02) ───────────────────────────────────
        // struct drm_auth { u32 magic; }
        ioctl::GET_MAGIC => {
            drop(drm);
            // Same magic libdrm/kernel use for "kernel" auth
            write_u32(uaddr, 0, 0xfeedf00d)?;
            Ok(0)
        }

        // ── DRM_IOCTL_AUTH_MAGIC (nr 0x11) ──────────────────────────────────
        // struct drm_auth { u32 magic; } — accept any magic.
        ioctl::AUTH_MAGIC => Ok(0),

        // ── DRM_IOCTL_GET_CAP (nr 0x0c) ─────────────────────────────────────
        // struct drm_get_cap { u64 capability; u64 value; }
        ioctl::GET_CAP | ioctl::GET_CAP2 => {
            let cap_id = read_u64(uaddr, 0)? as u32;
            let value = drm.get_cap(cap_id);
            write_u64(uaddr, 8, value)?;
            Ok(0)
        }

        // ── DRM_IOCTL_SET_CLIENT_CAP (nr 0x0d) ──────────────────────────────
        // struct drm_set_client_cap { u64 capability; u64 value; }
        ioctl::SET_CLIENT_CAP => {
            let cap_id = read_u64(uaddr, 0)? as u32;
            let value = read_u64(uaddr, 8)?;
            drm.set_client_cap(cap_id, value)?;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETRESOURCES (nr 0xa0) ───────────────────────────
        // struct drm_mode_card_res {
        //   u64 fb_id_ptr, crtc_id_ptr, connector_id_ptr, encoder_id_ptr;
        //   u32 count_fbs, count_crtcs, count_connectors, count_encoders;
        //   u32 min_width, max_width, min_height, max_height; } (64 bytes)
        ioctl::MODE_GETRESOURCES => {
            verify_wo(uaddr, 64)?;
            let fb_ptr = read_u64(uaddr, 0)?;
            let crtc_ptr = read_u64(uaddr, 8)?;
            let conn_ptr = read_u64(uaddr, 16)?;
            let enc_ptr = read_u64(uaddr, 24)?;

            let fb_count = drm.framebuffer_count();
            write_u32(uaddr, 32, fb_count as u32)?;
            write_u32(uaddr, 36, 1)?; // count_crtcs
            write_u32(uaddr, 40, 1)?; // count_connectors
            write_u32(uaddr, 44, 1)?; // count_encoders
            write_u32(uaddr, 48, 16)?; // min_width
            write_u32(uaddr, 52, 8192)?; // max_width
            write_u32(uaddr, 56, 16)?; // min_height
            write_u32(uaddr, 60, 8192)?; // max_height

            if fb_ptr != 0 {
                let mut ids = [0u32; MAX_FB];
                let n = drm.framebuffer_ids(&mut ids);
                write_id_array(fb_ptr, &ids[..n])?;
            }
            write_id_array(crtc_ptr, &[CRTC_ID])?;
            write_id_array(conn_ptr, &[CONNECTOR_ID])?;
            write_id_array(enc_ptr, &[ENCODER_ID])?;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETCRTC / SETCRTC (nr 0xa1/0xa2) ────────────────
        // struct drm_mode_crtc {
        //   u64 set_connectors_ptr; u32 count_connectors;
        //   u32 crtc_id, fb_id, x, y, gamma_size, mode_valid;
        //   struct drm_mode_modeinfo mode; } (~100 bytes)
        ioctl::MODE_GETCRTC | ioctl::MODE_SETCRTC => {
            if nr == ioctl::MODE_GETCRTC {
                verify_wo(uaddr, 104)?; // drm_mode_crtc = 104 bytes (68B modeinfo)
                let conn_ptr = read_u64(uaddr, 0)?;
                write_u32(uaddr, 8, 1)?; // count_connectors
                write_u32(uaddr, 12, CRTC_ID)?;
                write_u32(uaddr, 16, drm.front_buffer.unwrap_or(0))?;
                write_u32(uaddr, 20, 0)?; // x
                write_u32(uaddr, 24, 0)?; // y
                write_u32(uaddr, 28, 256)?; // gamma_size
                write_u32(uaddr, 32, 1)?; // mode_valid
                // mode at offset 36
                let mode = mode_info_bytes();
                write_bytes(uaddr + 36, &mode)?;
                write_id_array(conn_ptr, &[CONNECTOR_ID])?;
                Ok(0)
            } else {
                // SETCRTC: store fb_id as front buffer
                verify_ro(uaddr, 36)?;
                let _conn_ptr = read_u64(uaddr, 0)?;
                let _count_conn = read_u32(uaddr, 8)?;
                let _crtc_id = read_u32(uaddr, 12)?;
                let fb_id = read_u32(uaddr, 16)?;
                // Only flip when fb_id names a real framebuffer. fb_id==0 or an
                // invalid/sentinel id (e.g. 0xffffffff from a failed buffer
                // alloc) means "no scanout change" — report success rather than
                // erroring, which would unwind the caller into a NULL-deref
                // teardown path.
                if drm.get_framebuffer(fb_id).is_some() {
                    drm.queue_page_flip(fb_id)?;
                }
                Ok(0)
            }
        }

        // ── DRM_IOCTL_MODE_GETCONNECTOR (nr 0xa7) ───────────────────────────
        // struct drm_mode_get_connector (80 bytes):
        //   u64 encoders_ptr, modes_ptr, props_ptr, prop_values_ptr;
        //   u32 count_modes, count_props, count_encoders;
        //   u32 encoder_id, connector_id, connector_type, connector_type_id;
        //   u32 connection, mm_width, mm_height, subpixel, pad;
        ioctl::MODE_GETCONNECTOR => {
            verify_wo(uaddr, 80)?;
            let enc_ptr = read_u64(uaddr, 0)?;
            let modes_ptr = read_u64(uaddr, 8)?;
            let props_ptr = read_u64(uaddr, 16)?;
            let _prop_values_ptr = read_u64(uaddr, 24)?;

            write_u32(uaddr, 32, 1)?; // count_modes
            write_u32(uaddr, 36, 0)?; // count_props
            write_u32(uaddr, 40, 1)?; // count_encoders
            write_u32(uaddr, 44, ENCODER_ID)?;
            write_u32(uaddr, 48, CONNECTOR_ID)?;
            write_u32(uaddr, 52, CONNECTOR_TYPE_VIRTUAL)?;
            write_u32(uaddr, 56, 1)?; // connector_type_id
            write_u32(uaddr, 60, CONNECTION_CONNECTED)?;
            write_u32(uaddr, 64, 0)?; // mm_width
            write_u32(uaddr, 68, 0)?; // mm_height
            write_u32(uaddr, 72, 1)?; // subpixel (horizontal RGB)
            write_u32(uaddr, 76, 0)?; // pad

            if modes_ptr != 0 {
                write_bytes(modes_ptr, &mode_info_bytes())?;
            }
            write_id_array(enc_ptr, &[ENCODER_ID])?;
            // props_ptr non-null but count_props=0 → nothing to write
            let _ = props_ptr;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETENCODER (nr 0xa6) ─────────────────────────────
        // struct drm_mode_get_encoder { u32 encoder_id, encoder_type,
        //   crtc_id, possible_crtcs, possible_clones; } (20 bytes)
        ioctl::MODE_GETENCODER => {
            verify_wo(uaddr, 20)?;
            let enc_id = read_u32(uaddr, 0)?;
            if enc_id != ENCODER_ID {
                return Err("EINVAL: unknown encoder");
            }
            write_u32(uaddr, 4, ENCODER_TYPE_VIRTUAL)?;
            write_u32(uaddr, 8, CRTC_ID)?;
            write_u32(uaddr, 12, 1)?; // possible_crtcs (bit 0)
            write_u32(uaddr, 16, 0)?; // possible_clones
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETPLANE_RESOURCES (nr 0xb5) ─────────────────────
        // struct drm_mode_get_plane_res { u64 plane_id_ptr; u32 count_planes; }
        // We expose a single primary plane for atomic compositing.
        ioctl::MODE_GETPLANERESOURCES => {
            verify_wo(uaddr, 16)?;
            let plane_ptr = read_u64(uaddr, 0)?;
            write_u32(uaddr, 8, 1)?; // count_planes
            if plane_ptr != 0 {
                write_id_array(plane_ptr, &[PLANE_ID])?;
            }
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETPLANE (nr 0xb6) ───────────────────────────────
        // struct drm_mode_get_plane {
        //   u32 plane_id, crtc_id, fb_id, possible_crtcs, gamma_size,
        //       count_format_types; u64 format_type_ptr; } (32 bytes)
        ioctl::MODE_GETPLANE => {
            verify_wo(uaddr, 32)?;
            let plane_id = read_u32(uaddr, 0)?;
            if plane_id != PLANE_ID {
                return Err("EINVAL: unknown plane");
            }
            let fmt_ptr = read_u64(uaddr, 24)?;
            write_u32(uaddr, 4, CRTC_ID)?;
            write_u32(uaddr, 8, drm.front_buffer.unwrap_or(0))?;
            write_u32(uaddr, 12, 1)?; // possible_crtcs
            write_u32(uaddr, 16, 0)?; // gamma_size
            write_u32(uaddr, 20, 3)?; // count_format_types
            if fmt_ptr != 0 {
                let fmts = [FMT_XRGB8888, FMT_ARGB8888, FMT_RGB565];
                let mut bytes = Vec::with_capacity(12);
                for f in fmts {
                    bytes.extend_from_slice(&f.to_ne_bytes());
                }
                write_bytes(fmt_ptr, &bytes)?;
            }
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_SETPLANE (nr 0xb7) ───────────────────────────────
        // struct drm_mode_set_plane { 12 u32 fields } (48 bytes)
        ioctl::MODE_SETPLANE => {
            verify_ro(uaddr, 48)?;
            let plane_id = read_u32(uaddr, 0)?;
            if plane_id != PLANE_ID {
                return Err("EINVAL: unknown plane");
            }
            let fb_id = read_u32(uaddr, 8)?;
            if fb_id != 0 {
                drm.queue_page_flip(fb_id)?;
            }
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_OBJ_GETPROPERTIES (nr 0xb9) ──────────────────────
        // struct drm_mode_obj_get_properties {
        //   u64 props_ptr, prop_values_ptr; u32 count_props, obj_id, obj_type; }
        // Returns the property ids attached to an object plus their current
        // values. count_props is in/out: capacity in, actual count out.
        ioctl::MODE_OBJ_GETPROPERTIES => {
            verify_wo(uaddr, 32)?;
            let props_ptr = read_u64(uaddr, 0)?;
            let values_ptr = read_u64(uaddr, 8)?;
            let capacity = read_u32(uaddr, 16)? as usize;
            let obj_id = read_u32(uaddr, 20)?;
            let obj_type = read_u32(uaddr, 24)?;
            let resolved = if obj_type == OBJ_ANY {
                obj_type_of(obj_id).unwrap_or(0)
            } else {
                obj_type
            };
            let props = props_for_obj(resolved);
            let n = props.len();
            if props_ptr != 0 && values_ptr != 0 {
                let fill = capacity.min(n);
                for i in 0..fill {
                    let pid = props[i];
                    write_u32(props_ptr, i * 4, pid)?;
                    let val = drm
                        .prop_value(obj_id, pid)
                        .unwrap_or_else(|| default_prop_value(obj_id, pid));
                    write_u64(values_ptr, i * 8, val)?;
                }
            }
            write_u32(uaddr, 16, n as u32)?;
            Ok(0)
        }

        // ── property ioctls ──────────────────────────────────────────────────
        ioctl::MODE_SETPROPERTY | ioctl::MODE_OBJ_SETPROPERTY => {
            // struct drm_mode_obj_set_property { u64 value; u32 prop_id, obj_id, obj_type; }
            let (value, prop_id, obj_id, obj_type) = if nr == ioctl::MODE_OBJ_SETPROPERTY {
                (
                    read_u64(uaddr, 0)?,
                    read_u32(uaddr, 8)?,
                    read_u32(uaddr, 12)?,
                    read_u32(uaddr, 16)?,
                )
            } else {
                // drm_mode_connector_set_property { u64 value; u32 prop_id, connector_id; }
                (
                    read_u64(uaddr, 0)?,
                    read_u32(uaddr, 8)?,
                    read_u32(uaddr, 12)?,
                    OBJ_CONNECTOR,
                )
            };
            if find_prop(prop_id).is_none() {
                return Err("EINVAL: no such property");
            }
            drm.set_prop_value(obj_id, prop_id, value);
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETPROPERTY (nr 0xaa) ─────────────────────────────
        // struct drm_mode_get_property (64 bytes):
        //   u64 values_ptr, enum_blob_ptr; u32 prop_id, flags; char name[32];
        //   u32 count_values, count_enum_blobs;
        ioctl::MODE_GETPROPERTY => {
            verify_wo(uaddr, 64)?;

            let values_ptr = read_u64(uaddr, 0)?;
            let enum_ptr = read_u64(uaddr, 8)?;
            let prop_id = read_u32(uaddr, 16)?;
            let prop = find_prop(prop_id).ok_or("ENOENT: no such property")?;
            let cap_values = read_u32(uaddr, 56)? as usize;
            let cap_enums = read_u32(uaddr, 60)? as usize;

            write_u32(uaddr, 20, prop.flags)?;
            write_name32(uaddr + 24, prop.name)?;

            // values[]: OBJECT -> valid object ids; RANGE -> [min,max]; else none.
            let vals = prop.values;
            if values_ptr != 0 {
                let fill = cap_values.min(vals.len());
                for i in 0..fill {
                    write_u64(values_ptr, i * 8, vals[i])?;
                }
            }
            write_u32(uaddr, 56, vals.len() as u32)?;

            // enum_blob[]: only for ENUM/BITMASK; BLOB reports zero.
            let is_enum =
                prop.flags & (PROP_ENUM | PROP_BITMASK) != 0 && prop.flags & PROP_BLOB == 0;
            if is_enum && enum_ptr != 0 {
                let fill = cap_enums.min(prop.enums.len());
                for i in 0..fill {
                    let (v, name) = prop.enums[i];
                    write_u64(enum_ptr, i * 40, v)?;
                    write_name32(enum_ptr + (i * 40 + 8) as u64, name)?;
                }
            }
            write_u32(uaddr, 60, if is_enum { prop.enums.len() as u32 } else { 0 })?;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_GETPROPBLOB (nr 0xac) ─────────────────────────────
        // struct drm_mode_get_blob { u32 blob_id, length; u64 data; }
        ioctl::MODE_GETPROPBLOB => {
            verify_wo(uaddr, 16)?;
            let blob_id = read_u32(uaddr, 0)?;
            let data_ptr = read_u64(uaddr, 8)?;
            let (bytes, len) = drm.get_blob(blob_id).ok_or("ENOENT: no such blob")?;
            // ponytail: BLOB dump spam killed TCG present FPS; identity is
            // enough if a future bring-up needs to re-enable the hex preview.
            write_u32(uaddr, 4, len)?;
            if data_ptr != 0 && len != 0 {
                write_bytes(data_ptr, bytes)?;
            }
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_CREATEPROPBLOB (nr 0xbd) ──────────────────────────
        // struct drm_mode_create_blob { u64 data; u32 length, blob_id; }
        ioctl::MODE_CREATEPROPBLOB => {
            verify_wo(uaddr, 16)?;
            let data_ptr = read_u64(uaddr, 0)?;
            let length = read_u32(uaddr, 8)? as usize;
            let blob_id = drm.create_blob(data_ptr, length)?;
            write_u32(uaddr, 12, blob_id)?;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_DESTROYPROPBLOB (nr 0xbe) ─────────────────────────
        // struct drm_mode_destroy_blob { u32 blob_id; }
        ioctl::MODE_DESTROYPROPBLOB => {
            let blob_id = read_u32(uaddr, 0)?;
            drm.destroy_blob(blob_id)?;
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_ADDFB / ADDFB2 / GETFB / GETFB2 / RMFB / CLOSEFB ──
        ioctl::MODE_ADDFB => {
            // struct drm_mode_fb_cmd { fb_id,w,h,pitch,bpp,depth,handle } (28)
            verify_ro(uaddr, 28)?;
            let width = read_u32(uaddr, 4)?;
            let height = read_u32(uaddr, 8)?;
            let pitch = read_u32(uaddr, 12)?;
            let bpp = read_u32(uaddr, 16)?;
            let handle = read_u32(uaddr, 24)?;
            let format = match bpp {
                32 => DrmFormat::XRGB8888,
                16 => DrmFormat::RGB565,
                _ => return Err("EINVAL: unsupported bpp"),
            };
            let fb_id = drm.create_framebuffer_ex(width, height, format, 0, handle, pitch)?;
            write_u32(uaddr, 0, fb_id)?;
            Ok(0)
        }

        ioctl::MODE_ADDFB2 => {
            // struct drm_mode_fb_cmd2 (84 bytes):
            //   u32 fb_id,width,height,pixel_format,flags;
            //   u32 handles[4], pitches[4], offsets[4], modifier[4];
            verify_ro(uaddr, 84)?;
            let width = read_u32(uaddr, 4)?;
            let height = read_u32(uaddr, 8)?;
            let pixel_format = read_u32(uaddr, 12)?;
            let flags = read_u32(uaddr, 16)?;
            if flags & 0x2 != 0 {
                // DRM_MODE_FB_MODIFIERS — we don't support modifiers
                return Err("EINVAL: modifiers unsupported");
            }
            let format =
                DrmFormat::from_fourcc(pixel_format).ok_or("EINVAL: unsupported pixel format")?;
            let handle = read_u32(uaddr, 20)?; // handles[0]
            let pitch = read_u32(uaddr, 36)?; // pitches[0]
            let fb_id = drm.create_framebuffer_ex(width, height, format, 0, handle, pitch)?;
            write_u32(uaddr, 0, fb_id)?;
            Ok(0)
        }

        ioctl::MODE_GETFB | ioctl::MODE_GETFB2 => {
            // GETFB: drm_mode_fb_cmd (28); GETFB2: drm_mode_fb_cmd2 (84)
            let is2 = nr == ioctl::MODE_GETFB2;
            let size = if is2 { 84 } else { 28 };
            verify_wo(uaddr, size)?;
            let fb_id = read_u32(uaddr, 0)?;
            let fb = drm
                .get_framebuffer(fb_id)
                .ok_or("EINVAL: framebuffer not found")?;
            if is2 {
                write_u32(uaddr, 4, fb.width)?;
                write_u32(uaddr, 8, fb.height)?;
                write_u32(uaddr, 12, fb.format.fourcc())?;
                write_u32(uaddr, 16, 0)?; // flags
                // handles[4] @20, pitches[4] @36, offsets[4] @52, modifier[4] @68
                write_u32(uaddr, 20, fb.gem_handle)?;
                write_u32(uaddr, 36, fb.pitch)?;
                // offsets[0]=0, modifier[0]=0 already zero
            } else {
                write_u32(uaddr, 4, fb.width)?;
                write_u32(uaddr, 8, fb.height)?;
                write_u32(uaddr, 12, fb.pitch)?;
                write_u32(uaddr, 16, fb.format.bytes_per_pixel() as u32 * 8)?; // bpp
                write_u32(uaddr, 20, 24)?; // depth
                write_u32(uaddr, 24, fb.gem_handle)?; // handle
            }
            Ok(0)
        }

        ioctl::MODE_RMFB => {
            let fb_id = read_u32(uaddr, 0)?;
            drm.destroy_framebuffer(fb_id)?;
            Ok(0)
        }

        ioctl::MODE_CLOSEFB => {
            let fb_id = read_u32(uaddr, 0)?;
            // CLOSEFB keeps the fb alive while in use; we just drop our ref.
            let _ = drm.destroy_framebuffer(fb_id);
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_PAGE_FLIP (nr 0xb0) ──────────────────────────────
        // struct drm_mode_crtc_page_flip {
        //   u32 crtc_id, fb_id, flags, reserved; u64 user_data; } (24 bytes)
        ioctl::MODE_PAGE_FLIP => {
            verify_ro(uaddr, 24)?;
            let crtc_id = read_u32(uaddr, 0)?;
            let fb_id = read_u32(uaddr, 4)?;
            let flags = read_u32(uaddr, 8)?;
            let user_data = read_u64(uaddr, 16)?;
            if crtc_id != CRTC_ID {
                return Err("EINVAL: unknown crtc");
            }
            drm.queue_page_flip(fb_id)?;
            if flags & 0x1 != 0 {
                // DRM_MODE_PAGE_FLIP_EVENT
                drm.queue_flip_event(user_data);
            }
            Ok(0)
        }

        // ── DRM_IOCTL_MODE_DIRTYFB (nr 0xb1) ────────────────────────────────
        // Weston pixman+shadow mutates the scanout dumb FB in place and
        // signals damage via DIRTYFB (often without a new PAGE_FLIP). Without
        // re-presenting here, BGA keeps the first flipped frame forever —
        // desktop-shell panel can appear from an early flip while later
        // client content never reaches scanout.
        ioctl::MODE_DIRTYFB => {
            // struct drm_mode_fb_dirty_cmd { u32 fb_id, flags, color, num_clips; u64 clips_ptr; }
            verify_ro(uaddr, 24)?;
            let fb_id = read_u32(uaddr, 0)?;
            if let Some(fb) = drm.get_framebuffer(fb_id).copied() {
                drm.front_buffer = Some(fb_id);
                drm.present(&fb);
            }
            Ok(0)
        }

        // ── dumb buffers ────────────────────────────────────────────────────
        ioctl::MODE_CREATE_DUMB => {
            verify_ro(uaddr, 32)?;
            let height = read_u32(uaddr, 0)?;
            let width = read_u32(uaddr, 4)?;
            let bpp = read_u32(uaddr, 8)?;
            let (handle, pitch, size) = drm.create_dumb(width, height, bpp)?;
            write_u32(uaddr, 16, handle)?;
            write_u32(uaddr, 20, pitch)?;
            write_u64(uaddr, 24, size)?;
            Ok(0)
        }

        ioctl::MODE_MAP_DUMB => {
            verify_wo(uaddr, 16)?;
            let handle = read_u32(uaddr, 0)?;
            let offset = drm.map_dumb(handle)?;
            write_u64(uaddr, 8, offset)?;
            Ok(0)
        }

        ioctl::MODE_DESTROY_DUMB => {
            let handle = read_u32(uaddr, 0)?;
            drm.destroy_dumb(handle)?;
            Ok(0)
        }

        // ── cursor ioctls: HW overlay blit onto BGA ──────────────────────────
        ioctl::MODE_CURSOR => {
            drm.handle_cursor_ioctl(uaddr, false)?;
            Ok(0)
        }
        ioctl::MODE_CURSOR2 => {
            drm.handle_cursor_ioctl(uaddr, true)?;
            Ok(0)
        }

        // ── gamma ioctls ─────────────────────────────────────────────────────
        // struct drm_mode_crtc_lut { u32 crtc_id, gamma_size; u64 red,green,blue; }
        ioctl::MODE_GETGAMMA => {
            verify_wo(uaddr, 32)?;
            write_u32(uaddr, 0, CRTC_ID)?;
            write_u32(uaddr, 4, 256)?;
            let red = read_u64(uaddr, 8)?;
            let green = read_u64(uaddr, 16)?;
            let blue = read_u64(uaddr, 24)?;
            // Zero the ramps (256 entries * u16 each)
            for ptr in [red, green, blue] {
                if ptr != 0 {
                    let zeros = [0u8; 512];
                    let _ = write_bytes(ptr, &zeros);
                }
            }
            Ok(0)
        }
        ioctl::MODE_SETGAMMA => Ok(0),

        // ── PRIME ioctls ─────────────────────────────────────────────────────
        // struct drm_prime_handle { u32 handle; u32 flags; s32 fd; }
        // We do not yet vend real dma-buf fds; fail honestly so callers fall
        // back rather than silently corrupting.
        ioctl::PRIME_HANDLE_TO_FD | ioctl::PRIME_FD_TO_HANDLE => {
            Err("EINVAL: PRIME not implemented")
        }

        // ── GEM ioctls ───────────────────────────────────────────────────────
        // Dumb buffers are not GEM objects; only CLOSE is trivially ok.
        ioctl::GEM_CLOSE => Ok(0),
        ioctl::GEM_FLINK | ioctl::GEM_OPEN | ioctl::GEM_CHANGE_HANDLE => {
            Err("EINVAL: no GEM objects")
        }

        // ── lease ioctls ─────────────────────────────────────────────────────
        // struct drm_mode_list_lessees { u32 count_lessees, pad; u64 lessees_ptr; }
        ioctl::MODE_LIST_LESSEES => {
            verify_wo(uaddr, 16)?;
            write_u32(uaddr, 0, 0)?; // count_lessees
            Ok(0)
        }
        // struct drm_mode_create_lease {
        //   u64 object_ids; u32 object_count, flags, lessee_id, fd; }
        // Aquamarine's reopenDRMNode leases the node to get a fresh fd for
        // GBM/allocator setup. We vend a dup of the calling drm fd — same
        // device, full access (lease scoping is not enforced).
        ioctl::MODE_CREATE_LEASE => {
            verify_wo(uaddr, 24)?;
            let drm_fd = ctx.args[0] as usize;
            let new_fd = ctx
                .process
                .fds
                .dup(drm_fd, None)
                .ok_or("EMFILE: no free fd for lease")?;
            write_u32(uaddr, 16, 1)?; // lessee_id
            write_u32(uaddr, 20, new_fd as u32)?; // fd
            Ok(0)
        }
        ioctl::MODE_GET_LEASE | ioctl::MODE_REVOKE_LEASE => Err("EINVAL: leases unsupported"),

        // ── DRM_IOCTL_MODE_ATOMIC (nr 0xbc) ─────────────────────────────────
        ioctl::MODE_ATOMIC => mode_atomic(uaddr, &mut drm),

        // ── DRM_IOCTL_WAIT_VBLANK (nr 0x3a) ─────────────────────────────────
        // Weston start_repaint_loop uses RELATIVE|EVENT: ioctl returns 0 and
        // weston then epoll-waits for a DRM_EVENT_VBLANK on the card fd. If we
        // never queue that event, the repaint loop hangs forever (0 presents).
        ioctl::WAIT_VBLANK => {
            // union drm_wait_vblank: request {type,sequence,signal} / reply
            // {type,sequence,tval_sec,tval_usec}. Layout is 24 bytes on LP64
            // when signal/tval are u64/s64 — we accept either 16 or 24.
            const DRM_VBLANK_EVENT: u32 = 0x0400_0000;
            verify_wo(uaddr, 16)?;
            let req_type = read_u32(uaddr, 0)?;
            let req_seq = read_u32(uaddr, 4)?;
            let user_data = read_u64(uaddr, 8).unwrap_or(0);
            let seq = if req_type & 0x1 != 0 {
                // DRM_VBLANK_RELATIVE
                drm.flip_seq = drm.flip_seq.wrapping_add(req_seq.max(1));
                drm.flip_seq
            } else {
                // ABSOLUTE or query: return the requested / current sequence
                if req_seq != 0 {
                    drm.flip_seq = req_seq;
                } else {
                    drm.flip_seq = drm.flip_seq.wrapping_add(1);
                }
                drm.flip_seq
            };
            if req_type & DRM_VBLANK_EVENT != 0 {
                // Immediate synthetic vblank: clients that arm RELATIVE|EVENT
                // then epoll-wait would hang forever without a queued drm_event.
                drm.queue_vblank_event(user_data);
            }
            let ms = crate::timer::uptime_ms();
            write_u32(uaddr, 0, req_type)?;
            write_u32(uaddr, 4, seq)?;
            // reply.tval_sec / tval_usec — kernel uses long (s64 on LP64)
            write_u64(uaddr, 8, (ms / 1000) as u64)?;
            // Some ABIs pack usec at +16; write both common slots.
            let _ = write_u64(uaddr, 16, ((ms % 1000) * 1000) as u64);
            Ok(0)
        }

        // ── syncobj: unsupported ─────────────────────────────────────────────
        ioctl::SYNCOBJ_CREATE
        | ioctl::SYNCOBJ_DESTROY
        | ioctl::SYNCOBJ_HANDLE_TO_FD
        | ioctl::SYNCOBJ_FD_TO_HANDLE
        | ioctl::SYNCOBJ_WAIT
        | ioctl::SYNCOBJ_SIGNAL
        | ioctl::SYNCOBJ_RESET => Err("EINVAL: syncobj unsupported"),

        // ── misc ─────────────────────────────────────────────────────────────
        ioctl::SET_CLIENT_NAME => Ok(0),
        _ => {
            println!(
                "[DRM Gateway] Unhandled ioctl 0x{:08x} (nr 0x{:02x})",
                cmd32,
                nr & 0xff
            );
            Err("ENOTTY: unhandled DRM ioctl")
        }
    }
}

/// Initialize DRM device
pub fn init() {
    println!(" ~ DRM/KMS (Microkernel Gateway) ........ ready");
}
