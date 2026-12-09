pub mod compression;
pub mod eviction;
/// Memory subsystem for ZiqaKernel
/// Re-exports existing frame allocator and heap, plus adds
/// types needed by the process manager and ELF loader.
pub mod frame_allocator;
pub mod heap;
pub mod heapstats;
pub mod page_info;
pub mod paging;
pub mod swap;

pub use frame_allocator::BootInfoFrameAllocator;
pub use paging::{MemoryRegion, MemoryRegionFlags};
pub use x86_64::VirtAddr;
core::arch::global_asm!(
    r#"
    .global uaccess_copy
    uaccess_copy:
        cld
        mov rcx, rdx
    .global uaccess_insn
    uaccess_insn:
        rep movsb
        xor eax, eax
        ret
    .global uaccess_fixup
    uaccess_fixup:
        mov eax, 1
        ret
    "#
);

unsafe extern "C" {
    fn uaccess_copy(dst: *mut u8, src: *const u8, n: usize) -> u32;
    fn uaccess_insn();
    fn uaccess_fixup();
}

/// If `rip` is the user-copy instruction, the address the #PF handler should
/// resume at so the copy returns an error instead of halting the kernel.
pub fn uaccess_fixup_for(rip: u64) -> Option<u64> {
    let start = uaccess_copy as *const () as u64;
    let end = uaccess_fixup as *const () as u64;
    // The whole uaccess_copy..uaccess_fixup span counts: a fault on
    // `rep movsb` reports the instruction's start, which need not equal the
    // `uaccess_insn` label after prefix decoding.
    if rip >= start && rip < end {
        Some(end)
    } else {
        None
    }
}

/// Copy that returns 1 on a fault instead of panicking. Used by the boot test.
pub fn uaccess_probe_unmapped() -> bool {
    let mut buf = [0u8; 8];
    // 0x1000 is often identity-mapped, and 0x7F00_0000_0000 is the ELF
    // interpreter base (occupied whenever an ET_DYN loader was mapped).
    // Probe addresses no boot path maps so the result measures the fixup
    // mechanism, not which processes happen to be loaded.
    for addr in [0x0000_1000_0000_0000u64, 0x0000_4000_0000_0000] {
        let rc = unsafe { uaccess_copy(buf.as_mut_ptr(), addr as *const u8, buf.len()) };
        if rc != 0 {
            return true;
        }
    }
    false
}

use x86_64::structures::paging::FrameAllocator;

/// IRQ-safe spin mutex for the frame-allocation locks.
///
/// Syscall handlers run with IRQs enabled (`sti` before `rust_syscall_handler`
/// in switch.rs), so a `FRAME_ALLOCATOR`/`RMM_ALLOC` critical section can be
/// preempted by the timer tick. If the preempted holder is a syscall doing a
/// long map/clone walk, and the context that takes over hits a page fault
/// (interrupt gate → IRQs off) and spins on the same lock, the timer can never
/// fire again: permanent whole-VM deadlock. Observed as a freeze during
/// hyprland's ld.so load (spin in `allocate_contiguous_frames` /
/// `demand_page_for_root`). Disabling IRQs at lock time keeps each critical
/// section atomic w.r.t. the timer; when IRQs are already off (fault handler)
/// this degenerates to the plain spin lock.
pub struct IrqMutex<T>(spin::Mutex<T>);

impl<T> IrqMutex<T> {
    pub const fn new(val: T) -> Self {
        IrqMutex(spin::Mutex::new(val))
    }

    #[inline]
    pub fn lock(&self) -> IrqMutexGuard<'_, T> {
        let was_enabled = crate::arch::interrupts_enabled();
        if was_enabled {
            crate::arch::disable_interrupts();
        }
        IrqMutexGuard {
            inner: Some(self.0.lock()),
            was_enabled,
        }
    }

}

pub struct IrqMutexGuard<'a, T> {
    inner: Option<spin::MutexGuard<'a, T>>,
    was_enabled: bool,
}

impl<T> core::ops::Deref for IrqMutexGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        &**self.inner.as_ref().unwrap()
    }
}

impl<T> core::ops::DerefMut for IrqMutexGuard<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        &mut **self.inner.as_mut().unwrap()
    }
}

