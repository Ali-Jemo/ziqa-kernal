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

    unsafe fn share(
        buffer: NonNull<[u8]>,
        _direction: BufferDirection,
    ) -> virtio_drivers::PhysAddr {
        buffer.as_ptr() as *mut u8 as usize - crate::memory::paging::phys_offset().as_u64() as usize
    }

    unsafe fn unshare(
        _paddr: virtio_drivers::PhysAddr,
        _buffer: NonNull<[u8]>,
        _direction: BufferDirection,
    ) {
    }
}
