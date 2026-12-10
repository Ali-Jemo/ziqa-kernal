//! xHCI 1.1 USB Host Controller driver (PCI class 0x0c0330).
//!
//! Ported from ferrite (`kernel/src/usb/xhci.rs`, commit c763556) and adapted
//! to ZiqaKernel's memory allocator, timer, and interrupt dispatch. Supports
//! QEMU `qemu-xhci` (1b36:000d) and bare-metal Intel xHCI (8086:*).
//!
//! Differences from upstream:
//! - DMA pages come from `memory::frame_allocator` instead of ferrite's
//!   `mm::frame`; `p2v` is `phys_offset() + pa`.
//! - Time is `timer::uptime_ms()` (ms resolution is enough; all upstream
//!   deadlines are ≥1 ms except `delay_us`, which spins on TSC).
//! - Interrupts go through `drivers::irqs` + MSI-X; when no vector is
//!   available the driver falls back to polling (`wait_cmd` already polls).
//! - `wait_until` is a bounded sleep/yield shim; correctness does not depend
//!   on it waking early.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use spin::Mutex;

use crate::drivers::pci::{PCI_DEVICES, PciDevice, pci_config_read, pci_config_write};
use crate::memory::paging::phys_offset;
use crate::process::scheduler::SCHEDULER;

// Class drivers live beside this file; `xhci.rs` + `xhci/` is the 2018
// module layout (no mod.rs inside the directory).
#[path = "xhci/hid.rs"]
pub mod hid;
#[path = "xhci/msc.rs"]
pub mod msc;
#[path = "xhci/usb_core.rs"]
pub mod usb_core;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_ISOCH: u32 = 5;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS_DEV: u32 = 11;
const TRB_CONFIG_EP: u32 = 12;
const TRB_EVAL_CTX: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_SET_TR_DEQ: u32 = 16;

const EV_TRANSFER: u32 = 32;
const EV_CMD_COMP: u32 = 33;
const EV_PORT_STATUS: u32 = 34;

pub const CC_SUCCESS: u8 = 1;
pub const CC_SHORT_PKT: u8 = 13;

pub const EP_ISOCH_OUT: u8 = 1;
pub const EP_BULK_OUT: u8 = 2;
pub const EP_INTR_OUT: u8 = 3;
pub const EP_CTRL: u8 = 4;
pub const EP_ISOCH_IN: u8 = 5;
pub const EP_BULK_IN: u8 = 6;
pub const EP_INTR_IN: u8 = 7;

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct Trb {
    param: u64,
    status: u32,
    control: u32,
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Default)]
struct ErstEntry {
    base: u64,
    size: u32,
    rsvd: u32,
}

// ── DMA helpers (ZiqaKernel frame allocator) ────────────────────────────────

/// Allocate one zeroed 4 KiB DMA page: (physical address, virtual address).
fn dma_page() -> Option<(u64, u64)> {
    use x86_64::structures::paging::{FrameAllocator, PhysFrame, Size4KiB};
    let frame = crate::memory::FRAME_ALLOCATOR
        .lock()
        .as_mut()?
        .allocate_frame()?;
    let pa = frame.start_address().as_u64();
    let va = phys_offset().as_u64() + pa;
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, 4096);
    }
    Some((pa, va))
}

fn dma_free(pa: u64) {
    use x86_64::structures::paging::{PhysFrame, Size4KiB};
    // SAFETY: `pa` came from dma_page() (a single 4 KiB frame) and nothing
    // references it after the caller drops it.
    unsafe {
        crate::memory::frame_allocator::deallocate_frame(
            PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(pa)),
        );
    }
}

/// Virtual address for a physical DMA address (direct map).
#[inline]
fn p2v(pa: u64) -> u64 {
    phys_offset().as_u64() + pa
}

struct Ring {
    pa: u64,
    va: *mut Trb,
    enq: usize,
    cycle: u32,
}
unsafe impl Send for Ring {}

impl Ring {
    fn new() -> Option<Self> {
        let (pa, va) = dma_page()?;
        let va = va as *mut Trb;
        // 255 usable TRBs + Link TRB at index 255
        unsafe {
            va.add(255).write_volatile(Trb {
                param: pa,
                status: 0,
                control: (TRB_LINK << 10) | (1 << 1), // Toggle Cycle
            });
        }
        Some(Self {
            pa,
            va,
            enq: 0,
            cycle: 1,
        })
    }
    fn push(&mut self, param: u64, status: u32, control_no_cycle: u32) -> u64 {
        let idx = self.enq;
        let trb_pa = self.pa + (idx as u64) * 16;
        let c = self.cycle;
        unsafe {
            let p = self.va.add(idx);
            (*p).param = param;
            (*p).status = status;
            fence(Ordering::Release);
            core::ptr::write_volatile(&mut (*p).control, control_no_cycle | c);
        }
        self.enq += 1;
        if self.enq == 255 {
            // Activate Link TRB with current cycle bit, then toggle cycle
            unsafe {
                let link = self.va.add(255);
                (*link).param = self.pa;
                (*link).status = 0;
                fence(Ordering::Release);
                core::ptr::write_volatile(&mut (*link).control, (TRB_LINK << 10) | (1 << 1) | c);
            }
            self.enq = 0;
            self.cycle ^= 1;
        }
        trb_pa
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        dma_free(self.pa);
    }
}

pub type IntrCallback = fn(slot: u8, ep_dci: u8, data: &[u8]);
/// Generic completion callback for async (e.g. Isochronous audio) endpoints: (slot, dci, cc, residual).
pub type XferCallback = fn(slot: u8, ep_dci: u8, cc: u8, residual: u32);

struct IntrEndpoint {
    slot: u8,
    dci: u8,
    max_pkt: u16,
    dma_pa: u64,
    dma_va: *mut u8,
    cb: IntrCallback,
}
unsafe impl Send for IntrEndpoint {}

struct AsyncEndpoint {
    slot: u8,
    dci: u8,
    cb: XferCallback,
}

