//! NIC seam: the smoltcp device and `NetDevice` talk to whichever NIC
//! registered here. virtio-net predates the seam and stays the fallback, so
//! its raw `VIRTIO_NET` users (syscall NET_NOTIFY, io_uring) are untouched.
//! Trait shape and checksum helpers derived from ferrite `kernel/src/nic.rs`
//! (commit c763556), including the checksum/TSO offload hooks.
use crate::drivers::virtio_net::VIRTIO_NET;
use alloc::sync::Arc;
use spin::Once;

pub trait Nic: Send + Sync {
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    /// TCP/UDP checksums are left for the card on transmit and trusted on
    /// receive. Default false: the stack checksums in software.
    fn csum(&self) -> bool {
        false
    }
    /// Largest frame `send` takes when given a TCP segment size (TSO), if
    /// supported. Default None: no segmentation offload.
    fn tso_frame(&self) -> Option<usize> {
        None
    }
    /// Hand the next good received frame to `f`; false when none is waiting.
    fn recv(&self, f: &mut dyn FnMut(&[u8])) -> bool;
    /// Build a `len`-byte frame in place with `f` and queue it; `gso` is the
    /// TCP segment size for a frame larger than the MTU. False when the ring
    /// is full. The default adapts the simple `send_frame` path.
    fn send(&self, len: usize, gso: Option<u16>, f: &mut dyn FnMut(&mut [u8])) -> bool {
        let _ = gso;
        let mut buf = alloc::vec![0u8; len];
        f(&mut buf);
        self.send_frame(&buf)
    }
    /// Queue one already-built Ethernet frame; false when the TX ring is
    /// full. Implementors without TSO/offload keep this simple form.
    fn send_frame(&self, frame: &[u8]) -> bool;
    /// A received frame is already waiting (no side effects). Default true:
    /// the poll path drains until `recv` returns false anyway.
    fn has_rx(&self) -> bool {
        true
    }
    /// The TX ring has room. Default true: `send` reports fullness.
    fn can_send(&self) -> bool {
        true
    }
    /// Frames handed to the device are still in flight. Default false.
    fn tx_busy(&self) -> bool {
        false
    }
    /// Hand frames queued by `send` to the card (doorbell); the stack calls
    /// it after each poll pass. Default no-op.
    fn flush(&self) {}
    /// IPv4 header checksums are written by the card and checked on receive.
    fn ipv4_csum(&self) -> bool {
        false
    }
    /// `tso_frame` also applies to TCP over IPv6.
    fn tso_v6(&self) -> bool {
        false
    }
}

static NIC: Once<Arc<dyn Nic>> = Once::new();

pub fn register(n: Arc<dyn Nic>) {
    NIC.call_once(|| n);
}

/// MAC and link state of the active NIC.
pub fn info() -> Option<([u8; 6], bool)> {
    if let Some(n) = NIC.get() {
        return Some((n.mac(), n.link_up()));
    }
    VIRTIO_NET
        .lock()
        .as_ref()
        .map(|n| (n.mac(), n.link_up()))
}

pub fn mac() -> Option<[u8; 6]> {
    info().map(|i| i.0)
}

/// Capability queries for the smoltcp device. All false/None when the
/// fallback virtio-net path is in use (it checksums in software).
pub fn csum() -> bool {
    NIC.get().map(|n| n.csum()).unwrap_or(false)
}
pub fn tso_frame() -> Option<usize> {
    NIC.get().and_then(|n| n.tso_frame())
}
pub fn ipv4_csum() -> bool {
    NIC.get().map(|n| n.ipv4_csum()).unwrap_or(false)
}
pub fn tso_v6() -> bool {
    NIC.get().map(|n| n.tso_v6()).unwrap_or(false)
}

/// Copy the next good frame into `buf`. Frames longer than `buf` are dropped.
pub fn recv(buf: &mut [u8]) -> Option<usize> {
    let Some(n) = NIC.get() else {
        return VIRTIO_NET.lock().as_mut()?.receive(buf);
    };
    let mut got = None;
    while got.is_none()
        && n.recv(&mut |f| {
            if f.len() <= buf.len() {
                buf[..f.len()].copy_from_slice(f);
                got = Some(f.len());
            }
        })
    {}
    got
}

/// Queue a frame through the registered NIC's offload-aware path, or
/// virtio-net when none registered. `gso` is the TCP segment size for TSO.
pub fn send_tso(len: usize, gso: Option<u16>, f: &mut dyn FnMut(&mut [u8])) -> bool {
    if let Some(n) = NIC.get() {
        return n.send(len, gso, f);
    }
    // virtio-net fallback: build into a scratch buffer and transmit.
    let mut buf = alloc::vec![0u8; len.min(65536 + 14)];
    if len > buf.len() {
        return false;
    }
    f(&mut buf[..len]);
    if let Some(net) = VIRTIO_NET.lock().as_mut() {
        let _ = net.transmit(&buf[..len]);
    }
    true
}

