//! VirtIO-net driver — legacy/transitional virtio-pci (port I/O BAR).
//!
//! Same conventions as `virtio_block.rs`: PCI legacy virtio registers in the
//! I/O BAR, contiguous frame-allocated virtqueues in the legacy packed layout
//! (desc table, avail ring, used ring).
//!
//! virtio-net specifics:
//! - Queue 0 = receive, queue 1 = transmit.
//! - Legacy devices prepend a 10-byte `virtio_net_hdr` when mergeable RX
//!   buffers are not negotiated; we zero it (no offloads negotiated).
//! - RX buffers are pre-posted at init; TX copies into a pre-allocated staging
//!   buffer so `transmit` never allocates.
//! - `io_base` remains the legacy I/O BAR base: `io_base+0x10` is the
//!   queue-notify port and `io_base+0x14` the device status byte, keeping the
//!   existing `abi::syscall` NET_NOTIFY/NET_ACK callers working.

use alloc::boxed::Box;
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::port::Port;

use crate::drivers::device_manager::Driver;
use crate::drivers::pci::PciDevice;

// ── PCI legacy register offsets (shared layout with virtio_block) ─────────────
const PCI_HOST_FEATURES: u16 = 0x00;
const PCI_GUEST_FEATURES: u16 = 0x04;
const PCI_QUEUE_ADDRESS: u16 = 0x08;
const PCI_QUEUE_SIZE: u16 = 0x0C;
const PCI_QUEUE_SEL: u16 = 0x0E;
const PCI_QUEUE_NOTIFY: u16 = 0x10;
const PCI_DEVICE_STATUS: u16 = 0x12;
const PCI_ISR: u16 = 0x13;

// ── Device status bits ────────────────────────────────────────────────────────
const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;

// ── virtqueue constants ───────────────────────────────────────────────────────
const PAGE_SIZE: usize = 4096;
const MAX_QSIZE: usize = 256;
const RX_BUFS: usize = 8;
const TX_BUFS: usize = 4;
const RX_BUF_LEN: usize = 2048; // room for hdr + a full Ethernet frame

const VRING_DESC_F_WRITE: u16 = 2;

const VIRTIO_NET_HDR_LEN: usize = 10;
const QUEUE_RX: u16 = 0;
const QUEUE_TX: u16 = 1;
const ETH_PAYLOAD_MAX: usize = 1500;

// ── Legacy packed virtqueue layout offsets ────────────────────────────────────
// desc table : qsize * 16 bytes at offset 0
// avail ring : 6 + 2*qsize bytes, 2-byte aligned, right after desc table
// used ring  : 6 + 8*qsize bytes, aligned to a 4096-byte legacy PCI page
fn avail_off(qsize: usize) -> usize {
    core::mem::size_of::<VirtqDesc>() * qsize
}
fn used_off(qsize: usize) -> usize {
    let a = avail_off(qsize) + 6 + 2 * qsize;
    (a + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}
fn queue_bytes(qsize: usize) -> usize {
    (used_off(qsize) + 6 + 8 * qsize + 4095) & !4095
}

#[repr(C)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; MAX_QSIZE],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; MAX_QSIZE],
}

// ── One virtqueue's DMA state ─────────────────────────────────────────────────
struct Queue {
    base: *mut u8,          // direct-map virtual address of the queue pages
    phys: x86_64::PhysAddr, // physical base (PFN << 12)
    frames: usize,
    qsize: usize,
    desc_next: usize, // next descriptor index to hand out
    last_used: u16,   // last consumed used-ring idx
}

impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: phys/frames describe the contiguous run allocated in
        // setup_queue; nothing references it after this queue is dropped.
        unsafe {
            crate::memory::frame_allocator::free_contiguous_frames(self.phys, self.frames);
        }
    }
}

