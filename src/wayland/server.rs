//! Minimal in-kernel Wayland server.
//!
//! Scope: enough of the core protocol for a real musl + libwayland-client
//! application to connect, enumerate globals, create a `wl_shm` pool from a
//! memfd, create an `xdg_toplevel`, receive `configure`, and submit buffers.
//! Presented pixels are copied into a compositor-owned SHM region and handed
//! to the existing kernel compositor over its IPC channel; this server never
//! touches the framebuffer directly, preserving gui/LIVE_PATH.md's
//! single-owner rule.
//!
//! Not implemented: input events, DMA-BUF, subsurfaces, popups, fractional
//! scaling, explicit sync, or the full xdg-shell state machine.

use crate::ipc::memfd;
use crate::ipc::shm::SHM;
use crate::ipc::{gui::OpCode, send as ipc_send};
use crate::net::socket::{SocketKey, SocketState, SOCKETS};
use crate::process::scheduler::{self, with_current_task};
use crate::process::Pid;
use crate::wayland::wire;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const WAYLAND_DISPLAY: &str = "/run/wayland-0";

const LISTEN_SLOT: usize = 0x00FF_0001;
const FIRST_ACCEPT_SLOT: usize = 0x0100_0000;
/// Keep kernel-created compositor surface ids far above client/channel ids.
const COMPOSITOR_ID_BASE: u32 = 0x6000_0000;

const GLOBAL_COMPOSITOR: u32 = 1;
const GLOBAL_SHM: u32 = 2;
const GLOBAL_OUTPUT: u32 = 3;
const GLOBAL_SEAT: u32 = 4;
const GLOBAL_XDG_WM_BASE: u32 = 5;

const COMPOSITOR_VERSION: u32 = 4;
const SHM_VERSION: u32 = 1;
const OUTPUT_VERSION: u32 = 3;
const SEAT_VERSION: u32 = 5;
const XDG_WM_BASE_VERSION: u32 = 1;

const WL_DISPLAY_OBJECT: u32 = 1;

const FORMAT_ARGB8888: i32 = 0;
const FORMAT_XRGB8888: i32 = 1;

/// Start the server kthread. Called from `main` after the display/compositor
/// channel exists.
pub fn spawn_server() {
    scheduler::spawn_kthread(server_entry, core::ptr::null());
}

fn server_entry(_arg: *const ()) {
    let pid = with_current_task(|p| p.pid).unwrap_or(Pid(0));
    crate::println!("[Wayland] server kthread pid={}", pid.0);

    // /run must exist before a client resolves the socket path.
    let _ = crate::fs::vfs::VFS.write().mkdir("/run");

    let listener = {
        let mut socks = SOCKETS.lock();
        socks.create_unix_listener(pid.0, LISTEN_SLOT, WAYLAND_DISPLAY.as_bytes())
    };
    let Some(listener) = listener else {
        crate::klog!(
            crate::klog::Level::Error,
            "[Wayland] failed to bind {}",
            WAYLAND_DISPLAY
        );
        return;
    };
    crate::println!("[Wayland] listening on {}", WAYLAND_DISPLAY);

    let mut server = WaylandServer {
        pid,
        listener,
        conns: Vec::new(),
        next_slot: FIRST_ACCEPT_SLOT,
        next_surface: COMPOSITOR_ID_BASE,
    };

    loop {
        server.accept();
        server.pump();
        server.flush();
        // 5 ms gives reasonable latency for configure/roundtrip without a
        // busy loop; the compositor itself paints at its own cadence.
        crate::timer::sleep_ms(pid, 5);
        scheduler::yield_now();
    }
}

struct WaylandServer {
    pid: Pid,
    listener: SocketKey,
    conns: Vec<Connection>,
    next_slot: usize,
    next_surface: u32,
}

impl WaylandServer {
    fn accept(&mut self) {
        loop {
            let slot = self.next_slot;
            self.next_slot = self.next_slot.wrapping_add(1);
            let accepted = {
                let mut socks = SOCKETS.lock();
                socks.accept_unix(self.listener, self.pid.0, slot)
            };
            match accepted {
                Some((accepted, client)) => {
                    crate::println!(
                        "[Wayland] client {}:{} connected",
                        client.0,
                        client.1
                    );
                    self.conns.push(Connection::new(accepted, client));
                }
                None => break,
            }
        }
    }