struct SlotState {
    out_ctx_pa: u64,
    out_ctx_va: *mut u8,
    in_ctx_pa: u64,
    in_ctx_va: *mut u8,
    rings: [Option<Ring>; 32], // indexed by DCI 1..=31
}
unsafe impl Send for SlotState {}

struct CmdResult {
    done: bool,
    cc: u8,
    slot: u8,
}

struct XferResult {
    done: bool,
    cc: u8,
    residual: u32,
}

struct XhciInner {
    cap: u64,
    op: u64,
    rt: u64,
    db: u64,
    max_slots: u8,
    max_ports: u8,
    ctx_size: usize,
    cmd_ring: Ring,
    ev_pa: u64,
    ev_va: *const Trb,
    ev_deq: usize,
    ev_cycle: u32,
    dcbaa_va: *mut u64,
    slots: Vec<Option<Box<SlotState>>>,
    cmd_res: CmdResult,
    // Pending synchronous transfer completion indexed by (slot, dci)
    sync_wait: Option<(u8, u8)>,
    sync_res: XferResult,
    intr_eps: Vec<IntrEndpoint>,
    async_eps: Vec<AsyncEndpoint>,
}
unsafe impl Send for XhciInner {}

pub struct Xhci {
    pub pci: PciDevice,
    pub max_ports: u8,
    inner: Mutex<XhciInner>,
    cmd_lock: Mutex<()>,
    irq_count: AtomicU64,
    use_irqs: AtomicBool,
}

pub(crate) static XHCI: spin::Once<Arc<Xhci>> = spin::Once::new();
pub fn controller() -> Option<&'static Arc<Xhci>> {
    XHCI.get()
}

#[inline]
fn r32(a: u64) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
#[inline]
fn w32(a: u64, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}
#[inline]
fn w64(a: u64, v: u64) {
    unsafe {
        core::ptr::write_volatile(a as *mut u32, v as u32);
        core::ptr::write_volatile((a + 4) as *mut u32, (v >> 32) as u32);
    }
}

fn now_ns() -> u64 {
    crate::timer::uptime_ms() * 1_000_000
}

fn delay_us(us: u64) {
    let end = now_ns() + us * 1000;
    while now_ns() < end {
        core::hint::spin_loop();
    }
}

/// Sleep-ish wait used by `wait_sync_xfer`: yields the CPU when a scheduler
/// exists, otherwise spins. Bounded by the caller's deadline.
fn idle_wait() {
    if crate::arch::x86_64::interrupts_enabled() {
        SCHEDULER.schedule();
    } else {
        core::hint::spin_loop();
    }
}

impl XhciInner {
    #[inline]
    fn ring_db(&self, slot: u8, target: u32) {
        fence(Ordering::Release);
        w32(self.db + (slot as u64) * 4, target);
    }

    fn arm_intr_trb(&mut self, slot: u8, dci: u8, dma_pa: u64, max_pkt: u16) {
        if let Some(Some(st)) = self.slots.get_mut(slot as usize) {
            if let Some(ring) = st.rings[dci as usize].as_mut() {
                // Normal TRB: IOC (bit 5) | ISP (bit 2)
                ring.push(
                    dma_pa,
                    max_pkt as u32,
                    (TRB_NORMAL << 10) | (1 << 5) | (1 << 2),
                );
                self.ring_db(slot, dci as u32);
            }
        }
    }

    fn poll_events_locked(
        &mut self,
    ) -> (
        Vec<(IntrCallback, u8, u8, Vec<u8>)>,
        Vec<(XferCallback, u8, u8, u8, u32)>,
    ) {
        let mut callbacks = Vec::new();
        let mut async_cbs = Vec::new();
        let mut processed = false;
        loop {
            let trb = unsafe { core::ptr::read_volatile(self.ev_va.add(self.ev_deq)) };
            if (trb.control & 1) != self.ev_cycle {
                break;
            }
            fence(Ordering::Acquire);
            processed = true;
            let trb_type = (trb.control >> 10) & 0x3f;
            let cc = ((trb.status >> 24) & 0xff) as u8;
            match trb_type {
                EV_CMD_COMP => {
                    let slot = ((trb.control >> 24) & 0xff) as u8;
                    self.cmd_res = CmdResult {
                        done: true,
                        cc,
                        slot,
                    };
                }
                EV_TRANSFER => {
                    let slot = ((trb.control >> 24) & 0xff) as u8;
                    let dci = ((trb.control >> 16) & 0x1f) as u8;
                    let residual = trb.status & 0x00ff_ffff;
                    if self.sync_wait == Some((slot, dci)) {
                        self.sync_res = XferResult {
                            done: true,
                            cc,
                            residual,
                        };
                    } else if let Some(idx) = self
                        .intr_eps
                        .iter()
                        .position(|e| e.slot == slot && e.dci == dci)
                    {
                        let (max_pkt, dma_pa, dma_va, cb) = {
                            let e = &self.intr_eps[idx];
                            (e.max_pkt, e.dma_pa, e.dma_va, e.cb)
                        };
                        if cc == CC_SUCCESS || cc == CC_SHORT_PKT {
                            let got = (max_pkt as usize).saturating_sub(residual as usize);
                            if got > 0 {
                                let slice = unsafe {
                                    core::slice::from_raw_parts(dma_va as *const u8, got)
                                };
                                callbacks.push((cb, slot, dci, slice.to_vec()));
                            }
                        }
                        // Re-arm immediately for continuous HID reports
                        self.arm_intr_trb(slot, dci, dma_pa, max_pkt);
                    } else if let Some(ae) = self
                        .async_eps
                        .iter()
                        .find(|e| e.slot == slot && e.dci == dci)
                    {
                        async_cbs.push((ae.cb, slot, dci, cc, residual));
                    }
                }
                EV_PORT_STATUS => {}
                _ => {}
            }
            self.ev_deq += 1;
            if self.ev_deq == 256 {
                self.ev_deq = 0;
                self.ev_cycle ^= 1;
            }
        }
        if processed {
            let erdp = self.ev_pa + (self.ev_deq as u64) * 16;
            w64(self.rt + 0x20 + 0x18, erdp | (1 << 3)); // clear EHB
            let sts = r32(self.op + 0x04);
            if sts & (1 << 3) != 0 {
                w32(self.op + 0x04, 1 << 3); // W1C EINT
            }
            let iman = r32(self.rt + 0x20);
            if iman & 1 != 0 {
                w32(self.rt + 0x20, iman | 1); // W1C IP, preserve IE
            }
        }
        (callbacks, async_cbs)
    }
}

