/// smoltcp PHY adapter for ZiqaKernel's NIC seam (igc/e1000e/virtio-net).
/// Checksum and segmentation offload are advertised only when the registered
/// NIC supports them (ferrite `inet.rs` `Virt` device, adapted).
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium, PacketMeta};
use smoltcp::time::Instant;

use super::Packet;

pub(crate) const LOCAL_QUEUE_CAP: usize = 16;
/// Largest frame the NIC path accepts: a 64 KiB TSO segment plus headers.
const MAX_FRAME: usize = 65536 + 14;

#[derive(Default)]
pub struct ZiqaDevice {
    local_queue: VecDeque<Packet>,
    /// Reusable scratch for TSO frames built by `TxToken::consume`.
    tx_scratch: Vec<u8>,
    /// Set for the timer-interrupt poll: NIC access must use try_lock, never
    /// spin, because the interrupted kernel context may hold VIRTIO_NET.
    nonblock: bool,
}

impl ZiqaDevice {
    pub fn set_nonblocking(&mut self, v: bool) {
        self.nonblock = v;
    }
}

pub struct ZiqaRxToken {
    buffer: Vec<u8>,
    len: usize,
}

pub struct ZiqaTxToken<'a> {
    local_queue: &'a mut VecDeque<Packet>,
    scratch: &'a mut Vec<u8>,
    gso: Option<u16>,
    local: bool,
    nonblock: bool,
}

impl Device for ZiqaDevice {
    type RxToken<'a>
        = ZiqaRxToken
    where
        Self: 'a;
    type TxToken<'a>
        = ZiqaTxToken<'a>
    where
        Self: 'a;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let packet = if let Some(packet) = self.local_queue.pop_front() {
            packet
        } else {
            let mut buf = [0u8; 2048];
            let n = super::nic::recv(&mut buf)?;
            let mut data = [0u8; super::MTU];
            let len = n.min(super::MTU);
            data[..len].copy_from_slice(&buf[..len]);
            Packet { data, len }
        };
        Some((
            ZiqaRxToken {
                buffer: packet.data[..packet.len].to_vec(),
                len: packet.len,
            },
            ZiqaTxToken {
                local_queue: &mut self.local_queue,
                scratch: &mut self.tx_scratch,
                gso: None,
                local: false,
                nonblock: self.nonblock,
            },
        ))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        if self.local_queue.len() >= LOCAL_QUEUE_CAP {
            return None;
        }
        Some(ZiqaTxToken {
            local_queue: &mut self.local_queue,
            scratch: &mut self.tx_scratch,
            gso: None,
            local: false,
            nonblock: self.nonblock,
        })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1500;
        // Offload only when the registered NIC provides it; virtio-net and
        // e1000e keep software checksums and no segmentation.
        if super::nic::csum() {
            caps.checksum.tcp = smoltcp::phy::Checksum::None;
            caps.checksum.udp = smoltcp::phy::Checksum::None;
        }
        if super::nic::ipv4_csum() {
            caps.checksum.ipv4 = smoltcp::phy::Checksum::None;
        }
        if let Some(n) = super::nic::tso_frame() {
            caps.segmentation.tcpv4 = core::num::NonZeroUsize::new(n);
            if super::nic::tso_v6() {
                caps.segmentation.tcpv6 = core::num::NonZeroUsize::new(n);
            }
        }
        caps
    }
}

impl phy::RxToken for ZiqaRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        crate::println!("[NET] smoltcp RX {} bytes", self.len);
        f(&self.buffer[..self.len])
    }
}

impl phy::TxToken for ZiqaTxToken<'_> {
    fn set_meta(&mut self, meta: PacketMeta) {
        self.local = meta.local;
        self.gso = meta.segmentation_offload_size.map(|n| n.get());
    }

    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        if self.local {
            // Loopback frames never leave memory; keep them small.
            if len > 1500 {
                let mut buffer = [0u8; 1500];
                return f(&mut buffer);
            }
            let mut buffer = [0u8; 1500];
            let result = f(&mut buffer[..len]);
            self.local_queue.push_back(Packet { data: buffer, len });
            return result;
        }
        // TSO frames can be 64 KiB; build into the device's scratch buffer.
        if self.scratch.len() < len {
            self.scratch.resize(len, 0);
        }
        let result = f(&mut self.scratch[..len]);
        crate::println!("[NET] smoltcp TX {} bytes", len);
        super::nic::send_tso(len, self.gso, &mut |b| {
            b[..len].copy_from_slice(&self.scratch[..len]);
        });
        result
    }
}