    fn pump(&mut self) {
        let mut dead: Vec<usize> = Vec::new();
        {
            let mut socks = SOCKETS.lock();
            for (i, conn) in self.conns.iter_mut().enumerate() {
                match socks.get_mut(conn.accepted.0, conn.accepted.1) {
                    None => dead.push(i),
                    Some(entry) => {
                        if entry.state == SocketState::Closed {
                            dead.push(i);
                            continue;
                        }
                        let avail = entry.rx_buf.len().saturating_sub(entry.rx_pos);
                        if avail > 0 {
                            conn.rx
                                .extend_from_slice(&entry.rx_buf[entry.rx_pos..]);
                            entry.rx_pos += avail;
                        }
                        if entry.rx_pos >= entry.rx_buf.len() {
                            entry.rx_buf.clear();
                            entry.rx_pos = 0;
                        }
                        // Drain ancillary fds in sendmsg order. They are
                        // consumed by create_pool in the same order.
                        if !entry.rx_fds.is_empty() {
                            conn.fds.append(&mut entry.rx_fds);
                        }
                    }
                }
            }
        }

        let mut ctx = LocalCtx {
            pid: self.pid,
            next_surface: self.next_surface,
            surface_count: 0,
        };
        for conn in &mut self.conns {
            conn.process_incoming(&mut ctx);
        }
        self.next_surface = ctx.next_surface;

        for i in dead.into_iter().rev() {
            let conn = self.conns.swap_remove(i);
            conn.close();
        }
    }

    fn flush(&mut self) {
        let mut socks = SOCKETS.lock();
        for conn in &mut self.conns {
            if conn.out.is_empty() {
                continue;
            }
            if let Some(peer) = socks.get_mut(conn.client.0, conn.client.1) {
                const MAX_OUT: usize = 512 * 1024;
                // Only unconsumed bytes count: rx_pos marks what the client
                // already read, and recv compacts, so len() is the backlog.
                let backlog = peer.rx_buf.len().saturating_sub(peer.rx_pos);
                if backlog.saturating_add(conn.out.len()) <= MAX_OUT {
                    peer.rx_buf.extend_from_slice(&conn.out);
                    conn.out.clear();
                }
            } else {
                conn.closed = true;
            }
        }
    }
}

struct LocalCtx {
    pid: Pid,
    next_surface: u32,
    surface_count: u32,
}

impl LocalCtx {
    fn alloc_surface(&mut self) -> u32 {
        let id = self.next_surface;
        self.next_surface = self.next_surface.wrapping_add(1);
        self.surface_count = self.surface_count.wrapping_add(1);
        if self.next_surface == 0 {
            self.next_surface = COMPOSITOR_ID_BASE;
        }
        id
    }

    fn position(&self) -> (i32, i32) {
        let n = self.surface_count as i32;
        (64 + (n % 6) * 32, 64 + (n % 6) * 32)
    }
}

#[derive(Clone)]
enum Object {
    Registry,
    Compositor,
    Surface(Surface),
    Region,
    Shm,
    ShmPool {
        memfd: u32,
        size: u32,
    },
    Buffer {
        memfd: u32,
        offset: u32,
        width: u32,
        height: u32,
        stride: u32,
    },
    Callback,
    Output,
    Seat,
    InputDevice,
    XdgWmBase,
    XdgSurface {
        surface: u32,
        toplevel: Option<u32>,
        configured: bool,
        configure_sent: bool,
    },
    XdgToplevel,
    XdgPopup,
    XdgPositioner,
}

#[derive(Clone, Default)]
struct Surface {
    /// Attach requested since last commit: Some(id) or Some(u32::MAX) for null.
    pending_buffer: Option<u32>,
    /// Current attached buffer after commit.
    attached: Option<u32>,
    compositor_id: Option<u32>,
    shm_id: Option<u32>,
    shm_capacity: usize,
    width: u32,
    height: u32,
    presented_w: u32,
    presented_h: u32,
    frame_callback: Option<u32>,
    xdg_surface: Option<u32>,
    mapped: bool,
}

struct Connection {
    accepted: SocketKey,
    client: SocketKey,
    objects: BTreeMap<u32, Object>,
    rx: Vec<u8>,
    out: Vec<u8>,
    fds: Vec<crate::net::socket::PassedFd>,
    serial: u32,
    closed: bool,
}