impl Xhci {
    fn dispatch_cbs(
        cbs: (
            Vec<(IntrCallback, u8, u8, Vec<u8>)>,
            Vec<(XferCallback, u8, u8, u8, u32)>,
        ),
    ) {
        for (cb, slot, dci, data) in cbs.0 {
            cb(slot, dci, &data);
        }
        for (cb, slot, dci, cc, res) in cbs.1 {
            cb(slot, dci, cc, res);
        }
    }

    fn drain_events(&self) {
        let cbs = {
            let mut g = self.inner.lock();
            g.poll_events_locked()
        };
        Self::dispatch_cbs(cbs);
    }

    /// Poll the event ring and run pending callbacks. Safe from any context;
    /// used by the IRQ shim and by synchronous waits when interrupts are off.
    pub fn poll_events(&self) {
        self.drain_events();
    }

    pub fn irq_count(&self) -> u64 {
        self.irq_count.load(Ordering::Relaxed)
    }

    fn wait_cmd(&self, timeout_ms: u64) -> Option<(u8, u8)> {
        let deadline = now_ns() + timeout_ms * 1_000_000;
        loop {
            let cbs = {
                let mut g = self.inner.lock();
                let cbs = g.poll_events_locked();
                if g.cmd_res.done {
                    let r = (g.cmd_res.cc, g.cmd_res.slot);
                    g.cmd_res.done = false;
                    drop(g);
                    Self::dispatch_cbs(cbs);
                    return Some(r);
                }
                cbs
            };
            Self::dispatch_cbs(cbs);
            if now_ns() >= deadline {
                return None;
            }
            idle_wait();
        }
    }

    fn wait_sync_xfer(&self, timeout_ms: u64) -> Option<(u8, u32)> {
        let deadline = now_ns() + timeout_ms * 1_000_000;
        let can_sleep =
            crate::arch::x86_64::interrupts_enabled() && self.use_irqs.load(Ordering::Acquire);
        loop {
            let cbs = {
                let mut g = self.inner.lock();
                let cbs = g.poll_events_locked();
                if g.sync_res.done {
                    let r = (g.sync_res.cc, g.sync_res.residual);
                    g.sync_res.done = false;
                    g.sync_wait = None;
                    drop(g);
                    Self::dispatch_cbs(cbs);
                    return Some(r);
                }
                cbs
            };
            Self::dispatch_cbs(cbs);
            let now = now_ns();
            if now >= deadline {
                let mut g = self.inner.lock();
                g.sync_wait = None;
                return None;
            }
            if can_sleep {
                idle_wait();
            } else {
                core::hint::spin_loop();
            }
        }
    }

    /// Check if root port `port` (1-based) has a connected device; power on if needed, reset, and return xHCI speed ID.
    pub fn probe_and_reset_port(&self, port: u8) -> Option<u8> {
        let portsc_addr = {
            let g = self.inner.lock();
            if port == 0 || port > g.max_ports {
                return None;
            }
            g.op + 0x400 + ((port as u64 - 1) * 0x10)
        };
        let mut v = r32(portsc_addr);
        // Ensure Port Power (PP, bit 9) is enabled on real hardware xHCI controllers
        if v & (1 << 9) == 0 {
            w32(portsc_addr, 1 << 9);
            delay_us(20_000);
            v = r32(portsc_addr);
        }
        if v & 1 == 0 {
            return None; // CCS == 0: nothing attached
        }
        // USB3 ports may already be enabled (PED=1) on connect
        if v & 2 == 0 {
            // Preserve PP (bit 9), write PR (bit 4) without touching RW1CS bits!
            w32(portsc_addr, (v & (1 << 9)) | (1 << 4));
            let deadline = now_ns() + 200_000_000; // 200 ms
            loop {
                let cur = r32(portsc_addr);
                if cur & (1 << 4) == 0 && cur & 2 != 0 {
                    // Clear PRC (bit 21) and CSC (bit 17)
                    w32(portsc_addr, (cur & (1 << 9)) | (1 << 21) | (1 << 17));
                    break;
                }
                if now_ns() >= deadline {
                    return None;
                }
                delay_us(500);
            }
        }
        delay_us(15_000); // 15 ms USB recovery
        let cur = r32(portsc_addr);
        if cur & 2 == 0 {
            return None;
        }
        let speed = ((cur >> 10) & 0xf) as u8;
        Some(speed)
    }

    pub fn enable_slot(&self) -> Option<u8> {
        let _cl = self.cmd_lock.lock();
        {
            let mut g = self.inner.lock();
            g.cmd_res.done = false;
            g.cmd_ring.push(0, 0, TRB_ENABLE_SLOT << 10);
            g.ring_db(0, 0);
        }
        let (cc, slot) = self.wait_cmd(500)?;
        if cc == CC_SUCCESS && slot > 0 {
            Some(slot)
        } else {
            None
        }
    }

