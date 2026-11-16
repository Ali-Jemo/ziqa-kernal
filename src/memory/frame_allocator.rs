// ═══════════════════════════════════════════════════════════════════════════════
// rmm integration status
//
// Tier 1 COMPLETE:
//   - third_party/rmm/ copied from redox-os/kernel
//   - Cargo.toml has `rmm = { path = "third_party/rmm" }` and `bitflags = "2"`
//   - `cargo check -p rmm --target x86_64-unknown-none` → OK
//
// Tier 2 BLOCKED:
//   Full BuddyAllocator/PageMapper swap requires refactoring:
//     - src/init.rs boot-sequence ownership (mapper + FA captured simultaneously)
//     - src/memory/paging.rs KERNEL_MAPPER type
//     - src/memory/heap.rs init_heap signature
//   rmm::PageMapper is self-referential (&mut F in its type), incompatible with
//   current mutable-passing pattern.
//
// This file is intentionally minimal until the boot-sequence refactor lands.
// ═══════════════════════════════════════════════════════════════════════════════

use rmm::FrameAllocator as RmmFrameAllocator;
use x86_64::{
    PhysAddr,
    structures::paging::{FrameAllocator, PhysFrame, Size4KiB},
};

pub struct BootInfoFrameAllocator;

static RMM_ALLOC: crate::memory::IrqMutex<Option<rmm::BuddyAllocator<rmm::x86_64::X8664Arch>>> =
    crate::memory::IrqMutex::new(None);

unsafe impl FrameAllocator<Size4KiB> for BootInfoFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let phys = RMM_ALLOC
            .lock()
            .as_mut()?
            .allocate(rmm::FrameCount::new(1))?;
        Some(PhysFrame::containing_address(PhysAddr::new(
            phys.data() as u64
        )))
    }
}

/// Return a 4KiB frame to the RMM buddy allocator.
/// # Safety
/// `frame` must have been allocated by this allocator, be unmapped everywhere,
/// and have no remaining references.
pub unsafe fn deallocate_frame(frame: PhysFrame<Size4KiB>) {
    if let Some(alloc) = RMM_ALLOC.lock().as_mut() {
        unsafe {
            alloc.free(
                rmm::PhysicalAddress::new(frame.start_address().as_u64() as usize),
                rmm::FrameCount::new(1),
            );
        }
    }
}

/// Allocate `count` physically *contiguous* 4KiB frames (DMA rings, APU stacks,
/// framebuffers). The buddy allocator scans for a free run of exactly this
/// length, so callers may free with the same count.
pub fn allocate_contiguous_frames(count: usize) -> Option<PhysAddr> {
    let mut alloc = RMM_ALLOC.lock();
    let alloc = alloc.as_mut()?;
    let phys = alloc.allocate(rmm::FrameCount::new(count.max(1)))?;
    Some(PhysAddr::new(phys.data() as u64))
}

/// Free a run previously handed out by [`allocate_contiguous_frames`].
/// # Safety
/// The run must be unmapped everywhere and have no remaining references.
pub unsafe fn free_contiguous_frames(phys: PhysAddr, count: usize) {
    if let Some(alloc) = RMM_ALLOC.lock().as_mut() {
        unsafe {
            alloc.free(
                rmm::PhysicalAddress::new(phys.as_u64() as usize),
                rmm::FrameCount::new(count.max(1)),
            );
        }
    }
}

/// (total, free) physical memory managed by the buddy allocator, in bytes.
/// Returns (0, 0) before the allocator is initialized.
pub fn memory_bytes() -> (u64, u64) {
    let alloc = RMM_ALLOC.lock();
    match alloc.as_ref() {
        Some(a) => {
            let u = a.usage();
            (
                u.total().data() as u64 * 4096,
                u.free().data() as u64 * 4096,
            )
        }
        None => (0, 0),
    }
}

#[allow(dead_code)]
/// Init hook: provided by boot.rs once the frame allocator is live.
pub fn _rmm_set_allocator(alloc: rmm::BuddyAllocator<rmm::x86_64::X8664Arch>) {
    *RMM_ALLOC.lock() = Some(alloc);
}

/// Init hook: initialize RMM from boot info
pub unsafe fn rmm_init_from_bootinfo(boot_info: &'static bootloader::BootInfo) {
    unsafe {
        use bootloader::bootinfo::MemoryRegionType;
        use rmm::{BuddyAllocator, BumpAllocator, MemoryArea};

        static mut RMM_AREAS: [MemoryArea; 32] = [MemoryArea {
            base: rmm::PhysicalAddress::new(0),
            size: 0,
        }; 32];

        let mut area_count = 0;
        for region in boot_info.memory_map.iter() {
            if region.region_type == MemoryRegionType::Usable {
                if area_count < 32 {
                    RMM_AREAS[area_count] = MemoryArea {
                        base: rmm::PhysicalAddress::new(region.range.start_addr() as usize),
                        size: (region.range.end_addr() - region.range.start_addr()) as usize,
                    };
                    area_count += 1;
                } else {
                    crate::println!(
                        "[RMM] Warning: more than 32 usable memory regions, some ignored."
                    );
                }
            }
        }
        let areas = &mut RMM_AREAS[..area_count];

        crate::println!("[RMM] Usable areas count: {}", areas.len());
        for (i, area) in areas.iter().enumerate() {
            crate::println!(
                "[RMM]   Area {}: base={:#x} size={:#x}",
                i,
                area.base.data(),
                area.size
            );
        }

        if areas.is_empty() {
            panic!("No usable memory regions found in bootloader memory map");
        }

        let bump = BumpAllocator::new(areas, 0);
        let buddy = BuddyAllocator::new(bump).expect("Buddy init");

        *RMM_ALLOC.lock() = Some(buddy);
        crate::println!("[RMM] Buddy allocator initialized successfully");
    }
}