impl Connection {
    fn new(accepted: SocketKey, client: SocketKey) -> Self {
        Self {
            accepted,
            client,
            objects: BTreeMap::new(),
            rx: Vec::new(),
            out: Vec::new(),
            fds: Vec::new(),
            serial: 0,
            closed: false,
        }
    }

    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        if self.serial == 0 {
            self.serial = 1;
        }
        self.serial
    }

    fn send(&mut self, writer: wire::Writer) {
        self.out.extend_from_slice(&writer.finish());
    }

    fn error(&mut self, object: u32, code: u32, message: &[u8]) {
        self.send(
            wire::Writer::new(WL_DISPLAY_OBJECT, 0)
                .u32(object)
                .u32(code)
                .string(message),
        );
    }

    fn process_incoming(&mut self, ctx: &mut LocalCtx) {
        loop {
            match wire::parse(&self.rx) {
                Ok(None) => break,
                Err(()) => {
                    self.closed = true;
                    break;
                }
                Ok(Some((object, opcode, payload, size))) => {
                    // Copy the payload so dispatch can mutate `self.objects`.
                    let payload = payload.to_vec();
                    self.rx.drain(..size);
                    self.dispatch(ctx, object, opcode, &payload);
                }
            }
            if self.closed {
                break;
            }
        }
    }

    fn dispatch(&mut self, ctx: &mut LocalCtx, object: u32, opcode: u16, payload: &[u8]) {
        let mut r = wire::Reader::new(payload);
        if object == WL_DISPLAY_OBJECT {
            match opcode {
                0 => {
                    // sync(new_id)
                    if let Some(cb) = r.u32() {
                        let serial = self.next_serial();
                        self.send(wire::Writer::new(cb, 0).u32(serial));
                    }
                }
                1 => {
                    // get_registry(new_id)
                    if let Some(id) = r.u32() {
                        self.objects.insert(id, Object::Registry);
                        self.send_globals(id);
                    }
                }
                _ => {}
            }
            return;
        }

        let Some(kind) = self.objects.get(&object).cloned() else {
            // Unknown object: protocol violation, but keep the connection so a
            // buggy client can still be diagnosed from the serial log.
            return;
        };

        match (kind, opcode) {
            (Object::Registry, 0) => self.bind_global(ctx, &mut r),
            (Object::Compositor, 0) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::Surface(Surface::default()));
                }
            }
            (Object::Compositor, 1) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::Region);
                }
            }
            (Object::Region, 0) | (Object::Region, 1) => {}
            (Object::Region, 2) => {
                self.objects.remove(&object);
            }
            (Object::Surface(_), op) => self.surface_request(ctx, object, op, &mut r),
            (Object::Shm, 0) => {
                // create_pool(new_id, fd, size): fd is ancillary, not payload.
                let (Some(id), Some(size)) = (r.u32(), r.i32()) else {
                    return;
                };
                let passed = if self.fds.is_empty() {
                    None
                } else {
                    Some(self.fds.remove(0))
                };
                let memfd = match passed {
                    Some(p) => match p.target {
                        crate::process::FdTarget::MemFd(id) => Some(id),
                        _ => {
                            p.release_queue_ref();
                            None
                        }
                    },
                    None => None,
                };
                let Some(memfd) = memfd else {
                    self.error(
                        object,
                        2,
                        b"wl_shm.create_pool requires a memfd file descriptor",
                    );
                    return;
                };
                let cap = memfd::size(memfd).unwrap_or(0) as u32;
                let size = size as u32;
                if cap == 0 || size == 0 {
                    memfd::release_fd(memfd);
                    self.error(object, 2, b"wl_shm pool has no backing storage");
                    return;
                }
                // The popped SCM_RIGHTS reference is transferred to the pool.
                self.objects.insert(
                    id,
                    Object::ShmPool {
                        memfd,
                        size: size.min(cap),
                    },
                );
            }
            (Object::Shm, 1) => {
                self.objects.remove(&object);
            }
            (Object::ShmPool { memfd, size }, 0) => {
                self.create_buffer(&mut r, memfd, size)
            }
            (Object::ShmPool { memfd, .. }, 1) => {
                memfd::release_fd(memfd);
                self.objects.remove(&object);
            }
            (Object::ShmPool { memfd, .. }, 2) => {
                if let Some(new_size) = r.i32() {
                    let cap = memfd::size(memfd).unwrap_or(0) as u32;
                    if let Some(Object::ShmPool { size, .. }) = self.objects.get_mut(&object) {
                        *size = (new_size as u32).min(cap);
                    }
                }
            }
            (Object::Buffer { memfd, .. }, 0) => {
                memfd::release_fd(memfd);
                self.objects.remove(&object);
            }
            (Object::Output, 0) => {
                self.objects.remove(&object);
            }
            (Object::Seat, 0) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::InputDevice);
                }
            }
            (Object::Seat, 1) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::InputDevice);
                }
            }
            (Object::Seat, 2) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::InputDevice);
                }
            }
            (Object::Seat, 3) => {
                self.objects.remove(&object);
            }
            (Object::XdgWmBase, 0) => {
                self.objects.remove(&object);
            }
            (Object::XdgWmBase, 1) => {
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::XdgPositioner);
                }
            }
            (Object::XdgWmBase, 2) => {
                // get_xdg_surface(new_id, surface)
                let (Some(id), Some(surface)) = (r.u32(), r.u32()) else {
                    return;
                };
                if !matches!(self.objects.get(&surface), Some(Object::Surface(_))) {
                    self.error(object, 1, b"xdg_surface requires a wl_surface");
                    return;
                }
                self.objects.insert(
                    id,
                    Object::XdgSurface {
                        surface,
                        toplevel: None,
                        configured: false,
                        configure_sent: false,
                    },
                );
                if let Some(Object::Surface(s)) = self.objects.get_mut(&surface) {
                    s.xdg_surface = Some(id);
                }
            }
            (Object::XdgWmBase, 3) => {
                // pong(serial)
            }
            (Object::XdgSurface { surface, .. }, 0) => {
                self.objects.remove(&object);
                if let Some(Object::Surface(s)) = self.objects.get_mut(&surface) {
                    s.xdg_surface = None;
                }
            }
            (Object::XdgSurface { surface, .. }, 1) => {
                // get_toplevel(new_id)
                if let Some(id) = r.u32() {
                    self.objects.insert(id, Object::XdgToplevel);
                    if let Some(Object::XdgSurface { toplevel, .. }) =
                        self.objects.get_mut(&object)
                    {
                        *toplevel = Some(id);
                    }
                    if let Some(Object::Surface(s)) = self.objects.get_mut(&surface) {
                        s.xdg_surface = Some(object);
                    }
                }
            }
            (Object::XdgSurface { .. }, 2) => {
                // get_popup(new_id, parent, positioner)
                if let Some(id) = r.u32() {
                    let _ = r.u32();
                    let _ = r.u32();
                    self.objects.insert(id, Object::XdgPopup);
                }
            }
            (Object::XdgSurface { .. }, 3) => {
                // set_window_geometry(x, y, w, h)
                let _ = (r.i32(), r.i32(), r.i32(), r.i32());
            }
            (Object::XdgSurface { .. }, 4) => {
                // ack_configure(serial)
                if let Some(Object::XdgSurface { configured, .. }) =
                    self.objects.get_mut(&object)
                {
                    *configured = true;
                }
            }
            (Object::XdgToplevel, 0) => {
                self.objects.remove(&object);
            }
            (Object::XdgToplevel, 2) | (Object::XdgToplevel, 3) => {
                // set_title / set_app_id: strings are accepted and ignored.
                let _ = r.string();
            }
            (Object::XdgToplevel, 1) => {
                let _ = r.u32();
            }
            (Object::XdgToplevel, 4) => {
                let _ = (r.u32(), r.u32(), r.i32(), r.i32());
            }
            (Object::XdgToplevel, 5) => {
                let _ = (r.u32(), r.u32());
            }
            (Object::XdgToplevel, 6) => {
                let _ = (r.u32(), r.u32(), r.u32());
            }
            (Object::XdgToplevel, 7) | (Object::XdgToplevel, 8) => {
                let _ = (r.i32(), r.i32());
            }
            (Object::XdgToplevel, 9)
            | (Object::XdgToplevel, 10)
            | (Object::XdgToplevel, 12)
            | (Object::XdgToplevel, 13) => {}
            (Object::XdgToplevel, 11) => {
                let _ = r.u32();
            }
            (Object::XdgPopup, 0) => {
                self.objects.remove(&object);
            }
            (Object::XdgPopup, 1) => {
                let _ = (r.u32(), r.u32());
            }
            (Object::XdgPopup, 2) => {
                let _ = (r.u32(), r.u32(), r.u32());
            }
            (Object::XdgPositioner, 0) => {
                self.objects.remove(&object);
            }
            _ => {}
        }
    }

    fn send_globals(&mut self, registry: u32) {
        for (name, iface, version) in [
            (GLOBAL_COMPOSITOR, &b"wl_compositor"[..], COMPOSITOR_VERSION),
            (GLOBAL_SHM, &b"wl_shm"[..], SHM_VERSION),
            (GLOBAL_OUTPUT, &b"wl_output"[..], OUTPUT_VERSION),
            (GLOBAL_SEAT, &b"wl_seat"[..], SEAT_VERSION),
            (GLOBAL_XDG_WM_BASE, &b"xdg_wm_base"[..], XDG_WM_BASE_VERSION),
        ] {
            self.send(
                wire::Writer::new(registry, 0)
                    .u32(name)
                    .string(iface)
                    .u32(version),
            );
        }
    }

    fn bind_global(&mut self, ctx: &mut LocalCtx, r: &mut wire::Reader) {
        let (Some(name), Some(iface), Some(version), Some(new_id)) =
            (r.u32(), r.string(), r.u32(), r.u32())
        else {
            return;
        };
        match name {
            GLOBAL_COMPOSITOR if iface == b"wl_compositor" => {
                self.objects.insert(new_id, Object::Compositor);
            }
            GLOBAL_SHM if iface == b"wl_shm" => {
                self.objects.insert(new_id, Object::Shm);
                self.send(
                    wire::Writer::new(new_id, 0).i32(FORMAT_ARGB8888),
                );
                self.send(
                    wire::Writer::new(new_id, 0).i32(FORMAT_XRGB8888),
                );
            }
            GLOBAL_OUTPUT if iface == b"wl_output" => {
                self.objects.insert(new_id, Object::Output);
                let (w, h) = display_size();
                self.send(
                    wire::Writer::new(new_id, 0)
                        .i32(0) // x
                        .i32(0) // y
                        .i32(w as i32)
                        .i32(h as i32)
                        .i32(0) // subpixel: unknown
                        .string(b"Ziqa")
                        .string(b"Virtual")
                        .i32(0), // transform: normal
                );
                // mode(flags, width, height, refresh)
                self.send(
                    wire::Writer::new(new_id, 1)
                        .u32(3) // current | preferred
                        .i32(w as i32)
                        .i32(h as i32)
                        .i32(60_000),
                );
                if version >= 2 {
                    self.send(wire::Writer::new(new_id, 2));
                }
            }
            GLOBAL_SEAT if iface == b"wl_seat" => {
                self.objects.insert(new_id, Object::Seat);
                // capabilities(0): no keyboard/pointer/touch yet. Clients run
                // unchanged and simply receive no input events.
                self.send(wire::Writer::new(new_id, 0).u32(0));
            }
            GLOBAL_XDG_WM_BASE if iface == b"xdg_wm_base" => {
                self.objects.insert(new_id, Object::XdgWmBase);
            }
            _ => {
                let _ = ctx;
                self.error(WL_DISPLAY_OBJECT, 0, b"unknown global");
            }
        }
    }

    fn surface_request(
        &mut self,
        ctx: &mut LocalCtx,
        object: u32,
        opcode: u16,
        r: &mut wire::Reader,
    ) {
        match opcode {
            0 => {
                // destroy
                self.destroy_surface(object);
            }
            1 => {
                // attach(buffer, x, y); buffer 0 detaches on commit.
                let buffer = r.u32().unwrap_or(0);
                let _ = (r.i32(), r.i32());
                if let Some(Object::Surface(s)) = self.objects.get_mut(&object) {
                    // u32::MAX means explicit null attach; Some(id) means attach.
                    s.pending_buffer = Some(if buffer == 0 { u32::MAX } else { buffer });
                }
            }
            2 => {
                // damage(x, y, w, h)
                let _ = (r.i32(), r.i32(), r.i32(), r.i32());
            }
            3 => {
                // frame(new_id)
                if let Some(cb) = r.u32() {
                    self.objects.insert(cb, Object::Callback);
                    if let Some(Object::Surface(s)) = self.objects.get_mut(&object) {
                        s.frame_callback = Some(cb);
                    }
                }
            }
            4 | 5 => {
                // set_opaque_region / set_input_region
                let _ = r.u32();
            }
            6 => self.commit_surface(ctx, object),
            7 => {
                let _ = r.i32();
            }
            8 => {
                let _ = r.i32();
            }
            9 => {
                let _ = (r.i32(), r.i32(), r.i32(), r.i32());
            }
            10 => {
                let _ = (r.i32(), r.i32());
            }
            _ => {}
        }
    }

    fn commit_surface(&mut self, ctx: &mut LocalCtx, object: u32) {
        let Some(Object::Surface(snapshot)) = self.objects.get(&object).cloned() else {
            return;
        };
        let frame_cb = snapshot.frame_callback;
        let pending = snapshot.pending_buffer;

        // xdg-shell handshake: emit configure once. Real clients (including
        // simple-shm) may commit the first buffer before the ack arrives, so we
        // must still present pending attachments; the unconfigured-null case is
        // just a harmless handshake commit.
        if let Some(xdg_id) = snapshot.xdg_surface {
            let (needs_configure, toplevel) = match self.objects.get(&xdg_id) {
                Some(Object::XdgSurface {
                    toplevel,
                    configure_sent,
                    ..
                }) => (!*configure_sent, *toplevel),
                _ => (false, None),
            };
            if needs_configure {
                let serial = self.next_serial();
                self.send(wire::Writer::new(xdg_id, 0).u32(serial));
                if let Some(tl) = toplevel {
                    self.send(wire::Writer::new(tl, 0).i32(0).i32(0).array(&[]));
                }
                if let Some(Object::XdgSurface { configure_sent, .. }) =
                    self.objects.get_mut(&xdg_id)
                {
                    *configure_sent = true;
                }
            }
        }

        // Clear one-shot commit state before applying.
        if let Some(Object::Surface(s)) = self.objects.get_mut(&object) {
            s.pending_buffer = None;
            s.frame_callback = None;
        }

        let mut updated = snapshot;
        match pending {
            Some(bid) if bid == u32::MAX => {
                // Explicit null attach: unmap.
                if updated.mapped || updated.compositor_id.is_some() {
                    self.unmap_surface(object, &mut updated);
                }
                updated.attached = None;
            }
            Some(bid) => {
                let buffer = match self.objects.get(&bid) {
                    Some(Object::Buffer {
                        memfd,
                        offset,
                        width,
                        height,
                        stride,
                    }) => Some((*memfd, *offset, *width, *height, *stride)),
                    _ => None,
                };
                if let Some((memfd, offset, width, height, stride)) = buffer {
                    self.present_buffer(
                        ctx,
                        object,
                        &mut updated,
                        memfd,
                        offset,
                        width,
                        height,
                        stride,
                    );
                    // The server has copied the pixels; the client may reuse the
                    // buffer immediately.
                    self.send(wire::Writer::new(bid, 0));
                    updated.attached = Some(bid);
                }
            }
            None => {
                // No attach since last commit: keep the current buffer/content.
            }
        }

        if let Some(Object::Surface(s)) = self.objects.get_mut(&object) {
            s.compositor_id = updated.compositor_id;
            s.shm_id = updated.shm_id;
            s.shm_capacity = updated.shm_capacity;
            s.width = updated.width;
            s.height = updated.height;
            s.presented_w = updated.presented_w;
            s.presented_h = updated.presented_h;
            s.mapped = updated.mapped;
            s.attached = updated.attached;
        }

        if let Some(cb) = frame_cb {
            let serial = self.next_serial();
            self.send(wire::Writer::new(cb, 0).u32(serial));
            self.objects.remove(&cb);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn present_buffer(
        &mut self,
        ctx: &mut LocalCtx,
        object: u32,
        s: &mut Surface,
        memfd: u32,
        offset: u32,
        width: u32,
        height: u32,
        stride: u32,
    ) {
        if width == 0 || height == 0 || stride < width.saturating_mul(4) {
            self.error(object, 1, b"invalid wl_shm buffer geometry");
            return;
        }
        let bytes = (stride as usize).saturating_mul(height as usize);
        if !memfd::contains(memfd, offset as usize, bytes) {
            self.error(object, 1, b"wl_shm buffer exceeds pool");
            return;
        }
        let tight = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if tight == 0 {
            return;
        }

        // Grow/shrink the compositor-owned SHM region to exactly the surface
        // size. It is written under the SHM lock before the compositor sees
        // the attach/flush message.
        if s.shm_id.is_none() || s.shm_capacity < tight {
            if let Some(old) = s.shm_id.take() {
                let _ = SHM.lock().destroy(old);
            }
            match SHM.lock().create(ctx.pid, tight) {
                Ok(id) => {
                    s.shm_id = Some(id);
                    s.shm_capacity = tight;
                }
                Err(_) => {
                    crate::klog!(
                        crate::klog::Level::Warn,
                        "[Wayland] SHM backing allocation failed ({} bytes)",
                        tight
                    );
                    return;
                }
            }
        }
        let shm_id = s.shm_id.unwrap_or(0);
        if shm_id == 0 {
            return;
        }

        let mut pixels = alloc::vec![0u8; tight];
        if stride as usize == width as usize * 4 {
            let _ = memfd::copy_out(memfd, offset as usize, &mut pixels);
        } else {
            let row = width as usize * 4;
            for y in 0..height as usize {
                let src = offset as usize + y * stride as usize;
                let _ = memfd::copy_out(memfd, src, &mut pixels[y * row..(y + 1) * row]);
            }
        }
        if SHM.lock().write_region(shm_id, 0, &pixels).is_err() {
            return;
        }

        let resized = s.presented_w != width || s.presented_h != height;
        match s.compositor_id {
            None => {
                let cid = ctx.alloc_surface();
                if ipc_create_surface(ctx.pid, cid, width, height) {
                    crate::println!(
                        "[Wayland] presented surface {} {}x{} via compositor surface {}",
                        object,
                        width,
                        height,
                        cid
                    );
                    let (x, y) = ctx.position();
                    ipc_set_position(ctx.pid, cid, x, y);
                    if !ipc_buffer_attach(ctx.pid, cid, shm_id, width, height) {
                        ipc_destroy_surface(ctx.pid, cid);
                        return;
                    }
                    s.compositor_id = Some(cid);
                } else {
                    // Channel full: retry on the next commit rather than
                    // pretending the surface exists.
                    return;
                }
            }
            Some(cid) => {
                if resized {
                    ipc_resize(ctx.pid, cid, width, height);
                    ipc_buffer_attach(ctx.pid, cid, shm_id, width, height);
                } else {
                    ipc_flush(ctx.pid, cid, width, height);
                }
            }
        }
        s.width = width;
        s.height = height;
        s.presented_w = width;
        s.presented_h = height;
        s.mapped = true;
    }

    fn unmap_surface(&mut self, _object: u32, s: &mut Surface) {
        if let Some(cid) = s.compositor_id.take() {
            ipc_destroy_surface(self.pid(), cid);
        }
        if let Some(shm) = s.shm_id.take() {
            let _ = SHM.lock().destroy(shm);
        }
        s.shm_capacity = 0;
        s.mapped = false;
    }

    fn pid(&self) -> Pid {
        // Server pid is encoded in the accepted key.
        Pid(self.accepted.0)
    }

    fn destroy_surface(&mut self, object: u32) {
        let Some(Object::Surface(mut s)) = self.objects.remove(&object) else {
            return;
        };
        if let Some(cid) = s.compositor_id.take() {
            ipc_destroy_surface(self.pid(), cid);
        }
        if let Some(shm) = s.shm_id.take() {
            let _ = SHM.lock().destroy(shm);
        }
        if let Some(cb) = s.frame_callback.take() {
            self.objects.remove(&cb);
        }
    }

    fn create_buffer(&mut self, r: &mut wire::Reader, pool_memfd: u32, pool_size: u32) {
        let Some(new_id) = r.u32() else { return };
        let Some(offset) = r.i32() else { return };
        let Some(width) = r.i32() else { return };
        let Some(height) = r.i32() else { return };
        let Some(stride) = r.i32() else { return };
        let Some(format) = r.i32() else { return };

        let offset = offset as u32;
        let width = width as u32;
        let height = height as u32;
        let stride = stride as u32;
        if width == 0
            || height == 0
            || stride < width.saturating_mul(4)
            || !matches!(format, FORMAT_ARGB8888 | FORMAT_XRGB8888)
        {
            self.error(new_id, 1, b"invalid wl_shm buffer");
            return;
        }
        let end = offset
            .checked_add(stride.saturating_mul(height))
            .unwrap_or(u32::MAX);
        if end > pool_size {
            self.error(new_id, 1, b"wl_shm buffer exceeds pool");
            return;
        }
        memfd::add_fd_ref(pool_memfd);
        self.objects.insert(
            new_id,
            Object::Buffer {
                memfd: pool_memfd,
                offset,
                width,
                height,
                stride,
            },
        );
    }

    fn close(self) {
        let pid = self.pid();
        for (_, obj) in self.objects {
            match obj {
                Object::Surface(s) => {
                    if let Some(cid) = s.compositor_id {
                        ipc_destroy_surface(pid, cid);
                    }
                    if let Some(shm) = s.shm_id {
                        let _ = SHM.lock().destroy(shm);
                    }
                }
                Object::ShmPool { memfd, .. } => memfd::release_fd(memfd),
                Object::Buffer { memfd, .. } => memfd::release_fd(memfd),
                _ => {}
            }
        }
        for passed in self.fds {
            passed.release_queue_ref();
        }
        SOCKETS.lock().remove(self.accepted.0, self.accepted.1);
    }
}

fn display_size() -> (u32, u32) {
    if let Some((_, w, h, _)) = crate::drivers::virtio_gpu::get_fb_info() {
        return (w, h);
    }
    if let Some((_, w, h, _)) = crate::drivers::framebuffer::get_bga_fb_info() {
        return (w, h);
    }
    (1024, 768)
}

// ── Compositor IPC helpers ──────────────────────────────────────────────────
//
// Messages are [opcode u8][repr(C) payload]. Field order mirrors
// src/ipc/gui.rs; explicit to_le_bytes avoids padding/cast assumptions.

fn ipc_message(pid: Pid, op: OpCode, payload: &[u8]) -> bool {
    let mut buf = [0u8; 256];
    let n = payload.len();
    if n + 1 > buf.len() {
        return false;
    }
    buf[0] = op as u8;
    buf[1..1 + n].copy_from_slice(payload);
    ipc_send(3, pid, &buf[..1 + n]).is_ok()
}

fn ipc_create_surface(pid: Pid, id: u32, w: u32, h: u32) -> bool {
    let mut p = [0u8; 12];
    p[0..4].copy_from_slice(&id.to_le_bytes());
    p[4..8].copy_from_slice(&w.to_le_bytes());
    p[8..12].copy_from_slice(&h.to_le_bytes());
    ipc_message(pid, OpCode::CreateSurface, &p)
}

fn ipc_set_position(pid: Pid, id: u32, x: i32, y: i32) -> bool {
    let mut p = [0u8; 12];
    p[0..4].copy_from_slice(&id.to_le_bytes());
    p[4..8].copy_from_slice(&x.to_le_bytes());
    p[8..12].copy_from_slice(&y.to_le_bytes());
    ipc_message(pid, OpCode::SetPosition, &p)
}

fn ipc_buffer_attach(pid: Pid, id: u32, shm: u32, w: u32, h: u32) -> bool {
    let mut p = [0u8; 16];
    p[0..4].copy_from_slice(&id.to_le_bytes());
    p[4..8].copy_from_slice(&shm.to_le_bytes());
    p[8..12].copy_from_slice(&w.to_le_bytes());
    p[12..16].copy_from_slice(&h.to_le_bytes());
    ipc_message(pid, OpCode::BufferAttach, &p)
}

fn ipc_resize(pid: Pid, id: u32, w: u32, h: u32) -> bool {
    let mut p = [0u8; 12];
    p[0..4].copy_from_slice(&id.to_le_bytes());
    p[4..8].copy_from_slice(&w.to_le_bytes());
    p[8..12].copy_from_slice(&h.to_le_bytes());
    ipc_message(pid, OpCode::Resize, &p)
}

fn ipc_flush(pid: Pid, id: u32, w: u32, h: u32) -> bool {
    let mut p = [0u8; 20];
    p[0..4].copy_from_slice(&id.to_le_bytes());
    p[4..8].copy_from_slice(&0u32.to_le_bytes()); // x
    p[8..12].copy_from_slice(&0u32.to_le_bytes()); // y
    p[12..16].copy_from_slice(&w.to_le_bytes());
    p[16..20].copy_from_slice(&h.to_le_bytes());
    ipc_message(pid, OpCode::Flush, &p)
}

fn ipc_destroy_surface(pid: Pid, id: u32) -> bool {
    ipc_message(pid, OpCode::DestroySurface, &id.to_le_bytes())
}