impl<T> Drop for IrqMutexGuard<'_, T> {
    fn drop(&mut self) {
        // Release the spin lock first, then restore interrupts — never the
        // reverse, or a timer tick could preempt while we still hold it.
        self.inner.take();
        if self.was_enabled {
            crate::arch::enable_interrupts();
        }
    }
}

pub static FRAME_ALLOCATOR: IrqMutex<Option<BootInfoFrameAllocator>> = IrqMutex::new(None);

/// Allocate a 4KB page for per-CPU data.
pub fn allocate_percpu_area() -> u64 {
    let mut fa_guard = FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");
    let frame = fa.allocate_frame().expect("out of memory for per-CPU area");
    drop(fa_guard);
    let po = paging::phys_offset();
    let vaddr = po + frame.start_address().as_u64();
    unsafe {
        let ptr: *mut u8 = vaddr.as_mut_ptr();
        core::ptr::write_bytes(ptr, 0, PAGE_SIZE);
    }
    // Callers (alloc_ap) dereference this as a pointer, so return the
    // direct-map virtual address, not the physical frame address.
    vaddr.as_u64()
}

/// Page size on x86_64
pub const PAGE_SIZE: usize = 4096;

// ── User-memory access ────────────────────────────────────────────────────────

/// Canonical user-space address ceiling on x86_64 (256 TiB).
pub const USER_ADDR_MAX: u64 = 0x0000_8000_0000_0000;

/// Return `true` if the entire byte range `[addr, addr+len)` lies within
/// user-space and every page in the range is present and user-accessible.
pub fn verify_user_region(addr: u64, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let end = match addr.checked_add(len as u64) {
        Some(e) => e,
        None => return false, // overflow
    };
    if end > USER_ADDR_MAX {
        return false; // touches kernel space
    }
    with_current_vmas(|vmas| {
        vmas.iter()
            .any(|vma| addr >= vma.start.as_u64() && end <= vma.end.as_u64())
    })
    .unwrap_or(false)
}

/// Return `true` if the entire byte range `[addr, addr+len)` lies inside a
/// *writable* user VMA.
///
/// Syscalls that write into user memory must use this rather than
/// [`verify_user_region`], so a `.text`/`.rodata` pointer can never be used as a
/// destination (W^X).
pub fn verify_user_region_writable(addr: u64, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let end = match addr.checked_add(len as u64) {
        Some(e) => e,
        None => return false, // overflow
    };
    if end > USER_ADDR_MAX {
        return false; // touches kernel space
    }
    with_current_vmas(|vmas| vma_permits_write(vmas, addr, len)).unwrap_or(false)
}

/// Do the VMAs allow writing `[addr, addr+len)`?
///
/// Split out from [`verify_user_region_writable`] so the W^X decision can be
/// exercised without a live address space.
pub fn vma_permits_write(vmas: &[crate::process::vma::Vma], addr: u64, len: usize) -> bool {
    let end = match addr.checked_add(len as u64) {
        Some(e) => e,
        None => return false,
    };
    if end > USER_ADDR_MAX {
        return false;
    }
    vmas.iter()
        .any(|vma| vma.flags.writable && addr >= vma.start.as_u64() && end <= vma.end.as_u64())
}

/// Run `f` over the current task's VMA list.
///
/// While a syscall runs, the scheduler process lock is already held by this CPU
/// core, so the raw per-CPU pointer is used to avoid a recursive `Mutex`
/// deadlock.
fn with_current_vmas<R>(f: impl FnOnce(&[crate::process::vma::Vma]) -> R) -> Option<R> {
    let raw = crate::arch::x86_64::per_cpu::current_cpu()
        .current_process_raw
        .load(core::sync::atomic::Ordering::Relaxed);
    if raw != 0 {
        let proc = unsafe { &*(raw as *const crate::process::Process) };
        return Some(f(&proc.vmas));
    }
    crate::process::scheduler::with_current_task(|proc| f(&proc.vmas))
}

