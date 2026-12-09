use crate::memory::frame_allocator::{allocate_contiguous_frames, free_contiguous_frames};
use core::ptr::NonNull;
use virtio_drivers::{BufferDirection, Hal};
use x86_64::PhysAddr;

pub struct VirtioHal;

unsafe impl Hal for VirtioHal {
    fn dma_alloc(
        pages: usize,
        _direction: BufferDirection,
    ) -> (virtio_drivers::PhysAddr, NonNull<u8>) {
        assert!(pages > 0, "DMA allocation must not be empty");
        let bytes = pages
            .checked_mul(4096)
            .expect("DMA allocation size overflow");
        let phys = allocate_contiguous_frames(pages).expect("Failed to allocate DMA frames");
        let paddr = phys.as_u64() as usize;
        let vaddr = (phys.as_u64() + crate::memory::paging::phys_offset().as_u64()) as *mut u8;

        // SAFETY: the allocator owns this contiguous run and the direct map covers it.
        unsafe { core::ptr::write_bytes(vaddr, 0, bytes) };
        (paddr, NonNull::new(vaddr).unwrap())
    }

    unsafe fn dma_dealloc(
        paddr: virtio_drivers::PhysAddr,
        _vaddr: NonNull<u8>,
        pages: usize,
    ) -> i32 {
        // SAFETY: Hal's caller guarantees this exact run is no longer in use.
        unsafe { free_contiguous_frames(PhysAddr::new(paddr as u64), pages) };
        0
    }

    unsafe fn mmio_phys_to_virt(paddr: virtio_drivers::PhysAddr, _size: usize) -> NonNull<u8> {
        let vaddr = (paddr as u64 + crate::memory::paging::phys_offset().as_u64()) as *mut u8;
        NonNull::new(vaddr).unwrap()
    }

    unsafe fn share(buffer: NonNull<[u8]>, direction: BufferDirection) -> virtio_drivers::PhysAddr {
        let len = buffer.len();
        let pages = len.div_ceil(4096);
        // ponytail: bounce every buffer; add a verified contiguous fast path if DMA throughput matters.
        let (paddr, vaddr) = Self::dma_alloc(pages, direction);
        if direction != BufferDirection::DeviceToDriver {
            // SAFETY: Hal's caller supplies a valid buffer; the new DMA run is disjoint.
            unsafe {
                core::ptr::copy_nonoverlapping(buffer.as_ptr() as *const u8, vaddr.as_ptr(), len)
            };
        }
        paddr
    }

    unsafe fn unshare(
        paddr: virtio_drivers::PhysAddr,
        buffer: NonNull<[u8]>,
        direction: BufferDirection,
    ) {
        let len = buffer.len();
        let pages = len.div_ceil(4096);
        let vaddr = (paddr as u64 + crate::memory::paging::phys_offset().as_u64()) as *mut u8;
        if direction != BufferDirection::DriverToDevice {
            // SAFETY: the matching share allocated this run and the caller owns the destination.
            unsafe { core::ptr::copy_nonoverlapping(vaddr, buffer.as_ptr() as *mut u8, len) };
        }
        // SAFETY: the device is finished and this exact run came from share's dma_alloc.
        unsafe { free_contiguous_frames(PhysAddr::new(paddr as u64), pages) };
    }
}
