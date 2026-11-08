//! CLOCK page eviction policy.
//!
//! Tracks user-mapped physical frames and maintains a "referenced" bit for each.
//! When memory pressure is high, it scans for unreferenced frames to evict
//! (swap out).

use crate::memory::swap::{self, SwapSlot};
use alloc::vec::Vec;
use lazy_static::lazy_static;
use spin::Mutex;
use x86_64::VirtAddr;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{FrameAllocator, PageTableFlags, PhysFrame};

/// OS-specific PTE bit indicating the page is swapped out.
/// Bit 9 is COMPRESSED_BIT (in compression/fault.rs); bit 10 is SWAPPED_BIT.
pub const SWAPPED_BIT: PageTableFlags = PageTableFlags::BIT_10;

// Swap-slot encoding in PageTableEntry:
// When a page is evicted to swap, PRESENT (bit 0) is cleared so any memory
// access triggers a page fault (#PF).
// SWAPPED_BIT (bit 10, an OS-available bit on x86_64) is set to distinguish swap
// from unmapped memory or compressed pages (which use bit 9).
// The physical address field of the entry encodes the SwapSlot:
//   bits 0..31:  slot.index (u32)
//   bits 32..47: slot.area  (u16)
// Since PRESENT is 0, the CPU paging hardware completely ignores the address field.
// Bits 48..51 are 0, ensuring a canonical physical address (< 1<<52).
#[inline]
pub fn encode_swap_slot(slot: SwapSlot) -> x86_64::PhysAddr {
    let val = ((slot.area as u64) << 32) | (slot.index as u64);
    x86_64::PhysAddr::new(val)
}

#[inline]
pub fn decode_swap_slot(addr: x86_64::PhysAddr) -> SwapSlot {
    let val = addr.as_u64();
    let area = (val >> 32) as u16;
    let index = (val & 0xFFFF_FFFF) as u32;
    SwapSlot { area, index }
}

struct EvictablePage {
    frame: PhysFrame,
    referenced: bool,
}

struct EvictionRegistryInner {
    pages: Vec<EvictablePage>,
    clock_hand: usize,
}

impl EvictionRegistryInner {
    const fn new() -> Self {
        Self {
            pages: Vec::new(),
            clock_hand: 0,
        }
    }

    fn register_page(&mut self, frame: PhysFrame) {
        if !self.pages.iter().any(|p| p.frame == frame) {
            self.pages.push(EvictablePage {
                frame,
                referenced: true,
            });
        }
    }

    fn mark_referenced(&mut self, frame: PhysFrame) {
        if let Some(page) = self.pages.iter_mut().find(|p| p.frame == frame) {
            page.referenced = true;
        }
    }

    fn evict_one(&mut self) -> Option<PhysFrame> {
        let len = self.pages.len();
        if len == 0 {
            return None;
        }

        // CLOCK algorithm
        for _ in 0..(len * 2) {
            let page = &mut self.pages[self.clock_hand];
            if !page.referenced {
                let frame = page.frame;

                // Step 1: Find all root page tables (CR3 and all process tables).
                let mut root_frames = Vec::new();
                let (current_cr3, _) = Cr3::read();
                root_frames.push(current_cr3);
                for pid in crate::process::scheduler::list_pids() {
                    if let Some(Some(pt_frame)) =
                        crate::process::scheduler::with_process(pid, |p| p.page_table_frame)
                    {
                        if !root_frames.contains(&pt_frame) {
                            root_frames.push(pt_frame);
                        }
                    }
                }

                // Step 2: Find all leaf PTE(s) mapping this frame across root tables.
                // Clear PRESENT and flush TLB for each address BEFORE swapping out,
                // ensuring no stale PRESENT mapping remains and user writes cannot dirty
                // the frame while swap I/O is in flight.
                let mut matched_entries: Vec<(
                    VirtAddr,
                    &'static mut x86_64::structures::paging::page_table::PageTableEntry,
                )> = Vec::new();
                for root in root_frames {
                    crate::memory::paging::for_each_pte_mapping_frame(
                        root,
                        frame,
                        |vaddr, entry| {
                            let mut flags = entry.flags();
                            flags.remove(PageTableFlags::PRESENT);
                            entry.set_addr(entry.addr(), flags);
                            crate::memory::paging::smp_tlb_flush(vaddr);
                            matched_entries.push((vaddr, entry));
                        },
                    );
                }

                // Step 3: Swap out the frame to swap backend.
                if let Some(slot) = swap::swap_out(frame.start_address().as_u64()) {
                    let encoded_addr = encode_swap_slot(slot);
                    for (_vaddr, entry) in matched_entries {
                        let mut flags = entry.flags();
                        flags.remove(PageTableFlags::PRESENT);
                        flags.insert(SWAPPED_BIT);
                        entry.set_addr(encoded_addr, flags);

                        // Keep refcount consistent
                        if let Some(pi) =
                            crate::memory::page_info::get_page_info(frame.start_address().as_u64())
                        {
                            if pi.is_used() {
                                let _ = pi.remove_ref();
                            }
                        }
                    }

                    self.pages.remove(self.clock_hand);
                    if self.clock_hand >= self.pages.len() {
                        self.clock_hand = 0;
                    }
                    return Some(frame);
                } else {
                    // Swap failed: restore PRESENT on all PTEs and flush TLBs.
                    for (vaddr, entry) in matched_entries {
                        let mut flags = entry.flags();
                        flags.insert(PageTableFlags::PRESENT);
                        entry.set_addr(entry.addr(), flags);
                        crate::memory::paging::smp_tlb_flush(vaddr);
                    }
                }
            } else {
                page.referenced = false;
            }
            self.clock_hand = (self.clock_hand + 1) % len;
        }
        None
    }
}

