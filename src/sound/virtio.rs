//! virtio 1.x over PCI (modern interface only) and split virtqueues.
//!
//! Guest physical addresses go to the device directly: QEMU's virtio devices
//! see guest RAM without an IOMMU, and the direct map gives every page a
//! kernel virtual address. Ring memory is ordinary write-back RAM; virtio
//! requires coherent DMA, so only compiler/CPU ordering barriers are needed.
//!
//! Ported from ferrite `kernel/src/virtio.rs` (commit c763556). Adapted to
//! ZiqaKernel: DMA pages come from `memory::frame_allocator` contiguous
//! runs, BAR mapping from the `PciDevice` + `pci_config_read/write` port-IO
//! helpers, and `pci.caps`/`r8`/`r32`/`map_bar` are local helpers over the
//! PCI config space walk.
use alloc::sync::Arc;
use core::sync::atomic::{Ordering, fence};
use x86_64::PhysAddr;

use crate::drivers::pci::{PciDevice, pci_config_read, pci_config_write};
use crate::memory::paging::phys_offset;

pub const F_VERSION_1: u64 = 1 << 32;

const STATUS_ACK: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;

/// Virtual address for a physical DMA address (direct map).
#[inline]
fn p2v(pa: u64) -> u64 {
    phys_offset().as_u64() + pa
}

/// Allocate `count` contiguous, zeroed 4 KiB DMA frames. Returns the
/// physical base address (page-aligned). Caller frees with
/// `free_contiguous_frames(pa, count)`.
fn alloc_contig(count: usize) -> Option<u64> {
    let pa = crate::memory::frame_allocator::allocate_contiguous_frames(count)?;
    let va = p2v(pa.as_u64());
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, count * 4096);
    }
    Some(pa.as_u64())
}

/// Free a contiguous run allocated by `alloc_contig`.
fn free_contig(pa: u64, count: usize) {
    // SAFETY: `pa` came from alloc_contig and nothing references it.
    unsafe {
        crate::memory::frame_allocator::free_contiguous_frames(PhysAddr::new(pa), count);
    }
}

// ── PCI config-space helpers ────────────────────────────────────────────────
// `pci_config_read`/`pci_config_write` operate on 32-bit dwords at
// 0xFC-aligned offsets. The helpers below read/write 8/16/32-bit values at
// arbitrary offsets by read-modify-write on the containing dword.

pub(crate) fn cfg_r8(dev: &PciDevice, off: u8) -> u8 {
    let d = pci_config_read(dev.bus, dev.dev, dev.func, off & !3);
    ((d >> ((off & 3) * 8)) & 0xFF) as u8
}
pub(crate) fn cfg_r16(dev: &PciDevice, off: u8) -> u16 {
    let d = pci_config_read(dev.bus, dev.dev, dev.func, off & !3);
    ((d >> ((off & 3) * 8)) & 0xFFFF) as u16
}
pub(crate) fn cfg_r32(dev: &PciDevice, off: u8) -> u32 {
    pci_config_read(dev.bus, dev.dev, dev.func, off)
}
pub(crate) fn cfg_w8(dev: &PciDevice, off: u8, v: u8) {
    let base = off & !3;
    let shift = (off & 3) * 8;
    let d = pci_config_read(dev.bus, dev.dev, dev.func, base);
    let d = (d & !(0xFFu32 << shift)) | ((v as u32) << shift);
    pci_config_write(dev.bus, dev.dev, dev.func, base, d);
}
pub(crate) fn cfg_w16(dev: &PciDevice, off: u8, v: u16) {
    let base = off & !2;
    let shift = (off & 2) * 8;
    let d = pci_config_read(dev.bus, dev.dev, dev.func, base);
    let d = (d & !(0xFFFFu32 << shift)) | ((v as u32) << shift);
    pci_config_write(dev.bus, dev.dev, dev.func, base, d);
}
pub(crate) fn cfg_w32(dev: &PciDevice, off: u8, v: u32) {
    pci_config_write(dev.bus, dev.dev, dev.func, off, v);
}

