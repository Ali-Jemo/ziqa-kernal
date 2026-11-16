//! `zdp:` / `ziqa_display:` scheme — native Ziqa Display Protocol sessions.
//!
//! Experimental scheme-native display protocol; not a Wayland implementation.
//!
//! Open `zdp:session` or `ziqa_display:session` and exchange framed ZDP records.
//! Opening a session requires the `IpcChannel` capability: a display session is a
//! channel to the compositor, so filesystem rights alone do not grant one.
//! Surface IDs are session-local. Input is delivered only to the session owning
//! the targeted surface, through a shared 256-event queue with a 32-event
//! per-surface quota. Surface creation acknowledges IPC enqueue, not rendering.
//! Buffer Leases are validated then copied into compositor-owned storage; the
//! client address space and frames are never retained. Release ends the claim on
//! the client's frames while the last copied frame remains displayed.
//! Commit replies acknowledge queueing; PresentAck arrives only after a compositor
//! frame is actually presented. `SurfaceSetRole` and `SceneHint` are translated
//! into the compositor's window-kind model, which drives shadow, stacking and
//! fullscreen behaviour and repaints the surface on change. No Wayland wire
//! protocol, DMA-BUF import, or guarantee of a working desktop/application stack.

use alloc::collections::{BTreeMap, VecDeque};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use spin::Mutex;

use crate::abi::AbiError;
use crate::ipc::gui::{self, OpCode};
use crate::ipc::zdp::*;
use crate::process::Pid;
use crate::scheme::{Scheme, SchemeResult};

const COMPOSITOR_CHAN: u32 = 3;

/// The compositor publishes targeted input here; session reads remove only events
/// belonging to their live surfaces. Oldest events are dropped on overflow.
static ZDP_SEAT_QUEUE: Mutex<VecDeque<ZdpSeatEvent>> = Mutex::new(VecDeque::new());
const ZDP_SEAT_QUEUE_MAX: usize = 256;
const MAX_OUTBOX: usize = 16 * 1024;
const MAX_REPLY: usize = ZdpHeader::SIZE + 200;
const MAX_SESSIONS: usize = 64;
const MAX_SURFACES_PER_SESSION: usize = 64;
const ZDP_CAPS: u16 = 0x007E;
// Both scheme aliases share the compositor's surface-ID namespace.
static NEXT_ZDP_SURFACE: AtomicU32 = AtomicU32::new(0x5A40_0000);
/// Incremented by the compositor only after a frame reaches the framebuffer.
static ZDP_FRAMES_PRESENTED: AtomicU32 = AtomicU32::new(1);
/// Per-surface refresh record: (epoch, frame counter at copy time).
static ZDP_SURFACE_EPOCH: Mutex<BTreeMap<u32, (u32, u32)>> = Mutex::new(BTreeMap::new());
static NEXT_ZDP_EPOCH: AtomicU32 = AtomicU32::new(1);

/// Called by the compositor immediately after compositor-owned pixels for
/// `global_surface_id` have been replaced from a validated client buffer.
pub fn note_buffer_refreshed(global_surface_id: u32) {
    let epoch = NEXT_ZDP_EPOCH.fetch_add(1, Ordering::Relaxed);
    let frame = ZDP_FRAMES_PRESENTED.load(Ordering::Relaxed);
    ZDP_SURFACE_EPOCH
        .lock()
        .insert(global_surface_id, (epoch, frame));
}

fn refresh_state(global_surface_id: u32) -> (u32, u32) {
    ZDP_SURFACE_EPOCH
        .lock()
        .get(&global_surface_id)
        .copied()
        .unwrap_or((0, 0))
}

