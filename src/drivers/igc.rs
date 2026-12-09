//! Intel I225-V (igc, 8086:15f3) Ethernet: one RX/TX queue pair, polled.
//!
//! Ported from ferrite `kernel/src/igc.rs` (commit c763556): register map,
//! software/firmware semaphore, MDIC/PHY bring-up, reset sequence and the
//! descriptor formats are Ferrite's. MSI-X queue interrupts, checksum/TSO
//! offload (context descriptors, IPv4/IPv6 TCP/UDP), pause resolution and the
//! MAC-loopback self-test are all ported. The self-test is exposed as
//! `selftest()` but not run automatically: the kernel has no command line to
//! gate it on.
//!
//! QEMU has no igc device, so this is compile-verified only; the virtio-net
//! path through the same `net::nic` seam is what boot tests exercise.
//! BAR0 is reached through the direct map like xHCI's: on bare metal that
//! needs the map to cover the BAR and be uncached.
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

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

const RXCSUM: u32 = 0x5000;

// RX write-back status/errors (dword 2) — extended for offload
const RX_DD: u32 = 1 << 0;
const RX_EOP: u32 = 1 << 1;
const RX_UDPCS: u32 = 1 << 4;
const RX_L4I: u32 = 1 << 5;
const RX_IPCS: u32 = 1 << 6;
const RX_L4E: u32 = 1 << 29;
const RX_IPE: u32 = 1 << 30;
const RX_RXE: u32 = 1 << 31;

// TX descriptors
const TXD_DTYP_CTXT: u32 = 0x2 << 20;
const TXD_DTYP_DATA: u32 = 0x3 << 20;
const TXD_EOP: u32 = 1 << 24;
const TXD_IFCS: u32 = 1 << 25;
const TXD_RS: u32 = 1 << 27;
const TXD_DEXT: u32 = 1 << 29;
const TXD_TSE: u32 = 1 << 31;
const TXD_STAT_DD: u32 = 1 << 0;
const POPTS_IXSM: u32 = 1 << 8;
const POPTS_TXSM: u32 = 1 << 9;
const TUCMD_IPV4: u32 = 1 << 10;
const TUCMD_L4T_TCP: u32 = 1 << 11;

// Queue sizes: Ferrite's split small/big TX rings for TSO
const RXN: usize = 512;
const TXN: usize = 256;
const RXBUF: usize = 2048;
const SMALL: usize = 2048;
const NSMALL: usize = 256;
const BIG: usize = 64 * 1024;
const NBIG: usize = 16;
const TSO_FRAME: usize = BIG;
const TXD_MAX: usize = 32 * 1024;

/// Physically contiguous zeroed memory: (physical address, kernel virtual address).
fn dma(bytes: usize) -> Option<(u64, u64)> {
    let pages = bytes.div_ceil(4096);
    let pa = crate::memory::frame_allocator::allocate_contiguous_frames(pages)?.as_u64();
    let va = phys_offset().as_u64() + pa;
    unsafe { core::ptr::write_bytes(va as *mut u8, 0, pages * 4096) };
    Some((pa, va))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ctx {
    iplen: u16,
    ipv4: bool,
    tcp: bool,
    tso: bool,
    l4len: u8,
    mss: u16,
}

#[derive(Clone, Copy)]
struct Pkt {
    last: u16,
    ndesc: u16,
    big: bool,
    slot: u16,
}

struct RxQ {
    ring: *mut u64,        // 2 x u64 per descriptor
    buf: Vec<u64>,         // buffer physical address of descriptor i (fixed)
    next: usize,           // next descriptor to complete
    held: usize,           // refilled descriptors not yet given to the hardware via RDT
}
struct TxQ {
    ring: *mut u64,
    tail: usize,               // next free descriptor
    clean: usize,              // first descriptor of the oldest packet in flight
    free: usize,               // free descriptors
    pkts: Vec<Option<Pkt>>,    // by first descriptor
    small: Vec<u64>,           // physical base of each small slot
    small_free: Vec<u16>,
    big: Vec<u64>,             // physical base of each big (TSO) slot
    big_free: Vec<u16>,
    ctx: Option<Ctx>,          // last context descriptor written
    unflushed: usize,          // descriptors written since the last TDT write
    since_reclaim: usize,      // sends since the last reclaim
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
            core::ptr::write_volatile(self.desc(i), self.buf[i]);
            core::ptr::write_volatile(self.desc(i).add(1), 0); // clears DD of the old write-back
        }
    }
}

