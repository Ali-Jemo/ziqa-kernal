use crate::abi::AbiError;
use crate::capability::ResourceKind;
use crate::memory::FRAME_ALLOCATOR;
use crate::memory::paging::current_mapper;
/// Shared Memory IPC for ZiqaKernel
///
/// Provides the fastest possible communication by allowing processes
/// to share the same physical memory frames. Zero-copy.
use crate::process::Pid;
use alloc::collections::BTreeMap;
use spin::Mutex;
use x86_64::VirtAddr;
use x86_64::structures::paging::mapper::Translate;
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame};

/// A shared memory segment
pub struct ShmRegion {
    pub id: u32,
    pub owner: Pid,
    pub phys_frames: alloc::vec::Vec<PhysFrame>,
    pub size: usize,
}

pub struct ShmManager {
    regions: BTreeMap<u32, ShmRegion>,
    next_id: u32,
}

impl ShmManager {
    pub const fn new() -> Self {
        Self {
            regions: BTreeMap::new(),
            next_id: 1,
        }
    }

    /// Get a shared memory region by ID
    pub fn get_region(&self, id: u32) -> Option<&ShmRegion> {
        self.regions.get(&id)
    }

    /// Create a new shared memory region
    pub fn create(&mut self, owner: Pid, size: usize) -> Result<u32, AbiError> {
        const MAX_SHM_BYTES: usize = 16 * 1024 * 1024;
        if size == 0 || size > MAX_SHM_BYTES {
            return Err(AbiError::OutOfBounds);
        }
        let num_pages = (size + 4095) / 4096;
        let mut frames = alloc::vec::Vec::with_capacity(num_pages);

        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut().ok_or(AbiError::Other("FA missing"))?;
        for _ in 0..num_pages {
            let frame = match fa.allocate_frame() {
                Some(f) => f,
                None => {
                    drop(fa_guard);
                    for f in frames {
                        unsafe { crate::memory::frame_allocator::deallocate_frame(f) };
                    }
                    return Err(AbiError::Other("OOM in SHM"));
                }
            };
            // Zero SHM contents to avoid leaking prior data.
            let virt = crate::memory::paging::phys_offset() + frame.start_address().as_u64();
            unsafe { core::ptr::write_bytes(virt.as_mut_ptr::<u8>(), 0, 4096) };
            frames.push(frame);
        }
        drop(fa_guard);

        // Find an unused id (bounded scan).
        let mut id = self.next_id;
        for _ in 0..=u32::MAX {
            if id == 0 {
                id = 1;
            }
            if !self.regions.contains_key(&id) {
                break;
            }
            id = id.wrapping_add(1);
            if id == self.next_id {
                for f in frames {
                    unsafe { crate::memory::frame_allocator::deallocate_frame(f) };
                }
                return Err(AbiError::Other("SHM id exhausted"));
            }
        }
        self.next_id = id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }

        let region = ShmRegion {
            id,
            owner,
            phys_frames: frames,
            size,
        };
        self.regions.insert(id, region);
        Ok(id)
    }

    /// Attach a region to the current process address space.
    /// Uses deterministic slot `SHM_BASE + id * SHM_SLOT_SIZE` so `translate`/io_uring
    /// vaddr resolution remain correct.
    pub fn attach(&self, id: u32, pid: Pid) -> Result<u64, AbiError> {
        let (current_pid, has_cap) = crate::process::scheduler::with_current_task(|proc| {
            let cap = proc
                .capabilities
                .has_permission(ResourceKind::Memory, true, false)
                || proc
                    .capabilities
                    .has_permission(ResourceKind::IpcChannel, true, false);
            (proc.pid, cap)
        })
        .ok_or(AbiError::PermissionDenied)?;

        if current_pid.0 != 0 && pid != current_pid && !has_cap {
            return Err(AbiError::PermissionDenied);
        }

        let region = self
            .regions
            .get(&id)
            .ok_or(AbiError::Other("SHM region not found"))?;
        if current_pid.0 != 0 && region.owner != current_pid && !has_cap {
            return Err(AbiError::PermissionDenied);
        }

        const SHM_BASE: u64 = 0x8000_0000;
        const SHM_LIMIT: u64 = 0xA000_0000;
        const SHM_SLOT_SIZE: u64 = 0x100_0000; // 16MB per slot
        let virt_base = SHM_BASE
            .checked_add(
                (id as u64)
                    .checked_mul(SHM_SLOT_SIZE)
                    .ok_or(AbiError::OutOfBounds)?,
            )
            .ok_or(AbiError::OutOfBounds)?;
        let region_bytes = ((region.phys_frames.len() as u64).saturating_mul(4096)).max(4096);
        if virt_base
            .checked_add(region_bytes)
            .ok_or(AbiError::OutOfBounds)?
            > SHM_LIMIT
        {
            return Err(AbiError::OutOfBounds);
        }

        let mut mapper = unsafe { current_mapper() };
        // Reject if slot appears occupied (conservative: check first+last page).
        let first = Page::<x86_64::structures::paging::Size4KiB>::containing_address(
            VirtAddr::new(virt_base),
        );
        let last_addr = virt_base + (region.phys_frames.len().saturating_sub(1) as u64) * 4096;
        let last = Page::<x86_64::structures::paging::Size4KiB>::containing_address(VirtAddr::new(
            last_addr,
        ));
        if mapper.translate_addr(first.start_address()).is_some()
            || mapper.translate_addr(last.start_address()).is_some()
        {
            return Err(AbiError::Other("SHM slot already mapped"));
        }

        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut().ok_or(AbiError::Other("FA missing"))?;
        let flags =
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

        let mut mapped = 0usize;
        for (i, &frame) in region.phys_frames.iter().enumerate() {
            let page: Page<x86_64::structures::paging::Size4KiB> =
                Page::containing_address(VirtAddr::new(virt_base + (i as u64 * 4096)));
            // SAFETY: SHM frame is owned by region; mapping shares it into caller AS.
            let res = unsafe { mapper.map_to(page, frame, flags, fa) };
            match res {
                Ok(flusher) => {
                    flusher.flush();
                    mapped += 1;
                }
                Err(_) => {
                    // Roll back partial mapping.
                    for j in 0..mapped {
                        let p: Page<x86_64::structures::paging::Size4KiB> =
                            Page::containing_address(VirtAddr::new(virt_base + (j as u64 * 4096)));
                        if let Ok((_f, fl)) = mapper.unmap(p) {
                            fl.flush();
                        }
                    }
                    return Err(AbiError::Other("SHM mapping failed"));
                }
            }
        }

        crate::klog!(
            crate::klog::Level::Info,
            "SHM: Attached region {} to PID {} at 0x{:x}",
            id,
            pid.0,
            virt_base
        );
        Ok(virt_base)
    }

    /// Find which SHM region contains this virtual address for a given process (Simplified)
    pub fn find_region_by_vaddr(&self, vaddr: u64) -> Option<u32> {
        // In our simplified SHM, they live in 0x8000_0000 + (id * 16MB)
        if vaddr >= 0x8000_0000 && vaddr < 0xA000_0000 {
            let id = ((vaddr - 0x8000_0000) / 0x100_0000) as u32;
            if self.regions.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }

    /// Translate a virtual address within an SHM region to its physical address
    pub fn translate(&self, id: u32, vaddr: u64) -> u64 {
        if let Some(region) = self.regions.get(&id) {
            let virt_base = 0x8000_0000 + (id as u64 * 0x100_0000);
            let offset = vaddr - virt_base;
            let page_idx = (offset / 4096) as usize;
            if page_idx < region.phys_frames.len() {
                return region.phys_frames[page_idx].start_address().as_u64() + (offset % 4096);
            }
        }
        0
    }
}

pub static SHM: Mutex<ShmManager> = Mutex::new(ShmManager::new());