/// Copy `len` bytes from user-space address `src` into `dst`.
///
/// Validates the source range via page-table walk, then performs the copy
/// inside a STAC/CLAC bracket so SMAP does not fault on the access.
///
/// Returns `Ok(())` on success, `Err(())` if the range is invalid.
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), ()> {
    let len = dst.len();
    if !verify_user_region(src, len) {
        return Err(());
    }

    // Pages can be inside a VMA but not faulted in yet (fresh stack/heap).
    // Faulting on the read would be a kernel #PF on a user address, so
    // demand-page them first, mirroring copy_to_user. A page that cannot be
    // mapped is left to the raw copy below, which still reports Err.
    let mut page = src & !(PAGE_SIZE as u64 - 1);
    let end = src + len as u64;
    while page < end {
        let vaddr = x86_64::VirtAddr::new(page);
        if paging::get_leaf_entry_mut(vaddr).is_none() {
            let _ = ensure_writable_user_page(vaddr);
        }
        page += PAGE_SIZE as u64;
    }
    unsafe {
        let rc = crate::arch::x86_64::cpu_features::with_user_access(|| {
            uaccess_copy(dst.as_mut_ptr(), src as *const u8, len)
        });
        if rc != 0 {
            return Err(());
        }
    }
    Ok(())
}

/// Copy `len` bytes from `src` into user-space address `dst`.
///
/// Validates the destination range via page-table walk, then performs the copy
/// inside a STAC/CLAC bracket.
///
/// Returns `Ok(())` on success, `Err(())` if the range is invalid or read-only.
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), ()> {
    let len = src.len();
    // W^X: the destination must live in a writable VMA, so a syscall can never
    // be tricked into patching a user's own `.text`/`.rodata`.
    if !verify_user_region_writable(dst, len) {
        return Err(());
    }
    let start_page = dst & !(PAGE_SIZE as u64 - 1);
    let end = dst + len as u64;
    let mut page = start_page;
    while page < end {
        let vaddr = x86_64::VirtAddr::new(page);
        match paging::get_leaf_entry_mut(vaddr) {
            Some(entry) => {
                use x86_64::structures::paging::PageTableFlags;
                if !entry.flags().contains(PageTableFlags::WRITABLE)
                    && !paging::resolve_cow_fault(None, vaddr)
                {
                    return Err(());
                }
            }
            // Untouched stack/heap pages are in a writable VMA but have no PTE
            // yet. Demand-page them here so rt_sigprocmask(oldset)/etc. do not
            // spuriously return EFAULT for a perfectly valid user buffer.
            None => {
                if !ensure_writable_user_page(vaddr) {
                    return Err(());
                }
            }
        }
        page += PAGE_SIZE as u64;
    }
    let rc = unsafe {
        crate::arch::x86_64::cpu_features::with_user_access(|| {
            uaccess_copy(dst as *mut u8, src.as_ptr(), len)
        })
    };
    if rc != 0 {
        return Err(());
    }
    Ok(())
}

/// Map one anonymous page for a writable user VMA (demand paging for usercopy).
fn ensure_writable_user_page(vaddr: x86_64::VirtAddr) -> bool {
    let page = vaddr.as_u64() & !(PAGE_SIZE as u64 - 1);
    let raw = crate::arch::x86_64::per_cpu::current_cpu()
        .current_process_raw
        .load(core::sync::atomic::Ordering::Relaxed);
    let (root, flags) = if raw != 0 {
        let proc = unsafe { &*(raw as *const crate::process::Process) };
        let vma = match proc
            .vmas
            .iter()
            .find(|v| v.flags.writable && page >= v.start.as_u64() && page < v.end.as_u64())
        {
            Some(v) => v,
            None => return false,
        };
        (
            proc.page_table_frame,
            paging::region_flags_to_page_flags(&vma.flags),
        )
    } else {
        match crate::process::scheduler::with_current_task(|proc| {
            let vma = proc
                .vmas
                .iter()
                .find(|v| v.flags.writable && page >= v.start.as_u64() && page < v.end.as_u64())?;
            Some((
                proc.page_table_frame,
                paging::region_flags_to_page_flags(&vma.flags),
            ))
        }) {
            Some(Some(pair)) => pair,
            _ => return false,
        }
    };
    paging::demand_page_for_root(root, vaddr, flags, None)
}
