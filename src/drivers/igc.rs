//! Intel I225-V (igc, 8086:15f3) Ethernet: one RX/TX queue pair, polled.
//!
//! Ported from ferrite `kernel/src/igc.rs` (commit c763556): register map,
//! software/firmware semaphore, MDIC/PHY bring-up, reset sequence and the
//! descriptor formats are Ferrite's. Not ported: MSI-X (Ziqa's stack has no
//! IRQ wake path and polls, like virtio-net), checksum/TSO offload (smoltcp
//! here checksums in software), pause resolution, and the MAC-loopback
//! self-test.
//!
//! QEMU has no igc device, so this is compile-verified only; the virtio-net
//! path through the same `net::nic` seam is what boot tests exercise.
//! BAR0 is reached through the direct map like xHCI's: on bare metal that
//! needs the map to cover the BAR and be uncached.
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering, fence};

use crate::drivers::pci::{PCI_DEVICES, enable_bus_mastering, enable_memory_space};
use crate::memory::IrqMutex;
use crate::memory::paging::phys_offset;
use crate::net::nic::Nic;

// ---- registers (BAR0) ----
const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const EECD: u32 = 0x0010;
const CTRL_EXT: u32 = 0x0018;
const MDIC: u32 = 0x0020;
const ICR: u32 = 0x1500;
const IMS: u32 = 0x1508;
const IMC: u32 = 0x150C;
const EIMS: u32 = 0x1524;
const EIMC: u32 = 0x1528;
const EIAC: u32 = 0x152C;
const EIAM: u32 = 0x1530;
const GPIE: u32 = 0x1514;
const IVAR0: u32 = 0x1700;
const IVAR_MISC: u32 = 0x1740;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const PHPM: u32 = 0x0E14;
const EEER: u32 = 0x0E30;
const IPCNFG: u32 = 0x0E38;
const RXPBS: u32 = 0x2404;
const TXPBS: u32 = 0x3404;
const RFCTL: u32 = 0x5008;
const MTA: u32 = 0x5200;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;
const MANC: u32 = 0x5820;
const SWSM: u32 = 0x5B50;
const SW_FW_SYNC: u32 = 0x5B5C;
const FCAL: u32 = 0x0028;
const FCAH: u32 = 0x002C;
const FCT: u32 = 0x0030;
const FCTTV: u32 = 0x0170;
const FCRTL: u32 = 0x2160;
const FCRTH: u32 = 0x2168;

// CTRL bits
const CTRL_FD: u32 = 1 << 0;
const CTRL_GIO_MASTER_DISABLE: u32 = 1 << 2;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_SPEED_MASK: u32 = 7 << 8;
const CTRL_FRCSPD: u32 = 1 << 11;
const CTRL_FRCDPX: u32 = 1 << 12;
const CTRL_RST: u32 = 1 << 26;
const CTRL_RFCE: u32 = 1 << 27;
const CTRL_TFCE: u32 = 1 << 28;
const CTRL_PHY_RST: u32 = 1 << 31;
// STATUS bits
const STATUS_FD: u32 = 1 << 0;
const STATUS_LU: u32 = 1 << 1;
const STATUS_SPEED_100: u32 = 1 << 6;
const STATUS_SPEED_1000: u32 = 1 << 7;
const STATUS_GIO_MASTER_ENABLE: u32 = 1 << 19;
const STATUS_SPEED_2500: u32 = 1 << 22;

// PHY (Clause 22 over MDIC, PHY address 0)
const PHY_BMCR: u32 = 0;
const PHY_ANAR: u32 = 4;
const PHY_ANLPAR: u32 = 5;
const PHY_1000T_CTRL: u32 = 9;
const BMCR_PDOWN: u16 = 1 << 11;
const BMCR_AN_RESTART: u16 = 1 << 9;
const BMCR_AN_ENABLE: u16 = 1 << 12;
const MMD_AN: u32 = 7;
const MMD_AN_MGBT_CTRL: u32 = 0x20;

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
    fn set(&self, off: u32, bits: u32) {
        self.w(off, self.r(off) | bits)
    }
    fn clear(&self, off: u32, bits: u32) {
        self.w(off, self.r(off) & !bits)
    }
    fn flush(&self) {
        let _ = self.r(STATUS);
    }
}