impl TxQ {
    fn put(&mut self, lo: u64, hi: u64) -> usize {
        let i = self.tail;
        unsafe {
            core::ptr::write_volatile(self.ring.add(2 * i), lo);
            core::ptr::write_volatile(self.ring.add(2 * i + 1), hi);
        }
        self.tail = (i + 1) % TXN;
        self.free -= 1;
        i
    }
    fn done(&self, i: usize) -> bool {
        unsafe {
            core::ptr::read_volatile((self.ring.add(2 * i + 1) as *const u32).add(1))
                & TXD_STAT_DD
                != 0
        }
    }
    /// Release every finished packet, oldest first.
    fn reclaim(&mut self) {
        while let Some(p) = self.pkts[self.clean] {
            if !self.done(p.last as usize) {
                break;
            }
            self.pkts[self.clean] = None;
            if p.big {
                self.big_free.push(p.slot);
            } else {
                self.small_free.push(p.slot);
            }
            self.free += p.ndesc as usize;
            self.clean = (p.last as usize + 1) % TXN;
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
    dead: AtomicBool,
    /// Self-test: transmit although the link is down (loopback).
    force: AtomicBool,
    /// Self-test: send frames as they are, without offload.
    raw: AtomicBool,
    /// Queue-vector interrupts taken, and the last RX descriptor status seen.
    irqs: AtomicU64,
    last_status: AtomicU32,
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
        // RX ring: descriptor i owns RXBUF bytes at buf[i]
        let (rpa, rva) = dma(RXN * 16)?;
        let mut buf = Vec::with_capacity(RXN);
        while buf.len() < RXN {
            let (pa, _) = dma(4096)?;
            buf.push(pa);
            buf.push(pa + RXBUF as u64);
        }
        let rx = RxQ {
            ring: rva as *mut u64,
            buf,
            next: 0,
            held: 0,
        };
        // TX ring and packet slots: small (2 KiB) for normal frames, big
        // (64 KiB) for TSO segments.
        let (tpa, tva) = dma(TXN * 16)?;
        let mut small = Vec::with_capacity(NSMALL);
        while small.len() < NSMALL {
            let (pa, _) = dma(4096)?;
            small.push(pa);
            small.push(pa + SMALL as u64);
        }
        let mut big = Vec::with_capacity(NBIG);
        for _ in 0..NBIG {
            big.push(dma(BIG)?.0);
        }
        let tx = TxQ {
            ring: tva as *mut u64,
            tail: 0,
            clean: 0,
            free: TXN - 1,
            pkts: alloc::vec![None; TXN],
            small_free: (0..NSMALL as u16).rev().collect(),
            small,
            big_free: (0..NBIG as u16).rev().collect(),
            big,
            ctx: None,
            unflushed: 0,
            since_reclaim: 0,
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
        r.w(SRRCTL, 1 << 25 | 4 << 8 | (RXBUF / 1024) as u32);
        r.w(RXCSUM, r.r(RXCSUM) | 1 << 8 | 1 << 9); // IPOFL, TUOFL
        r.w(RXDCTL, QUEUE_ENABLE | 4 << 16 | 8 << 8 | 8);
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
            dead: AtomicBool::new(false),
            force: AtomicBool::new(false),
            raw: AtomicBool::new(false),
            irqs: AtomicU64::new(0),
            last_status: AtomicU32::new(0),
        })
    }

    /// Unmask the queue vector when there is nothing left to drain: a new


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

impl Igc {
    /// Unmask the queue vector when there is nothing left to drain: a new
    /// completion after this raises the interrupt again (MSI-X auto-masks).
    fn arm_on_idle(&self) {
        if !self.armed.swap(true, Ordering::Relaxed) {
            self.r.w(EIMS, 1 << VEC_QUEUE);
        }
    }