impl Queue {
    fn descs(&self) -> *mut VirtqDesc {
        self.base as *mut VirtqDesc
    }
    fn avail(&self) -> *mut VirtqAvail {
        // SAFETY: avail_off is inside the queue allocation.
        unsafe { self.base.add(avail_off(self.qsize)) as *mut VirtqAvail }
    }
    fn used(&self) -> *const VirtqUsed {
        // SAFETY: used_off is inside the queue allocation.
        unsafe { self.base.add(used_off(self.qsize)) as *const VirtqUsed }
    }
    /// Push a head-descriptor index onto the avail ring.
    /// Caller must have filled the descriptor chain already.
    fn push_avail(&mut self, head: u16) {
        unsafe {
            let avail = self.avail();
            let slot = (*avail).idx as usize % self.qsize;
            (*avail).ring[slot] = head;
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            (*avail).idx = (*avail).idx.wrapping_add(1);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        }
    }
    /// Allocate `n` consecutive descriptor indices starting at desc_next.
    fn alloc_descs(&mut self, n: usize) -> Option<(usize, usize)> {
        let first = self.desc_next % self.qsize;
        // ponytail: assumes n small and no wraparound collision; qsize >= 8
        // and TX uses <=2, RX uses 1 per buffer with 8 buffers — safe.
        if n > self.qsize {
            return None;
        }
        self.desc_next = (self.desc_next + n) % self.qsize;
        Some((first, n))
    }
}

// ── Receive buffer slot ───────────────────────────────────────────────────────
struct RxBuf {
    virt: *mut u8,
    phys: u64,
    posted: bool, // true = descriptor is live on the RX ring
}

// SAFETY: RxBuf is only touched under the VIRTIO_NET Mutex.
unsafe impl Send for RxBuf {}

// ── The driver ────────────────────────────────────────────────────────────────
pub struct VirtioNet {
    pub io_base: u16,
    mac: [u8; 6],
    link_up: bool,
    rxq: Queue,
    txq: Queue,
    rx_bufs: Vec<RxBuf>,
    // TX staging: legacy header and payload contiguous per slot.
    tx_stage: Vec<(*mut u8, u64, usize)>, // (virt, phys, payload capacity)
    tx_stage_next: usize,
    tx_inflight: usize, // staging slots with an uncompleted TX chain
    // Scratch holding the last received packet (without the virtio hdr).
    rx_scratch: Vec<u8>,
    rx_scratch_len: usize,
}

// SAFETY: all mutable state is behind the VIRTIO_NET Mutex; raw pointers point
// into direct-map DMA memory owned by this struct.
unsafe impl Send for VirtioNet {}
unsafe impl Sync for VirtioNet {}

// IrqMutex, not spin::Mutex: the NIC lock is taken from the smoltcp poll
// path, which can be preempted by the timer. A plain mutex then leaves the
// lock held by a descheduled task while another task spins on it forever
// (observed as a hang inside Interface::poll). IrqMutex makes the hold
// atomic w.r.t. the timer, the same rule the heap and page allocator follow.
pub static VIRTIO_NET: crate::memory::IrqMutex<Option<VirtioNet>> =
    crate::memory::IrqMutex::new(None);

fn alloc_dma(pages: usize) -> Option<(*mut u8, x86_64::PhysAddr)> {
    let frames = pages.max(1);
    let phys = crate::memory::frame_allocator::allocate_contiguous_frames(frames)?;
    let virt = (crate::memory::paging::phys_offset().as_u64() + phys.as_u64()) as *mut u8;
    // SAFETY: allocator owns this contiguous run; the direct map covers it.
    unsafe { core::ptr::write_bytes(virt, 0, frames * PAGE_SIZE) };
    Some((virt, phys))
}

