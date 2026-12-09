//! Intel 82574L (e1000e) Ethernet: one RX/TX queue pair, legacy descriptors,
//! polled.
//!
//! QEMU emulates this controller (`-device e1000e`), so unlike igc the data
//! path here runs in boot tests. Registers follow the 82574L datasheet:
//! BAR0 MMIO, 16-byte legacy descriptors, RAL0/RAH0 for the MAC.
//!
//! Interrupts are not used: the stack polls through `net::nic`, the same way
//! the virtio-net fallback does.
use alloc::sync::Arc;
use core::sync::atomic::{Ordering, fence};

use crate::drivers::device_manager::Driver;
use crate::drivers::pci::{PciDevice, enable_bus_mastering, enable_memory_space};
use crate::memory::IrqMutex;
use crate::memory::paging::phys_offset;
use crate::net::nic::Nic;

// ---- registers (BAR0) ----
const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const EECD: u32 = 0x0010;
const EERD: u32 = 0x0014;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const RDBAL: u32 = 0x2800;
const RDBAH: u32 = 0x2804;
const RDLEN: u32 = 0x2808;
const RDH: u32 = 0x2810;
const RDT: u32 = 0x2818;
const TDBAL: u32 = 0x3800;
const TDBAH: u32 = 0x3804;
const TDLEN: u32 = 0x3808;
const TDH: u32 = 0x3810;
const TDT: u32 = 0x3818;
const MTA: u32 = 0x5200;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;

const CTRL_RST: u32 = 1 << 26;
const CTRL_SLU: u32 = 1 << 6;
const STATUS_LU: u32 = 1 << 1;

const EECD_AUTO_RD: u32 = 1 << 9;
const EERD_START: u32 = 1 << 0;
const EERD_DONE: u32 = 1 << 1;

const RCTL_EN: u32 = 1 << 1;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_RTLC: u32 = 1 << 24;

// RX descriptor write-back (legacy layout)
const RX_DD: u8 = 0x01;
const RX_EOP: u8 = 0x02;
// TX descriptor command/status
const TX_CMD_EOP: u8 = 0x01;
const TX_CMD_IFCS: u8 = 0x02;
const TX_CMD_RS: u8 = 0x08;
const TX_STAT_DD: u8 = 0x01;

const RXN: usize = 256;
const TXN: usize = 128;
const BUF: usize = 2048;

#[derive(Clone, Copy)]
struct Regs(u64);
impl Regs {
    #[inline]
    fn r(&self, off: u32) -> u32 {
        unsafe { core::ptr::read_volatile((self.0 + off as u64) as *const u32) }
    }
    #[inline]
    fn w(&self, off: u32, v: u32) {
        unsafe { core::ptr::write_volatile((self.0 + off as u64) as *mut u32, v) }
    }
    fn flush(&self) {
        let _ = self.r(STATUS);
    }
}

fn udelay(us: u64) {
    let end = unsafe { core::arch::x86_64::_rdtsc() }
        + us * crate::timer::TSC_PER_US.load(Ordering::Relaxed).max(1);
    while unsafe { core::arch::x86_64::_rdtsc() } < end {
        core::hint::spin_loop();
    }
}

/// Physically contiguous zeroed memory: (physical address, kernel virtual address).
fn dma(bytes: usize) -> Option<(u64, u64)> {
    let pages = bytes.div_ceil(4096);
    let pa = crate::memory::frame_allocator::allocate_contiguous_frames(pages)?.as_u64();
    let va = phys_offset().as_u64() + pa;
    unsafe { core::ptr::write_bytes(va as *mut u8, 0, pages * 4096) };
    Some((pa, va))
}

struct RxQ {
    ring: *mut u8, // RXN x 16-byte descriptors
    buf_pa: u64,   // descriptor i owns BUF bytes at buf_pa + i * BUF
    next: usize,
}
struct TxQ {
    ring: *mut u8,
    buf_pa: u64,
    buf_va: u64,
    tail: usize,
    clean: usize,
}
unsafe impl Send for RxQ {}
unsafe impl Send for TxQ {}