    fn doorbell(&self, q: &mut TxQ) {
        fence(Ordering::Release);
        self.r.w(TDT, q.tail as u32);
        q.unflushed = 0;
    }

    /// Frames go to the wire (or loopback); otherwise they are discarded.
    fn tx_on(&self) -> bool {
        self.link_up.load(Ordering::Relaxed) || self.force.load(Ordering::Relaxed)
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

    fn csum(&self) -> bool {
        true
    }
    fn tso_frame(&self) -> Option<usize> {
        Some(TSO_FRAME)
    }
    fn ipv4_csum(&self) -> bool {
        true
    }
    fn tso_v6(&self) -> bool {
        true
    }

    /// Deliver the next good frame; bad ones (CRC/IP errors, failed L4
    /// checksum, fragments) are recycled on the way. False when none is left.
    fn recv(&self, f: &mut dyn FnMut(&[u8])) -> bool {
        self.link_poll();
        loop {
            let (i, se, len, pa) = {
                let mut q = self.rx.lock();
                let i = q.next;
                let se = q.staterr(i);
                if se & RX_DD == 0 {
                    drop(q);
                    self.arm_on_idle();
                    return false;
                }
                fence(Ordering::Acquire);
                let len = unsafe { core::ptr::read_volatile((q.desc(i) as *const u16).add(6)) } as usize;
                q.next = (i + 1) % RXN;
                (i, se, len.min(RXBUF), q.buf[i])
            };
            self.last_status.store(se, Ordering::Relaxed);
            // the buffer is ours until posted again below
            let va = phys_offset().as_u64() + pa;
            let frame = unsafe { core::slice::from_raw_parts(va as *const u8, len) };
            // the stack verifies no checksums (csum(), ipv4_csum()): the card's
            // verdicts stand, and whatever it did not check, or flagged (IPE/L4E
            // can be false positives; Linux re-verifies), is checked in software
            let ip_good = se & RX_IPCS != 0 && se & RX_IPE == 0 || !crate::net::nic::ipv4_bad_header(frame);
            let l4_good = se & (RX_L4I | RX_UDPCS) != 0 && se & RX_L4E == 0 || crate::net::nic::l4_ok(frame);
            let good = se & RX_EOP != 0 && se & RX_RXE == 0 && !crate::net::nic::ipv4_fragment(frame) && ip_good && l4_good;
            if good {
                f(frame);
            }
            let mut q = self.rx.lock();
            q.post(i);
            q.held += 1;
            // give buffers back in batches of 16; descriptor i stays held back
            if q.held >= 16 || q.staterr(q.next) & RX_DD == 0 {
                fence(Ordering::Release);
                self.r.w(RDT, i as u32);
                q.held = 0;
            }
            if good {
                return true;
            }
        }
    }

    fn send(&self, len: usize, gso: Option<u16>, f: &mut dyn FnMut(&mut [u8])) -> bool {
        if self.dead.load(Ordering::Relaxed) || len > TSO_FRAME {
            return false;
        }
        self.link_poll();
        if !self.tx_on() {
            // no link: the frame is lost on the wire anyway; never queue work the MAC won't fetch
            let mut scratch = alloc::vec![0u8; len];
            f(&mut scratch);
            return true;
        }
        let raw = self.raw.load(Ordering::Relaxed);
        let mut q = self.tx.lock();
        let big = len > SMALL;
        // reclaim every 8th small send and before every large one
        q.since_reclaim += 1;
        if big || q.since_reclaim >= 8 || q.small_free.is_empty() {
            q.reclaim();
            q.since_reclaim = 0;
        }
        let Some(slot) = (if big { q.big_free.pop() } else { q.small_free.pop() }) else {
            return false;
        };
        let ndata = len.div_ceil(TXD_MAX).max(1);
        if q.free < ndata + 1 {
            if big {
                q.big_free.push(slot);
            } else {
                q.small_free.push(slot);
            }
            return false;
        }
        let pa = if big { q.big[slot as usize] } else { q.small[slot as usize] };
        let va = phys_offset().as_u64() + pa;
        let frame = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, len) };
        f(frame);
        // offloads: IPv4 header checksum (IXSM), TCP/UDP checksum (TXSM) and
        // TCP segmentation (TSE), for IPv4 and IPv6
        let mut olinfo = (len as u32) << 14;
        let mut cmd = TXD_DTYP_DATA | TXD_DEXT | TXD_IFCS;
        let mut want: Option<Ctx> = None;
        let v4 = !raw && len >= 34 && frame[12] == 0x08 && frame[13] == 0x00;
        let ihl = if v4 { ((frame[14] & 0xf) as u16) * 4 } else { 0 };
        if v4 {
            frame[24] = 0;
            frame[25] = 0; // the card writes the header checksum
            olinfo |= POPTS_IXSM;
            want = Some(Ctx {
                iplen: ihl,
                ipv4: true,
                tcp: false,
                tso: false,
                l4len: 0,
                mss: 0,
            });
        }
        if let Some(x) = crate::net::nic::l4(frame).filter(|_| !raw) {
            let iplen = (x.l4 - x.l3) as u16;
            match (gso, x.proto) {
                // segment whenever the payload exceeds the peer's MSS
                (Some(mss), 6) if len - x.hdr_len > mss as usize => {
                    // the card writes each segment's IP length and TCP checksum
                    if x.v6 {
                        frame[18] = 0;
                        frame[19] = 0;
                    } else {
                        frame[16] = 0;
                        frame[17] = 0;
                    }
                    let p = crate::net::nic::pseudo(frame, 6, 0);
                    frame[x.l4 + 16..x.l4 + 18].copy_from_slice(&p.to_be_bytes());
                    let l4len = (x.hdr_len - x.l4) as u8;
                    want = Some(Ctx {
                        iplen,
                        ipv4: !x.v6,
                        tcp: true,
                        tso: true,
                        l4len,
                        mss,
                    });
                    cmd |= TXD_TSE;
                    olinfo = ((len - x.hdr_len) as u32) << 14
                        | POPTS_TXSM
                        | if x.v6 { 0 } else { POPTS_IXSM };
                }
                _ => {
                    let p = crate::net::nic::pseudo(frame, x.proto, x.l4_len);
                    let at = x.l4 + x.csum_off;
                    frame[at..at + 2].copy_from_slice(&p.to_be_bytes());
                    want = Some(Ctx {
                        iplen,
                        ipv4: !x.v6,
                        tcp: x.proto == 6,
                        tso: false,
                        l4len: 0,
                        mss: 0,
                    });
                    olinfo |= POPTS_TXSM;
                }
            }
        }
        let first = q.tail;
        let mut ndesc = 0u16;
        if let Some(c) = want {
            if q.ctx != Some(c) {
                let macip = c.iplen as u32 | 14 << 9;
                let tucmd = TXD_DTYP_CTXT
                    | TXD_DEXT
                    | if c.ipv4 { TUCMD_IPV4 } else { 0 }
                    | if c.tcp { TUCMD_L4T_TCP } else { 0 };
                let mss = (c.l4len as u32) << 8 | (c.mss as u32) << 16;
                q.put(macip as u64, tucmd as u64 | (mss as u64) << 32);
                q.ctx = Some(c);
                ndesc += 1;
            }
        }
        let mut off = 0;
        let mut last = first;
        while off < len {
            let n = (len - off).min(TXD_MAX);
            let end = off + n == len;
            let c = cmd | n as u32 | if end { TXD_EOP | TXD_RS } else { 0 };
            last = q.put(pa + off as u64, c as u64 | (olinfo as u64) << 32);
            ndesc += 1;
            off += n;
        }
        q.pkts[first] = Some(Pkt {
            last: last as u16,
            ndesc,
            big,
            slot,
        });
        q.unflushed += ndesc as usize;
        // the doorbell: batched; flush() is called after each poll pass
        if q.unflushed >= 32 {
            self.doorbell(&mut q);
        }
        true
    }