/// Queue one already-built frame (NetDevice::transmit path).
pub fn send(frame: &[u8]) {
    if let Some(n) = NIC.get() {
        let _ = n.send_frame(frame);
    } else if let Some(net) = VIRTIO_NET.lock().as_mut() {
        let _ = net.transmit(frame);
    }
}

// ---- checksum helpers (ferrite kernel/src/nic.rs) ----

/// Where a frame's TCP/UDP header and checksum sit, for offload descriptors.
pub struct L4 {
    pub v6: bool,
    pub l3: usize,       // IP header offset (14)
    pub l4: usize,       // TCP/UDP header offset
    pub proto: u8,       // 6 or 17
    pub csum_off: usize, // checksum field offset within the L4 header
    pub l4_len: usize,   // L4 header + payload bytes, from the IP header's length field
    pub hdr_len: usize,  // Ethernet + IP + L4 header bytes (TCP: incl. options)
}

/// Parse an IPv4 or IPv6 (no extension headers) TCP/UDP frame; None otherwise.
pub fn l4(frame: &[u8]) -> Option<L4> {
    if frame.len() < 34 {
        return None;
    }
    let (v6, l4, proto, l4_len) = match (frame[12], frame[13]) {
        (0x08, 0x00) => {
            let ihl = ((frame[14] & 0xf) as usize) * 4;
            let tot = u16::from_be_bytes([frame[16], frame[17]]) as usize;
            (false, 14 + ihl, frame[23], tot.saturating_sub(ihl))
        }
        (0x86, 0xdd) if frame.len() >= 54 => {
            (true, 54, frame[20], u16::from_be_bytes([frame[18], frame[19]]) as usize)
        }
        _ => return None,
    };
    let (csum_off, l4h) = match proto {
        6 => {
            if frame.len() < l4 + 20 {
                return None;
            }
            (16, ((frame[l4 + 12] >> 4) as usize) * 4)
        }
        17 => {
            if frame.len() < l4 + 8 {
                return None;
            }
            (6, 8)
        }
        _ => return None,
    };
    Some(L4 {
        v6,
        l3: 14,
        l4,
        proto,
        csum_off,
        l4_len,
        hdr_len: l4 + l4h,
    })
}

/// Ones'-complement sum of big-endian 16-bit words.
pub fn sum16(b: &[u8], mut acc: u32) -> u32 {
    let mut i = 0;
    while i + 1 < b.len() {
        acc += u16::from_be_bytes([b[i], b[i + 1]]) as u32;
        i += 2;
    }
    if i < b.len() {
        acc += (b[i] as u32) << 8;
    }
    acc
}
pub fn fold(mut s: u32) -> u16 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    s as u16
}

/// The (uncomplemented) pseudo-header sum of an IPv4 or IPv6 frame:
/// addresses, protocol and `len` (0 for TSO, where the card adds each
/// segment's length).
pub fn pseudo(frame: &[u8], proto: u8, len: usize) -> u16 {
    let addrs = if frame[12] == 0x86 {
        &frame[22..54]
    } else {
        &frame[26..34]
    };
    fold(sum16(addrs, 0) + proto as u32 + (len >> 16) as u32 + (len & 0xffff) as u32)
}

/// An IPv4 fragment (MF set or nonzero offset). smoltcp is built without
/// reassembly and would take a fragment for a whole packet.
pub fn ipv4_fragment(frame: &[u8]) -> bool {
    frame.len() >= 34
        && frame[12] == 0x08
        && frame[13] == 0x00
        && u16::from_be_bytes([frame[20], frame[21]]) & 0x3fff != 0
}

/// Software check of a TCP/UDP checksum (IPv4 or IPv6); true for other frames.
pub fn l4_ok(frame: &[u8]) -> bool {
    let Some(x) = l4(frame) else { return true };
    let end = x.l4 + x.l4_len;
    if end > frame.len() {
        return false;
    }
    // IPv4 UDP may omit its checksum; IPv6 UDP may not
    if !x.v6 && x.proto == 17 && frame[x.l4 + 6] == 0 && frame[x.l4 + 7] == 0 {
        return true;
    }
    fold(sum16(&frame[x.l4..end], pseudo(frame, x.proto, x.l4_len) as u32)) == 0xffff
}

/// An IPv4 frame whose header checksum is wrong.
pub fn ipv4_bad_header(frame: &[u8]) -> bool {
    if frame.len() < 34 || frame[12] != 0x08 || frame[13] != 0x00 {
        return false;
    }
    let ihl = ((frame[14] & 0xf) as usize) * 4;
    frame.len() < 14 + ihl || fold(sum16(&frame[14..14 + ihl], 0)) != 0xffff
}
