//! ZiqaKernel User API — the single source of truth for kernel↔userspace ABI.
//!
//! Every struct, constant, and syscall number that crosses the kernel/userspace
//! boundary lives here.  The kernel-side dispatch and all userspace wrappers
//! derive from this file — never hand-edit copies.
//!
//! ABI contract versioning:
//!   - Bump `ZIQA_ABI_VERSION` when a published struct layout or syscall
//!     number changes (breaking change).
//!   - A new syscall *number* can be added without a version bump as long as
//!     existing numbers keep their meaning.
//!   - When `ZIQA_ABI_VERSION` changes, all userspace binaries must be
//!     recompiled against this header.
//!
//! # Guideline
//!
//! - All structs `#[repr(C)]` — no Rust layout guarantees.
//! - All enums are `#[repr(u32)]` or explicit integer — match the wire format.
//! - No `bool` in shared structs — use `u32` (0/1).
//! - Constants use `pub const` or `pub const fn` — no `static`.


// ═══════════════════════════════════════════════════════════════════════════════
// ABI contract
// ═══════════════════════════════════════════════════════════════════════════════

/// Bump when a struct layout or published syscall number changes.
pub const ZIQA_ABI_VERSION: u32 = 1;

// ═══════════════════════════════════════════════════════════════════════════════
// Syscall numbers
// ═══════════════════════════════════════════════════════════════════════════════
//
// Ranges:
//   0x0000–0x00FF   Linux-compatible (shared with Linux ABI plugin)
//   0x0200–0x02FF   Memory / SHM
//   0x0400–0x04FF   Display & input
//   0x0500–0x05FF   GUI / compositor
//   1000–1999       Capability-based resource I/O
//   1020–1099       IPC channels
//   1030–1099       Device access
//   2000–2999       Signal handling
//
// Numbers below 0x1000 may be reassigned in future ABI versions.

// ── Memory / SHM (0x0200–0x02FF) ─────────────────────────────────────────

pub const ZIQA_SHM_CREATE: u64 = 0x0200;
pub const ZIQA_SHM_MAP:    u64 = 0x0201;
pub const ZIQA_SHM_UNMAP:  u64 = 0x0202;

// ── Display & input (0x0400–0x04FF) ──────────────────────────────────────

pub const ZIQA_DISPLAY_INFO:    u64 = 0x0400;
pub const ZIQA_DISPLAY_MAP_FB:  u64 = 0x0401;
pub const ZIQA_INPUT_READ:      u64 = 0x0411;
pub const ZIQA_INPUT_WAIT_SEQ:  u64 = 0x0412;

// ── GUI / compositor (0x0500–0x05FF) ─────────────────────────────────────

/// Send a GUI message (surface damage, window op, etc.).
pub const ZIQA_GUI_CALL:               u64 = 0x0500;
/// Create the compositor event ring (one per compositor lifetime).
pub const ZIQA_COMPOSITOR_RING_CREATE: u64 = 0x0510;
/// Block until new events arrive in the compositor ring.
pub const ZIQA_COMPOSITOR_RING_WAIT:   u64 = 0x0511;

// ── Capability resource I/O (1000–1999) ───────────────────────────────────

pub const ZIQA_CAP_REQUEST:   u64 = 1000;
pub const ZIQA_CAP_READ:      u64 = 1001;
pub const ZIQA_CAP_WRITE:     u64 = 1002;
pub const ZIQA_CAP_CLOSE:     u64 = 1003;
pub const ZIQA_CAP_SEEK:      u64 = 1004;
pub const ZIQA_CAP_REVOKE:    u64 = 1005;

/// Close by file descriptor.
pub const ZIQA_CLOSE_BY_FD:           u64 = 0;
/// Close by capability id.
pub const ZIQA_CLOSE_BY_CAPABILITY:   u64 = 1;

// ── IPC channels (1020–1099) ──────────────────────────────────────────────

pub const ZIQA_IPC_CREATE:  u64 = 1020;
pub const ZIQA_IPC_SEND:    u64 = 1021;
pub const ZIQA_IPC_RECV:    u64 = 1022;