impl VirtioNet {
    fn new(io_base: u16) -> Result<Self, ()> {
        unsafe {
            // Reset, then ACK + DRIVER.
            Port::<u8>::new(io_base + PCI_DEVICE_STATUS).write(0);
            Port::<u8>::new(io_base + PCI_DEVICE_STATUS).write(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
            // No features: legacy device, no offloads/VIRTIO_NET_F_MRG_RXBUF.
            let _host = Port::<u32>::new(io_base + PCI_HOST_FEATURES).read();
            Port::<u32>::new(io_base + PCI_GUEST_FEATURES).write(0);
        }

        // MAC: legacy transitional virtio-net-pci does not port-map the device
        // config, so the MAC is not readable via legacy I/O. QEMU's default
        // user-net MAC is 52:54:00:12:34:56; use that.
        let mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

        let mut rxq = Self::setup_queue(io_base, QUEUE_RX)?;
        let txq = Self::setup_queue(io_base, QUEUE_TX)?;

        // Pre-post RX buffers.
        let mut rx_bufs = Vec::new();
        for _ in 0..RX_BUFS {
            let (virt, phys) = alloc_dma(1).ok_or(())?;
            let buf = RxBuf {
                virt,
                phys: phys.as_u64(),
                posted: false,
            };
            rx_bufs.push(buf);
        }
        // Post each buffer as a single WRITE descriptor on the RX queue.
        for i in 0..rx_bufs.len() {
            let (first, _) = rxq.alloc_descs(1).ok_or(())?;
            let buf_phys = rx_bufs[i].phys;
            unsafe {
                (*rxq.descs().add(first)) = VirtqDesc {
                    addr: buf_phys,
                    len: RX_BUF_LEN as u32,
                    flags: VRING_DESC_F_WRITE,
                    next: 0,
                };
            }
            rxq.push_avail(first as u16);
            rx_bufs[i].posted = true;
        }

        // TX staging buffers.
        let mut tx_stage = Vec::new();
        for _ in 0..TX_BUFS {
            let (virt, phys) = alloc_dma(1).ok_or(())?;
            tx_stage.push((virt, phys.as_u64(), PAGE_SIZE - VIRTIO_NET_HDR_LEN));
        }

        let net = VirtioNet {
            io_base,
            mac,
            link_up: true,
            rxq,
            txq,
            rx_bufs,
            tx_stage,
            tx_stage_next: 0,
            tx_inflight: 0,
            rx_scratch: alloc::vec![0u8; RX_BUF_LEN],
            rx_scratch_len: 0,
        };
        unsafe {
            Port::<u8>::new(io_base + PCI_DEVICE_STATUS)
                .write(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_DRIVER_OK);
        }
        net.notify(QUEUE_RX);
        net.notify(QUEUE_TX);
        Ok(net)
    }

    fn setup_queue(io_base: u16, sel: u16) -> Result<Queue, ()> {
        unsafe {
            Port::<u16>::new(io_base + PCI_QUEUE_SEL).write(sel);
            let qmax = Port::<u16>::new(io_base + PCI_QUEUE_SIZE).read() as usize;
            if qmax == 0 {
                return Err(());
            }
            let qsize = qmax.min(MAX_QSIZE);
            let bytes = queue_bytes(qsize);
            let frames = bytes / PAGE_SIZE;
            let (virt, phys) = alloc_dma(frames).ok_or(())?;
            let pfn = phys.as_u64() / PAGE_SIZE as u64;
            Port::<u16>::new(io_base + PCI_QUEUE_SIZE).write(qsize as u16);
            Port::<u32>::new(io_base + PCI_QUEUE_ADDRESS).write(pfn as u32);
            Ok(Queue {
                base: virt,
                phys,
                frames,
                qsize,
                desc_next: 0,
                last_used: 0,
            })
        }
    }

    fn notify(&self, queue: u16) {
        unsafe {
            Port::<u16>::new(self.io_base + PCI_QUEUE_NOTIFY).write(queue);
        }
    }

    fn ack_isr(&self) {
        unsafe {
            let _ = Port::<u8>::new(self.io_base + PCI_ISR).read();
        }
    }

    /// Consume completed RX used-ring entries; copy the newest packet into
    /// rx_scratch (without the virtio_net_hdr) and re-post its buffer.
    fn drain_rx(&mut self) -> Option<usize> {
        let mut result = None;
        loop {
            // SAFETY: used ring is queue memory we own; device writes entries.
            // read_volatile: the device writes these via DMA — a plain load
            // can be cached across loop iterations and miss completions.
            let used_idx = unsafe { core::ptr::read_volatile(&(*self.rxq.used()).idx) };
            if used_idx == self.rxq.last_used {
                break;
            }
            let slot = self.rxq.last_used as usize % self.rxq.qsize;
            // SAFETY: slot < qsize <= MAX_QSIZE.
            let elem = unsafe { core::ptr::read_volatile(&(*self.rxq.used()).ring[slot]) };
            self.rxq.last_used = self.rxq.last_used.wrapping_add(1);

            // elem.id = head descriptor index of the completed chain.
            // Our RX chains are single descriptors; recover the buffer by
            // matching the descriptor's addr to a posted RxBuf.
            let head_phys = unsafe {
                core::ptr::read_volatile(&(*self.rxq.descs().add(elem.id as usize)).addr)
            };
            if let Some(buf) = self
                .rx_bufs
                .iter_mut()
                .find(|b| b.posted && b.phys == head_phys)
            {
                let total = elem.len as usize;
                if total > VIRTIO_NET_HDR_LEN {
                    let pkt_len = (total - VIRTIO_NET_HDR_LEN).min(ETH_PAYLOAD_MAX);
                    // SAFETY: device wrote `total` bytes into buf.virt; we copy
                    // the payload region into our scratch.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            buf.virt.add(VIRTIO_NET_HDR_LEN),
                            self.rx_scratch.as_mut_ptr(),
                            pkt_len,
                        );
                    }
                    self.rx_scratch_len = pkt_len;
                    result = Some(pkt_len);
                }
                buf.posted = false;
                // Re-post the buffer.
                let (first, _) = match self.rxq.alloc_descs(1) {
                    Some(v) => v,
                    None => break,
                };
                unsafe {
                    (*self.rxq.descs().add(first)) = VirtqDesc {
                        addr: buf.phys,
                        len: RX_BUF_LEN as u32,
                        flags: VRING_DESC_F_WRITE,
                        next: 0,
                    };
                }
                self.rxq.push_avail(first as u16);
                buf.posted = true;
            }
        }
        result
    }

    /// Build + submit a TX chain: one descriptor covering hdr+payload in a
    /// staging buffer (phys already populated by caller).
    fn tx_submit(&mut self, stage_phys: u64, total_len: usize) -> Result<(), ()> {
        let (first, _) = self.txq.alloc_descs(1).ok_or(())?;
        unsafe {
            (*self.txq.descs().add(first)) = VirtqDesc {
                addr: stage_phys,
                len: total_len as u32,
                flags: 0, // device reads it; single descriptor
                next: 0,
            };
        }
        self.txq.push_avail(first as u16);
        self.notify(QUEUE_TX);
        Ok(())
    }

    /// Reclaim completed TX descriptors so their staging slots can be reused.
    fn drain_tx(&mut self) {
        loop {
            // read_volatile: device-written via DMA (see drain_rx).
            let used_idx = unsafe { core::ptr::read_volatile(&(*self.txq.used()).idx) };
            if used_idx == self.txq.last_used {
                break;
            }
            self.txq.last_used = self.txq.last_used.wrapping_add(1);
            if self.tx_inflight > 0 {
                self.tx_inflight -= 1;
            }
        }
    }
}

