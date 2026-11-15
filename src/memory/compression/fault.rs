use crate::memory::paging::get_leaf_entry_mut_any;
use x86_64::VirtAddr;
use x86_64::structures::idt::PageFaultErrorCode;
use x86_64::structures::paging::PageTableFlags;

/// OS-specific PTE bit indicating the page is compressed and stored.
pub const COMPRESSED_BIT: PageTableFlags = PageTableFlags::BIT_9;

/// Handles a page fault for a compressed page.
pub fn handle_compressed_fault(addr: VirtAddr, _error_code: PageFaultErrorCode) -> bool {
    // Ignore obviously invalid/corrupted addresses; a stray COMPRESSED marker
    // must not drive lookups or state changes.
    if addr.as_u64() >= crate::memory::USER_ADDR_MAX {
        return false;
    }
    // A compressed page has PRESENT cleared, so the strict leaf walker can
    // never see it: this handler was dead code until it used the "any" walker.
    let pte = match get_leaf_entry_mut_any(addr) {
        Some(entry) => entry,
        None => return false,
    };

    let flags = pte.flags();
    if !flags.contains(COMPRESSED_BIT) {
        return false;
    }

    crate::println!("[MM] Compressed page fault at {:?}", addr);

    // 1. Extract location and compressed data from the CompressedPageStore
    let location = match crate::memory::compression::PAGE_STORE.get_location(addr) {
        Some(loc) => loc,
        None => {
            let cr3 = x86_64::registers::control::Cr3::read()
                .0
                .start_address()
                .as_u64();
            let kernel_heap = addr.as_u64() >= crate::memory::heap::HEAP_START as u64
                && addr.as_u64() < (crate::memory::heap::HEAP_START as u64 + 1024 * 1024 * 1024);
            crate::println!(
                "[MM] Fatal: Compressed marker with no store entry: addr={:?} cr3={:#x} flags={:?} kernel_heap={}",
                addr,
                cr3,
                flags,
                kernel_heap
            );
            if kernel_heap || !flags.contains(PageTableFlags::USER_ACCESSIBLE) {
                // Spurious COMPRESSED_BIT on critical/kernel mapping = memory corruption.
                // Fail fast: livelocking here hides the root cause.
                panic!("kernel PTE corruption: spurious COMPRESSED_BIT");
            }
            return false;
        }
    };

    let space = crate::memory::compression::store::current_space();
    let compressed_data = match crate::memory::compression::PAGE_STORE.retrieve(addr) {
        Some(data) => data,
        None => {
            crate::println!(
                "[MM] Fatal: Failed to retrieve compressed data for {:?}",
                addr
            );
            return false;
        }
    };

    // 2. Decompress via CompressionEngine
    let decompressed = match crate::memory::compression::COMPRESSION_ENGINE
        .decompress(&compressed_data, location.original_size)
    {
        Some(d) if d.len() == crate::memory::PAGE_SIZE => d,
        Some(d) => {
            crate::println!(
                "[MM] Fatal: Decompressed size mismatch at {:?}: got {}, expected {}",
                addr,
                d.len(),
                crate::memory::PAGE_SIZE
            );
            return false;
        }
        None => {
            crate::println!("[MM] Fatal: Failed to decompress page at {:?}", addr);
            return false;
        }
    };

    // 3. Reuse the page's own frame. The compress path left the frame address
    //    in the non-present PTE and copied the content into the store slot, so
    //    allocating a fresh frame here would strand the original one forever
    //    (teardown skips non-present leaves).
    let phys_addr = pte.addr();
    if phys_addr.as_u64() == 0 {
        crate::println!("[MM] Fatal: compressed PTE carries no frame for {:?}", addr);
        return false;
    }

    // 4. Copy the decompressed data back into that frame
    let virt_addr = crate::memory::paging::phys_offset() + phys_addr.as_u64();
    let dst_ptr = virt_addr.as_mut_ptr::<u8>();
    unsafe {
        core::ptr::copy_nonoverlapping(decompressed.as_ptr(), dst_ptr, crate::memory::PAGE_SIZE);
    }

    // 5. Update the PTE: clear COMPRESSED_BIT, set PRESENT (frame unchanged)
    let mut new_flags = flags;
    new_flags.remove(COMPRESSED_BIT);
    new_flags.insert(PageTableFlags::PRESENT);
    pte.set_addr(phys_addr, new_flags);
    // Ownership is left exactly as it was: the compress path kept this frame
    // allocated for this page (it only cleared PRESENT), so its PageInfo
    // refcount/Shared/CoW state is still accurate. Resetting it here would
    // clobber a fork-shared page's count to 1 and free the frame under the
    // other mapping.

    // 6. Flush TLB for this address
    crate::memory::paging::smp_tlb_flush(addr);

    // 7. Free the compressed store slot for this address space.
    crate::memory::compression::PAGE_STORE.release_in(space, addr);

    true
}