/// Called by the compositor at its real presentation boundary.
pub fn note_frame_presented() {
    ZDP_FRAMES_PRESENTED.fetch_add(1, Ordering::Relaxed);
}
// Published surfaces route compositor input to their owning scheme handle.
static ZDP_SURFACE_OWNERS: Mutex<BTreeMap<u32, (&'static str, usize)>> =
    Mutex::new(BTreeMap::new());

/// Push targeted input; per-surface overflow drops that surface's oldest event.
pub fn push_seat_event(ev: ZdpSeatEvent) {
    let owners = ZDP_SURFACE_OWNERS.lock();
    let Some((scheme, handle)) = owners.get(&ev.global_surface_id).copied() else {
        return;
    };
    let mut q = ZDP_SEAT_QUEUE.lock();
    // ponytail: per-surface quota prevents one busy surface evicting another's
    // input; oldest matching event is dropped when that surface is over quota.
    const PER_SURFACE_MAX: usize = 32;
    if q.iter()
        .filter(|item| item.global_surface_id == ev.global_surface_id)
        .count()
        >= PER_SURFACE_MAX
    {
        if let Some(index) = q
            .iter()
            .position(|item| item.global_surface_id == ev.global_surface_id)
        {
            q.remove(index);
        }
    } else if q.len() >= ZDP_SEAT_QUEUE_MAX {
        return;
    }
    let notify = !q
        .iter()
        .any(|item| item.global_surface_id == ev.global_surface_id);
    q.push_back(ev);
    drop(q);
    drop(owners);
    if notify {
        crate::event::trigger(scheme, handle as u64, crate::event::EVENT_READ);
    }
}

/// Per-session state. `surface_map` translates client-local surface ids to
/// compositor-global ids so sessions don't collide.
struct ZdpSession {
    _pid: Pid,
    scheme_name: &'static str,
    surface_map: BTreeMap<u32, u32>, // client_id -> compositor global id
    surface_sizes: BTreeMap<u32, (u32, u32)>,
    /// Commits awaiting a real frame present: (client surface, seq, frame-before, global id, epoch).
    pending_presents: VecDeque<(u32, u32, u32, u32, u32)>,
    outbox: VecDeque<u8>, // framed responses/events
}

impl ZdpSession {
    fn new(pid: Pid) -> Self {
        Self {
            _pid: pid,
            scheme_name: "zdp",
            surface_map: BTreeMap::new(),
            surface_sizes: BTreeMap::new(),
            pending_presents: VecDeque::new(),
            outbox: VecDeque::new(),
        }
    }
    fn check_owner(&self, caller: Pid) -> SchemeResult<()> {
        if caller == self._pid {
            Ok(())
        } else {
            Err(AbiError::PermissionDenied)
        }
    }
    fn push_msg(&mut self, kind: ZdpKind, seq: u32, payload: &[u8]) {
        let h = ZdpHeader::new(kind, payload.len(), seq);
        let mut hdr = [0u8; ZdpHeader::SIZE];
        let _ = h.write_to(&mut hdr);
        self.outbox.extend(hdr.iter().copied());
        self.outbox.extend(payload.iter().copied());
    }
    fn push_ack(&mut self, seq: u32) {
        self.push_msg(ZdpKind::Ack, seq, &[]);
    }
    fn push_err(&mut self, seq: u32, msg: &str) {
        let b = msg.as_bytes();
        let n = b.len().min(200);
        self.push_msg(ZdpKind::Error, seq, &b[..n]);
    }
}

pub struct DisplayScheme {
    next_handle: AtomicUsize,
    sessions: Mutex<BTreeMap<usize, ZdpSession>>,
}

impl DisplayScheme {
    pub const fn new() -> Self {
        Self {
            next_handle: AtomicUsize::new(1),
            sessions: Mutex::new(BTreeMap::new()),
        }
    }
    fn current_pid() -> SchemeResult<Pid> {
        crate::process::scheduler::SCHEDULER
            .current_pid()
            .ok_or(AbiError::PermissionDenied)
    }
    fn send_compositor(op: OpCode, payload: &[u8]) -> Result<(), crate::ipc::IpcError> {
        let mut buf = [0u8; 256];
        buf[0] = op as u8;
        let n = payload.len().min(255);
        buf[1..1 + n].copy_from_slice(&payload[..n]);
        crate::ipc::send(COMPOSITOR_CHAN, Pid(0), &buf[..1 + n])
    }
    fn map_surface(
        &self,
        sessions: &mut BTreeMap<usize, ZdpSession>,
        handle: usize,
        client_id: u32,
    ) -> Option<u32> {
        let s = sessions.get_mut(&handle)?;
        if let Some(&g) = s.surface_map.get(&client_id) {
            return Some(g);
        }
        if s.surface_map.len() >= MAX_SURFACES_PER_SESSION {
            return None;
        }
        let g = NEXT_ZDP_SURFACE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                next.checked_add(1)
            })
            .ok()?;
        s.surface_map.insert(client_id, g);
        Some(g)
    }
    fn get_global(
        sessions: &BTreeMap<usize, ZdpSession>,
        handle: usize,
        client_id: u32,
    ) -> Option<u32> {
        sessions.get(&handle)?.surface_map.get(&client_id).copied()
    }

    fn drain_seat_events_into(s: &mut ZdpSession) {
        let presented = ZDP_FRAMES_PRESENTED.load(Ordering::Relaxed);
        while let Some(&(client_id, seq, _submitted_frame, gid, _epoch)) =
            s.pending_presents.front()
        {
            let (current_epoch, refresh_frame) = refresh_state(gid);
            // The refresh records the frame counter at copy time. Once a later
            // frame has presented, these pixels reached the framebuffer.
            if current_epoch == 0 || presented <= refresh_frame {
                break;
            }
            if s.outbox.len() > MAX_OUTBOX - MAX_REPLY {
                break;
            }
            s.pending_presents.pop_front();
            let payload = ZdpPresentAck {
                present_id: seq,
                _reserved: client_id,
            };
            let mut bytes = [0u8; core::mem::size_of::<ZdpPresentAck>()];
            let _ = write_pod(&payload, &mut bytes);
            s.push_msg(ZdpKind::PresentAck, seq, &bytes);
        }
        let mut q = ZDP_SEAT_QUEUE.lock();
        // Keep other clients' input queued. Surface IDs are unique across both aliases.
        let mut i = 0;
        while i < q.len()
            && s.outbox.len() <= MAX_OUTBOX - MAX_REPLY - ZdpHeader::SIZE - ZdpSeatEvent::WIRE_SIZE
        {
            let client_id = s.surface_map.iter().find_map(|(&client, &global)| {
                (global == q[i].global_surface_id).then_some(client)
            });
            if let Some(client_id) = client_id {
                let mut ev = q.remove(i).unwrap();
                ev.global_surface_id = client_id;
                let mut payload = [0u8; core::mem::size_of::<ZdpSeatEvent>()];
                let _ = write_pod(&ev, &mut payload);
                s.push_msg(ZdpKind::SeatEvent, 0, &payload);
            } else {
                i += 1;
            }
        }
    }

    fn handle_cmd(
        &self,
        handle: usize,
        hdr: ZdpHeader,
        payload: &[u8],
    ) -> SchemeResult<(&'static str, bool)> {
        let kind = ZdpKind::from_u16(hdr.kind).ok_or(AbiError::Other("ZDP: unknown kind"))?;
        let mut sessions = self.sessions.lock();
        let session = sessions.get(&handle).ok_or(AbiError::Other("EBADF"))?;
        if matches!(kind, ZdpKind::Hello | ZdpKind::GetCaps | ZdpKind::GetOutput)
            && !payload.is_empty()
        {
            return Err(AbiError::Other("ZDP: unexpected payload"));
        }
        #[cfg(not(test))]
        session.check_owner(Self::current_pid()?)?;
        if session.outbox.len() > MAX_OUTBOX - MAX_REPLY {
            return Err(AbiError::Other("EAGAIN"));
        }
        let scheme = session.scheme_name;
        let was_empty = session.outbox.is_empty();
        (|| {
            match kind {
                ZdpKind::Hello => {
                    if let Some(s) = sessions.get_mut(&handle) {
                        // shm-copy, damage, seat events, present ack, output
                        // query and limited kind hints. No DMA-BUF import.
                        let caps: u16 = ZDP_CAPS;
                        let mut p = [0u8; 4];
                        p[0..2].copy_from_slice(&ZDP_VERSION.to_le_bytes());
                        p[2..4].copy_from_slice(&caps.to_le_bytes());
                        s.push_msg(ZdpKind::Hello, hdr.seq, &p);
                    }
                }
                ZdpKind::GetCaps => {
                    if let Some(s) = sessions.get_mut(&handle) {
                        let caps: u16 = ZDP_CAPS;
                        let mut p = [0u8; 4];
                        p[0..2].copy_from_slice(&ZDP_VERSION.to_le_bytes());
                        p[2..4].copy_from_slice(&caps.to_le_bytes());
                        s.push_msg(ZdpKind::Caps, hdr.seq, &p);
                    }
                }
                ZdpKind::GetOutput => {
                    if let Some(s) = sessions.get_mut(&handle) {
                        let info = crate::drivers::virtio_gpu::get_fb_info()
                            .or_else(crate::drivers::framebuffer::get_bga_fb_info);
                        let Some((_addr, w, h, bpp)) = info else {
                            s.push_err(hdr.seq, "output unavailable");
                            return;
                        };
                        let out = ZdpOutputInfo {
                            output_id: 1,
                            width: w,
                            height: h,
                            refresh_mhz: 0, // unknown: neither driver reports refresh rate
                            format: if bpp == 32 { 0 } else { u32::MAX },
                            caps: 0,
                        };
                        let mut p = [0u8; core::mem::size_of::<ZdpOutputInfo>()];
                        let _ = write_pod(&out, &mut p);
                        s.push_msg(ZdpKind::OutputInfo, hdr.seq, &p);
                    }
                }
                ZdpKind::SceneHint => {
                    let hint = match read_pod::<ZdpSceneHint>(payload) {
                        Ok(hint) if hint.layer == 0 && hint.flags == 0 && hint.policy <= 2 => hint,
                        _ => {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "unsupported scene policy");
                            }
                            return;
                        }
                    };
                    let Some(gid) = Self::get_global(&sessions, handle, hint.client_surface_id)
                    else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                        return;
                    };
                    // Policy 2 selects popup decoration (no shadow), not privileged
                    // stacking or security. Layers and flags are rejected above.
                    let mut bytes = [0u8; core::mem::size_of::<gui::SetWindowKindMsg>()];
                    bytes[..4].copy_from_slice(&gid.to_ne_bytes());
                    bytes[4] = if hint.policy == 2 {
                        3
                    } else {
                        hint.policy as u8
                    };
                    let result = Self::send_compositor(OpCode::SetWindowKind, &bytes);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::SurfaceCreate => {
                    if let Ok(msg) = read_pod::<ZdpSurfaceCreate>(payload) {
                        if msg.flags != 0
                            || msg.width == 0
                            || msg.height == 0
                            || msg.width > i32::MAX as u32
                            || msg.height > i32::MAX as u32
                            || msg
                                .width
                                .checked_mul(msg.height)
                                .and_then(|n| n.checked_mul(4))
                                .is_none()
                        {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "invalid surface size");
                            }
                            return;
                        }
                        if Self::get_global(&sessions, handle, msg.client_surface_id).is_some() {
                            sessions
                                .get_mut(&handle)
                                .unwrap()
                                .push_err(hdr.seq, "surface already exists");
                            return;
                        }
                        let gid =
                            match self.map_surface(&mut sessions, handle, msg.client_surface_id) {
                                Some(g) => g,
                                None => {
                                    if let Some(s) = sessions.get_mut(&handle) {
                                        s.push_err(hdr.seq, "surface limit or ids exhausted");
                                    }
                                    return;
                                }
                            };
                        let cm = gui::CreateSurfaceMsg {
                            surface_id: gid,
                            width: msg.width,
                            height: msg.height,
                        };
                        let bytes = unsafe {
                            core::slice::from_raw_parts(
                                &cm as *const _ as *const u8,
                                core::mem::size_of::<gui::CreateSurfaceMsg>(),
                            )
                        };
                        let result = Self::send_compositor(OpCode::CreateSurface, bytes);
                        if let Some(s) = sessions.get_mut(&handle) {
                            if result.is_ok() {
                                s.surface_sizes
                                    .insert(msg.client_surface_id, (msg.width, msg.height));
                                ZDP_SURFACE_OWNERS
                                    .lock()
                                    .insert(gid, (s.scheme_name, handle));
                                s.push_ack(hdr.seq);
                            } else {
                                s.surface_map.remove(&msg.client_surface_id);
                                s.push_err(hdr.seq, "compositor unavailable");
                            }
                        }
                    } else if let Some(s) = sessions.get_mut(&handle) {
                        s.push_err(hdr.seq, "bad SurfaceCreate");
                    }
                }
                ZdpKind::BufferLease => {
                    if let Ok(msg) = read_pod::<ZdpBufferLease>(payload) {
                        if let Some(gid) =
                            Self::get_global(&sessions, handle, msg.client_surface_id)
                        {
                            let session = sessions.get(&handle).unwrap();
                            let valid = msg.format == 0
                                && session.surface_sizes.get(&msg.client_surface_id)
                                    == Some(&(msg.width, msg.height))
                                && crate::ipc::shm::SHM
                                    .lock()
                                    .validate_surface(
                                        msg.shm_id,
                                        session._pid,
                                        msg.width,
                                        msg.height,
                                        msg.stride_bytes,
                                    )
                                    .is_ok();
                            if !valid {
                                sessions
                                    .get_mut(&handle)
                                    .unwrap()
                                    .push_err(hdr.seq, "invalid buffer lease");
                                return;
                            }
                            // Copy pixels into compositor-owned storage while the
                            // SHM lock guarantees the source frames are live. No
                            // client address or frame reference crosses this call.
                            let am = gui::BufferAttachMsg {
                                surface_id: gid,
                                shm_id: msg.shm_id,
                                width: msg.width,
                                height: msg.height,
                            };
                            let bytes = unsafe {
                                core::slice::from_raw_parts(
                                    &am as *const _ as *const u8,
                                    core::mem::size_of::<gui::BufferAttachMsg>(),
                                )
                            };
                            let result = Self::send_compositor(OpCode::BufferAttach, bytes);
                            if let Some(s) = sessions.get_mut(&handle) {
                                if result.is_ok() {
                                    s.push_ack(hdr.seq);
                                } else {
                                    s.push_err(hdr.seq, "compositor unavailable");
                                }
                            }
                        } else if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                    } else if let Some(s) = sessions.get_mut(&handle) {
                        s.push_err(hdr.seq, "bad BufferLease");
                    }
                }
                ZdpKind::Damage => {
                    let msg = match read_pod::<ZdpDamage>(payload) {
                        Ok(msg) => msg,
                        Err(_) => {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "bad Damage");
                            }
                            return;
                        }
                    };
                    let Some(gid) = Self::get_global(&sessions, handle, msg.client_surface_id)
                    else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                        return;
                    };
                    // Reject overflowing rectangles before the compositor's intersection arithmetic.
                    if msg.x.checked_add(msg.width).is_none()
                        || msg.y.checked_add(msg.height).is_none()
                    {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "invalid Damage");
                        }
                        return;
                    }
                    let dm = gui::FlushMsg {
                        surface_id: gid,
                        x: msg.x,
                        y: msg.y,
                        width: msg.width,
                        height: msg.height,
                    };
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &dm as *const _ as *const u8,
                            core::mem::size_of::<gui::FlushMsg>(),
                        )
                    };
                    let result = Self::send_compositor(OpCode::Flush, bytes);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::Commit => {
                    let surface = read_pod::<ZdpSurfaceId>(payload).ok().and_then(|msg| {
                        let gid = Self::get_global(&sessions, handle, msg.client_surface_id)?;
                        let size = sessions
                            .get(&handle)?
                            .surface_sizes
                            .get(&msg.client_surface_id)
                            .copied()?;
                        Some((msg.client_surface_id, gid, size))
                    });
                    let Some((client_id, gid, (width, height))) = surface else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "invalid commit surface");
                        }
                        return;
                    };
                    let dm = gui::FlushMsg {
                        surface_id: gid,
                        x: 0,
                        y: 0,
                        width,
                        height,
                    };
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &dm as *const _ as *const u8,
                            core::mem::size_of::<gui::FlushMsg>(),
                        )
                    };
                    let epoch = refresh_state(gid).0;
                    let result = Self::send_compositor(OpCode::Flush, bytes);
                    let after_send = ZDP_FRAMES_PRESENTED.load(Ordering::Relaxed);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            if s.pending_presents.len() < 32 {
                                s.pending_presents
                                    .push_back((client_id, hdr.seq, after_send, gid, epoch));
                            }
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::SetPosition => {
                    if let Ok(msg) = read_pod::<ZdpRectI32>(payload) {
                        if let Some(gid) =
                            Self::get_global(&sessions, handle, msg.client_surface_id)
                        {
                            let valid = sessions
                                .get(&handle)
                                .and_then(|s| s.surface_sizes.get(&msg.client_surface_id))
                                .is_some_and(|&(w, h)| {
                                    i32::try_from(w)
                                        .ok()
                                        .and_then(|w| msg.x.checked_add(w))
                                        .is_some()
                                        && i32::try_from(h)
                                            .ok()
                                            .and_then(|h| msg.y.checked_add(h))
                                            .is_some()
                                });
                            if !valid {
                                if let Some(s) = sessions.get_mut(&handle) {
                                    s.push_err(hdr.seq, "invalid position");
                                }
                                return;
                            }
                            let pm = gui::SetPositionMsg {
                                surface_id: gid,
                                x: msg.x,
                                y: msg.y,
                            };
                            let bytes = unsafe {
                                core::slice::from_raw_parts(
                                    &pm as *const _ as *const u8,
                                    core::mem::size_of::<gui::SetPositionMsg>(),
                                )
                            };
                            let result = Self::send_compositor(OpCode::SetPosition, bytes);
                            if let Some(s) = sessions.get_mut(&handle) {
                                if result.is_ok() {
                                    s.push_ack(hdr.seq);
                                } else {
                                    s.push_err(hdr.seq, "compositor unavailable");
                                }
                            }
                        } else if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                    } else if let Some(s) = sessions.get_mut(&handle) {
                        s.push_err(hdr.seq, "bad SetPosition");
                    }
                }
                ZdpKind::SetSize => {
                    if let Ok(msg) = read_pod::<ZdpRectI32>(payload) {
                        if msg.w == 0
                            || msg.h == 0
                            || msg.w > i32::MAX as u32
                            || msg.h > i32::MAX as u32
                            || msg
                                .w
                                .checked_mul(msg.h)
                                .and_then(|n| n.checked_mul(4))
                                .is_none()
                        {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "invalid surface size");
                            }
                            return;
                        }
                        if let Some(gid) =
                            Self::get_global(&sessions, handle, msg.client_surface_id)
                        {
                            let rm = gui::ResizeMsg {
                                surface_id: gid,
                                width: msg.w,
                                height: msg.h,
                            };
                            let bytes = unsafe {
                                core::slice::from_raw_parts(
                                    &rm as *const _ as *const u8,
                                    core::mem::size_of::<gui::ResizeMsg>(),
                                )
                            };
                            let result = Self::send_compositor(OpCode::Resize, bytes);
                            if let Some(s) = sessions.get_mut(&handle) {
                                if result.is_ok() {
                                    s.surface_sizes
                                        .insert(msg.client_surface_id, (msg.w, msg.h));
                                    s.push_ack(hdr.seq);
                                } else {
                                    s.push_err(hdr.seq, "compositor unavailable");
                                }
                            }
                        } else if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                    } else if let Some(s) = sessions.get_mut(&handle) {
                        s.push_err(hdr.seq, "bad SetSize");
                    }
                }
                ZdpKind::SurfaceDestroy => {
                    let msg = match read_pod::<ZdpSurfaceId>(payload) {
                        Ok(msg) => msg,
                        Err(_) => {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "bad SurfaceDestroy");
                            }
                            return;
                        }
                    };
                    let Some(gid) = Self::get_global(&sessions, handle, msg.client_surface_id)
                    else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                        return;
                    };
                    let dm = gui::DestroySurfaceMsg { surface_id: gid };
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &dm as *const _ as *const u8,
                            core::mem::size_of::<gui::DestroySurfaceMsg>(),
                        )
                    };
                    let result = Self::send_compositor(OpCode::DestroySurface, bytes);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            s.surface_sizes.remove(&msg.client_surface_id);
                            s.surface_map.remove(&msg.client_surface_id);
                            ZDP_SURFACE_OWNERS.lock().remove(&gid);
                            ZDP_SEAT_QUEUE
                                .lock()
                                .retain(|ev| ev.global_surface_id != gid);
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::SurfaceSetRole => {
                    let msg = match read_pod::<ZdpRole>(payload) {
                        Ok(msg) if msg.role <= 3 => msg,
                        _ => {
                            if let Some(s) = sessions.get_mut(&handle) {
                                s.push_err(hdr.seq, "invalid role");
                            }
                            return;
                        }
                    };
                    let Some(gid) = Self::get_global(&sessions, handle, msg.client_surface_id)
                    else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                        return;
                    };
                    // Include the compositor message's trailing padding, initialized to zero.
                    let mut bytes = [0u8; core::mem::size_of::<gui::SetWindowKindMsg>()];
                    bytes[..4].copy_from_slice(&gid.to_ne_bytes());
                    bytes[4] = msg.role as u8;
                    let result = Self::send_compositor(OpCode::SetWindowKind, &bytes);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::BufferRelease => {
                    let Some(msg) = read_pod::<ZdpSurfaceId>(payload).ok() else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "bad BufferRelease");
                        }
                        return;
                    };
                    let gid = Self::get_global(&sessions, handle, msg.client_surface_id);
                    let Some(gid) = gid else {
                        if let Some(s) = sessions.get_mut(&handle) {
                            s.push_err(hdr.seq, "unknown surface");
                        }
                        return;
                    };
                    // Release ends the lease claim. Already-copied compositor
                    // pixels stay until replacement or surface destruction.
                    let dm = gui::BufferAttachMsg {
                        surface_id: gid,
                        shm_id: 0,
                        width: 0,
                        height: 0,
                    };
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &dm as *const _ as *const u8,
                            core::mem::size_of::<gui::BufferAttachMsg>(),
                        )
                    };
                    let result = Self::send_compositor(OpCode::BufferAttach, bytes);
                    if let Some(s) = sessions.get_mut(&handle) {
                        if result.is_ok() {
                            s.push_ack(hdr.seq);
                        } else {
                            s.push_err(hdr.seq, "compositor unavailable");
                        }
                    }
                }
                ZdpKind::PresentAck
                | ZdpKind::Ack
                | ZdpKind::Error
                | ZdpKind::Caps
                | ZdpKind::OutputInfo
                | ZdpKind::SeatEvent
                | ZdpKind::Focus => {
                    if let Some(s) = sessions.get_mut(&handle) {
                        s.push_err(hdr.seq, "server->client kind");
                    }
                }
            }
        })();
        let ready = was_empty && sessions.get(&handle).is_some_and(|s| !s.outbox.is_empty());
        Ok((scheme, ready))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CHANNEL_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn session_handle_requires_owner() {
        let session = ZdpSession::new(Pid(7));
        assert!(session.check_owner(Pid(7)).is_ok());
        assert!(matches!(
            session.check_owner(Pid(8)),
            Err(AbiError::PermissionDenied)
        ));
        assert!(matches!(
            session.check_owner(Pid(0)),
            Err(AbiError::PermissionDenied)
        ));
    }

    #[test]
    fn unread_replies_apply_backpressure() {
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        let mut frame = [0u8; ZdpHeader::SIZE];
        ZdpHeader::new(ZdpKind::GetCaps, 0, 1)
            .write_to(&mut frame)
            .unwrap();
        let mut accepted = 0;
        while scheme.write(1, &frame).is_ok() {
            accepted += 1;
            assert!(accepted < 2000);
        }
        assert!(accepted > 1);
        assert!(scheme.sessions.lock().get(&1).unwrap().outbox.len() <= MAX_OUTBOX);
        let mut reply = [0u8; 1024];
        scheme.read(1, &mut reply).unwrap();
        assert!(scheme.write(1, &frame).is_ok());
    }

    #[test]
    fn surface_creation_requires_successful_compositor_enqueue() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        let create = ZdpSurfaceCreate {
            client_surface_id: 7,
            width: 2,
            height: 2,
            flags: 0,
        };
        let mut frame = [0u8; ZdpHeader::SIZE + core::mem::size_of::<ZdpSurfaceCreate>()];
        ZdpHeader::new(
            ZdpKind::SurfaceCreate,
            core::mem::size_of::<ZdpSurfaceCreate>(),
            9,
        )
        .write_to(&mut frame)
        .unwrap();
        write_pod(&create, &mut frame[ZdpHeader::SIZE..]).unwrap();
        scheme.write(1, &frame).unwrap();
        let mut reply = [0u8; 256];
        let n = scheme.read(1, &mut reply).unwrap();
        assert_eq!(
            ZdpHeader::parse(&reply[..n]).unwrap().kind,
            ZdpKind::Error as u16
        );
        assert!(
            scheme
                .sessions
                .lock()
                .get(&1)
                .unwrap()
                .surface_map
                .is_empty()
        );
    }

    #[test]
    fn accepted_surface_reaches_compositor_channel() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let channel = alloc::sync::Arc::new(crate::ipc::Channel::new());
        crate::ipc::register_channel(COMPOSITOR_CHAN as usize, channel);
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        let create = ZdpSurfaceCreate {
            client_surface_id: 7,
            width: 2,
            height: 2,
            flags: 0,
        };
        let mut frame = [0u8; ZdpHeader::SIZE + core::mem::size_of::<ZdpSurfaceCreate>()];
        ZdpHeader::new(
            ZdpKind::SurfaceCreate,
            core::mem::size_of::<ZdpSurfaceCreate>(),
            9,
        )
        .write_to(&mut frame)
        .unwrap();
        write_pod(&create, &mut frame[ZdpHeader::SIZE..]).unwrap();
        scheme.write(1, &frame).unwrap();
        let msg = crate::ipc::recv(COMPOSITOR_CHAN).unwrap();
        assert_eq!(msg.data[0], OpCode::CreateSurface as u8);
        assert_eq!(msg.len, 13);
        let surface_id = u32::from_ne_bytes(msg.data[1..5].try_into().unwrap());
        let width = u32::from_ne_bytes(msg.data[5..9].try_into().unwrap());
        let height = u32::from_ne_bytes(msg.data[9..13].try_into().unwrap());
        assert_eq!((width, height), (2, 2));
        assert_eq!(
            scheme.sessions.lock().get(&1).unwrap().surface_map.get(&7),
            Some(&surface_id)
        );
        let mut reply = [0u8; 64];
        let n = scheme.read(1, &mut reply).unwrap();
        let header = ZdpHeader::parse(&reply[..n]).unwrap();
        assert_eq!((header.kind, header.seq), (ZdpKind::Ack as u16, 9));
        let hint = ZdpSceneHint {
            client_surface_id: 7,
            layer: 0,
            policy: 2,
            flags: 0,
        };
        let mut scene = [0u8; ZdpHeader::SIZE + ZdpSceneHint::WIRE_SIZE];
        ZdpHeader::new(ZdpKind::SceneHint, ZdpSceneHint::WIRE_SIZE, 11)
            .write_to(&mut scene)
            .unwrap();
        write_pod(&hint, &mut scene[ZdpHeader::SIZE..]).unwrap();
        scheme.write(1, &scene).unwrap();
        let scene_msg = crate::ipc::recv(COMPOSITOR_CHAN).unwrap();
        assert_eq!(
            (scene_msg.data[0], scene_msg.data[5]),
            (OpCode::SetWindowKind as u8, 3)
        );
        let n = scheme.read(1, &mut reply).unwrap();
        assert_eq!(
            ZdpHeader::parse(&reply[..n]).unwrap().kind,
            ZdpKind::Ack as u16
        );
        let mut commit = [0u8; ZdpHeader::SIZE + 4];
        ZdpHeader::new(ZdpKind::Commit, 4, 10)
            .write_to(&mut commit)
            .unwrap();
        commit[ZdpHeader::SIZE..].copy_from_slice(&7u32.to_le_bytes());
        scheme.write(1, &commit).unwrap();
        let flush = crate::ipc::recv(COMPOSITOR_CHAN).unwrap();
        assert_eq!(flush.data[0], OpCode::Flush as u8);
        assert_eq!(
            u32::from_ne_bytes(flush.data[1..5].try_into().unwrap()),
            surface_id
        );
        let n = scheme.read(1, &mut reply).unwrap();
        let header = ZdpHeader::parse(&reply[..n]).unwrap();
        assert_eq!((header.kind, header.seq), (ZdpKind::Ack as u16, 10));
        scheme.close(1).unwrap();
        crate::ipc::destroy_channel(COMPOSITOR_CHAN);
    }

    #[test]
    fn nonexistent_shared_memory_is_not_acknowledged() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let channel = alloc::sync::Arc::new(crate::ipc::Channel::new());
        crate::ipc::register_channel(COMPOSITOR_CHAN as usize, channel);
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        scheme
            .map_surface(&mut scheme.sessions.lock(), 1, 7)
            .unwrap();
        scheme
            .sessions
            .lock()
            .get_mut(&1)
            .unwrap()
            .surface_sizes
            .insert(7, (2, 2));
        let lease = ZdpBufferLease {
            client_surface_id: 7,
            shm_id: u32::MAX,
            width: 2,
            height: 2,
            stride_bytes: 8,
            format: 0,
        };
        let mut frame = [0u8; ZdpHeader::SIZE + core::mem::size_of::<ZdpBufferLease>()];
        ZdpHeader::new(
            ZdpKind::BufferLease,
            core::mem::size_of::<ZdpBufferLease>(),
            10,
        )
        .write_to(&mut frame)
        .unwrap();
        write_pod(&lease, &mut frame[ZdpHeader::SIZE..]).unwrap();
        scheme.write(1, &frame).unwrap();
        let mut reply = [0u8; 256];
        let n = scheme.read(1, &mut reply).unwrap();
        assert_eq!(
            ZdpHeader::parse(&reply[..n]).unwrap().kind,
            ZdpKind::Error as u16
        );
        assert!(crate::ipc::recv(COMPOSITOR_CHAN).is_err());
        crate::ipc::destroy_channel(COMPOSITOR_CHAN);
    }

    #[test]
    fn unknown_surface_commit_is_an_error() {
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        let mut frame = [0u8; ZdpHeader::SIZE + 4];
        ZdpHeader::new(ZdpKind::Commit, 4, 17)
            .write_to(&mut frame)
            .unwrap();
        frame[ZdpHeader::SIZE..].copy_from_slice(&99u32.to_le_bytes());
        scheme.write(1, &frame).unwrap();
        let mut reply = [0u8; 256];
        let n = scheme.read(1, &mut reply).unwrap();
        let hdr = ZdpHeader::parse(&reply[..n]).unwrap();
        assert_eq!((hdr.kind, hdr.seq), (ZdpKind::Error as u16, 17));
    }

    #[test]
    fn present_ack_waits_for_a_real_frame() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let channel = alloc::sync::Arc::new(crate::ipc::Channel::new());
        crate::ipc::register_channel(COMPOSITOR_CHAN as usize, channel);
        let scheme = DisplayScheme::new();
        scheme.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        let mut reply = [0u8; 256];

        let create = ZdpSurfaceCreate {
            client_surface_id: 7,
            width: 2,
            height: 2,
            flags: 0,
        };
        let mut frame = [0u8; ZdpHeader::SIZE + ZdpSurfaceCreate::WIRE_SIZE];
        ZdpHeader::new(ZdpKind::SurfaceCreate, ZdpSurfaceCreate::WIRE_SIZE, 1)
            .write_to(&mut frame)
            .unwrap();
        write_pod(&create, &mut frame[ZdpHeader::SIZE..]).unwrap();
        scheme.write(1, &frame).unwrap();
        scheme.read(1, &mut reply).unwrap();

        let mut commit = [0u8; ZdpHeader::SIZE + 4];
        ZdpHeader::new(ZdpKind::Commit, 4, 2)
            .write_to(&mut commit)
            .unwrap();
        commit[ZdpHeader::SIZE..].copy_from_slice(&7u32.to_le_bytes());
        scheme.write(1, &commit).unwrap();
        scheme.read(1, &mut reply).unwrap();
        assert!(crate::ipc::recv(COMPOSITOR_CHAN).is_ok());

        let mapped = scheme.sessions.lock()[&1].surface_map[&7];
        // No refresh and no real frame yet: no PresentAck.
        assert!(scheme.read(1, &mut reply).is_err());
        note_buffer_refreshed(mapped);
        note_frame_presented();
        let n = scheme.read(1, &mut reply).unwrap();
        let hdr = ZdpHeader::parse(&reply[..n]).unwrap();
        assert_eq!((hdr.kind, hdr.seq), (ZdpKind::PresentAck as u16, 2));
        let ack: ZdpPresentAck = read_pod(&reply[ZdpHeader::SIZE..n]).unwrap();
        assert_eq!(ack.present_id, 2);
        scheme.close(1).unwrap();
        crate::ipc::destroy_channel(COMPOSITOR_CHAN);
    }

    #[test]
    fn separate_schemes_allocate_distinct_surface_ids() {
        let a = DisplayScheme::new();
        let b = DisplayScheme::new();
        a.sessions.lock().insert(1, ZdpSession::new(Pid(1)));
        b.sessions.lock().insert(1, ZdpSession::new(Pid(2)));
        let ga = a.map_surface(&mut a.sessions.lock(), 1, 1).unwrap();
        let gb = b.map_surface(&mut b.sessions.lock(), 1, 1).unwrap();
        assert_ne!(ga, gb);
    }

    #[test]
    fn flood_preserves_other_surface_input() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let scheme = DisplayScheme::new();
        {
            let mut sessions = scheme.sessions.lock();
            sessions.insert(50, ZdpSession::new(Pid(1)));
            sessions.insert(51, ZdpSession::new(Pid(2)));
        }
        let (a, b) = {
            let mut sessions = scheme.sessions.lock();
            (
                scheme.map_surface(&mut sessions, 50, 1).unwrap(),
                scheme.map_surface(&mut sessions, 51, 2).unwrap(),
            )
        };
        ZDP_SURFACE_OWNERS.lock().insert(a, ("zdp", 50));
        ZDP_SURFACE_OWNERS.lock().insert(b, ("zdp", 51));
        push_seat_event(ZdpSeatEvent {
            seat_kind: 1,
            global_surface_id: b,
            code: 88,
            ..Default::default()
        });
        for code in 0..300 {
            push_seat_event(ZdpSeatEvent {
                seat_kind: 2,
                global_surface_id: a,
                code,
                ..Default::default()
            });
        }
        let mut buf = [0u8; 64];
        let n = scheme.read(51, &mut buf).unwrap();
        let ev: ZdpSeatEvent = read_pod(&buf[ZdpHeader::SIZE..n]).unwrap();
        assert_eq!((ev.global_surface_id, ev.code), (2, 88));
        scheme.close(50).unwrap();
        scheme.close(51).unwrap();
    }

    #[test]
    fn input_is_delivered_only_to_its_surface_owner() {
        let _guard = CHANNEL_TEST_LOCK.lock();
        let scheme = DisplayScheme::new();
        let a = 1;
        let b = 2;
        {
            let mut sessions = scheme.sessions.lock();
            sessions.insert(a, ZdpSession::new(Pid(1)));
            sessions.insert(b, ZdpSession::new(Pid(2)));
        }
        let (ga, gb) = {
            let mut sessions = scheme.sessions.lock();
            (
                scheme.map_surface(&mut sessions, a, 0).unwrap(),
                scheme.map_surface(&mut sessions, b, 7).unwrap(),
            )
        };
        ZDP_SURFACE_OWNERS.lock().insert(ga, ("zdp", a));
        ZDP_SURFACE_OWNERS.lock().insert(gb, ("zdp", b));
        push_seat_event(ZdpSeatEvent {
            seat_kind: 1,
            global_surface_id: gb,
            code: 42,
            ..Default::default()
        });
        let mut buf = [0u8; 64];
        assert!(
            scheme.read(a, &mut buf).is_err(),
            "another client's key leaked"
        );
        let n = scheme.read(b, &mut buf).unwrap();
        assert_eq!(
            ZdpHeader::parse(&buf[..n]).unwrap().kind,
            ZdpKind::SeatEvent as u16
        );
        let ev: ZdpSeatEvent = read_pod(&buf[ZdpHeader::SIZE..n]).unwrap();
        assert_eq!((ev.global_surface_id, ev.code), (7, 42));
        push_seat_event(ZdpSeatEvent {
            seat_kind: 2,
            global_surface_id: ga,
            code: 1,
            ..Default::default()
        });
        assert!(scheme.read(b, &mut buf).is_err());
        let n = scheme.read(a, &mut buf).unwrap();
        let ev: ZdpSeatEvent = read_pod(&buf[ZdpHeader::SIZE..n]).unwrap();
        assert_eq!(ev.global_surface_id, 0);
        scheme.close(a).unwrap();
        scheme.close(b).unwrap();
    }
}