// ── Device access (1030–1099) ─────────────────────────────────────────────

pub const ZIQA_DEV_PORT_IN:       u64 = 1031;
pub const ZIQA_DEV_PORT_OUT:      u64 = 1032;
pub const ZIQA_DEV_MAP:           u64 = 1033;
pub const ZIQA_DEV_IRQ_WAIT:      u64 = 1034;
pub const ZIQA_DEV_PCI_FIND:      u64 = 1035;
pub const ZIQA_DEV_PCI_BAR:       u64 = 1036;
pub const ZIQA_DEV_PCI_IRQ:       u64 = 1037;
pub const ZIQA_DEV_VIRT_TO_PHYS:  u64 = 1038;
pub const ZIQA_DEV_GET_GPU_CHAN:  u64 = 1040;

// ── Signal handling (2000–2999) ───────────────────────────────────────────

pub const ZIQA_SIG_SETACTION:  u64 = 2000;
pub const ZIQA_SIG_GETMASK:    u64 = 2001;
pub const ZIQA_SIG_SETMASK:    u64 = 2002;
pub const ZIQA_SIG_KILL:       u64 = 2003;
pub const ZIQA_SIG_PAUSE:      u64 = 2004;

// ── Linux-compatible syscall numbers (re-declared for convenience) ────────
// The kernel's Linux ABI plugin handles these; Ziqa-native userspace programs
// can call them when the syscall number is shared.

pub mod linux_compat {
    pub const EXIT:             u64 = 60;
    pub const WRITE:            u64 = 1;
    pub const NANOSLEEP:        u64 = 35;
    pub const CLOCK_NANOSLEEP:  u64 = 230;
    pub const SCHED_YIELD:      u64 = 24;
}

// ═══════════════════════════════════════════════════════════════════════════════
// Error codes (POSIX-style errno)
// ═══════════════════════════════════════════════════════════════════════════════

pub const EPERM:   i32 = 1;
pub const ENOENT:  i32 = 2;
pub const ESRCH:   i32 = 3;
pub const EINTR:   i32 = 4;
pub const EIO:     i32 = 5;
pub const ENXIO:   i32 = 6;
pub const E2BIG:   i32 = 7;
pub const EBADF:   i32 = 9;
pub const EAGAIN:  i32 = 11;
pub const ENOMEM:  i32 = 12;
pub const EFAULT:  i32 = 14;
pub const EBUSY:   i32 = 16;
pub const EEXIST:  i32 = 17;
pub const ENODEV:  i32 = 19;
pub const ENOTDIR: i32 = 20;
pub const EISDIR:  i32 = 21;
pub const EINVAL:  i32 = 22;
pub const ENFILE:  i32 = 23;
pub const EMFILE:  i32 = 24;
pub const ENOTTY:  i32 = 25;
pub const EFBIG:   i32 = 27;
pub const ENOSPC:  i32 = 28;
pub const ESPIPE:  i32 = 29;
pub const EROFS:   i32 = 30;
pub const EMLINK:  i32 = 31;
pub const EPIPE:   i32 = 32;
pub const ENAMETOOLONG: i32 = 36;
pub const ENOSYS:  i32 = 38;

