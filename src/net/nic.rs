//! NIC seam: the smoltcp device and `NetDevice` talk to whichever NIC
//! registered here. virtio-net predates the seam and stays the fallback, so
//! its raw `VIRTIO_NET` users (syscall NET_NOTIFY, io_uring) are untouched.
//! Trait shape derived from ferrite `kernel/src/nic.rs` (commit c763556),
//! minus the checksum/TSO offload hooks.
use crate::drivers::virtio_net::VIRTIO_NET;
use alloc::sync::Arc;
use spin::Once;

pub trait Nic: Send + Sync {
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    /// Hand the next good received frame to `f`; false when none is waiting.
    fn recv(&self, f: &mut dyn FnMut(&[u8])) -> bool;
    /// Queue one Ethernet frame; false when the TX ring is full.
    fn send(&self, frame: &[u8]) -> bool;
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

pub fn send(frame: &[u8]) {
    if let Some(n) = NIC.get() {
        let _ = n.send(frame);
    } else if let Some(net) = VIRTIO_NET.lock().as_mut() {
        let _ = net.transmit(frame);
    }
}