fn tsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Busy-wait on the calibrated TSC. `probe` runs from `net::init`, after
/// `timer::calibrate_tsc`.
fn udelay(us: u64) {
    let end = tsc() + us * crate::timer::TSC_PER_US.load(Ordering::Relaxed).max(1);
    while tsc() < end {
        core::hint::spin_loop();
    }
}

/// Poll `cond` every `step` µs, up to `tries` times.
fn poll(tries: u32, step: u64, mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..tries {
        if cond() {
            return true;
        }
        udelay(step);
    }
    cond()
}

// ---- software/firmware semaphore ----
const SWSM_SMBI: u32 = 1 << 0;
const SWSM_SWESMBI: u32 = 1 << 1;
const SYNC_PHY0: u32 = 1 << 1;

fn hw_sem_get(r: Regs) -> bool {
    // SMBI: a read that returns 0 means we now own it
    if !poll(2000, 50, || r.r(SWSM) & SWSM_SMBI == 0) {
        // a stuck SMBI left by an earlier driver: clear once and retry
        r.clear(SWSM, SWSM_SMBI | SWSM_SWESMBI);
        if !poll(2000, 50, || r.r(SWSM) & SWSM_SMBI == 0) {
            return false;
        }
    }
    if !poll(2000, 50, || {
        r.set(SWSM, SWSM_SWESMBI);
        r.r(SWSM) & SWSM_SWESMBI != 0
    }) {
        r.clear(SWSM, SWSM_SMBI | SWSM_SWESMBI);
        return false;
    }
    true
}
fn hw_sem_put(r: Regs) {
    r.clear(SWSM, SWSM_SMBI | SWSM_SWESMBI)
}

fn swfw_acquire(r: Regs, mask: u32) -> bool {
    for _ in 0..200 {
        if !hw_sem_get(r) {
            return false;
        }
        let s = r.r(SW_FW_SYNC);
        if s & (mask | mask << 16) == 0 {
            r.w(SW_FW_SYNC, s | mask);
            hw_sem_put(r);
            return true;
        }
        hw_sem_put(r);
        udelay(5000);
    }
    false
}
fn swfw_release(r: Regs, mask: u32) {
    // bounded: hw_sem_get retries for ~200 ms; clear our bit regardless
    let got = hw_sem_get(r);
    r.clear(SW_FW_SYNC, mask);
    if got {
        hw_sem_put(r)
    }
}

// ---- MDIC ----
const MDIC_OP_WRITE: u32 = 1 << 26;
const MDIC_OP_READ: u32 = 2 << 26;
const MDIC_READY: u32 = 1 << 28;
const MDIC_ERROR: u32 = 1 << 30;

fn mdic(r: Regs, cmd: u32) -> Option<u16> {
    r.w(MDIC, cmd);
    let mut v = 0;
    if !poll(1920, 50, || {
        v = r.r(MDIC);
        v & MDIC_READY != 0
    }) || v & MDIC_ERROR != 0
    {
        return None;
    }
    Some(v as u16)
}
fn phy_read(r: Regs, reg: u32) -> Option<u16> {
    if !swfw_acquire(r, SYNC_PHY0) {
        return None;
    }
    let v = mdic(r, MDIC_OP_READ | reg << 16);
    swfw_release(r, SYNC_PHY0);
    v
}
fn phy_write(r: Regs, reg: u32, val: u16) -> bool {
    if !swfw_acquire(r, SYNC_PHY0) {
        return false;
    }
    let ok = mdic(r, MDIC_OP_WRITE | reg << 16 | val as u32).is_some();
    swfw_release(r, SYNC_PHY0);
    ok
}
/// Clause 45 MMD register through the Clause 22 indirection (regs 13/14).
fn mmd_read(r: Regs, dev: u32, reg: u32) -> Option<u16> {
    phy_write(r, 13, dev as u16).then_some(())?;
    phy_write(r, 14, reg as u16).then_some(())?;
    phy_write(r, 13, 0x4000 | dev as u16).then_some(())?;
    let v = phy_read(r, 14);
    phy_write(r, 13, 0);
    v
}
fn mmd_write(r: Regs, dev: u32, reg: u32, val: u16) -> bool {
    phy_write(r, 13, dev as u16)
        && phy_write(r, 14, reg as u16)
        && phy_write(r, 13, 0x4000 | dev as u16)
        && phy_write(r, 14, val)
        && phy_write(r, 13, 0)
}