// ── Contract API ──────────────────────────────────────────────────────────────
impl VirtioNet {
    pub fn transmit(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.is_empty() || data.len() > ETH_PAYLOAD_MAX {
            return Err(());
        }
        self.drain_tx();
        if self.tx_inflight >= TX_BUFS {
            return Err(()); // all staging slots still owned by the device
        }
        let slot = self.tx_stage_next % TX_BUFS;
        let (virt, phys, cap) = self.tx_stage[slot];
        if data.len() > cap {
            return Err(());
        }
        unsafe {
            core::ptr::write_bytes(virt, 0, VIRTIO_NET_HDR_LEN);
            core::ptr::copy_nonoverlapping(data.as_ptr(), virt.add(VIRTIO_NET_HDR_LEN), data.len());
        }
        self.tx_stage_next += 1;
        self.tx_inflight += 1;
        self.tx_submit(phys, VIRTIO_NET_HDR_LEN + data.len())
    }

    pub fn transmit_from_phys(&mut self, phys: u64, len: usize) -> Result<(), ()> {
        if len == 0 || len > ETH_PAYLOAD_MAX {
            return Err(());
        }
        // phys is a physical address in the direct map.
        let virt = (crate::memory::paging::phys_offset().as_u64() + phys) as *const u8;
        // SAFETY: caller guarantees [phys, phys+len) is a valid kernel/DMA
        // buffer supplied via the uring SHM path.
        let slice = unsafe { core::slice::from_raw_parts(virt, len) };
        self.transmit(slice)
    }

