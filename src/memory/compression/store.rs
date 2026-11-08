use super::tier::CompressionTier;
use crate::memory::PAGE_SIZE;
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::{
    VirtAddr,
    structures::paging::{FrameAllocator, PhysFrame, Size4KiB},
};

/// Identity of the address space currently installed in CR3.
pub fn current_space() -> u64 {
    Cr3::read().0.start_address().as_u64()
}

/// Compressed pages are keyed by `(address space, page)`: the same virtual
/// address in two processes is two different pages, and a `(u64)`-only key let
/// one process's data be restored into another's address space.
fn page_key(space: u64, vaddr: VirtAddr) -> (u64, u64) {
    (space, vaddr.as_u64() & !(PAGE_SIZE as u64 - 1))
}

#[derive(Debug, Clone, Copy)]
pub struct CompressedPageLocation {
    pub phys_frame: PhysFrame<Size4KiB>,
    pub tier: CompressionTier,
    pub original_size: usize,
    pub compressed_len: usize,
}

pub struct CompressedPageStore {
    allocated_frames: Mutex<Vec<PhysFrame<Size4KiB>>>,
    page_map: Mutex<alloc::collections::BTreeMap<(u64, u64), CompressedPageLocation>>,
}

impl CompressedPageStore {
    pub const fn new() -> Self {
        Self {
            allocated_frames: Mutex::new(Vec::new()),
            page_map: Mutex::new(alloc::collections::BTreeMap::new()),
        }
    }

    pub fn store(&self, vaddr: VirtAddr, data: &[u8], tier: CompressionTier) -> bool {
        self.store_in(current_space(), vaddr, data, tier)
    }

    /// Store a page that belongs to `space` (the CR3 base of its address space)
    /// rather than to the caller's own address space.
    pub fn store_in(
        &self,
        space: u64,
        vaddr: VirtAddr,
        data: &[u8],
        tier: CompressionTier,
    ) -> bool {
        if data.is_empty() || data.len() > PAGE_SIZE {
            return false;
        }
        let key = page_key(space, vaddr);
        let mut page_map = self.page_map.lock();
        // Never overwrite: caller must release first or handle conflict.
        if page_map.contains_key(&key) {
            return false;
        }

        let phys_frame = {
            let mut frame_allocator = crate::memory::FRAME_ALLOCATOR.lock();
            let frame_alloc = frame_allocator
                .as_mut()
                .expect("FRAME_ALLOCATOR not initialized");
            frame_alloc.allocate_frame()
        };
        let phys_frame = match phys_frame {
            Some(f) => f,
            None => return false,
        };

        let phys_addr = phys_frame.start_address();
        let virt_addr = crate::memory::paging::phys_offset() + phys_addr.as_u64();
        let dst_ptr = virt_addr.as_mut_ptr::<u8>();
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), dst_ptr, data.len());
        }

        page_map.insert(
            key,
            CompressedPageLocation {
                phys_frame,
                tier,
                original_size: PAGE_SIZE,
                compressed_len: data.len(),
            },
        );
        self.allocated_frames.lock().push(phys_frame);
        true
    }

    /// Look up the compression metadata for a given virtual address.
    /// Used by the page-fault handler to find out which tier and how
    /// large the original page was.
    pub fn get_location(&self, vaddr: VirtAddr) -> Option<CompressedPageLocation> {
        let key = page_key(current_space(), vaddr);
        self.page_map.lock().get(&key).copied()
    }

    pub fn is_compressed(&self, vaddr: VirtAddr) -> bool {
        let key = page_key(current_space(), vaddr);
        self.page_map.lock().contains_key(&key)
    }

    /// Read the compressed bytes back from the physical frame we stored them in.
    pub fn retrieve(&self, vaddr: VirtAddr) -> Option<Vec<u8>> {
        let key = page_key(current_space(), vaddr);
        let page_map = self.page_map.lock();
        let location = page_map.get(&key)?;

        let phys_addr = location.phys_frame.start_address();
        let virt_addr = crate::memory::paging::phys_offset() + phys_addr.as_u64();
        let src_ptr = virt_addr.as_ptr::<u8>();

        let len = location.compressed_len;
        let mut buf = Vec::with_capacity(len);
        unsafe {
            buf.set_len(len);
            core::ptr::copy_nonoverlapping(src_ptr, buf.as_mut_ptr(), len);
        }

        Some(buf)
    }

    /// Release a compressed page slot in the current address space.
    pub fn release(&self, vaddr: VirtAddr) {
        self.release_in(current_space(), vaddr);
    }

    /// Release a compressed page slot keyed by `space`.
    pub fn release_in(&self, space: u64, vaddr: VirtAddr) {
        let key = page_key(space, vaddr);
        let mut page_map = self.page_map.lock();
        if let Some(location) = page_map.remove(&key) {
            drop(page_map);
            let mut allocated_frames = self.allocated_frames.lock();
            if let Some(pos) = allocated_frames
                .iter()
                .position(|&f| f == location.phys_frame)
            {
                allocated_frames.swap_remove(pos);
            }
            drop(allocated_frames);
            unsafe { crate::memory::frame_allocator::deallocate_frame(location.phys_frame) };
        }
    }

    /// Release all compressed slots belonging to `space` (process exit/teardown).
    pub fn release_space(&self, space: u64) {
        let mut page_map = self.page_map.lock();
        let keys: alloc::vec::Vec<(u64, u64)> = page_map
            .keys()
            .copied()
            .filter(|(s, _)| *s == space)
            .collect();
        let mut frames = alloc::vec::Vec::new();
        for k in keys {
            if let Some(loc) = page_map.remove(&k) {
                frames.push(loc.phys_frame);
            }
        }
        drop(page_map);
        if frames.is_empty() {
            return;
        }
        let mut allocated_frames = self.allocated_frames.lock();
        allocated_frames.retain(|f| !frames.contains(f));
        drop(allocated_frames);
        for f in frames {
            unsafe { crate::memory::frame_allocator::deallocate_frame(f) };
        }
    }

    pub fn get_stats(&self) -> (usize, usize, usize) {
        let page_map = self.page_map.lock();
        let count = page_map.len();
        let mut compressed_size = 0;
        for loc in page_map.values() {
            compressed_size += loc.compressed_len;
        }
        (count, count * PAGE_SIZE, compressed_size)
    }
}