/// The device answered all-ones: it fell off the bus.
fn gone(r: Regs, v: u32) -> bool {
    v == u32::MAX && r.r(CTRL) == u32::MAX
}

/// Reset the MAC, take control from firmware, set up filters, EEE off,
/// reset and power up the PHY, start autonegotiation.
fn reset(r: Regs) -> Result<[u8; 6], &'static str> {
    if gone(r, r.r(STATUS)) {
        return Err("device not responding");
    }
    r.w(IMC, u32::MAX);
    r.w(EIMC, u32::MAX);
    // quiesce DMA before reset
    r.set(CTRL, CTRL_GIO_MASTER_DISABLE);
    if !poll(800, 2000, || r.r(STATUS) & STATUS_GIO_MASTER_ENABLE == 0) {
        crate::println!("igc: master disable timed out");
    }
    r.w(RCTL, 0);
    r.w(TCTL, 1 << 3); // PSP
    r.flush();
    udelay(10_000);
    r.set(CTRL, CTRL_RST);
    udelay(3_000);
    if !poll(10, 2000, || r.r(EECD) & (1 << 9) != 0) {
        return Err("NVM auto-read did not finish");
    }
    r.w(IMC, u32::MAX);
    r.w(EIMC, u32::MAX);
    let _ = r.r(ICR);
    // the driver owns the device now
    r.set(CTRL_EXT, 1 << 28);
    r.w(RXPBS, 0xA2);
    r.w(TXPBS, 0x0400_0014);
    // EEE off before autonegotiation (link drops)
    r.clear(IPCNFG, 0x1C);
    r.clear(EEER, 0x7 << 16);
    // MAC address, loaded from NVM at reset
    let (lo, hi) = (r.r(RAL0), r.r(RAH0));
    let mac = [
        lo as u8,
        (lo >> 8) as u8,
        (lo >> 16) as u8,
        (lo >> 24) as u8,
        hi as u8,
        (hi >> 8) as u8,
    ];
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err("no valid MAC address");
    }
    // unicast filter (flush between halves: some bridges merge writes), clear the rest
    r.w(RAL0, lo);
    r.flush();
    r.w(RAH0, (hi & 0xffff) | 1 << 31);
    r.flush();
    for i in 1..16 {
        r.w(RAL0 + 8 * i, 0);
        r.flush();
        r.w(RAH0 + 8 * i, 0);
        r.flush();
    }
    for i in 0..128 {
        r.w(MTA + 4 * i, 0);
    }
    r.set(RFCTL, 1 << 16); // IPV6_EX_DIS, hardware erratum
    // PHY reset (unless manageability blocks it), then power-up
    if r.r(MANC) & (1 << 18) == 0 {
        if !swfw_acquire(r, SYNC_PHY0) {
            return Err("PHY semaphore");
        }
        let c = r.r(CTRL);
        r.w(CTRL, c | CTRL_PHY_RST);
        r.flush();
        udelay(100);
        r.w(CTRL, c);
        r.flush();
        udelay(150);
        // RST_COMPL (PHPM bit 8) is not reported by this part's firmware;
        // the poll is a bounded delay
        let _ = poll(10_000, 1, || r.r(PHPM) & (1 << 8) != 0);
        udelay(100);
        swfw_release(r, SYNC_PHY0);
    }
    let bmcr = phy_read(r, PHY_BMCR).ok_or("PHY read")?;
    phy_write(r, PHY_BMCR, bmcr & !BMCR_PDOWN);
    // MAC: speed and duplex from autonegotiation, link up
    r.w(
        CTRL,
        (r.r(CTRL) & !(CTRL_FRCSPD | CTRL_FRCDPX | CTRL_SPEED_MASK | CTRL_FD)) | CTRL_SLU,
    );
    // advertise 10/100 half+full, pause (symmetric + asymmetric), 1000 full, 2500 full
    let anar = phy_read(r, PHY_ANAR).ok_or("PHY read")?;
    phy_write(r, PHY_ANAR, (anar & !0x0FE0) | 0x01E0 | 0x0400 | 0x0800);
    let gt = phy_read(r, PHY_1000T_CTRL).ok_or("PHY read")?;
    phy_write(r, PHY_1000T_CTRL, (gt & !0x0100) | 0x0200);
    let mg = mmd_read(r, MMD_AN, MMD_AN_MGBT_CTRL).ok_or("PHY MMD read")?;
    mmd_write(r, MMD_AN, MMD_AN_MGBT_CTRL, mg | 0x0080);
    let bmcr = phy_read(r, PHY_BMCR).ok_or("PHY read")?;
    phy_write(r, PHY_BMCR, bmcr | BMCR_AN_ENABLE | BMCR_AN_RESTART);
    // flow control frame format and thresholds (Linux values for a 34 KB RX buffer)
    r.w(FCAL, 0x00C2_8001);
    r.w(FCAH, 0x0100);
    r.w(FCT, 0x8808);
    r.w(FCTTV, 0xFFFF);
    r.w(FCRTL, 0x5BF0 | 1 << 31);
    r.w(FCRTH, 0x5C00);
    Ok(mac)
}