    /// Address a root or hub-downstream USB device (with xHCI Route String + TT Hub Slot/Port).
    pub fn address_device_ex(
        &self,
        slot: u8,
        root_port: u8,
        route_string: u32,
        speed: u8,
        parent_hub_slot: u8,
        parent_port: u8,
    ) -> bool {
        let _cl = self.cmd_lock.lock();
        let Some((out_pa, out_va)) = dma_page() else {
            return false;
        };
        let Some((in_pa, in_va)) = dma_page() else {
            dma_free(out_pa);
            return false;
        };
        let Some(ep0_ring) = Ring::new() else {
            dma_free(out_pa);
            dma_free(in_pa);
            return false;
        };
        let ep0_pa = ep0_ring.pa;
        let out_va = out_va as *mut u8;
        let in_va = in_va as *mut u8;
        // `out_va` is now a pointer; keep `out_pa` for DCBAA.
        let mps: u32 = match speed {
            2 => 8,   // Low-Speed
            1 => 8,   // Full-Speed (updated via EVAL_CTX if bMaxPacketSize0 != 8)
            3 => 64,  // High-Speed
            _ => 512, // SuperSpeed / SuperSpeed+
        };
        {
            let mut g = self.inner.lock();
            let csz = g.ctx_size;
            unsafe {
                // Register Output Device Context in DCBAA[slot]
                core::ptr::write_volatile(g.dcbaa_va.add(slot as usize), out_pa);
                // Input Control Context (offset 0): A0=1 (Slot) | A1=1 (EP0)
                let icc = in_va as *mut u32;
                icc.add(0).write_volatile(0);
                icc.add(1).write_volatile(0x3);
                // Slot Context (offset csz)
                let sc = in_va.add(csz) as *mut u32;
                sc.add(0).write_volatile(
                    (route_string & 0x000f_ffff) | ((speed as u32) << 20) | (1 << 27),
                );
                sc.add(1).write_volatile((root_port as u32) << 16);
                // TT Hub Slot ID & TT Port Number when LS/FS device sits behind a HS hub
                let tt = if parent_hub_slot != 0 && (speed == 1 || speed == 2) {
                    (parent_hub_slot as u32) | ((parent_port as u32) << 8)
                } else {
                    0
                };
                sc.add(2).write_volatile(tt);
                // EP0 Context (offset 2 * csz)
                let ep0 = in_va.add(2 * csz) as *mut u32;
                ep0.add(0).write_volatile(0);
                ep0.add(1)
                    .write_volatile((3 << 1) | ((EP_CTRL as u32) << 3) | (mps << 16));
                ep0.add(2).write_volatile((ep0_pa as u32) | 1);
                ep0.add(3).write_volatile((ep0_pa >> 32) as u32);
                ep0.add(4).write_volatile(8);
            }
            let mut st = Box::new(SlotState {
                out_ctx_pa: out_pa,
                out_ctx_va: out_va,
                in_ctx_pa: in_pa,
                in_ctx_va: in_va,
                rings: core::array::from_fn(|_| None),
            });
            st.rings[1] = Some(ep0_ring);
            if (slot as usize) >= g.slots.len() {
                g.slots.resize_with(slot as usize + 1, || None);
            }
            g.slots[slot as usize] = Some(st);
            g.cmd_res.done = false;
            g.cmd_ring
                .push(in_pa, 0, (TRB_ADDRESS_DEV << 10) | ((slot as u32) << 24));
            g.ring_db(0, 0);
        }
        let ok = matches!(self.wait_cmd(500), Some((CC_SUCCESS, _)));
        if !ok {
            dma_free(out_pa);
            dma_free(in_pa);
        }
        ok
    }

    /// Mark an addressed slot as an external USB Hub in its xHCI Slot Context (xHCI 4.6.6).
    pub fn configure_hub(&self, slot: u8, num_ports: u8, speed: u8) -> bool {
        let _cl = self.cmd_lock.lock();
        {
            let mut g = self.inner.lock();
            let csz = g.ctx_size;
            let Some(Some(st)) = g.slots.get(slot as usize) else {
                return false;
            };
            let in_pa = st.in_ctx_pa;
            unsafe {
                core::ptr::write_bytes(st.in_ctx_va, 0, 4096);
                let icc = st.in_ctx_va as *mut u32;
                icc.add(1).write_volatile(1); // A0 (Slot Context)
                core::ptr::copy_nonoverlapping(st.out_ctx_va, st.in_ctx_va.add(csz), csz);
                let sc = st.in_ctx_va.add(csz) as *mut u32;
                let dw0 = sc.add(0).read_volatile() | (1 << 26); // Hub = 1
                let dw1 = (sc.add(1).read_volatile() & 0x00ff_ffff) | ((num_ports as u32) << 24);
                let mut dw2 = sc.add(2).read_volatile();
                if speed == 3 {
                    dw2 |= 3 << 16; // TTT = 32 FS bit-times for HS hub
                }
                sc.add(0).write_volatile(dw0);
                sc.add(1).write_volatile(dw1);
                sc.add(2).write_volatile(dw2);
            }
            g.cmd_res.done = false;
            g.cmd_ring
                .push(in_pa, 0, (TRB_CONFIG_EP << 10) | ((slot as u32) << 24));
            g.ring_db(0, 0);
        }
        matches!(self.wait_cmd(500), Some((CC_SUCCESS, _)))
    }

    pub fn sleep_ms(&self, ms: u64) {
        delay_us(ms * 1000);
    }

    pub fn update_ep0_mps(&self, slot: u8, mps: u16) -> bool {
        let _cl = self.cmd_lock.lock();
        {
            let mut g = self.inner.lock();
            let csz = g.ctx_size;
            let Some(Some(st)) = g.slots.get(slot as usize) else {
                return false;
            };
            let in_pa = st.in_ctx_pa;
            unsafe {
                core::ptr::write_bytes(st.in_ctx_va, 0, 4096);
                let icc = st.in_ctx_va as *mut u32;
                icc.add(1).write_volatile(1 << 1); // A1 (EP0)
                // Copy current EP0 context from output context
                core::ptr::copy_nonoverlapping(
                    st.out_ctx_va.add(csz),
                    st.in_ctx_va.add(2 * csz),
                    csz,
                );
                let ep0 = st.in_ctx_va.add(2 * csz) as *mut u32;
                let dw1 = ep0.add(1).read_volatile();
                ep0.add(1)
                    .write_volatile((dw1 & 0x0000_ffff) | ((mps as u32) << 16));
            }
            g.cmd_res.done = false;
            g.cmd_ring
                .push(in_pa, 0, (TRB_EVAL_CTX << 10) | ((slot as u32) << 24));
            g.ring_db(0, 0);
        }
        matches!(self.wait_cmd(500), Some((CC_SUCCESS, _)))
    }