lazy_static! {
    static ref REGISTRY: Mutex<EvictionRegistryInner> = Mutex::new(EvictionRegistryInner::new());
}

pub fn register_page(frame: PhysFrame) {
    REGISTRY.lock().register_page(frame);
}

pub fn mark_referenced(frame: PhysFrame) {
    REGISTRY.lock().mark_referenced(frame);
}

pub fn evict_one() -> Option<PhysFrame> {
    REGISTRY.lock().evict_one()
}

/// Swap in a page from `slot`, allocating a fresh physical frame.
/// After swap_in, deallocates `replaced_frame` if one was provided.
pub fn swap_in(
    slot: swap::SwapSlot,
    replaced_frame: Option<PhysFrame>,
) -> Result<PhysFrame, &'static str> {
    let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().ok_or("FRAME_ALLOCATOR not initialized")?;
    let new_frame = fa.allocate_frame().ok_or("OOM during swap_in")?;
    drop(fa_guard);

    if let Err(e) = swap::swap_in(slot, new_frame.start_address().as_u64()) {
        unsafe { crate::memory::frame_allocator::deallocate_frame(new_frame) };
        return Err(e);
    }

    if let Some(pi) = crate::memory::page_info::get_page_info(new_frame.start_address().as_u64()) {
        pi.init_used(crate::memory::page_info::RefKind::Shared);
    }

    register_page(new_frame);
    swap::free_slot(slot);

    // After swap_in, deallocate the replaced frame if applicable
    if let Some(old) = replaced_frame {
        deallocate_replaced_frame(old);
    }

    Ok(new_frame)
}

/// Deallocate a replaced frame after swap_in if its ownership can be proven.
pub fn deallocate_replaced_frame(frame: PhysFrame) {
    if let Some(pi) = crate::memory::page_info::get_page_info(frame.start_address().as_u64()) {
        if pi.is_used() {
            if pi.remove_ref() == Some(0) {
                pi.mark_free();
                unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
            }
        } else {
            unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
        }
    }
    // Untracked frames (>4 GiB) are leaked conservatively per Task 2
}

/// Handle a page fault for a swapped-out page.
pub fn handle_swap_fault(addr: VirtAddr) -> bool {
    if addr.as_u64() >= crate::memory::USER_ADDR_MAX {
        return false;
    }
    let pte = match crate::memory::paging::get_leaf_entry_mut_any(addr) {
        Some(e) => e,
        None => return false,
    };
    let flags = pte.flags();
    if !flags.contains(SWAPPED_BIT) {
        return false;
    }
    let slot = decode_swap_slot(pte.addr());
    let new_frame = match swap_in(slot, None) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut new_flags = flags;
    new_flags.remove(SWAPPED_BIT);
    new_flags.insert(PageTableFlags::PRESENT);
    pte.set_addr(new_frame.start_address(), new_flags);

    crate::memory::paging::smp_tlb_flush(addr);
    true
}