/// Link state from STATUS: (up, Mb/s, full duplex).
fn link(r: Regs) -> (bool, u32, bool) {
    let s = r.r(STATUS);
    if s == u32::MAX {
        return (false, 0, false); // fell off the bus; not "link up at 2.5G"
    }
    let speed = if s & STATUS_SPEED_2500 != 0 {
        2500
    } else if s & STATUS_SPEED_1000 != 0 {
        1000
    } else if s & STATUS_SPEED_100 != 0 {
        100
    } else {
        10
    };
    (s & STATUS_LU != 0, speed, s & STATUS_FD != 0)
}

// ---- queues ----
const RDBAL: u32 = 0xC000;
const RDBAH: u32 = 0xC004;
const RDLEN: u32 = 0xC008;
const SRRCTL: u32 = 0xC00C;
const RDH: u32 = 0xC010;
const RDT: u32 = 0xC018;
const RXDCTL: u32 = 0xC028;
const TDBAL: u32 = 0xE000;
const TDBAH: u32 = 0xE004;
const TDLEN: u32 = 0xE008;
const TDH: u32 = 0xE010;
const TDT: u32 = 0xE018;
const TXDCTL: u32 = 0xE028;
const QUEUE_ENABLE: u32 = 1 << 25;

const fn eitr(v: u32) -> u32 {
    0x1680 + 4 * v
}
/// MSI-X entries: 0 link/errors, 1 the RX/TX queue pair.
const VEC_OTHER: u32 = 0;
const VEC_QUEUE: u32 = 1;
/// IDT vectors the two entries use (0x40/0x41 are xHCI's, 0x42 sound's).
const IRQ_LINK: u8 = 0x43;
const IRQ_QUEUE: u8 = 0x44;
/// Queue interrupt throttle, microseconds.
const ITR_US: u32 = 8;

const RXN: usize = 512;
const TXN: usize = 256;
/// One 2 KiB buffer per RX descriptor and per TX descriptor.
const BUF: usize = 2048;

// RX write-back status/errors (dword 2)
const RX_DD: u32 = 1 << 0;
const RX_EOP: u32 = 1 << 1;
const RX_RXE: u32 = 1 << 31;

// TX descriptors
const TXD_DTYP_DATA: u32 = 0x3 << 20;
const TXD_EOP: u32 = 1 << 24;
const TXD_IFCS: u32 = 1 << 25;
const TXD_RS: u32 = 1 << 27;
const TXD_DEXT: u32 = 1 << 29;
const TXD_STAT_DD: u32 = 1 << 0;

/// Physically contiguous zeroed memory: (physical address, kernel virtual address).
fn dma(bytes: usize) -> Option<(u64, u64)> {
    let pages = bytes.div_ceil(4096);
    let pa = crate::memory::frame_allocator::allocate_contiguous_frames(pages)?.as_u64();
    let va = phys_offset().as_u64() + pa;
    unsafe { core::ptr::write_bytes(va as *mut u8, 0, pages * 4096) };
    Some((pa, va))
}

struct RxQ {
    ring: *mut u64, // 2 x u64 per descriptor
    buf_pa: u64,    // descriptor i owns the BUF bytes at buf_pa + i * BUF
    next: usize,    // next descriptor to complete
}
struct TxQ {
    ring: *mut u64,
    buf_pa: u64,
    buf_va: u64,
    tail: usize,  // next free descriptor (slot i is descriptor i's buffer)
    clean: usize, // oldest descriptor still in flight
}
unsafe impl Send for RxQ {}
unsafe impl Send for TxQ {}