    pub fn control_xfer(
        &self,
        slot: u8,
        setup: [u8; 8],
        data_in: bool,
        data: &mut [u8],
    ) -> Result<usize, u8> {
        let _cl = self.cmd_lock.lock();
        let len = data.len();
        if len > 4096 {
            return Err(0xff);
        }
        let dma = if len > 0 { dma_page() } else { None };
        let dma_pa = dma.map(|(pa, _)| pa).unwrap_or(0);
        if let Some((pa, va)) = dma {
            if !data_in {
                unsafe {
                    core::ptr::copy_nonoverlapping(data.as_ptr(), (va as *mut u8), len);
                }
            }
            let _ = pa;
        }
        {
            let mut g = self.inner.lock();
            let Some(Some(st)) = g.slots.get_mut(slot as usize) else {
                if let Some((pa, _)) = dma {
                    dma_free(pa);
                }
                return Err(0xff);
            };
            let Some(ring) = st.rings[1].as_mut() else {
                if let Some((pa, _)) = dma {
                    dma_free(pa);
                }
                return Err(0xff);
            };
            let trt: u32 = if len == 0 {
                0
            } else if data_in {
                3
            } else {
                2
            };
            ring.push(
                u64::from_le_bytes(setup),
                8,
                (TRB_SETUP << 10) | (1 << 6) | (trt << 16),
            );
            if len > 0 {
                let dir = if data_in { 1u32 << 16 } else { 0 };
                ring.push(dma_pa, len as u32, (TRB_DATA << 10) | dir);
            }
            let stat_dir = if len == 0 || !data_in { 1u32 << 16 } else { 0 };
            ring.push(0, 0, (TRB_STATUS << 10) | (1 << 5) | stat_dir);
            g.sync_res.done = false;
            g.sync_wait = Some((slot, 1));
            g.ring_db(slot, 1);
        }
        let res = self.wait_sync_xfer(1000);
        let out = match res {
            Some((cc, residual)) if cc == CC_SUCCESS || cc == CC_SHORT_PKT => {
                let got = len.saturating_sub(residual as usize);
                if let Some((_, va)) = dma {
                    if data_in && got > 0 {
                        unsafe {
                            core::ptr::copy_nonoverlapping(va as *const u8, data.as_mut_ptr(), got);
                        }
                    }
                }
                Ok(got)
            }
            Some((cc, _)) => Err(cc),
            None => Err(0xfe),
        };
        if let Some((pa, _)) = dma {
            dma_free(pa);
        }
        out
    }

    /// Configure a non-EP0 endpoint (`dci` = ep_num*2 + dir_in) and allocate its transfer ring.
    pub fn configure_endpoint(
        &self,
        slot: u8,
        dci: u8,
        ep_type: u8,
        max_pkt: u16,
        interval: u8,
        speed: u8,
    ) -> bool {
        if dci < 2 || dci >= 32 {
            return false;
        }
        let _cl = self.cmd_lock.lock();
        let Some(ring) = Ring::new() else {
            return false;
        };
        let ring_pa = ring.pa;
        let xhci_interval: u32 = match ep_type {
            EP_INTR_IN | EP_INTR_OUT | EP_ISOCH_IN | EP_ISOCH_OUT => {
                if speed == 1 || speed == 2 {
                    // LS/FS: bInterval in ms -> floor(log2(ms * 8)) clamped to 3..=10
                    let frames = (interval.max(1) as u32) * 8;
                    (31 - frames.leading_zeros()).clamp(3, 10)
                } else {
                    (interval.saturating_sub(1) as u32).min(15)
                }
            }
            _ => 0,
        };
        let is_isoch = ep_type == EP_ISOCH_IN || ep_type == EP_ISOCH_OUT;
        let is_periodic = is_isoch || ep_type == EP_INTR_IN || ep_type == EP_INTR_OUT;
        let cerr: u32 = if is_isoch { 0 } else { 3 }; // xHCI 4.8.2: Isoch endpoints MUST use CErr=0
        let avg_trb = if is_periodic { max_pkt as u32 } else { 1024 };
        let max_esit = if is_periodic { max_pkt as u32 } else { 0 };
        {
            let mut g = self.inner.lock();
            let csz = g.ctx_size;
            let Some(Some(st)) = g.slots.get_mut(slot as usize) else {
                return false;
            };
            let in_pa = st.in_ctx_pa;
            unsafe {
                core::ptr::write_bytes(st.in_ctx_va, 0, 4096);
                let icc = st.in_ctx_va as *mut u32;
                icc.add(1).write_volatile(1 | (1u32 << dci)); // A0 | A<dci>
                // Copy Slot Context from output context and bump Context Entries
                core::ptr::copy_nonoverlapping(st.out_ctx_va, st.in_ctx_va.add(csz), csz);
                let sc = st.in_ctx_va.add(csz) as *mut u32;
                let dw0 = sc.add(0).read_volatile();
                let cur_entries = (dw0 >> 27) & 0x1f;
                let new_entries = cur_entries.max(dci as u32);
                sc.add(0)
                    .write_volatile((dw0 & !(0x1f << 27)) | (new_entries << 27));
                // Populate Endpoint Context at offset (1 + dci) * csz
                let ep = st.in_ctx_va.add((1 + dci as usize) * csz) as *mut u32;
                ep.add(0).write_volatile(xhci_interval << 16);
                ep.add(1).write_volatile(
                    (cerr << 1) | ((ep_type as u32) << 3) | ((max_pkt as u32) << 16),
                );
                ep.add(2).write_volatile((ring_pa as u32) | 1);
                ep.add(3).write_volatile((ring_pa >> 32) as u32);
                ep.add(4).write_volatile(avg_trb | (max_esit << 16));
            }
            st.rings[dci as usize] = Some(ring);
            g.cmd_res.done = false;
            g.cmd_ring
                .push(in_pa, 0, (TRB_CONFIG_EP << 10) | ((slot as u32) << 24));
            g.ring_db(0, 0);
        }
        matches!(self.wait_cmd(500), Some((CC_SUCCESS, _)))
    }

    /// Register an interrupt-driven completion callback for an async endpoint (e.g. USB Audio Isoch OUT).
    pub fn register_async_cb(&self, slot: u8, dci: u8, cb: XferCallback) {
        let mut g = self.inner.lock();
        if let Some(e) = g
            .async_eps
            .iter_mut()
            .find(|x| x.slot == slot && x.dci == dci)
        {
            e.cb = cb;
        } else {
            g.async_eps.push(AsyncEndpoint { slot, dci, cb });
        }
    }