impl RxQ {
    fn desc(&self, i: usize) -> *mut u8 {
        unsafe { self.ring.add(i * 16) }
    }
    fn status(&self, i: usize) -> u8 {
        unsafe { core::ptr::read_volatile(self.desc(i).add(12)) }
    }
    fn len(&self, i: usize) -> u16 {
        unsafe { core::ptr::read_volatile((self.desc(i).add(8)) as *const u16) }
    }
    fn post(&self, i: usize) {
        unsafe {
            core::ptr::write_volatile(self.desc(i) as *mut u64, self.buf_pa + (i * BUF) as u64);
            core::ptr::write_volatile(self.desc(i).add(12), 0);
        }
    }
}

impl TxQ {
    fn desc(&self, i: usize) -> *mut u8 {
        unsafe { self.ring.add(i * 16) }
    }
    fn done(&self, i: usize) -> bool {
        unsafe { core::ptr::read_volatile(self.desc(i).add(12)) & TX_STAT_DD != 0 }
    }
    fn reclaim(&mut self) {
        while self.clean != self.tail && self.done(self.clean) {
            self.clean = (self.clean + 1) % TXN;
        }
    }
}

pub struct E1000e {
    r: Regs,
    mac: [u8; 6],
    rx: IrqMutex<RxQ>,
    tx: IrqMutex<TxQ>,
}

impl E1000e {
    fn setup(r: Regs, mac: [u8; 6]) -> Option<E1000e> {
        let (rpa, rva) = dma(RXN * 16)?;
        let (rbuf, _) = dma(RXN * BUF)?;
        let (tpa, tva) = dma(TXN * 16)?;
        let (tbuf, tbuf_va) = dma(TXN * BUF)?;
        let rx = RxQ {
            ring: rva as *mut u8,
            buf_pa: rbuf,
            next: 0,
        };
        let tx = TxQ {
            ring: tva as *mut u8,
            buf_pa: tbuf,
            buf_va: tbuf_va,
            tail: 0,
            clean: 0,
        };
        // RX ring
        r.w(RDBAL, rpa as u32);
        r.w(RDBAH, (rpa >> 32) as u32);
        r.w(RDLEN, (RXN * 16) as u32);
        r.w(RDH, 0);
        r.w(RDT, 0);
        for i in 0..RXN {
            rx.post(i);
        }
        fence(Ordering::Release);
        r.w(RDT, (RXN - 1) as u32);
        // TX ring
        r.w(TDBAL, tpa as u32);
        r.w(TDBAH, (tpa >> 32) as u32);
        r.w(TDLEN, (TXN * 16) as u32);
        r.w(TDH, 0);
        r.w(TDT, 0);
        // receiver: enable, broadcast, strip CRC, 2048-byte buffers (BSIZE 0)
        r.w(RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);
        // transmitter: enable, pad short frames, clear TDH on completion
        r.w(TCTL, TCTL_EN | TCTL_PSP | TCTL_RTLC);
        Some(E1000e {
            r,
            mac,
            rx: IrqMutex::new(rx),
            tx: IrqMutex::new(tx),
        })
    }
}

impl Nic for E1000e {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        // All-ones (device gone) must not read as link up.
        let s = self.r.r(STATUS);
        s != u32::MAX && s & STATUS_LU != 0
    }

    fn recv(&self, f: &mut dyn FnMut(&[u8])) -> bool {
        let mut q = self.rx.lock();
        loop {
            let i = q.next;
            let st = q.status(i);
            if st & RX_DD == 0 {
                return false;
            }
            fence(Ordering::Acquire);
            let len = (q.len(i) as usize).min(BUF);
            q.next = (i + 1) % RXN;
            let good = st & RX_EOP != 0;
            if good {
                let va = phys_offset().as_u64() + q.buf_pa + (i * BUF) as u64;
                f(unsafe { core::slice::from_raw_parts(va as *const u8, len) });
            }
            q.post(i);
            fence(Ordering::Release);
            self.r.w(RDT, i as u32);
            if good {
                return true;
            }
        }
    }

    fn send_frame(&self, frame: &[u8]) -> bool {
        if frame.len() > BUF {
            return false;
        }
        if !self.link_up() {
            // no link: the frame is lost on the wire anyway
            return true;
        }
        let mut q = self.tx.lock();
        q.reclaim();
        if (q.tail + 1) % TXN == q.clean {
            return false;
        }
        let i = q.tail;
        let len = frame.len() as u16;
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                (q.buf_va as *mut u8).add(i * BUF),
                len as usize,
            );
            let d = q.desc(i);
            core::ptr::write_volatile(d as *mut u64, q.buf_pa + (i * BUF) as u64);
            core::ptr::write_volatile(d.add(8) as *mut u16, len);
            core::ptr::write_volatile(d.add(10), 0); // cso
            core::ptr::write_volatile(d.add(11), TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS);
            core::ptr::write_volatile(d.add(12), 0); // status: DD clear until write-back
            core::ptr::write_volatile(d.add(13), 0); // css
            core::ptr::write_volatile(d.add(14) as *mut u16, 0); // special
        }
        q.tail = (i + 1) % TXN;
        fence(Ordering::Release);
        self.r.w(TDT, q.tail as u32);
        true
    }
}