impl RxQ {
    fn desc(&self, i: usize) -> *mut u64 {
        unsafe { self.ring.add(2 * i) }
    }
    fn staterr(&self, i: usize) -> u32 {
        unsafe { core::ptr::read_volatile((self.desc(i) as *const u32).add(2)) }
    }
    fn post(&self, i: usize) {
        unsafe {
            core::ptr::write_volatile(self.desc(i), self.buf_pa + (i * BUF) as u64);
            core::ptr::write_volatile(self.desc(i).add(1), 0); // clears DD of the old write-back
        }
    }
}

impl TxQ {
    fn done(&self, i: usize) -> bool {
        unsafe {
            core::ptr::read_volatile((self.ring.add(2 * i + 1) as *const u32).add(1))
                & TXD_STAT_DD
                != 0
        }
    }
    /// Release every finished descriptor, oldest first.
    fn reclaim(&mut self) {
        while self.clean != self.tail && self.done(self.clean) {
            self.clean = (self.clean + 1) % TXN;
        }
    }
}

pub struct Igc {
    r: Regs,
    mac: [u8; 6],
    rx: IrqMutex<RxQ>,
    tx: IrqMutex<TxQ>,
    link_up: AtomicBool,
    /// Queue vector unmasked (EIAM masks it on every interrupt).
    armed: AtomicBool,
}

static IGC: spin::Once<Arc<Igc>> = spin::Once::new();

/// Queue-vector handler: the RX/TX rings have new completions.
extern "C" fn irq_queue() {
    if let Some(d) = IGC.get() {
        d.armed.store(false, Ordering::Relaxed);
        // EIAM masked the vector; re-arm once the drain below is done.
        d.arm_on_idle();
    }
}

/// Link/error vector: read ICR (clears it) and re-enable the cause.
extern "C" fn irq_other() {
    if let Some(d) = IGC.get() {
        let icr = d.r.r(ICR);
        if icr & (1 << 2) != 0 {
            d.link_poll();
        }
        if icr & (1 << 30) != 0 {
            crate::println!("igc: device reset requested (DRSTA); not handled");
        }
        d.r.w(EIMS, 1 << VEC_OTHER);
    }
}

impl Igc {
    fn setup(r: Regs, mac: [u8; 6]) -> Option<Igc> {
        let (rpa, rva) = dma(RXN * 16)?;
        let (rbuf, _) = dma(RXN * BUF)?;
        let rx = RxQ {
            ring: rva as *mut u64,
            buf_pa: rbuf,
            next: 0,
        };
        let (tpa, tva) = dma(TXN * 16)?;
        let (tbuf, tbuf_va) = dma(TXN * BUF)?;
        let tx = TxQ {
            ring: tva as *mut u64,
            buf_pa: tbuf,
            buf_va: tbuf_va,
            tail: 0,
            clean: 0,
        };
        // TX queue 0, then the transmitter
        r.w(TXDCTL, 0);
        r.flush();
        r.w(TDBAL, tpa as u32);
        r.w(TDBAH, (tpa >> 32) as u32);
        r.w(TDLEN, (TXN * 16) as u32);
        r.w(TDH, 0);
        r.w(TDT, 0);
        // PTHRESH 8, HTHRESH 1, WTHRESH 0: DD is written back for RS descriptors at once
        r.w(TXDCTL, QUEUE_ENABLE | 1 << 8 | 8);
        poll(100, 10, || r.r(TXDCTL) & QUEUE_ENABLE != 0);
        r.w(TCTL, 1 << 1 | 1 << 3 | 15 << 4 | 63 << 12 | 1 << 24); // EN PSP CT=15 COLD=63 RTLC
        // RX queue 0: 2 KiB buffers, advanced one-buffer descriptors. WTHRESH 1
        // writes every descriptor back at once: nothing here would flush a
        // batched write-back, as Ferrite's interrupt does.
        r.w(RXDCTL, 0);
        r.flush();
        r.w(RDBAL, rpa as u32);
        r.w(RDBAH, (rpa >> 32) as u32);
        r.w(RDLEN, (RXN * 16) as u32);
        r.w(RDH, 0);
        r.w(RDT, 0);
        r.w(SRRCTL, 1 << 25 | 4 << 8 | (BUF / 1024) as u32);
        r.w(RXDCTL, QUEUE_ENABLE | 1 << 16 | 8 << 8 | 8);
        poll(100, 10, || r.r(RXDCTL) & QUEUE_ENABLE != 0);
        // receiver: EN, broadcast, strip CRC; no long packets, no loopback
        r.w(RCTL, 1 << 1 | 1 << 15 | 1 << 26);
        for i in 0..RXN {
            rx.post(i);
        }
        fence(Ordering::Release);
        r.w(RDT, (RXN - 1) as u32); // one descriptor always held back
        Some(Igc {
            r,
            mac,
            rx: IrqMutex::new(rx),
            tx: IrqMutex::new(tx),
            link_up: AtomicBool::new(false),
            armed: AtomicBool::new(false),
        })
    }