/// 64-bit memory BAR address: (phys, is_io). `bars[i]` holds the low dword;
/// a 64-bit BAR's high dword sits in the next slot.
pub(crate) fn bar_address64(dev: &PciDevice, idx: usize) -> (u64, bool) {
    let lo = dev.bars[idx];
    let is_io = lo & 1 != 0;
    if is_io {
        (lo as u64 & !0b11, true)
    } else if lo & 0b110 == 0b100 {
        // 64-bit BAR: high dword in next slot
        let hi = dev.bars[idx + 1];
        (((hi as u64) << 32) | (lo as u64 & !0b1111), false)
    } else {
        (lo as u64 & !0b1111, false)
    }
}

/// Map a BAR window at offset `o` for `len` bytes into the kernel direct
/// map. Returns the kernel virtual address (0 on failure).
fn map_bar(dev: &PciDevice, bar: usize, o: u64, _len: u64) -> u64 {
    let (pa, is_io) = bar_address64(dev, bar);
    if is_io || pa == 0 {
        return 0;
    }
    p2v(pa + o)
}

/// The device's common, notify, ISR and device-specific config windows.
pub struct Transport {
    pub pci: PciDevice,
    common: u64,
    notify: u64,
    notify_mult: u32,
    pub device: u64,
}

macro_rules! rw {
    ($get:ident, $set:ident, $t:ty, $off:expr) => {
        fn $get(&self) -> $t {
            unsafe { core::ptr::read_volatile((self.common + $off) as *const $t) }
        }
        #[allow(dead_code)]
        fn $set(&self, v: $t) {
            unsafe { core::ptr::write_volatile((self.common + $off) as *mut $t, v) }
        }
    };
}

impl Transport {
    rw!(dev_feature, set_dev_feature_sel, u32, 0x04);
    rw!(_drv_feature, set_drv_feature, u32, 0x0c);
    rw!(num_queues, _set_nq, u16, 0x12);
    rw!(status, set_status, u8, 0x14);
    rw!(queue_size, set_queue_size, u16, 0x18);
    rw!(_qmsix, set_queue_msix, u16, 0x1a);
    rw!(_qen, set_queue_enable, u16, 0x1c);
    rw!(queue_notify_off, _set_qno, u16, 0x1e);
    rw!(_cmsix, set_config_msix, u16, 0x10);

    fn sel(&self, off: u64, v: u32) {
        unsafe { core::ptr::write_volatile((self.common + off) as *mut u32, v) }
    }
    fn set_queue_sel(&self, q: u16) {
        unsafe { core::ptr::write_volatile((self.common + 0x16) as *mut u16, q) }
    }
    fn set_queue_addr(&self, off: u64, pa: u64) {
        unsafe { core::ptr::write_volatile((self.common + off) as *mut u64, pa) }
    }

    /// Find the vendor capabilities and map their windows; reset the device.
    pub fn new(pci: PciDevice) -> Option<Transport> {
        let (mut common, mut notify, mut notify_mult, mut device) = (0, 0, 0, 0);
        // Walk the PCI capability list (config offset 0x34 → next ptr).
        let mut pos = cfg_r8(&pci, 0x34);
        let mut guard = 0;
        while pos != 0 && guard < 48 {
            let id = cfg_r8(&pci, pos);
            let next = cfg_r8(&pci, pos + 1);
            if id == 0x09 {
                // Vendor-specific capability.
                let typ = cfg_r8(&pci, pos + 3);
                let bar = cfg_r8(&pci, pos + 4) as usize;
                let o = cfg_r32(&pci, pos + 8) as u64;
                let len = cfg_r32(&pci, pos + 12) as u64;
                match typ {
                    1 => common = map_bar(&pci, bar, o, len),
                    2 => {
                        notify = map_bar(&pci, bar, o, len);
                        notify_mult = cfg_r32(&pci, pos + 16);
                    }
                    4 => device = map_bar(&pci, bar, o, len),
                    _ => {}
                }
            }
            pos = next;
            guard += 1;
        }
        if common == 0 || notify == 0 {
            return None;
        }
        crate::drivers::pci::enable_bus_mastering(pci.address);
        crate::drivers::pci::enable_memory_space(pci.address);
        let t = Transport {
            pci,
            common,
            notify,
            notify_mult,
            device,
        };
        t.set_status(0);
        let mut spins = 0u32;
        while t.status() != 0 {
            core::hint::spin_loop();
            spins += 1;
            if spins > 1_000_000 {
                return None;
            }
        }
        t.set_status(STATUS_ACK | STATUS_DRIVER);
        Some(t)
    }

