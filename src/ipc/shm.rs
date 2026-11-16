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

    /// Validate an owner's tightly packed 32-bit surface against the logical
    /// region size and return its byte length. This validates metadata only:
    /// it does not grant access, pin frames, or make an address-space mapping.
    /// The caller must separately authorize the session and arrange a safe
    /// frame lifetime before reading any pixels.
    pub fn validate_surface(
        &self,
        id: u32,
        owner: Pid,
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> Result<usize, AbiError> {
        let region = self
            .regions
            .get(&id)
            .ok_or(AbiError::Other("SHM region not found"))?;
        if region.owner != owner {
            return Err(AbiError::PermissionDenied);
        }
        if width == 0 || height == 0 || width.checked_mul(4) != Some(stride_bytes) {
            return Err(AbiError::OutOfBounds);
        }
        let len = (stride_bytes as usize)
            .checked_mul(height as usize)
            .filter(|&len| len <= region.size)
            .ok_or(AbiError::OutOfBounds)?;
        Ok(len)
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
            // Region ownership outlives any one mapping. Mark shared so address-space
            // teardown does not free frames still owned by the region.
            if let Some(info) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                info.init_used(crate::memory::page_info::RefKind::Shared);
            }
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
    /// vaddr resolution remain correct. `pid` is checked for authorization only;
    /// it does not select another address space. A returned address is valid only
    /// while the current page table retains the mapping. This method does not pin
    /// frames against process teardown or fork, and repeated attachment may fail.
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

    pub fn get_region_owner(&self, id: u32) -> Option<Pid> {
        self.regions.get(&id).map(|r| r.owner)
    }


    /// Free every region owned by `owner`; returns how many were released.
    /// Shared frames are not process-owned page-table entries, so they must
    /// be returned here explicitly when their owning process exits.
    pub fn release_owned_by(&mut self, owner: Pid) -> usize {
        let ids: alloc::vec::Vec<u32> = self
            .regions
            .iter()
            .filter_map(|(&id, region)| (region.owner == owner).then_some(id))
            .collect();
        for id in &ids {
            if let Some(region) = self.regions.remove(id) {
                for frame in region.phys_frames {
                    if let Some(info) =
                        crate::memory::page_info::get_page_info(frame.start_address().as_u64())
                    {
                        if info.remove_ref() == Some(0) || !info.is_used() {
                            info.mark_free();
                            unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                        }
                    }
                }
            }
        }
        ids.len()
    }

    /// Copy a validated packed 32-bit surface into `dst`.
    ///
    /// Reads frames by physical address under the SHM lock, so no caller address
    /// space is dereferenced and no frame reference escapes this call.
    pub fn copy_surface(
        &self,
        id: u32,
        owner: Pid,
        width: u32,
        height: u32,
        stride_bytes: u32,
        dst: &mut [u8],
    ) -> Result<(), AbiError> {
        let size = self.validate_surface(id, owner, width, height, stride_bytes)?;
        if dst.len() < size {
            return Err(AbiError::Other("destination too small"));
        }
        let region = self.regions.get(&id).ok_or(AbiError::Other("EBADF"))?;
        let po = crate::memory::paging::phys_offset();
        for (i, frame) in region.phys_frames.iter().copied().enumerate() {
            let start = i * 4096;
            if start >= size {
                break;
            }
            let n = (size - start).min(4096);
            let src = po + frame.start_address().as_u64();
            // SAFETY: the frame belongs to this region, is held by the SHM lock,
            // and `phys_offset` maps all usable physical frames.
            unsafe {
                core::ptr::copy_nonoverlapping(src.as_ptr::<u8>(), dst[start..].as_mut_ptr(), n)
            };
        }
        Ok(())
    }

    /// Copy into a region owned by the caller (in-kernel Wayland server).
    /// Offset/length are validated against the logical region size.
    pub fn write_region(&mut self, id: u32, offset: usize, data: &[u8]) -> Result<(), AbiError> {
        let region = self.regions.get(&id).ok_or(AbiError::Other("EBADF"))?;
        let end = offset
            .checked_add(data.len())
            .ok_or(AbiError::OutOfBounds)?;
        if end > region.size {
            return Err(AbiError::OutOfBounds);
        }
        let po = crate::memory::paging::phys_offset();
        let mut done = 0usize;
        while done < data.len() {
            let pos = offset + done;
            let page = pos / 4096;
            let in_page = pos % 4096;
            let chunk = (4096 - in_page).min(data.len() - done);
            let Some(frame) = region.phys_frames.get(page).copied() else {
                return Err(AbiError::OutOfBounds);
            };
            let dst = po + frame.start_address().as_u64() + in_page as u64;
            // SAFETY: frame belongs to this locked region and is direct-mapped.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data[done..].as_ptr(),
                    dst.as_mut_ptr::<u8>(),
                    chunk,
                )
            };
            done += chunk;
        }
        Ok(())
    }

    /// Destroy one region by id, returning whether it existed.
    pub fn destroy(&mut self, id: u32) -> bool {
        let Some(region) = self.regions.remove(&id) else {
            return false;
        };
        for frame in region.phys_frames {
            if let Some(info) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                if info.remove_ref() == Some(0) || !info.is_used() {
                    info.mark_free();
                    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                }
            }
        }
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_copy_rejects_bad_destination_and_unknown_region() {
        let mut shm = ShmManager::new();
        shm.regions.insert(
            1,
            ShmRegion {
                id: 1,
                owner: Pid(7),
                phys_frames: alloc::vec::Vec::new(),
                size: 128,
            },
        );
        // No frames are reachable without a real physical mapping, so a
        // metadata-only region must fail before any read is attempted.
        let mut dst = [0u8; 128];
        assert!(matches!(
            shm.copy_surface(1, Pid(8), 8, 4, 32, &mut dst),
            Err(AbiError::PermissionDenied)
        ));
        assert!(
            shm.copy_surface(1, Pid(7), 8, 4, 32, &mut dst[..16])
                .is_err()
        );
        assert!(shm.copy_surface(2, Pid(7), 8, 4, 32, &mut dst).is_err());
    }

    #[test]
    fn surface_validation_checks_owner_geometry_and_logical_size() {
        let mut shm = ShmManager::new();
        shm.regions.insert(
            1,
            ShmRegion {
                id: 1,
                owner: Pid(7),
                phys_frames: alloc::vec::Vec::new(),
                size: 128,
            },
        );

        assert!(matches!(shm.validate_surface(1, Pid(7), 8, 4, 32), Ok(128)));
        assert!(shm.validate_surface(2, Pid(7), 8, 4, 32).is_err());
        assert!(matches!(
            shm.validate_surface(1, Pid(8), 8, 4, 32),
            Err(AbiError::PermissionDenied)
        ));
        assert!(shm.validate_surface(1, Pid(7), 0, 4, 0).is_err());
        assert!(shm.validate_surface(1, Pid(7), 8, 0, 32).is_err());
        assert!(shm.validate_surface(1, Pid(7), 8, 4, 36).is_err());
        assert!(shm.validate_surface(1, Pid(7), 8, 5, 32).is_err());
        assert!(
            shm.validate_surface(1, Pid(7), u32::MAX, 1, u32::MAX)
                .is_err()
        );
    }
}