    /// Unmask the queue vector when there is nothing left to drain: a new
    /// completion after this raises the interrupt again (MSI-X auto-masks).
    fn arm_on_idle(&self) {
        if !self.armed.swap(true, Ordering::Relaxed) {
            self.r.w(EIMS, 1 << VEC_QUEUE);
        }
    }

    /// MSI-X: entry 0 link/errors, entry 1 the queue pair; both auto-clear
    /// and auto-mask. Link-change causes (IMS) are enabled separately.
    fn interrupts(&self) {
        let r = self.r;
        r.w(GPIE, 1 << 0 | 1 << 4 | 1 << 30 | 1 << 31); // NSICR MSIX_MODE EIAME PBA_SUPPORT
        r.w(IVAR_MISC, (VEC_OTHER | 0x80) << 8);
        r.w(IVAR0, (VEC_QUEUE | 0x80) | (VEC_QUEUE | 0x80) << 8); // RX0, TX0
        let _ = r.r(ICR);
        let both = 1 << VEC_OTHER | 1 << VEC_QUEUE;
        r.w(EIAC, both);
        r.w(EIAM, both);
        self.armed.store(true, Ordering::Relaxed);
        r.w(EIMS, both);
        r.w(eitr(VEC_QUEUE), 1 << 31 | ITR_US << 2);
    }
    fn link_interrupts(&self) {
        self.r.w(IMS, 1 << 2 | 1 << 28 | 1 << 30) // LSC DOUTSYNC DRSTA
    }

    /// Track STATUS.LU; logs each change.
    fn link_poll(&self) {
        let (up, speed, fd) = link(self.r);
        if self.link_up.swap(up, Ordering::Relaxed) == up {
            return;
        }
        if up {
            // Flow control, 802.3 Annex 28B: our ANAR vs the partner's ANLPAR.
            let (a, p) = (
                phy_read(self.r, PHY_ANAR).unwrap_or(0),
                phy_read(self.r, PHY_ANLPAR).unwrap_or(0),
            );
            let (ap, aa, pp, pa) = (a & 0x400 != 0, a & 0x800 != 0, p & 0x400 != 0, p & 0x800 != 0);
            let (tx, rx) = if ap && pp {
                (true, true)
            } else if !ap && aa && pp && pa {
                (true, false)
            } else if ap && aa && !pp && pa {
                (false, true)
            } else {
                (false, false)
            };
            let mut c = self.r.r(CTRL) & !(CTRL_TFCE | CTRL_RFCE);
            if tx {
                c |= CTRL_TFCE
            }
            if rx {
                c |= CTRL_RFCE
            }
            self.r.w(CTRL, c);
            crate::println!(
                "igc: link up {} Mb/s {} duplex, pause tx {} rx {}",
                speed,
                if fd { "full" } else { "half" },
                tx,
                rx
            );
        } else {
            crate::println!("igc: link down");
        }
    }
}