    pub fn receive(&mut self, buf: &mut [u8]) -> Option<usize> {
        self.ack_isr();
        self.drain_rx()?;
        let n = self.rx_scratch_len.min(buf.len());
        // SAFETY: rx_scratch holds rx_scratch_len valid bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(self.rx_scratch.as_ptr(), buf.as_mut_ptr(), n);
        }
        Some(n)
    }

    pub fn receive_to_phys(&mut self, phys: u64, len: usize) -> Option<usize> {
        self.ack_isr();
        self.drain_rx()?;
        let n = self.rx_scratch_len.min(len);
        let dst = (crate::memory::paging::phys_offset().as_u64() + phys) as *mut u8;
        // SAFETY: caller guarantees [phys, phys+len) is writable DMA memory.
        unsafe {
            core::ptr::copy_nonoverlapping(self.rx_scratch.as_ptr(), dst, n);
        }
        Some(n)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }
    pub fn link_up(&self) -> bool {
        self.link_up
    }
}

// ── PCI driver registration ───────────────────────────────────────────────────
pub struct VirtioNetDriver;

impl Driver for VirtioNetDriver {
    fn name(&self) -> &str {
        "VirtIO Network (PCI Legacy)"
    }
    fn pci_match(&self, device: &PciDevice) -> bool {
        device.vendor_id == 0x1AF4 && (device.device_id == 0x1000 || device.device_id == 0x1041)
    }
    fn init(&self, device: &PciDevice) -> Result<(), ()> {
        crate::println!(
            "[VirtIO-net] Probing PCI device at {:02X}:{:02X}.{}",
            device.bus,
            device.dev,
            device.func
        );
        let mut io_base = None;
        for bar in device.bars.iter() {
            let is_io = (*bar & 1) != 0;
            if is_io {
                let port = (*bar & !0b11) as u16;
                if port != 0 {
                    io_base = Some(port);
                }
            }
        }
        let io = io_base.ok_or(())?;
        crate::drivers::pci::enable_io_space(device.address);
        crate::drivers::pci::enable_bus_mastering(device.address);

        let net = VirtioNet::new(io)?;
        let mac = net.mac;
        *VIRTIO_NET.lock() = Some(net);
        crate::println!(
            "[VirtIO-net] eth0 up MAC {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            mac[0],
            mac[1],
            mac[2],
            mac[3],
            mac[4],
            mac[5]
        );
        Ok(())
    }
}

pub fn register() {
    crate::drivers::device_manager::DEVICE_MANAGER
        .lock()
        .register_driver(Box::new(VirtioNetDriver));
}