impl Scheme for DisplayScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        // Accept zdp:session, zdp:, ziqa_display:session, or bare session.
        let p = path
            .trim_start_matches("zdp:")
            .trim_start_matches("ziqa_display:")
            .trim_start_matches('/');
        if !(p.is_empty() || p == "session") {
            return Err(AbiError::Other("ZDP: open zdp:session"));
        }
        let handle = self
            .next_handle
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| AbiError::Other("ZDP: handles exhausted"))?;
        let pid = Self::current_pid()?;
        // A ZDP session is an IPC channel to the compositor, not a file. Gate on
        // the channel capability so display access cannot be obtained by holding
        // filesystem rights alone.
        let permitted = crate::process::scheduler::with_current_task(|p| {
            p.capabilities
                .has_permission(crate::capability::ResourceKind::IpcChannel, true, false)
        })
        .unwrap_or(false);
        if !permitted {
            return Err(AbiError::PermissionDenied);
        }
        let mut session = ZdpSession::new(pid);
        if path.starts_with("ziqa_display:") {
            session.scheme_name = "ziqa_display";
        }
        {
            let mut sessions = self.sessions.lock();
            if sessions.len() >= MAX_SESSIONS {
                return Err(AbiError::Other("ZDP: session limit"));
            }
            sessions.insert(handle, session);
        }
        crate::klog!(
            crate::klog::Level::Info,
            "[ZDP] session opened handle={}",
            handle
        );
        Ok(handle)
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let mut sessions = self.sessions.lock();
        let s = sessions.get_mut(&id).ok_or(AbiError::Other("EBADF"))?;
        #[cfg(not(test))]
        s.check_owner(Self::current_pid()?)?;
        Self::drain_seat_events_into(s);
        if buf.is_empty() {
            return Ok(0);
        }
        if s.outbox.is_empty() {
            return Err(AbiError::Other("EAGAIN"));
        }
        let was_full = s.outbox.len() > MAX_OUTBOX - MAX_REPLY;
        // Message-oriented read: return exactly one complete frame so a client
        // reading into a generous buffer cannot discard the following event.
        if s.outbox.len() < ZdpHeader::SIZE {
            return Err(AbiError::Other("EAGAIN"));
        }
        let mut hdr_bytes = [0u8; ZdpHeader::SIZE];
        for (i, byte) in hdr_bytes.iter_mut().enumerate() {
            *byte = s.outbox[i];
        }
        let header = ZdpHeader::parse(&hdr_bytes)?;
        let total = ZdpHeader::SIZE
            .checked_add(header.len as usize)
            .ok_or(AbiError::OutOfBounds)?;
        if total > MAX_OUTBOX || total > s.outbox.len() {
            return Err(AbiError::Other("ZDP: corrupt outbox"));
        }
        if buf.len() < total {
            return Err(AbiError::Other("EMSGSIZE"));
        }
        let n = total;
        for i in 0..n {
            buf[i] = s.outbox.pop_front().unwrap();
        }
        let notify = was_full && s.outbox.len() <= MAX_OUTBOX - MAX_REPLY;
        let scheme = s.scheme_name;
        drop(sessions);
        if notify {
            crate::event::trigger(scheme, id as u64, crate::event::EVENT_WRITE);
        }
        Ok(n)
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        if buf.len() < ZdpHeader::SIZE {
            return Err(AbiError::Other("ZDP: short write"));
        }
        // Parse one frame per write (clients can batch via multiple writes).
        let hdr = ZdpHeader::parse(buf)?;
        let payload_len = hdr.len as usize;
        let total = ZdpHeader::SIZE
            .checked_add(payload_len)
            .ok_or(AbiError::OutOfBounds)?;
        if buf.len() < total {
            return Err(AbiError::Other("ZDP: truncated payload"));
        }
        let payload = &buf[ZdpHeader::SIZE..total];
        let (scheme, notify) = self.handle_cmd(id, hdr, payload)?;
        if notify {
            crate::event::trigger(scheme, id as u64, crate::event::EVENT_READ);
        }
        Ok(total)
    }

    fn fevent(&self, id: usize, flags: usize) -> SchemeResult<usize> {
        let mut sessions = self.sessions.lock();
        let s = sessions.get_mut(&id).ok_or(AbiError::Other("EBADF"))?;
        let was_empty = s.outbox.is_empty();
        Self::drain_seat_events_into(s);
        let scheme = s.scheme_name;
        let ready = was_empty && !s.outbox.is_empty();
        let mut status = 0;
        if !s.outbox.is_empty() {
            status |= crate::event::EVENT_READ as usize;
        }
        if s.outbox.len() <= MAX_OUTBOX - MAX_REPLY {
            status |= crate::event::EVENT_WRITE as usize;
        }
        drop(sessions);
        if ready {
            crate::event::trigger(scheme, id as u64, crate::event::EVENT_READ);
        }
        Ok(status & flags)
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        let mut sessions = self.sessions.lock();
        let session = sessions.get(&id).ok_or(AbiError::Other("EBADF"))?;
        #[cfg(not(test))]
        session.check_owner(Self::current_pid()?)?;
        #[cfg(test)]
        let _ = session;
        if let Some(s) = sessions.remove(&id) {
            crate::event::unregister_file(s.scheme_name, id as u64);
            {
                let mut owners = ZDP_SURFACE_OWNERS.lock();
                for gid in s.surface_map.values() {
                    owners.remove(gid);
                }
            }
            ZDP_SEAT_QUEUE.lock().retain(|ev| {
                !s.surface_map
                    .values()
                    .any(|&gid| gid == ev.global_surface_id)
            });
            for (_cid, gid) in s.surface_map {
                let dm = gui::DestroySurfaceMsg { surface_id: gid };
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        &dm as *const _ as *const u8,
                        core::mem::size_of::<gui::DestroySurfaceMsg>(),
                    )
                };
                let mut buf = [0u8; 64];
                buf[0] = OpCode::DestroySurface as u8;
                let n = bytes.len().min(63);
                buf[1..1 + n].copy_from_slice(&bytes[..n]);
                let _ = crate::ipc::send(COMPOSITOR_CHAN, Pid(0), &buf[..1 + n]);
            }
        }
        Ok(())
    }
}