impl Nic for Igc {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.link_poll();
        self.link_up.load(Ordering::Relaxed)
    }

    /// Deliver the next good frame; errored ones are recycled on the way.
    /// False when none is left.
    fn recv(&self, f: &mut dyn FnMut(&[u8])) -> bool {
        self.link_poll();
        let mut q = self.rx.lock();
        loop {
            let i = q.next;
            let se = q.staterr(i);
            if se & RX_DD == 0 {
                drop(q);
                self.arm_on_idle();
                return false;
            }
            fence(Ordering::Acquire);
            let len = (unsafe { core::ptr::read_volatile((q.desc(i) as *const u16).add(6)) }
                as usize)
                .min(BUF);
            q.next = (i + 1) % RXN;
            let good = se & RX_EOP != 0 && se & RX_RXE == 0;
            if good {
                let va = phys_offset().as_u64() + q.buf_pa + (i * BUF) as u64;
                f(unsafe { core::slice::from_raw_parts(va as *const u8, len) });
            }
            // give the buffer back; descriptor i stays the held-back one
            q.post(i);
            fence(Ordering::Release);
            self.r.w(RDT, i as u32);
            if good {
                return true;
            }
        }
    }

    fn send(&self, frame: &[u8]) -> bool {
        if frame.len() > BUF {
            return false;
        }
        self.link_poll();
        if !self.link_up.load(Ordering::Relaxed) {
            // no link: the frame is lost on the wire anyway; never queue work the MAC won't fetch
            return true;
        }
        let mut q = self.tx.lock();
        q.reclaim();
        if (q.tail + 1) % TXN == q.clean {
            return false;
        }
        let i = q.tail;
        let len = frame.len();
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                (q.buf_va as *mut u8).add(i * BUF),
                len,
            );
            let cmd = TXD_DTYP_DATA | TXD_DEXT | TXD_IFCS | TXD_EOP | TXD_RS | len as u32;
            core::ptr::write_volatile(q.ring.add(2 * i), q.buf_pa + (i * BUF) as u64);
            // olinfo_status (PAYLEN) in the high dword; its DD bit is clear until write-back
            core::ptr::write_volatile(
                q.ring.add(2 * i + 1),
                cmd as u64 | ((len as u64) << 14) << 32,
            );
        }
        q.tail = (i + 1) % TXN;
        fence(Ordering::Release);
        self.r.w(TDT, q.tail as u32);
        true
    }
}

/// Probe the first I225-V and register it as the stack's NIC.
pub fn probe() {
    let Some(pci) = PCI_DEVICES
        .lock()
        .iter()
        .find(|d| d.vendor_id == 0x8086 && d.device_id == 0x15f3)
        .cloned()
    else {
        return;
    };
    let lo = pci.bars[0];
    if lo & 1 != 0 {
        return;
    }
    let mut bar = (lo & !0xF) as u64;
    if lo & 0b110 == 0b100 {
        bar |= (pci.bars[1] as u64) << 32;
    }
    if bar == 0 {
        return;
    }
    enable_bus_mastering(pci.address);
    enable_memory_space(pci.address);
    let r = Regs(phys_offset().as_u64() + bar);
    let name = alloc::format!("{:02x}:{:02x}.{}", pci.bus, pci.dev, pci.func);
    let mac = match reset(r) {
        Ok(m) => m,
        Err(e) => {
            crate::println!("igc: {}: {}", name, e);
            return;
        }
    };
    let Some(d) = Igc::setup(r, mac) else {
        crate::println!("igc: out of memory");
        return;
    };
    let d = Arc::new(d);
    IGC.call_once(|| d.clone());
    // MSI-X when the LAPIC is up (probe runs from net::init, after APIC
    // bring-up); otherwise the timer poll keeps the rings moving.
    let mut irq_kind = "poll";
    if unsafe { crate::arch::x86_64::apic::LAPIC_VADDR } != 0
        && crate::drivers::irqs::register(IRQ_LINK, irq_other)
        && crate::drivers::irqs::register(IRQ_QUEUE, irq_queue)
    {
        if let Some((cap_off, table_bir, table_off, _pba_bir, _pba_off, count)) =
            crate::drivers::xhci::msix_cap(&pci)
        {
            let (bar, io) = crate::sound::virtio::bar_address64(&pci, table_bir as usize);
            if !io && bar != 0 && count >= 2
                && crate::drivers::xhci::msix_program(bar, table_off, 0, IRQ_LINK).is_ok()
                && crate::drivers::xhci::msix_program(bar, table_off, 1, IRQ_QUEUE).is_ok()
            {
                let ctrl = crate::sound::virtio::cfg_r16(&pci, cap_off.wrapping_add(2));
                crate::sound::virtio::cfg_w16(&pci, cap_off.wrapping_add(2), (ctrl | 0x8000) & !0x4000);
                d.interrupts();
                d.link_interrupts();
                irq_kind = "msi-x";
            }
        }
    }
    crate::println!(
        "igc: {} I225-V rev {:02x} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} irq {}",
        name, pci.revision, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], irq_kind
    );
    crate::net::nic::register(d);
}