/// Convert a raw syscall return value to `Result<u64, i32>`.
/// Used by init / crt0 code before the full error machinery is available.
#[inline]
pub fn raw_result(ret: u64) -> Result<u64, i32> {
    let signed = ret as i64;
    if signed < 0 && signed >= -4096 {
        Err((-signed) as i32)
    } else {
        Ok(ret)
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Display / framebuffer
// ═══════════════════════════════════════════════════════════════════════════════

/// Display info contract v1 — returned by `ZIQA_DISPLAY_INFO`.
///
/// The kernel writes this into a user-supplied buffer.  Userspace must
/// zero-initialise the struct before calling so the version field is
/// honoured for future contract extensions.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ZiqaDisplayInfo {
    /// Set to `ZIQA_DISPLAY_CONTRACT_V1` before calling.  Kernel uses this
    /// to determine which fields are valid on return.
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bpp: u32,
    pub pixel_format: u32,
    pub fb_size: u64,
}

pub const ZIQA_DISPLAY_CONTRACT_V1: u32 = 1;
pub const ZIQA_PIXEL_FORMAT_XRGB8888: u32 = 0;

// ═══════════════════════════════════════════════════════════════════════════════
// SMER — Shared Memory Event Ring
// ═══════════════════════════════════════════════════════════════════════════════

/// Maximum inline data payload per compositor ring event (bytes).
pub const ZIQA_RING_MAX_EVENT_DATA: usize = 48;

/// Number of event slots in the compositor ring (63 × 64 + 64 header = 4096).
pub const ZIQA_RING_CAP: usize = 63;

/// Compositor event kinds pushed into the ring by the kernel.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZiqaEventKind {
    Input  = 0,
    GuiMsg = 1,
    Vsync  = 2,
    Timer  = 3,
}

/// A single compositor ring event slot — exactly 64 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ZiqaCompositorEvent {
    /// One of `ZiqaEventKind`.
    pub kind: u32,
    /// Flags (reserved, set to 0).
    pub flags: u32,
    /// Monotonically increasing sequence number.  0 means the slot is free.
    pub seq: u64,
    /// Inline event payload.  Cast to the appropriate struct based on `kind`.
    pub data: [u8; ZIQA_RING_MAX_EVENT_DATA],
}

/// Shared memory event ring — matches kernel `EventRing` layout.
///
/// The compositor maps a single 4 KiB page containing this ring.
/// All atomics are acquire/release (SPSC: single producer, single consumer).
#[repr(C)]
pub struct ZiqaEventRing {
    /// Written by kernel (producer): index of next slot to write.
    pub head: u64,
    /// Written by compositor (consumer): index of next slot to read.
    pub tail: u64,
    _pad: [u8; 48],
    pub slots: [ZiqaCompositorEvent; ZIQA_RING_CAP],
}

// Verify ring fits one 4 KiB page.
const _: () = assert!(core::mem::size_of::<ZiqaEventRing>() == 4096);

// ═══════════════════════════════════════════════════════════════════════════════
// Input events
// ═══════════════════════════════════════════════════════════════════════════════

/// Input event structure — packed, 24 bytes (same layout as `orbclient::Event`).
///
/// The kernel writes these directly into the compositor ring's `data` field
/// when `kind == Input`.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
pub struct ZiqaInputEvent {
    /// Event code from the Ziqa input protocol (mouse move, key down, etc.).
    pub code: i64,
    /// First parameter (x coordinate, key scancode, etc.).
    pub a: i64,
    /// Second parameter (y coordinate, Unicode point, etc.).
    pub b: i64,
}

const _: () = assert!(core::mem::size_of::<ZiqaInputEvent>() == 24);

// ═══════════════════════════════════════════════════════════════════════════════
// GUI / compositor protocol
// ═══════════════════════════════════════════════════════════════════════════════

/// GUI message opcodes — passed as the first byte of a `ZIQA_GUI_CALL` payload.
///
/// These match the Redox `orbital::Opcode` range but are re-declared here so
/// that Ziqa-native compositor clients don't depend on the Redox scheme crate.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZiqaGuiOpcode {
    CreateSurface   = 0,
    DestroySurface  = 1,
    DamageSurface   = 2,
    MoveSurface     = 3,
    ResizeSurface   = 4,
    SetCursor       = 5,
    MoveCursor      = 6,
    GetDisplayInfo  = 7,
    Ack             = 8,
    Flush           = 9,
    // Future opcodes appended here; never renumber existing ones.
}

/// Maximum GUI message payload (excludes the 1-byte opcode header).
pub const ZIQA_GUI_MAX_MSG: usize = 1024;

/// A GUI message sent via `ZIQA_GUI_CALL`.
pub type ZiqaGuiMsg = [u8; ZIQA_GUI_MAX_MSG];