    /// Accept `want & offered`; returns the accepted set, or None if the device refuses.
    pub fn negotiate(&self, want: u64) -> Option<u64> {
        self.set_dev_feature_sel(0);
        let lo = self.dev_feature() as u64;
        self.sel(0x00, 1);
        let hi = self.dev_feature() as u64;
        let got = (lo | hi << 32) & want;
        if got & F_VERSION_1 == 0 {
            return None;
        }
        self.sel(0x08, 0);
        self.set_drv_feature(got as u32);
        self.sel(0x08, 1);
        self.set_drv_feature((got >> 32) as u32);
        self.set_status(self.status() | STATUS_FEATURES_OK);
        if self.status() & STATUS_FEATURES_OK == 0 {
            return None;
        }
        Some(got)
    }

    pub fn queues(&self) -> u16 {
        self.num_queues()
    }

    /// Set up queue `q` with at most `max` entries, interrupting on MSI-X entry `msix`.
    pub fn queue(&self, q: u16, max: u16, msix: u16) -> Option<Queue> {
        self.set_queue_sel(q);
        let n = self.queue_size().min(max);
        if n == 0 {
            return None;
        }
        self.set_queue_size(n);
        let vq = Queue::new(n)?;
        self.set_queue_addr(0x20, vq.desc_pa);
        self.set_queue_addr(0x28, vq.avail_pa);
        self.set_queue_addr(0x30, vq.used_pa);
        self.set_queue_msix(msix);
        let off = self.queue_notify_off() as u64;
        let mut vq = vq;
        vq.notify = (self.notify + off * self.notify_mult as u64) as *mut u16;
        vq.index = q;
        self.set_queue_enable(1);
        Some(vq)
    }