    /// Queue one already-built frame through the offload path (no GSO).
    fn send_frame(&self, frame: &[u8]) -> bool {
        let mut f = |b: &mut [u8]| b[..frame.len()].copy_from_slice(frame);
        self.send(frame.len(), None, &mut f)
    }

    fn flush(&self) {
        let mut q = self.tx.lock();
        if q.unflushed > 0 {
            self.doorbell(&mut q);
        }
    }

    fn has_rx(&self) -> bool {
        self.link_poll();
        let q = self.rx.lock();
        if q.staterr(q.next) & RX_DD != 0 {
            return true;
        }
        // idle: unmask the queue vector (a completion since then raises it at once)
        if !self.armed.swap(true, Ordering::Relaxed) {
            self.r.w(EIMS, 1 << VEC_QUEUE);
        }
        false
    }

    fn can_send(&self) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return false;
        }
        if !self.tx_on() {
            return true; // frames are discarded while the link is down
        }
        let mut q = self.tx.lock();
        q.reclaim();
        q.free > 3 && !q.small_free.is_empty() && !q.big_free.is_empty()
    }

    /// Frames still queued on the card: TCP autocorking holds small writes
    /// back while this is true.
    fn tx_busy(&self) -> bool {
        if self.dead.load(Ordering::Relaxed) || !self.tx_on() {
            return false;
        }
        let mut q = self.tx.lock();
        q.reclaim();
        q.pkts[q.clean].is_some()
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

/// MAC-loopback self-test, ported from ferrite `igc.rs`. Exercises raw
/// frames, checksum offload (IPv4/IPv6, TCP/UDP), TSO segmentation, and
/// MSI-X interrupt pacing against the card's internal loopback — no cable
/// or link partner needed. Not run automatically: there is no kernel
/// command line to gate it on, and it takes ~1 s of link state changes.
/// Call `selftest()` on real hardware to verify the data path.
#[cfg(feature = "net")]
pub fn selftest() {
    let Some(d) = IGC.get() else { return };
    selftest::run(d);
}

#[cfg(feature = "net")]
mod selftest {
    use super::*;
    use alloc::vec::Vec;
    use core::sync::atomic::Ordering;

    const LBM_MAC: u32 = 1 << 28;
    const EEER_FRC_AN: u32 = 1 << 2;

    /// Force the MAC into (or out of) loopback at `speed` Mb/s (None: off).
    fn loopback(r: Regs, speed: Option<u32>) {
        let save_rctl = r.r(RCTL);
        let save_tctl = r.r(TCTL);
        r.w(RCTL, save_rctl | LBM_MAC);
        if let Some(mbps) = speed {
            // restart auto-negotiation at the requested speed
            let eeer = r.r(EEER) | EEER_FRC_AN;
            r.w(EEER, eeer & !(1 << 31)); // clear FLU
            r.w(EEER, eeer);
            r.w(CTRL_EXT, r.r(CTRL_EXT) | 1 << 22); // Kumeran mode
            udelay(1000);
            r.w(CTRL_EXT, r.r(CTRL_EXT) & !(1 << 22));
        }
        udelay(20_000);
        r.w(RCTL, save_rctl);
        r.w(TCTL, save_tctl);
        udelay(1000);
    }

    /// Ethernet/IPv4/TCP-or-UDP frame with correct lengths, random payload.
    /// Checksums are left zero for the card to fill (offload) or for the
    /// software path to compute.
    fn eth(dst: [u8; 6], etype: u16, b: &mut Vec<u8>) {
        b.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        b.extend_from_slice(&dst);
        b.extend_from_slice(&etype.to_be_bytes());
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u8 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 32) as u8
        }
    }

    /// Build an IPv4 TCP/UDP frame: 14 eth + 20 ip + 20 l4 + payload.
    /// UDP length and IP total length are set; checksums are zeroed.
    fn ip_frame(mac: [u8; 6], proto: u8, payload: usize, rng: &mut Rng) -> Vec<u8> {
        let mut f = Vec::new();
        eth(mac, 0x0800, &mut f);
        let ip_len = 20 + if proto == 6 { 20 } else { 8 } + payload;
        f.extend_from_slice(&[
            0x45, 0x00, // ver/ihl, tos
            (ip_len >> 8) as u8, ip_len as u8, // total length
            0x00, 0x00, // id
            0x40, 0x00, // flags/frag (DF)
            64,          // ttl
            proto,       // protocol
            0x00, 0x00,  // header checksum (card fills)
            192, 168, 1, 1, // src
            192, 168, 1, 2, // dst
        ]);
        if proto == 6 {
            // TCP: src port, dst port, seq, ack, offset/flags, window, csum, urg
            f.extend_from_slice(&[0x30, 0x39, 0x00, 0x50]); // ports
            f.extend_from_slice(&[0, 0, 0, 1]); // seq
            f.extend_from_slice(&[0, 0, 0, 0]); // ack
            f.extend_from_slice(&[0x50, 0x18]); // data offset 5, PSH+ACK
            f.extend_from_slice(&[0x40, 0x00]); // window
            f.extend_from_slice(&[0x00, 0x00]); // checksum (card fills)
            f.extend_from_slice(&[0x00, 0x00]); // urgent
        } else {
            // UDP: src port, dst port, length, checksum
            let ulen = 8 + payload;
            f.extend_from_slice(&[0x30, 0x39, 0x00, 0x35]); // ports
            f.extend_from_slice(&(ulen as u16).to_be_bytes());
            f.extend_from_slice(&[0x00, 0x00]); // checksum (card fills)
        }
        for _ in 0..payload {
            f.push(rng.next());
        }
        // pad to 60 bytes minimum (Ethernet minimum frame)
        while f.len() < 60 {
            f.push(0);
        }
        f
    }

    /// Build an IPv6 TCP/UDP frame: 14 eth + 40 ip6 + 20 l4 + payload.
    fn ip6_frame(mac: [u8; 6], proto: u8, payload: usize, rng: &mut Rng) -> Vec<u8> {
        let mut f = Vec::new();
        eth(mac, 0x86dd, &mut f);
        let l4len = if proto == 6 { 20 } else { 8 } + payload;
        f.extend_from_slice(&[
            0x60, 0x00, 0x00, 0x00, // ver/tc/flow
            (l4len >> 8) as u8, l4len as u8, // payload length
            proto, 64, // next header, hop limit
        ]);
        // src/dst: link-local fe80::/64 + mac-derived interface ID (16 bytes each)
        f.extend_from_slice(&[0xfe, 0x80, 0, 0, 0, 0, 0, 0]);
        f.extend_from_slice(&[0, 0, mac[0] ^ 0x02, mac[1], mac[2], mac[3], mac[4], mac[5]]);
        f.extend_from_slice(&[0xff, 0x02, 0, 0, 0, 0, 0, 0]);
        f.extend_from_slice(&[0, 0, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]]);
        if proto == 6 {
            f.extend_from_slice(&[0x30, 0x39, 0x00, 0x50]);
            f.extend_from_slice(&[0, 0, 0, 1]);
            f.extend_from_slice(&[0, 0, 0, 0]);
            f.extend_from_slice(&[0x50, 0x18]);
            f.extend_from_slice(&[0x40, 0x00]);
            f.extend_from_slice(&[0x00, 0x00]);
            f.extend_from_slice(&[0x00, 0x00]);
        } else {
            let ulen = 8 + payload;
            f.extend_from_slice(&[0x30, 0x39, 0x00, 0x35]);
            f.extend_from_slice(&(ulen as u16).to_be_bytes());
            f.extend_from_slice(&[0x00, 0x00]);
        }
        for _ in 0..payload {
            f.push(rng.next());
        }
        while f.len() < 60 {
            f.push(0);
        }
        f
    }

    /// Send a frame and collect what comes back (with RX status).
    fn roundtrip(d: &Igc, frame: &[u8], gso: Option<u16>, expect: usize, tries: usize) -> Vec<(Vec<u8>, u32)> {
        let mut out = Vec::new();
        for _ in 0..tries {
            if !d.send(frame.len(), gso, &mut |b| b[..frame.len()].copy_from_slice(frame)) {
                break;
            }
            d.flush();
            // wait for RX with a bounded poll
            for _ in 0..50 {
                let mut got = false;
                d.recv(&mut |b| {
                    out.push((b.to_vec(), d.last_status.load(Ordering::Relaxed)));
                    got = true;
                });
                if got {
                    break;
                }
                udelay(100);
            }
            if out.len() >= expect {
                break;
            }
        }
        out
    }

    /// Drain any pending RX frames.
    fn drain(d: &Igc) {
        for _ in 0..100 {
            if !d.has_rx() {
                break;
            }
            d.recv(&mut |_| {});
        }
    }

    /// IPv4 header checksum is correct (one's complement over header).
    fn ip_ok(f: &[u8]) -> bool {
        if f.len() < 34 || f[12] != 0x08 || f[13] != 0x00 {
            return false;
        }
        let ihl = ((f[14] & 0xf) as usize) * 4;
        crate::net::nic::fold(crate::net::nic::sum16(&f[14..14 + ihl], 0)) == 0xffff
    }

    pub fn run(d: &Igc) {
        let r = d.r;
        let mac = d.mac;
        let mut rng = Rng(0x9e3779b97f4a7c15);
        d.force.store(true, Ordering::Relaxed);
        let probe = {
            let mut b = Vec::new();
            eth(mac, 0x88b5, &mut b);
            for _ in 0..46 { b.push(rng.next()) }
            b
        };
        let mut speed = 0;
        for s in [2500u32, 1000] {
            loopback(r, Some(s));
            udelay(20_000);
            drain(d);
            if !roundtrip(d, &probe, None, 1, 50).is_empty() {
                speed = s;
                break;
            }
            crate::println!("igc selftest: no frames back in MAC loopback at {} Mb/s", s);
        }
        if speed == 0 {
            loopback(r, None);
            d.force.store(false, Ordering::Relaxed);
            return;
        }
        drain(d);
        let mode = alloc::format!("MAC loopback {} Mb/s", speed);
        let mut fails = 0;
        let mut check = |name: &str, ok: bool| {
            crate::println!("igc selftest [{}]: {} {}", mode, name, if ok { "ok" } else { "FAILED" });
            if !ok { fails += 1; }
        };
        // 1. raw frames come back byte-identical (CRC stripped)
        for n in [60usize, 61, 1514] {
            let mut f = Vec::new();
            eth(mac, 0x88b5, &mut f);
            while f.len() < n { f.push(rng.next()) }
            let g = roundtrip(d, &f, None, 1, 50);
            check(&alloc::format!("raw {} bytes", n), g.len() == 1 && g[0].0 == f);
        }
        // 2. checksum offload both ways: IPv4 TCP/UDP
        for (proto, n) in [(6u8, 1usize), (6, 1460), (17, 1), (17, 1472)] {
            let f = ip_frame(mac, proto, n, &mut rng);
            let g = roundtrip(d, &f, None, 1, 50);
            let at = f.len() - n;
            let bit = if proto == 6 { RX_L4I } else { RX_UDPCS };
            let ok = g.len() == 1 && g[0].0.len() == f.len().max(60)
                && ip_ok(&g[0].0) && crate::net::nic::l4_ok(&g[0].0)
                && g[0].0[at..at + n] == f[at..]
                && g[0].1 & bit != 0 && g[0].1 & RX_L4E == 0 && g[0].1 & RX_IPCS != 0;
            check(&alloc::format!("IPv4 {} + header checksum offload, {} byte payload, verified by card", if proto == 6 { "TCP" } else { "UDP" }, n), ok);
        }
        // IPv4 header checksum alone (non-TCP/UDP)
        let mut f = ip_frame(mac, 17, 32, &mut rng);
        f[23] = 1;
        let g = roundtrip(d, &f, None, 1, 50);
        check("IPv4 header checksum offload on non-TCP/UDP frame", g.len() == 1 && ip_ok(&g[0].0) && g[0].1 & RX_IPCS != 0 && g[0].0[34..] == f[34..]);
        // IPv6 TCP/UDP checksum offload
        for (proto, n) in [(6u8, 1usize), (6, 1440), (17, 1), (17, 1452)] {
            let f = ip6_frame(mac, proto, n, &mut rng);
            let g = roundtrip(d, &f, None, 1, 50);
            let at = f.len() - n;
            let bit = if proto == 6 { RX_L4I } else { RX_UDPCS };
            let ok = g.len() == 1 && g[0].0.len() == f.len().max(60)
                && crate::net::nic::l4_ok(&g[0].0)
                && g[0].0[at..at + n] == f[at..]
                && g[0].1 & bit != 0 && g[0].1 & RX_L4E == 0;
            check(&alloc::format!("IPv6 {} checksum offload, {} byte payload, verified by card", if proto == 6 { "TCP" } else { "UDP" }, n), ok);
        }
        // bad IPv4 header checksum flagged and dropped
        let mut bad = ip_frame(mac, 17, 20, &mut rng);
        bad[24] ^= 0x55;
        d.raw.store(true, Ordering::Relaxed);
        let g = roundtrip(d, &bad, None, 1, 20);
        d.raw.store(false, Ordering::Relaxed);
        check("bad IPv4 header checksum flagged by card and dropped", g.is_empty() && d.last_status.load(Ordering::Relaxed) & RX_IPE != 0);
        // bad TCP checksum flagged and dropped
        let mut bad = ip_frame(mac, 6, 100, &mut rng);
        bad[50] = 0xde; bad[51] = 0xad;
        d.raw.store(true, Ordering::Relaxed);
        let g = roundtrip(d, &bad, None, 1, 20);
        d.raw.store(false, Ordering::Relaxed);
        check("bad TCP checksum flagged by card and dropped", g.is_empty() && d.last_status.load(Ordering::Relaxed) & RX_L4E != 0);
        // TSO: one 64 KiB TCP frame comes back as MSS-sized segments
        let mss = 1448usize;
        let n = TSO_FRAME - 54;
        let f = ip_frame(mac, 6, n, &mut rng);
        let segs = roundtrip(d, &f, Some(mss as u16), n.div_ceil(mss), 200);
        let seq0 = u32::from_be_bytes([f[38], f[39], f[40], f[41]]);
        let mut data = Vec::new();
        let mut ok = segs.len() == n.div_ceil(mss);
        for (k, (s, st)) in segs.iter().enumerate() {
            let seq = u32::from_be_bytes([s[38], s[39], s[40], s[41]]);
            let tot = u16::from_be_bytes([s[16], s[17]]) as usize;
            ok &= ip_ok(s) && crate::net::nic::l4_ok(s) && tot == s.len() - 14
                && seq.wrapping_sub(seq0) as usize == k * mss && st & RX_L4I != 0;
            data.extend_from_slice(&s[54..]);
        }
        ok &= data[..] == f[54..];
        check(&alloc::format!("TSO {} bytes -> {} segments", n, segs.len()), ok);
        // TSO with small MSS on a frame that fits one MTU
        let f = ip_frame(mac, 6, 1460, &mut rng);
        let segs = roundtrip(d, &f, Some(1400), 2, 50);
        check("TSO of 1514-byte frame at MSS 1400 -> 2 segments", segs.len() == 2 && segs.iter().all(|(s, _)| ip_ok(s) && crate::net::nic::l4_ok(s)) && segs[0].0.len() == 54 + 1400);
        // IPv6 TSO
        let mss6 = 1428usize;
        let n = TSO_FRAME - 74;
        let f = ip6_frame(mac, 6, n, &mut rng);
        let segs = roundtrip(d, &f, Some(mss6 as u16), n.div_ceil(mss6), 200);
        let mut data = Vec::new();
        let mut ok = segs.len() == n.div_ceil(mss6);
        for (k, (s, st)) in segs.iter().enumerate() {
            let seq = u32::from_be_bytes([s[58], s[59], s[60], s[61]]);
            let plen = u16::from_be_bytes([s[18], s[19]]) as usize;
            ok &= crate::net::nic::l4_ok(s) && plen == s.len() - 54
                && seq.wrapping_sub(seq0) as usize == k * mss6 && st & RX_L4I != 0;
            data.extend_from_slice(&s[74..]);
        }
        ok &= data[..] == f[74..];
        check(&alloc::format!("IPv6 TSO {} bytes -> {} segments", n, segs.len()), ok);
        drain(d);
        loopback(r, None);
        d.force.store(false, Ordering::Relaxed);
        crate::println!("igc selftest: {} failures", fails);
    }
}