struct E1000eDriver;
static DEV: spin::Once<Arc<E1000e>> = spin::Once::new();

impl Driver for E1000eDriver {
    fn name(&self) -> &str {
        "Intel 82574L (e1000e)"
    }
    fn pci_match(&self, device: &PciDevice) -> bool {
        device.vendor_id == 0x8086 && device.device_id == 0x10d3
    }
    fn init(&self, pci: &PciDevice) -> Result<(), ()> {
        let lo = pci.bars[0];
        if lo & 1 != 0 {
            return Err(());
        }
        let mut bar = (lo & !0xF) as u64;
        if lo & 0b110 == 0b100 {
            bar |= (pci.bars[1] as u64) << 32;
        }
        if bar == 0 {
            return Err(());
        }
        enable_bus_mastering(pci.address);
        enable_memory_space(pci.address);
        let r = Regs(phys_offset().as_u64() + bar);

        // Reset, then wait for the EEPROM auto-read the reset starts.
        r.w(CTRL, r.r(CTRL) | CTRL_RST);
        r.flush();
        udelay(1000);
        let mut tries = 0;
        while r.r(EECD) & EECD_AUTO_RD != 0 && tries < 1000 {
            udelay(100);
            tries += 1;
        }
        r.w(CTRL, r.r(CTRL) | CTRL_SLU);
        // Clear the multicast table array.
        for i in 0..128 {
            r.w(MTA + 4 * i, 0);
        }

        // The MAC is loaded into RAL0/RAH0 at reset; read the EEPROM words
        // directly if it did not.
        let (lo_mac, hi_mac) = (r.r(RAL0), r.r(RAH0));
        let mut mac = [
            lo_mac as u8,
            (lo_mac >> 8) as u8,
            (lo_mac >> 16) as u8,
            (lo_mac >> 24) as u8,
            hi_mac as u8,
            (hi_mac >> 8) as u8,
        ];
        if mac == [0; 6] || mac == [0xff; 6] || mac[0] & 1 != 0 {
            for (i, w) in mac.iter_mut().enumerate().take(6) {
                let word = if i < 4 { 0 } else { 1 };
                r.w(EERD, (word as u32) << 8 | EERD_START);
                let mut n = 0;
                while r.r(EERD) & EERD_DONE == 0 && n < 1000 {
                    udelay(10);
                    n += 1;
                }
                let d = r.r(EERD) >> 16;
                *w = if i % 2 == 0 { d as u8 } else { (d >> 8) as u8 };
            }
        }
        if mac == [0; 6] || mac == [0xff; 6] {
            crate::println!("e1000e: no valid MAC address");
            return Err(());
        }
        // Unicast filter for our address (address valid bit).
        r.w(RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        r.w(RAH0, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | 1 << 31);
        r.flush();

        let d = E1000e::setup(r, mac).ok_or(())?;
        crate::println!(
            "e1000e: {:02x}:{:02x}.{} 82574L rev {:02x} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            pci.bus, pci.dev, pci.func, pci.revision, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
        );
        let d = Arc::new(d);
        DEV.call_once(|| d.clone());
        crate::net::nic::register(d);
        Ok(())
    }
}

pub fn register() {
    crate::drivers::device_manager::DEVICE_MANAGER
        .lock()
        .register_driver(alloc::boxed::Box::new(E1000eDriver));
}