    pub fn config_msix(&self, v: u16) {
        self.set_config_msix(v)
    }
    pub fn ready(&self) {
        self.set_status(self.status() | STATUS_DRIVER_OK)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

/// A split virtqueue. Not internally locked: the owner serialises access.
pub struct Queue {
    size: u16,
    desc: *mut Desc,
    avail: *mut u16, // flags, idx, ring[size], used_event
    used: *mut u8,   // flags u16, idx u16, ring[size] {id u32, len u32}, avail_event
    desc_pa: u64,
    avail_pa: u64,
    used_pa: u64,
    frames_pa: u64,
    frames_count: usize,
    free_head: u16,
    pub num_free: u16,
    avail_idx: u16,
    last_used: u16,
    notify: *mut u16,
    index: u16,
}
unsafe impl Send for Queue {}

impl Queue {
    fn new(size: u16) -> Option<Queue> {
        let n = size as usize;
        let bytes = 16 * n + 6 + 2 * n;
        let used_off = (bytes + 4095) & !4095;
        let total = used_off + 6 + 8 * n;
        let order = (total.div_ceil(4096)).next_power_of_two().trailing_zeros() as usize;
        let count = 1usize << order;
        let pa = alloc_contig(count)?;
        let va = p2v(pa);
        let desc = va as *mut Desc;
        for i in 0..n {
            unsafe { (*desc.add(i)).next = (i + 1) as u16 }
        }
        Some(Queue {
            size,
            desc,
            avail: (va + 16 * n as u64) as *mut u16,
            used: (va + used_off as u64) as *mut u8,
            desc_pa: pa,
            avail_pa: pa + 16 * n as u64,
            used_pa: pa + used_off as u64,
            frames_pa: pa,
            frames_count: count,
            free_head: 0,
            num_free: size,
            avail_idx: 0,
            last_used: 0,
            notify: core::ptr::null_mut(),
            index: 0,
        })
    }

    /// Queue a chain of buffers: `out` read by the device, then `inp` written by it.
    /// Returns the head descriptor id (the token handed back by `pop`).
    pub fn push(&mut self, out: &[(u64, u32)], inp: &[(u64, u32)]) -> Option<u16> {
        let total = (out.len() + inp.len()) as u16;
        if total == 0 || total > self.num_free {
            return None;
        }
        let head = self.free_head;
        let mut idx = head;
        let mut last = head;
        for (i, &(pa, len)) in out.iter().chain(inp.iter()).enumerate() {
            let d = unsafe { &mut *self.desc.add(idx as usize) };
            d.addr = pa;
            d.len = len;
            d.flags = if i >= out.len() { DESC_WRITE } else { 0 }
                | if (i as u16) + 1 < total { DESC_NEXT } else { 0 };
            last = idx;
            idx = d.next;
        }
        self.free_head = unsafe { (*self.desc.add(last as usize)).next };
        self.num_free -= total;
        let slot = (self.avail_idx % self.size) as usize;
        unsafe { core::ptr::write_volatile(self.avail.add(2 + slot), head) };
        self.avail_idx = self.avail_idx.wrapping_add(1);
        fence(Ordering::Release);
        unsafe { core::ptr::write_volatile(self.avail.add(1), self.avail_idx) };
        Some(head)
    }

    /// Tell the device new buffers are available (skipped when it asked not to be told).
    pub fn kick(&self) {
        fence(Ordering::SeqCst);
        let flags = unsafe { core::ptr::read_volatile(self.used as *const u16) };
        if flags & 1 == 0 {
            unsafe { core::ptr::write_volatile(self.notify, self.index) }
        }
    }

    /// Next completed chain: (head token, bytes written by the device). Frees its descriptors.
    pub fn pop(&mut self) -> Option<(u16, u32)> {
        let idx = unsafe { core::ptr::read_volatile((self.used as *const u16).add(1)) };
        if idx == self.last_used {
            return None;
        }
        fence(Ordering::Acquire);
        let slot = (self.last_used % self.size) as usize;
        let e = unsafe { self.used.add(4 + 8 * slot) as *const u32 };
        let (id, len) = unsafe {
            (
                core::ptr::read_volatile(e),
                core::ptr::read_volatile(e.add(1)),
            )
        };
        self.last_used = self.last_used.wrapping_add(1);
        // return the chain to the free list
        let mut i = id as u16;
        let mut n = 1;
        loop {
            let d = unsafe { &*self.desc.add(i as usize) };
            if d.flags & DESC_NEXT == 0 {
                break;
            }
            i = d.next;
            n += 1;
        }
        unsafe { (*self.desc.add(i as usize)).next = self.free_head };
        self.free_head = id as u16;
        self.num_free += n;
        Some((id as u16, len))
    }

    /// The descriptor id the next single-buffer push() will take.
    pub fn peek_free(&self) -> u16 {
        self.free_head
    }

    pub fn has_used(&self) -> bool {
        unsafe { core::ptr::read_volatile((self.used as *const u16).add(1)) != self.last_used }
    }

    /// The avail ring's flags word, for masking interrupts without the
    /// owner's lock (from an interrupt handler): see `set_interrupts`.
    pub fn avail_flags(&self) -> *mut u16 {
        self.avail
    }

    /// Ask the device not to interrupt (polling) or to interrupt again.
    pub fn set_interrupts(&mut self, on: bool) {
        unsafe {
            core::ptr::write_volatile(self.avail, if on { 0 } else { 1 });
        }
        fence(Ordering::SeqCst);
    }
    pub fn size(&self) -> u16 {
        self.size
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        free_contig(self.frames_pa, self.frames_count);
    }
}