    /// Submit a single Isochronous TRB (Start Isoch ASAP, `SIA = 1`) for a DMA buffer at `phys_addr`
    /// and ring doorbell `(slot, dci)`. Suitable for UAC1/UAC2 adaptive Isoch OUT audio streams.
    pub fn submit_isoch(&self, slot: u8, dci: u8, phys_addr: u64, len: u32, ioc: bool) -> bool {
        let mut g = self.inner.lock();
        let Some(Some(st)) = g.slots.get_mut(slot as usize) else {
            return false;
        };
        let Some(ring) = st.rings[dci as usize].as_mut() else {
            return false;
        };
        let flags = (TRB_ISOCH << 10) | (1u32 << 31) | if ioc { 1 << 5 } else { 0 }; // SIA=1, optional IOC
        ring.push(phys_addr, len & 0x1ffff, flags);
        g.ring_db(slot, dci as u32);
        true
    }

    /// Arm a continuous auto-rearming Interrupt IN endpoint (used by USB HID kbd/mouse).
    pub fn start_intr_in(&self, slot: u8, dci: u8, max_pkt: u16, cb: IntrCallback) -> bool {
        let Some((dma_pa, dma_va)) = dma_page() else {
            return false;
        };
        let mut g = self.inner.lock();
        g.intr_eps.push(IntrEndpoint {
            slot,
            dci,
            max_pkt,
            dma_pa,
            dma_va: dma_va as *mut u8,
            cb,
        });
        g.arm_intr_trb(slot, dci, dma_pa, max_pkt);
        true
    }

    /// Reset a stalled endpoint and advance its dequeue pointer so recovery works cleanly.
    pub fn reset_endpoint(&self, slot: u8, dci: u8) -> bool {
        let _cl = self.cmd_lock.lock();
        {
            let mut g = self.inner.lock();
            g.cmd_res.done = false;
            g.cmd_ring.push(
                0,
                0,
                (TRB_RESET_EP << 10) | ((dci as u32) << 16) | ((slot as u32) << 24),
            );
            g.ring_db(0, 0);
        }
        if !matches!(self.wait_cmd(500), Some((CC_SUCCESS, _))) {
            return false;
        }
        {
            let mut g = self.inner.lock();
            let Some(Some(st)) = g.slots.get(slot as usize) else {
                return false;
            };
            let Some(ring) = st.rings[dci as usize].as_ref() else {
                return false;
            };
            let deq = (ring.pa + (ring.enq as u64) * 16) | (ring.cycle as u64);
            g.cmd_res.done = false;
            g.cmd_ring.push(
                deq,
                0,
                (TRB_SET_TR_DEQ << 10) | ((dci as u32) << 16) | ((slot as u32) << 24),
            );
            g.ring_db(0, 0);
        }
        matches!(self.wait_cmd(500), Some((CC_SUCCESS, _)))
    }

    /// Synchronous Bulk IN or OUT transfer using scatter-gather multi-page TRB chains
    /// (up to 64 KiB per doorbell + single MSI-X completion, matching SCSI READ(10)/WRITE(10)).
    pub fn bulk_xfer(&self, slot: u8, dci: u8, is_in: bool, buf: &mut [u8]) -> Result<usize, u8> {
        let _cl = self.cmd_lock.lock();
        let total = buf.len();
        if total == 0 {
            return Ok(0);
        }
        const MAX_PAGES: usize = 16; // 64 KiB per chained TD
        let mut pfns = [0u64; MAX_PAGES];
        let npages = total.div_ceil(4096).min(MAX_PAGES);
        for i in 0..npages {
            let Some((pa, _)) = dma_page() else {
                for j in 0..i {
                    dma_free(pfns[j]);
                }
                return Err(0xff);
            };
            pfns[i] = pa;
        }

        let mut done = 0usize;
        let mut err_cc = None;
        while done < total {
            let td_len = (total - done).min(npages * 4096);
            let td_pages = td_len.div_ceil(4096);
            if !is_in {
                let mut copied = 0usize;
                for i in 0..td_pages {
                    let c = (td_len - copied).min(4096);
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            buf.as_ptr().add(done + copied),
                            p2v(pfns[i]) as *mut u8,
                            c,
                        );
                    }
                    copied += c;
                }
            }
            {
                let mut g = self.inner.lock();
                let Some(Some(st)) = g.slots.get_mut(slot as usize) else {
                    err_cc = Some(0xff);
                    break;
                };
                let Some(ring) = st.rings[dci as usize].as_mut() else {
                    err_cc = Some(0xff);
                    break;
                };
                let mut queued = 0usize;
                for i in 0..td_pages {
                    let c = (td_len - queued).min(4096);
                    let last = i + 1 == td_pages;
                    let td_rem = ((td_pages - 1 - i) as u32).min(31) << 17;
                    let flags = (TRB_NORMAL << 10)
                        | if last {
                            (1 << 5) | (1 << 2) // IOC, ISP
                        } else {
                            (1 << 4) | (1 << 2) // CH, ISP
                        };
                    ring.push(pfns[i], (c as u32) | td_rem, flags);
                    queued += c;
                }
                g.sync_res.done = false;
                g.sync_wait = Some((slot, dci));
                g.ring_db(slot, dci as u32);
            }
            match self.wait_sync_xfer(2000) {
                Some((cc, residual)) if cc == CC_SUCCESS || cc == CC_SHORT_PKT => {
                    let got = td_len.saturating_sub(residual as usize);
                    if is_in && got > 0 {
                        let mut copied = 0usize;
                        for i in 0..td_pages {
                            let c = (got - copied).min(4096);
                            if c == 0 {
                                break;
                            }
                            unsafe {
                                core::ptr::copy_nonoverlapping(
                                    p2v(pfns[i]) as *const u8,
                                    buf.as_mut_ptr().add(done + copied),
                                    c,
                                );
                            }
                            copied += c;
                        }
                    }
                    done += got;
                    if cc == CC_SHORT_PKT || got < td_len {
                        break;
                    }
                }
                Some((cc, _)) => {
                    err_cc = Some(cc);
                    break;
                }
                None => {
                    err_cc = Some(0xfe);
                    break;
                }
            }
        }
        for i in 0..npages {
            dma_free(pfns[i]);
        }
        if let Some(cc) = err_cc {
            Err(cc)
        } else {
            Ok(done)
        }
    }
}

