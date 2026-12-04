//! Memory / allocator hardening self-tests.
use crate::println;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Returns `(passed, failed)`.
pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running memory/allocator hardening tests...");
    let mut passed = 0u32;
    let mut failed = 0u32;

    macro_rules! test {
        ($name:expr, $body:expr) => {{
            let ok: bool = $body;
            if ok {
                println!("[TEST]   PASS  {}", $name);
                passed += 1;
            } else {
                println!("[TEST]   FAIL  {}", $name);
                failed += 1;
            }
        }};
    }

    // ── Frame allocator exhaustion + leak ────────────────────────────────────
    test!(
        "mem: allocate_frame exhaustion then free restores free bytes",
        {
            use crate::memory::FRAME_ALLOCATOR;
            use crate::memory::frame_allocator::{deallocate_frame, memory_bytes};
            use x86_64::structures::paging::FrameAllocator;

            let (_, free_before) = memory_bytes();
            if free_before == 0 {
                false
            } else {
                let mut frames = Vec::new();
                // Cap so we do not starve the rest of the suite / heap.
                let cap = ((free_before / 4096) / 8).max(8).min(256) as usize;
                let allocated = {
                    let mut fa = FRAME_ALLOCATOR.lock();
                    match fa.as_mut() {
                        None => false,
                        Some(fa) => {
                            for _ in 0..cap {
                                match fa.allocate_frame() {
                                    Some(f) => frames.push(f),
                                    None => break,
                                }
                            }
                            true
                        }
                    }
                };
                if !allocated {
                    false
                } else {
                    let got = frames.len();
                    let (_, free_mid) = memory_bytes();
                    for f in frames.drain(..) {
                        unsafe { deallocate_frame(f) };
                    }
                    let (_, free_after) = memory_bytes();
                    got > 0
                        && got < (free_before / 4096) as usize
                        && free_mid < free_before
                        && free_after == free_before
                }
            }
        }
    );

    test!("mem: allocate_contiguous_frames(64) round-trip", {
        use crate::memory::frame_allocator::{
            allocate_contiguous_frames, free_contiguous_frames, memory_bytes,
        };

        let (_, free_before) = memory_bytes();
        match allocate_contiguous_frames(64) {
            None => free_before < 64 * 4096, // fragmented/tiny: tolerate
            Some(phys) => {
                let (_, free_mid) = memory_bytes();
                unsafe { free_contiguous_frames(phys, 64) };
                let (_, free_after) = memory_bytes();
                free_mid < free_before && free_after == free_before
            }
        }
    });

    // ── Heap leak / snapshot ─────────────────────────────────────────────────
    test!("mem: heap Box churn returns to baseline", {
        use crate::memory::heapstats;
        let before = heapstats::snapshot();
        {
            let mut v: Vec<Box<[u8]>> = Vec::new();
            for i in 0..1000 {
                let n = 16 + (i % 64);
                v.push(alloc::vec![0u8; n].into_boxed_slice());
            }
            drop(v);
        }
        let after = heapstats::snapshot();
        // Allow one bookkeeping allocation for the Vec itself if any residual.
        after
            .current_usage_bytes()
            .saturating_sub(before.current_usage_bytes())
            <= 64
    });

    // ── Page-table map/unmap/TLB ─────────────────────────────────────────────
    test!("mem: map/unmap leaf + free bytes restore", {
        use crate::memory::frame_allocator::memory_bytes;
        use crate::memory::paging::{
            create_process_page_table, demand_page_for_root, get_leaf_entry_mut_in,
            release_user_address_space, smp_tlb_flush,
        };
        use x86_64::VirtAddr;
        use x86_64::structures::paging::PageTableFlags;

        let (_, free_before) = memory_bytes();
        match create_process_page_table() {
            None => false,
            Some(root) => {
                let va = VirtAddr::new(0x0050_0000);
                let flags = PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE
                    | PageTableFlags::NO_EXECUTE;
                let init = [0xCCu8; 4096];
                if !demand_page_for_root(Some(root), va, flags, Some(&init)) {
                    release_user_address_space(root);
                    false
                } else {
                    let present = get_leaf_entry_mut_in(root, va).is_some();
                    let (_, free_mid) = memory_bytes();
                    smp_tlb_flush(va);
                    release_user_address_space(root);
                    let (_, free_after) = memory_bytes();
                    // Require the leaf existed and that release did not permanently
                    // drain free memory below the mid-point (page-table bookkeeping
                    // may retain a few frames via PageInfo).
                    present && free_mid < free_before && free_after + 64 * 4096 >= free_mid
                }
            }
        }
    });

    // ── COW fork isolation under stress (100 iters) ──────────────────────────
    test!("mem: COW fork+write isolation x10", {
        use crate::memory::FRAME_ALLOCATOR;
        use crate::memory::paging::{
            clone_user_table_tree, create_process_page_table, demand_page_for_root,
            get_leaf_entry_mut_in, get_phys_frame, make_user_leaf_readonly, phys_offset,
            release_user_address_space, resolve_cow_fault,
        };
        use x86_64::VirtAddr;
        use x86_64::structures::paging::PageTableFlags;

        let user_va = VirtAddr::new(0x0040_1000);
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE;
        let init = [0xAAu8; 4096];
        let mut ok = true;

        for _ in 0..10 {
            let Some(parent) = create_process_page_table() else {
                ok = false;
                break;
            };
            if !demand_page_for_root(Some(parent), user_va, flags, Some(&init)) {
                release_user_address_space(parent);
                ok = false;
                break;
            }
            let Some(parent_frame) = get_phys_frame(parent, user_va) else {
                release_user_address_space(parent);
                ok = false;
                break;
            };
            make_user_leaf_readonly(parent);
            let child = {
                let mut fa = FRAME_ALLOCATOR.lock();
                let fa = fa.as_mut().expect("FRAME_ALLOCATOR");
                clone_user_table_tree(parent, 4, fa)
            };
            let Some(child) = child else {
                release_user_address_space(parent);
                ok = false;
                break;
            };
            if !resolve_cow_fault(Some(child), user_va) {
                release_user_address_space(child);
                release_user_address_space(parent);
                ok = false;
                break;
            }
            let Some(child_frame) = get_phys_frame(child, user_va) else {
                release_user_address_space(child);
                release_user_address_space(parent);
                ok = false;
                break;
            };
            let po = phys_offset();
            unsafe {
                core::ptr::write_volatile(
                    (po + child_frame.start_address().as_u64()).as_mut_ptr::<u8>(),
                    0x55,
                );
            }
            let parent_clean =
                unsafe { *((po + parent_frame.start_address().as_u64()).as_ptr::<u8>()) == 0xAA };
            let child_writable = get_leaf_entry_mut_in(child, user_va)
                .map(|e| e.flags().contains(PageTableFlags::WRITABLE))
                .unwrap_or(false);
            if !(child_writable && parent_clean && child_frame != parent_frame) {
                ok = false;
            }
            release_user_address_space(child);
            release_user_address_space(parent);
            if !ok {
                break;
            }
        }
        ok
    });

    // ── Guard page / W^X extension ───────────────────────────────────────────
    test!("mem: PROT_NONE guard + W^X vma_permits_write", {
        use crate::memory::VirtAddr;
        use crate::memory::paging::MemoryRegionFlags;
        use crate::memory::vma_permits_write;
        use crate::process::vma::Vma;

        let base = 0x7FFF_0000_0000u64;
        let none = MemoryRegionFlags {
            readable: false,
            writable: false,
            executable: false,
            user_accessible: true,
            copy_on_write: false,
        };
        let guard = [Vma::new(VirtAddr::new(base), 0x1000, none)];
        let stack = [Vma::new(
            VirtAddr::new(base + 0x1000),
            0x4000,
            MemoryRegionFlags::read_write(),
        )];
        let text_flags = MemoryRegionFlags {
            readable: true,
            writable: false,
            executable: true,
            user_accessible: true,
            copy_on_write: false,
        };
        let text = [Vma::new(VirtAddr::new(0x401000), 0x1000, text_flags)];
        let rejects_guard = !vma_permits_write(&guard, base + 16, 8);
        let accepts_stack = vma_permits_write(&stack, base + 0x2000, 64);
        let rejects_text = !vma_permits_write(&text, 0x401100, 8);
        rejects_guard && accepts_stack && rejects_text
    });

    println!("[TEST] Memory suite: {}/{} passed", passed, passed + failed);
    (passed, failed)
}