// ── PCI helpers ─────────────────────────────────────────────────────────────

/// 64-bit memory BAR address: (phys, is_io). `bars[i]` holds the low dword;
/// a 64-bit BAR's high dword sits in the next slot.
fn bar_address64(dev: &PciDevice, idx: usize) -> (u64, bool) {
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

/// Locate the MSI-X capability; returns (cap_offset, table_bir, table_off, pba_bir, pba_off, msg_count).
pub(crate) fn msix_cap(dev: &PciDevice) -> Option<(u8, u8, u32, u8, u32, u16)> {
    let mut pos = (pci_config_read(dev.bus, dev.dev, dev.func, 0x34) & 0xFF) as u8;
    let mut guard = 0;
    while pos != 0 && guard < 48 {
        let hdr = pci_config_read(dev.bus, dev.dev, dev.func, pos);
        let cap_id = hdr & 0xFF;
        let next = ((hdr >> 8) & 0xFF) as u8;
        if cap_id == 0x11 {
            // MSI-X: msg ctrl @+2, table @+4, PBA @+8
            let ctrl = pci_config_read(dev.bus, dev.dev, dev.func, pos + 2) & 0xFFFF;
            let table = pci_config_read(dev.bus, dev.dev, dev.func, pos + 4);
            let pba = pci_config_read(dev.bus, dev.dev, dev.func, pos + 8);
            let count = (ctrl & 0x7FF) + 1;
            return Some((
                pos,
                (table & 0x7) as u8,
                (table >> 3) & !0x7,
                (pba & 0x7) as u8,
                (pba >> 3) & !0x7,
                count as u16,
            ));
        }
        pos = next;
        guard += 1;
    }
    None
}

/// Program one MSI-X table entry inside the BAR window.
/// Entry layout: +0 message address (8 bytes), +8 message data (4),
/// +12 vector control (4, bit0 = mask).
pub(crate) fn msix_program(bar_phys: u64, table_off: u32, vec: u8, vector: u8) -> Result<(), ()> {
    let lapic_base = unsafe { crate::arch::x86_64::apic::LAPIC_VADDR };
    if lapic_base == 0 {
        return Err(());
    }
    let entry_va = p2v(bar_phys) + (table_off + vec as u32 * 16) as u64;
    // MSI message address targets the LAPIC. In xAPIC mode the address is the
    // LAPIC's *physical* base (low 12 bits zero) with the 8-bit destination
    // APIC ID in bits 19:12; LAPIC_VADDR is the direct-map virtual alias, so
    // recover the physical base via phys_offset.
    let lapic_phys = unsafe { crate::arch::x86_64::apic::LAPIC_VADDR }
        .wrapping_sub(crate::memory::paging::phys_offset().as_u64());
    let msg_addr = (lapic_phys & 0xFFFF_FFFF_F000)
        | (((crate::arch::x86_64::apic::lapic_id() as u64) & 0xFF) << 12);
    let msg_data = (vector as u32) // vector in bits 7:0
        | (0 << 8) // delivery mode: Fixed
        | (0 << 11); // trigger mode: edge
    unsafe {
        core::ptr::write_volatile(entry_va as *mut u64, msg_addr);
        core::ptr::write_volatile((entry_va + 8) as *mut u32, msg_data);
        core::ptr::write_volatile((entry_va + 12) as *mut u32, 0); // unmask
    }
    Ok(())
}

/// Boot hook called from `init.rs`: probe the controller, then enumerate.
pub fn register() {
    usb_core::init();
}

pub fn init() -> Option<Arc<Xhci>> {
    // PCI class 0x0c0330 = USB xHCI Host Controller
    let pci = PCI_DEVICES
        .lock()
        .iter()
        .find(|d| d.class == 0x0c && d.subclass == 0x03 && d.prog_if == 0x30)
        .cloned()?;
    let (bar0_phys, is_io) = bar_address64(&pci, 0);
    if is_io || bar0_phys == 0 {
        return None;
    }
    crate::drivers::pci::enable_bus_mastering(pci.address);
    crate::drivers::pci::enable_memory_space(pci.address);
    let cap = p2v(bar0_phys);
    let cap_len = (r32(cap) & 0xff) as u64;
    let hci_ver = (r32(cap) >> 16) as u16;
    let hcs1 = r32(cap + 0x04);
    let hcs2 = r32(cap + 0x08);
    let hcc1 = r32(cap + 0x10);
    let dboff = (r32(cap + 0x14) & !0x3) as u64;
    let rtsoff = (r32(cap + 0x18) & !0x1f) as u64;

    let max_slots = ((hcs1 & 0xff) as u8).min(64);
    let max_ports = ((hcs1 >> 24) & 0xff) as u8;
    let max_scratch = (((hcs2 >> 21) & 0x1f) << 5) | ((hcs2 >> 27) & 0x1f);
    let ctx_size = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
    let op = cap + cap_len;
    let rt = cap + rtsoff;
    let db = cap + dboff;

    // BIOS-to-OS handoff via xECP USBLEGSUP (ID=1), required on bare-metal Z690
    let mut xecp = ((hcc1 >> 16) as u64) * 4;
    let mut guard = 0;
    while xecp != 0 && xecp < 0x20000 && guard < 32 {
        let v = r32(cap + xecp);
        if (v & 0xff) == 1 {
            if v & (1 << 16) != 0 {
                w32(cap + xecp, v | (1 << 24));
                let dl = now_ns() + 50_000_000;
                while (r32(cap + xecp) & (1 << 16)) != 0 && now_ns() < dl {
                    delay_us(500);
                }
            }
            break;
        }
        let next = ((v >> 8) & 0xff) as u64 * 4;
        if next == 0 {
            break;
        }
        xecp += next;
        guard += 1;
    }

    // Stop and reset controller (HCRST)
    let cmd = r32(op);
    if cmd & 1 != 0 {
        w32(op, cmd & !1);
        let dl = now_ns() + 100_000_000;
        while r32(op + 0x04) & 1 == 0 && now_ns() < dl {
            delay_us(100);
        }
    }
    w32(op, r32(op) | (1 << 1)); // HCRST
    let dl = now_ns() + 250_000_000;
    while (r32(op) & (1 << 1) != 0 || r32(op + 0x04) & (1 << 11) != 0) && now_ns() < dl {
        delay_us(100);
    }
    if r32(op) & (1 << 1) != 0 || r32(op + 0x04) & (1 << 11) != 0 {
        crate::println!("xhci: reset timeout on {}", pci.name());
        return None;
    }

    // Configure MaxSlotsEn, DCBAA (+ scratchpads), Command Ring, Event Ring
    w32(op + 0x38, max_slots as u32);
    let (dcbaa_pa, dcbaa_va) = dma_page()?;
    let dcbaa_va = dcbaa_va as *mut u64;
    if max_scratch > 0 {
        // scratchpad array: one page holds up to 512 entries
        let (sp_pa, sp_va) = dma_page()?;
        let sp_va = sp_va as *mut u64;
        for i in 0..(max_scratch as usize).min(512) {
            let Some((p, _)) = dma_page() else { break };
            unsafe {
                sp_va.add(i).write_volatile(p);
            }
        }
        unsafe {
            dcbaa_va.write_volatile(sp_pa);
        }
    }
    w64(op + 0x30, dcbaa_pa);

    let cmd_ring = Ring::new()?;
    w64(op + 0x18, cmd_ring.pa | 1); // CRCR with RCS=1

    let (ev_pa, ev_va) = dma_page()?;
    let ev_va = ev_va as *const Trb;
    let (erst_pa, erst_va) = dma_page()?;
    let erst_va = erst_va as *mut ErstEntry;
    unsafe {
        erst_va.write_volatile(ErstEntry {
            base: ev_pa,
            size: 256,
            rsvd: 0,
        });
    }

    // Program Interrupter 0 (rt + 0x20)
    w32(rt + 0x20 + 0x08, 1); // ERSTSZ = 1
    w64(rt + 0x20 + 0x18, ev_pa | (1 << 3)); // ERDP
    w64(rt + 0x20 + 0x10, erst_pa); // ERSTBA
    w32(rt + 0x20 + 0x04, 0x0000_0040); // IMOD (~16 us)
    w32(rt + 0x20, 0x3); // IMAN: clear IP | set IE

    // Claim MSI-X vectors for the two interrupters (QEMU qemu-xhci supports
    // MSI-X; bare-metal Intel also does). Fall back to polling when absent.
    let mut irq_kind = "poll";
    if let Some((cap_off, table_bir, table_off, _pba_bir, _pba_off, count)) = msix_cap(&pci) {
        if table_bir == 0 && count >= 2 {
            // Driver vectors 0x40/0x41: both drain the event ring; the
            // interrupter index only matters for IMAN masking upstream.
            extern "C" fn irq_vec0() {
                if let Some(c) = XHCI.get() {
                    c.irq_count.fetch_add(1, Ordering::Relaxed);
                    c.use_irqs.store(true, Ordering::Release);
                    c.drain_events();
                }
            }
            extern "C" fn irq_vec1() {
                if let Some(c) = XHCI.get() {
                    c.irq_count.fetch_add(1, Ordering::Relaxed);
                    c.use_irqs.store(true, Ordering::Release);
                    c.drain_events();
                }
            }
            let ok0 = crate::drivers::irqs::register(0x40, irq_vec0);
            let ok1 = crate::drivers::irqs::register(0x41, irq_vec1);
            if ok0 && ok1 {
                if msix_program(bar0_phys, table_off, 0, 0x40).is_ok()
                    && msix_program(bar0_phys, table_off, 1, 0x41).is_ok()
                {
                    // MSI-X enable bit (bit 15 of the message-control dword).
                    let ctrl = pci_config_read(pci.bus, pci.dev, pci.func, cap_off + 2) & 0xFFFF;
                    pci_config_write(
                        pci.bus,
                        pci.dev,
                        pci.func,
                        (cap_off + 2) as u8,
                        (ctrl | 0x8000) as u32,
                    );
                    irq_kind = "msi-x";
                }
            }
        }
    }

    let ctrl = Arc::new(Xhci {
        pci: pci.clone(),
        max_ports,
        inner: Mutex::new(XhciInner {
            cap,
            op,
            rt,
            db,
            max_slots,
            max_ports,
            ctx_size,
            cmd_ring,
            ev_pa,
            ev_va,
            ev_deq: 0,
            ev_cycle: 1,
            dcbaa_va,
            slots: Vec::new(),
            cmd_res: CmdResult {
                done: false,
                cc: 0,
                slot: 0,
            },
            sync_wait: None,
            sync_res: XferResult {
                done: false,
                cc: 0,
                residual: 0,
            },
            intr_eps: Vec::new(),
            async_eps: Vec::new(),
        }),
        cmd_lock: Mutex::new(()),
        irq_count: AtomicU64::new(0),
        use_irqs: AtomicBool::new(false),
    });
    let stored = XHCI.call_once(|| ctrl.clone());
    let _ = stored;

    // Start controller: RUN (bit 0) | INTE (bit 2)
    w32(op, (1 << 0) | (1 << 2));
    let dl = now_ns() + 100_000_000;
    while r32(op + 0x04) & 1 != 0 && now_ns() < dl {
        delay_us(100);
    }

    crate::println!(
        "xhci: {} {:04x}:{:04x} v{}.{:02x} ({} ports, {} slots, csz={}, {})",
        pci.name(),
        pci.vendor_id,
        pci.device_id,
        hci_ver >> 8,
        hci_ver & 0xff,
        max_ports,
        max_slots,
        ctx_size,
        irq_kind
    );
    Some(ctrl)
}
