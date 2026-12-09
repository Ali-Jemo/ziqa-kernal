use crate::memory::{BootInfoFrameAllocator, FRAME_ALLOCATOR};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use spin::Mutex;
use x86_64::{
    PhysAddr, VirtAddr,
    registers::control::Cr3,
    structures::paging::{
        FrameAllocator, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame,
        mapper::{Mapper, Translate},
        page_table::PageTableEntry,
    },
};

/// A wrapper around a mapper that also tracks the frame allocator.
pub struct MemoryMapper {
    pub mapper: OffsetPageTable<'static>,
}

impl MemoryMapper {
    pub unsafe fn new(physical_memory_offset: VirtAddr) -> Self {
        unsafe {
            let level_4_table = Self::active_level_4_table(physical_memory_offset);
            let mapper = OffsetPageTable::new(level_4_table, physical_memory_offset);
            Self { mapper }
        }
    }

    unsafe fn active_level_4_table(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
        unsafe {
            let (level_4_table_frame, _) = Cr3::read();
            let phys = level_4_table_frame.start_address();
            let virt = physical_memory_offset + phys.as_u64();
            &mut *(virt.as_mut_ptr())
        }
    }

    pub fn translate_addr(&self, addr: VirtAddr) -> Option<PhysAddr> {
        self.mapper.translate_addr(addr)
    }
}

lazy_static! {
    pub static ref KERNEL_MAPPER: Mutex<Option<MemoryMapper>> = Mutex::new(None);
}

pub fn init_kernel_mapper(physical_memory_offset: VirtAddr) {
    let mapper = unsafe { MemoryMapper::new(physical_memory_offset) };
    *KERNEL_MAPPER.lock() = Some(mapper);
}

/// Alias for Grant used by ELF loader and Vma conversion.
pub type MemoryRegion = Grant;

/// A set of flags that describe the properties of a memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRegionFlags {
    pub readable: bool,
    pub writable: bool,
    pub executable: bool,
    pub user_accessible: bool,
    pub copy_on_write: bool,
}

impl MemoryRegionFlags {
    pub const fn empty() -> Self {
        Self {
            readable: false,
            writable: false,
            executable: false,
            user_accessible: false,
            copy_on_write: false,
        }
    }
    pub const fn read_write() -> Self {
        Self {
            readable: true,
            writable: true,
            executable: false,
            user_accessible: true,
            copy_on_write: false,
        }
    }
}

/// A memory grant (VMA) within an address space.
#[derive(Debug, Clone)]
pub struct Grant {
    pub start: VirtAddr,
    pub size: usize,
    pub flags: MemoryRegionFlags,
    pub is_file_backed: bool,
    pub file_path: Option<alloc::string::String>,
    pub file_offset: u64,
    pub file_size: u64,
    /// Optional eBPF program ID for behavioral monitoring
    pub bco_hook: Option<u32>,
}

impl Grant {
    pub fn contains(&self, addr: VirtAddr) -> bool {
        let start = self.start.as_u64();
        let end = start + self.size as u64;
        addr.as_u64() >= start && addr.as_u64() < end
    }
}

// ── COW Fork helpers ──────────────────────────────────────────────────────────

pub fn phys_offset() -> VirtAddr {
    let boot_info = crate::BOOT_INFO.lock();
    let bi = boot_info.as_ref().expect("BOOT_INFO not initialized");
    VirtAddr::new(bi.physical_memory_offset)
}

/// Map a physical frame as a mutable page table reference.
pub unsafe fn frame_as_page_table_mut(frame: PhysFrame) -> &'static mut PageTable {
    unsafe {
        let po = phys_offset();
        let virt = po + frame.start_address().as_u64();
        &mut *(virt.as_mut_ptr())
    }
}

/// Map a physical frame as a read-only page table reference.
pub unsafe fn frame_as_page_table(frame: PhysFrame) -> &'static PageTable {
    unsafe {
        let po = phys_offset();
        let virt = po + frame.start_address().as_u64();
        &*(virt.as_ptr())
    }
}

/// Walk the active page table (from CR3) to find the leaf (L1) entry for `vaddr`,
/// returning a mutable reference if present.
pub fn get_leaf_entry_mut(vaddr: VirtAddr) -> Option<&'static mut PageTableEntry> {
    let (l4_frame, _) = Cr3::read();

    let l4 = unsafe { frame_as_page_table(l4_frame) };
    let l4_idx = (vaddr.as_u64() >> 39) & 0x1FF;
    if !l4[l4_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l3_frame = l4[l4_idx as usize].frame().ok()?;

    let l3 = unsafe { frame_as_page_table(l3_frame) };
    let l3_idx = (vaddr.as_u64() >> 30) & 0x1FF;
    if !l3[l3_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l2_frame = l3[l3_idx as usize].frame().ok()?;

    let l2 = unsafe { frame_as_page_table(l2_frame) };
    let l2_idx = (vaddr.as_u64() >> 21) & 0x1FF;
    if !l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    if l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::HUGE_PAGE)
    {
        // 2MB huge page — not handled
        return None;
    }
    let l1_frame = l2[l2_idx as usize].frame().ok()?;

    let l1 = unsafe { frame_as_page_table_mut(l1_frame) };
    let l1_idx = (vaddr.as_u64() >> 12) & 0x1FF;
    if !l1[l1_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    Some(&mut l1[l1_idx as usize])
}

/// Walk the active page table (from CR3) to find the leaf (L1) entry for `vaddr`,
/// even if PRESENT is 0 (e.g. compressed or swapped page).
pub fn get_leaf_entry_mut_any(vaddr: VirtAddr) -> Option<&'static mut PageTableEntry> {
    let (l4_frame, _) = Cr3::read();
    let l4 = unsafe { frame_as_page_table(l4_frame) };
    let l4_idx = (vaddr.as_u64() >> 39) & 0x1FF;
    if !l4[l4_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l3_frame = l4[l4_idx as usize].frame().ok()?;

    let l3 = unsafe { frame_as_page_table(l3_frame) };
    let l3_idx = (vaddr.as_u64() >> 30) & 0x1FF;
    if !l3[l3_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l2_frame = l3[l3_idx as usize].frame().ok()?;

    let l2 = unsafe { frame_as_page_table(l2_frame) };
    let l2_idx = (vaddr.as_u64() >> 21) & 0x1FF;
    if !l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l1_frame = l2[l2_idx as usize].frame().ok()?;

    let l1 = unsafe { frame_as_page_table_mut(l1_frame) };
    let l1_idx = (vaddr.as_u64() >> 12) & 0x1FF;
    Some(&mut l1[l1_idx as usize])
}

/// Walk a specific page table hierarchy (by root frame) to find the leaf entry for `vaddr`.
pub fn get_leaf_entry_mut_in(
    root_frame: PhysFrame,
    vaddr: VirtAddr,
) -> Option<&'static mut PageTableEntry> {
    let l4 = unsafe { frame_as_page_table(root_frame) };
    let l4_idx = (vaddr.as_u64() >> 39) & 0x1FF;
    if !l4[l4_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l3_frame = l4[l4_idx as usize].frame().ok()?;

    let l3 = unsafe { frame_as_page_table(l3_frame) };
    let l3_idx = (vaddr.as_u64() >> 30) & 0x1FF;
    if !l3[l3_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l2_frame = l3[l3_idx as usize].frame().ok()?;

    let l2 = unsafe { frame_as_page_table(l2_frame) };
    let l2_idx = (vaddr.as_u64() >> 21) & 0x1FF;
    if !l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    if l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::HUGE_PAGE)
    {
        return None;
    }
    let l1_frame = l2[l2_idx as usize].frame().ok()?;

    let l1 = unsafe { frame_as_page_table_mut(l1_frame) };
    let l1_idx = (vaddr.as_u64() >> 12) & 0x1FF;
    if !l1[l1_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    Some(&mut l1[l1_idx as usize])
}

/// Get the physical frame mapped by a leaf entry for a given virtual address.
pub fn get_phys_frame(root_frame: PhysFrame, vaddr: VirtAddr) -> Option<PhysFrame> {
    let l4 = unsafe { frame_as_page_table(root_frame) };
    let l4_idx = (vaddr.as_u64() >> 39) & 0x1FF;
    if !l4[l4_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l3_frame = l4[l4_idx as usize].frame().ok()?;

    let l3 = unsafe { frame_as_page_table(l3_frame) };
    let l3_idx = (vaddr.as_u64() >> 30) & 0x1FF;
    if !l3[l3_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    let l2_frame = l3[l3_idx as usize].frame().ok()?;

    let l2 = unsafe { frame_as_page_table(l2_frame) };
    let l2_idx = (vaddr.as_u64() >> 21) & 0x1FF;
    if !l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    if l2[l2_idx as usize]
        .flags()
        .contains(PageTableFlags::HUGE_PAGE)
    {
        return None;
    }
    let l1_frame = l2[l2_idx as usize].frame().ok()?;

    let l1 = unsafe { frame_as_page_table(l1_frame) };
    let l1_idx = (vaddr.as_u64() >> 12) & 0x1FF;
    if !l1[l1_idx as usize]
        .flags()
        .contains(PageTableFlags::PRESENT)
    {
        return None;
    }
    l1[l1_idx as usize].frame().ok()
}

/// Find all leaf PTEs mapping `target_frame` in `root_frame` and invoke `f(vaddr, entry)`.
pub fn for_each_pte_mapping_frame<F>(root_frame: PhysFrame, target_frame: PhysFrame, mut f: F)
where
    F: FnMut(VirtAddr, &'static mut PageTableEntry),
{
    let po = phys_offset();
    unsafe fn pt_mut(frame: PhysFrame, po: VirtAddr) -> &'static mut PageTable {
        unsafe { &mut *((po + frame.start_address().as_u64()).as_mut_ptr()) }
    }
    let l4 = unsafe { pt_mut(root_frame, po) };
    for l4_idx in 0..256usize {
        if !l4[l4_idx]
            .flags()
            .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
        {
            continue;
        }
        if l4[l4_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
            continue;
        }
        let l3_frame = match l4[l4_idx].frame() {
            Ok(f) => f,
            _ => continue,
        };
        let l3 = unsafe { pt_mut(l3_frame, po) };
        for l3_idx in 0..512 {
            if !l3[l3_idx]
                .flags()
                .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
            {
                continue;
            }
            if l3[l3_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
                continue;
            }
            let l2_frame = match l3[l3_idx].frame() {
                Ok(f) => f,
                _ => continue,
            };
            let l2 = unsafe { pt_mut(l2_frame, po) };
            for l2_idx in 0..512 {
                if !l2[l2_idx]
                    .flags()
                    .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
                {
                    continue;
                }
                if l2[l2_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
                    continue;
                }
                let l1_frame = match l2[l2_idx].frame() {
                    Ok(f) => f,
                    _ => continue,
                };
                let l1 = unsafe { pt_mut(l1_frame, po) };
                // ponytail: raw pointer for the leaf entry so the &mut does not
                // conflict with the l1 table borrow; page-table walk is unsafe anyway.
                let l1_ptr = l1 as *mut PageTable;
                for l1_idx in 0..512 {
                    let entry: &'static mut PageTableEntry = unsafe {
                        let table: &mut PageTable = &mut *l1_ptr;
                        &mut table[l1_idx]
                    };
                    if entry.flags().contains(PageTableFlags::PRESENT) {
                        if let Ok(mapped_f) = entry.frame() {
                            if mapped_f == target_frame {
                                let vaddr_val = ((l4_idx as u64) << 39)
                                    | ((l3_idx as u64) << 30)
                                    | ((l2_idx as u64) << 21)
                                    | ((l1_idx as u64) << 12);
                                f(VirtAddr::new(vaddr_val), entry);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Clear the writable bit on all present user-level leaf (L1) pages
/// reachable from `root_frame`. This is called on the parent during COW fork
/// so that both parent and child initially have read-only mappings.
pub fn make_user_leaf_readonly(root_frame: PhysFrame) {
    let po = phys_offset();
    unsafe fn pt_mut(frame: PhysFrame, po: VirtAddr) -> &'static mut PageTable {
        unsafe { &mut *((po + frame.start_address().as_u64()).as_mut_ptr()) }
    }
    let l4 = unsafe { pt_mut(root_frame, po) };
    for l4_idx in 0..256usize {
        if !l4[l4_idx]
            .flags()
            .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
        {
            continue;
        }
        if l4[l4_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
            continue;
        }
        let l3_frame = match l4[l4_idx].frame() {
            Ok(f) => f,
            _ => continue,
        };
        let l3 = unsafe { pt_mut(l3_frame, po) };
        for l3_idx in 0..512 {
            if !l3[l3_idx]
                .flags()
                .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
            {
                continue;
            }
            if l3[l3_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
                let flags = l3[l3_idx].flags();
                if flags.contains(PageTableFlags::WRITABLE) {
                    let addr = l3[l3_idx].addr();
                    if let Some(pi) = crate::memory::page_info::get_page_info(addr.as_u64()) {
                        if pi.is_shared() {
                            // Shared-memory regions stay writable and are not COW.
                            continue;
                        }
                        if !pi.is_used() {
                            pi.init_used(crate::memory::page_info::RefKind::Cow);
                            let _ = pi.add_ref();
                        } else {
                            let _ = pi.add_ref();
                        }
                    }
                    l3[l3_idx].set_addr(addr, flags & !PageTableFlags::WRITABLE);
                } else if let Some(pi) =
                    crate::memory::page_info::get_page_info(l3[l3_idx].addr().as_u64())
                {
                    // Read-only huge page shared with the child by the clone.
                    if !pi.is_shared() {
                        if !pi.is_used() {
                            pi.init_used(crate::memory::page_info::RefKind::Cow);
                            let _ = pi.add_ref();
                        } else {
                            let _ = pi.add_ref();
                        }
                    }
                }
                continue;
            }
            let l2_frame = match l3[l3_idx].frame() {
                Ok(f) => f,
                _ => continue,
            };
            let l2 = unsafe { pt_mut(l2_frame, po) };
            for l2_idx in 0..512 {
                if !l2[l2_idx]
                    .flags()
                    .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
                {
                    continue;
                }
                if l2[l2_idx].flags().contains(PageTableFlags::HUGE_PAGE) {
                    let flags = l2[l2_idx].flags();
                    if flags.contains(PageTableFlags::WRITABLE) {
                        let addr = l2[l2_idx].addr();
                        if let Some(pi) = crate::memory::page_info::get_page_info(addr.as_u64()) {
                            if !pi.is_used() {
                                pi.init_used(crate::memory::page_info::RefKind::Cow);
                                let _ = pi.add_ref();
                            } else {
                                let _ = pi.add_ref();
                            }
                        }
                        l2[l2_idx].set_addr(addr, flags & !PageTableFlags::WRITABLE);
                    } else if let Some(pi) =
                        crate::memory::page_info::get_page_info(l2[l2_idx].addr().as_u64())
                    {
                        // Read-only huge page shared with the child by the clone.
                        if !pi.is_shared() {
                            if !pi.is_used() {
                                pi.init_used(crate::memory::page_info::RefKind::Cow);
                                let _ = pi.add_ref();
                            } else {
                                let _ = pi.add_ref();
                            }
                        }
                    }
                    continue;
                }
                let l1_frame = match l2[l2_idx].frame() {
                    Ok(f) => f,
                    _ => continue,
                };
                let l1 = unsafe { pt_mut(l1_frame, po) };
                for l1_idx in 0..512 {
                    let entry = &mut l1[l1_idx];
                    if !entry
                        .flags()
                        .contains(PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE)
                    {
                        continue;
                    }
                    let flags = entry.flags();
                    if flags.contains(PageTableFlags::WRITABLE) {
                        let addr = entry.addr();
                        if let Some(pi) = crate::memory::page_info::get_page_info(addr.as_u64()) {
                            if pi.is_shared() {
                                // Region-owned shared mapping: not COW.
                                continue;
                            }
                            if !pi.is_used() {
                                pi.init_used(crate::memory::page_info::RefKind::Cow);
                                let _ = pi.add_ref();
                            } else {
                                let _ = pi.add_ref();
                            }
                        }
                        entry.set_addr(addr, flags & !PageTableFlags::WRITABLE);
                    } else {
                        // Read-only leaf: parent and child both map this frame
                        // after the clone, so claim the child's reference here.
                        // Without it `release_user_leaf_frame` sees an untracked
                        // frame and frees it on either side's exit (double free).
                        let addr = entry.addr();
                        if let Some(pi) = crate::memory::page_info::get_page_info(addr.as_u64()) {
                            if pi.is_shared() {
                                // Region-owned shared mapping: not COW.
                                continue;
                            }
                            if !pi.is_used() {
                                pi.init_used(crate::memory::page_info::RefKind::Cow);
                                let _ = pi.add_ref();
                            } else {
                                let _ = pi.add_ref();
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Helper to clean up partial page tables created during a failed deep_copy_table.
/// Only frees table frames allocated during this copy (level > 1); leaf frames
/// (level == 1 or huge pages) are shared physical memory and are never freed.
unsafe fn free_failed_deep_copy(frame: PhysFrame, level: u8) {
    if level > 1 {
        let table = unsafe { frame_as_page_table(frame) };
        for i in 0..512 {
            let entry = &table[i];
            if !entry.flags().contains(PageTableFlags::PRESENT) {
                continue;
            }
            if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
                continue;
            }
            if let Ok(child) = entry.frame() {
                unsafe { free_failed_deep_copy(child, level - 1) };
            }
        }
    }
    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
}

/// Deep-copy a page-table subtree, duplicating the table pages (PTEs still
/// point at the same physical frames). Used for the low-half kernel tree so a
/// process can map user pages there without corrupting the shared kernel map.
fn deep_copy_table(
    src_frame: PhysFrame,
    level: u8,
    fa: &mut BootInfoFrameAllocator,
) -> Option<PhysFrame> {
    let src = unsafe { frame_as_page_table(src_frame) };
    let new_frame = fa.allocate_frame()?;
    let new = unsafe { frame_as_page_table_mut(new_frame) };
    *new = PageTable::new();

    for i in 0..512 {
        if !src[i].flags().contains(PageTableFlags::PRESENT) {
            continue;
        }
        if level == 1 || src[i].flags().contains(PageTableFlags::HUGE_PAGE) {
            new[i] = src[i].clone();
            continue;
        }
        if let Ok(child) = src[i].frame() {
            if let Some(copied) = deep_copy_table(child, level - 1, fa) {
                new[i].set_addr(copied.start_address(), src[i].flags());
            } else {
                // Allocation failure — free partial child tables and this frame, abort cleanly
                unsafe { free_failed_deep_copy(new_frame, level) };
                return None;
            }
        }
    }
    Some(new_frame)
}

/// Helper to clean up partial page tables created during a failed clone_user_table_tree.
/// Only frees table frames allocated during this clone; kernel mappings
/// and leaf frames are left untouched.
unsafe fn free_failed_clone(frame: PhysFrame, level: u8) {
    if level > 1 {
        let table = unsafe { frame_as_page_table(frame) };
        for i in 0..512 {
            let entry = &table[i];
            if !entry.flags().contains(PageTableFlags::PRESENT) {
                continue;
            }
            if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
                continue;
            }
            // Kernel tree private copy was created by deep_copy_table
            if level == 4 && !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
                if let Ok(child) = entry.frame() {
                    unsafe { free_failed_deep_copy(child, 3) };
                }
                continue;
            }
            if !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
                continue;
            }
            if let Ok(child) = entry.frame() {
                unsafe { free_failed_clone(child, level - 1) };
            }
        }
    }
    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
}

/// Recursively clone the user page table hierarchy (L4 entries 0–255).
/// Kernel entries (256–511) are copied by pointer (shared).
/// Writable user leaf pages are marked COW (read-only) and PageInfo refcount
/// bumped for the shared mapping; caller should run `make_user_leaf_readonly`
/// on the source first or use `cow_fork_parent`.
pub fn clone_user_table_tree(
    src_frame: PhysFrame,
    level: u8,
    fa: &mut BootInfoFrameAllocator,
) -> Option<PhysFrame> {
    let src = unsafe { frame_as_page_table(src_frame) };
    let new_frame = fa.allocate_frame()?;
    let new = unsafe { frame_as_page_table_mut(new_frame) };
    *new = PageTable::new();

    let is_l4 = level == 4;
    for i in 0..512 {
        if !src[i].flags().contains(PageTableFlags::PRESENT) {
            continue;
        }
        // At L4, kernel-only (non-user-accessible) entries must be deep-copied
        // so the child gets its own kernel tree (the kernel is linked at
        // 0x100000, lower-half). User-accessible entries go through the COW
        // path below. The old physical-address check (< 128TB) caught ALL
        // entries since physical addrs are always small, causing user pages
        // to be shared WITHOUT COW → child stack writes corrupted parent.
        if is_l4 && !src[i].flags().contains(PageTableFlags::USER_ACCESSIBLE) {
            if let Ok(child) = src[i].frame() {
                if let Some(copied) = deep_copy_table(child, 3, fa) {
                    new[i].set_addr(copied.start_address(), src[i].flags());
                    continue;
                } else {
                    unsafe { free_failed_clone(new_frame, level) };
                    return None;
                }
            }
            // Leaf (huge page) kernel entry: copy as-is.
            new[i] = src[i].clone();
            continue;
        }
        // At non-L4 levels, copy non-USER_ACCESSIBLE entries as-is (shared).
        // These are kernel mappings reached via a USER_ACCESSIBLE L4 entry
        // (e.g., kernel low-half under L4[0]). Skipping them leaves the child
        // unable to execute kernel code after CR3 switch.
        if !is_l4 && !src[i].flags().contains(PageTableFlags::USER_ACCESSIBLE) {
            new[i] = src[i].clone();
            continue;
        }
        if !src[i].flags().contains(PageTableFlags::USER_ACCESSIBLE) {
            continue;
        }

        // Handle huge pages at intermediate levels — copy as-is (leaf-like)
        if level > 1 && src[i].flags().contains(PageTableFlags::HUGE_PAGE) {
            let cow_flags = if src[i].flags().contains(PageTableFlags::WRITABLE) {
                if let Some(pi) = crate::memory::page_info::get_page_info(src[i].addr().as_u64()) {
                    if pi.is_used() {
                        let _ = pi.add_ref();
                    } else {
                        pi.init_used(crate::memory::page_info::RefKind::Cow);
                        let _ = pi.add_ref();
                    }
                }
                src[i].flags() & !PageTableFlags::WRITABLE
            } else {
                src[i].flags()
            };
            new[i].set_addr(src[i].addr(), cow_flags);
            continue;
        }

        if level == 1 {
            // Leaf page. Shared frames (memfd/SHM, RefKind::Shared) stay
            // writable and are not COW: every mapper must see the same page.
            let flags = src[i].flags();
            let cow_flags = if flags.contains(PageTableFlags::WRITABLE) {
                if let Some(pi) = crate::memory::page_info::get_page_info(src[i].addr().as_u64()) {
                    if pi.is_shared() {
                        let _ = pi.add_ref();
                        flags
                    } else {
                        if pi.is_used() {
                            let _ = pi.add_ref();
                        } else {
                            pi.init_used(crate::memory::page_info::RefKind::Cow);
                            let _ = pi.add_ref();
                        }
                        flags & !PageTableFlags::WRITABLE
                    }
                } else {
                    flags & !PageTableFlags::WRITABLE
                }
            } else {
                flags
            };
            new[i].set_addr(src[i].addr(), cow_flags);
        } else {
            // Table: recursively clone
            let child_frame = match src[i].frame() {
                Ok(f) => f,
                _ => continue,
            };
            if let Some(cloned) = clone_user_table_tree(child_frame, level - 1, fa) {
                new[i].set_addr(cloned.start_address(), src[i].flags());
            } else {
                // Allocation failure — free partial child tables and this frame, abort cleanly
                unsafe { free_failed_clone(new_frame, level) };
                return None;
            }
        }
    }
    Some(new_frame)
}

/// Create an `OffsetPageTable` for the currently active (CR3) page table.
/// This must be used instead of `KERNEL_MAPPER` after per-process page tables
/// are in use, since `KERNEL_MAPPER` is initialized once at boot.
pub unsafe fn current_mapper() -> OffsetPageTable<'static> {
    unsafe {
        let po = phys_offset();
        let (l4_frame, _) = Cr3::read();
        let l4_virt = po + l4_frame.start_address().as_u64();
        let l4 = &mut *(l4_virt.as_mut_ptr());
        OffsetPageTable::new(l4, po)
    }
}

/// Perform the COW fork page table operations:
/// 1. Make all writable user leaf pages read-only in the parent
/// 2. Clone the user page table hierarchy for the child
/// 3. Return the child's L4 physical frame
pub fn cow_fork_parent() -> Option<PhysFrame> {
    let (parent_l4_frame, _) = Cr3::read();

    // Step 1: make parent's writable user pages read-only
    make_user_leaf_readonly(parent_l4_frame);

    // Step 2: clone the user table tree for the child
    let mut fa_guard = FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");
    let child_l4 = clone_user_table_tree(parent_l4_frame, 4, fa)?;
    drop(fa_guard);

    x86_64::instructions::tlb::flush_all();
    if crate::arch::x86_64::per_cpu::cpu_count() > 1 {
        crate::arch::x86_64::smp::tlb_shootdown_all(0);
    }

    Some(child_l4)
}

pub fn smp_tlb_flush_all() {
    x86_64::instructions::tlb::flush_all();
    if crate::arch::x86_64::per_cpu::cpu_count() > 1 {
        crate::arch::x86_64::smp::tlb_shootdown_all(0);
    }
}

pub fn smp_tlb_flush(vaddr: VirtAddr) {
    x86_64::instructions::tlb::flush(vaddr);
    if crate::arch::x86_64::per_cpu::cpu_count() > 1 {
        crate::arch::x86_64::smp::tlb_shootdown_all(vaddr.as_u64());
    }
}

/// Resolve a copy-on-write fault: copy a present read-only user leaf page
/// into a fresh frame and remap it writable, preserving original flags.
/// Returns `true` only when the faulting page was a COW candidate.
/// Map a COW-shared 4KiB leaf (RO, user) into `root_frame` pointing at `frame`.
/// Used by COW smoke/tests; assumes VA unmapped. Caller manages PageInfo refcount.
pub fn map_cow_shared_leaf(root_frame: PhysFrame, vaddr: VirtAddr, frame: PhysFrame) -> bool {
    let mut fa_guard = FRAME_ALLOCATOR.lock();
    let fa = match fa_guard.as_mut() {
        Some(f) => f,
        None => return false,
    };
    let flags =
        PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE;
    let l4 = unsafe { frame_as_page_table_mut(root_frame) };
    let po = phys_offset();
    let idx4 = ((vaddr.as_u64() >> 39) & 0x1ff) as usize;
    let idx3 = ((vaddr.as_u64() >> 30) & 0x1ff) as usize;
    let idx2 = ((vaddr.as_u64() >> 21) & 0x1ff) as usize;
    let idx1 = ((vaddr.as_u64() >> 12) & 0x1ff) as usize;
    unsafe fn ensure(
        pt: &mut PageTable,
        idx: usize,
        fa: &mut BootInfoFrameAllocator,
        po: VirtAddr,
    ) -> Option<&'static mut PageTable> {
        if !pt[idx].flags().contains(PageTableFlags::PRESENT)
            || pt[idx].flags().contains(PageTableFlags::HUGE_PAGE)
        {
            let f = fa.allocate_frame()?;
            let v = po + f.start_address().as_u64();
            unsafe {
                core::ptr::write_bytes(v.as_mut_ptr::<u8>(), 0, 4096);
            }
            pt[idx].set_addr(
                f.start_address(),
                PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE,
            );
        }
        let f = pt[idx].frame().ok()?;
        unsafe { Some(&mut *((po + f.start_address().as_u64()).as_mut_ptr())) }
    }
    let l3 = match unsafe { ensure(l4, idx4, fa, po) } {
        Some(t) => t,
        None => return false,
    };
    let l2 = match unsafe { ensure(l3, idx3, fa, po) } {
        Some(t) => t,
        None => return false,
    };
    let l1 = match unsafe { ensure(l2, idx2, fa, po) } {
        Some(t) => t,
        None => return false,
    };
    l1[idx1].set_addr(frame.start_address(), flags);
    true
}

pub fn resolve_cow_fault(root_frame: Option<PhysFrame>, fault_addr: VirtAddr) -> bool {
    let vaddr = fault_addr.align_down(4096u64);
    let root = root_frame.unwrap_or_else(|| Cr3::read().0);
    let entry = match get_leaf_entry_mut_in(root, vaddr) {
        Some(e) => e,
        None => return false,
    };
    let flags = entry.flags();
    if !flags.contains(PageTableFlags::PRESENT)
        || flags.contains(PageTableFlags::WRITABLE)
        || !flags.contains(PageTableFlags::USER_ACCESSIBLE)
    {
        return false;
    }

    let old_frame = match entry.frame() {
        Ok(f) => f,
        Err(_) => return false,
    };

    // Sole owner (untracked frame or refcount <= 1): upgrade in place.
    let shared = match crate::memory::page_info::get_page_info(old_frame.start_address().as_u64()) {
        Some(pi) if pi.is_used() => pi.ref_count() > 1,
        _ => false,
    };
    if !shared {
        entry.set_addr(old_frame.start_address(), flags | PageTableFlags::WRITABLE);
        smp_tlb_flush(vaddr);
        return true;
    }

    let new_frame = {
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = match fa_guard.as_mut() {
            Some(fa) => fa,
            None => return false,
        };
        fa.allocate_frame()
    };
    let new_frame = match new_frame {
        Some(f) => f,
        None => return false,
    };
    if let Some(pi) = crate::memory::page_info::get_page_info(new_frame.start_address().as_u64()) {
        pi.init_used(crate::memory::page_info::RefKind::Cow);
    }

    let po = phys_offset();
    let src = (po + old_frame.start_address().as_u64()).as_ptr::<u8>();
    let dst = (po + new_frame.start_address().as_u64()).as_mut_ptr::<u8>();
    unsafe {
        core::ptr::copy_nonoverlapping(src, dst, 4096);
    }

    entry.set_addr(new_frame.start_address(), flags | PageTableFlags::WRITABLE);
    if let Some(pi) = crate::memory::page_info::get_page_info(old_frame.start_address().as_u64()) {
        if pi.remove_ref() == Some(0) {
            pi.mark_free();
            // Safe: no PTE references this frame after remap + TLB shootdown path.
            unsafe { crate::memory::frame_allocator::deallocate_frame(old_frame) };
        }
    }
    smp_tlb_flush(vaddr);
    true
}

/// Compatibility wrapper for older call sites; prefer `resolve_cow_fault`.
pub fn handle_cow_fault(pt_frame: PhysFrame, fault_addr: VirtAddr) -> bool {
    resolve_cow_fault(Some(pt_frame), fault_addr)
}

/// Release a user leaf frame with COW/PageInfo awareness.
fn release_user_leaf_frame(frame: PhysFrame) {
    if frame.start_address().as_u64() == 0 {
        return;
    }
    if let Some(pi) = crate::memory::page_info::get_page_info(frame.start_address().as_u64()) {
        if pi.is_used() {
            if pi.is_shared() {
                // Owned by a shared-memory region, not this address space.
                return;
            }
            if pi.remove_ref() == Some(0) {
                pi.mark_free();
                unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
            }
            return;
        }
        pi.mark_free();
    }
    // Untracked frame (demand/ELF mapping without PageInfo): treat as sole-owned.
    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
}

/// Release the physical frame backing an unmapped user page, honoring
/// PageInfo refcounts (shared/COW). Called by munmap/MAP_FIXED/mremap paths.
pub fn release_unmapped_frame(frame: PhysFrame) {
    release_user_leaf_frame(frame);
}

/// Recursively release user-owned page-table subtrees.
/// Skips kernel-shared mappings (non-user L4 entries were shared by reference
/// in `clone_user_table_tree` and must not be freed here).
fn release_user_page_table(frame: PhysFrame, level: u8) {
    let table = unsafe { frame_as_page_table(frame) };
    for i in 0..512 {
        let entry = &table[i];
        let flags = entry.flags();
        if !flags.contains(PageTableFlags::PRESENT) {
            // Non-present leaves can still own a frame: compressed
            // tombstones (COMPRESSED_BIT, reused on decompress) and
            // PROT_NONE pages (PRESENT cleared, frame preserved for a
            // later mprotect). The present-only walk below skips them, so
            // free the frame here or it leaks for the life of the kernel.
            if level == 1
                && flags.contains(PageTableFlags::USER_ACCESSIBLE)
                && entry.addr().as_u64() != 0
            {
                let frame =
                    PhysFrame::containing_address(x86_64::PhysAddr::new(entry.addr().as_u64()));
                release_user_leaf_frame(frame);
            }
            continue;
        }
        // L4: kernel-only entries are a private deep copy (`deep_copy_table`
        // in `clone_user_table_tree`), so this tree OWNS them and must free
        // them. Below L4 the clone copies non-user entries as-is (shared by
        // reference with the kernel CR3), so those must not be freed here —
        // descending frees a kernel/shared table once per address space.
        if level == 4 && !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
            // fall through: owned private copy, released by the recursion
        } else if level != 4 && !entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
            continue;
        }

        if level == 1 {
            if entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
                if let Ok(f) = entry.frame() {
                    release_user_leaf_frame(f);
                }
            }
            continue;
        }

        if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            if entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
                if let Ok(f) = entry.frame() {
                    // ponytail: huge pages (2MiB/1GiB) need multi-frame dealloc; leak safer than corruption.
                    release_user_leaf_frame(f);
                }
            }
            continue;
        }

        if let Ok(child) = entry.frame() {
            release_user_page_table(child, level - 1);
            unsafe { crate::memory::frame_allocator::deallocate_frame(child) };
        }
    }
}

/// Release a process-owned address space created by `create_process_page_table`.
/// Must NOT be called for `KERNEL_CR3`/shared kernel page tables.
pub fn release_user_address_space(root_frame: PhysFrame) {
    // Free any compressed pages belonging to this address space first —
    // the store is keyed by the CR3 frame's physical address, which is about
    // to be deallocated. Without this, compressed slots for a dead process
    // leak their physical frames and page_map entries forever.
    crate::memory::compression::PAGE_STORE.release_space(root_frame.start_address().as_u64());
    release_user_page_table(root_frame, 4);
    unsafe { crate::memory::frame_allocator::deallocate_frame(root_frame) };
}

/// Reference count for shared user address spaces (CLONE_VM threads).
///
/// Keyed by the root page-table frame's physical address. A frame absent
/// from the map is implicitly owned by exactly one process (count 1), so
/// `mm_release` falls through to `release_user_address_space` directly.
/// `mm_retain` is called once per additional CLONE_VM sharer; `mm_release`
/// once per process exit. The address space is torn down only when the
/// count reaches zero.
static MM_REFCNT: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());

/// Register an additional sharer of `frame`'s address space.
pub fn mm_retain(frame: PhysFrame) {
    let key = frame.start_address().as_u64();
    let mut map = MM_REFCNT.lock();
    *map.entry(key).or_insert(1) += 1;
}

/// Drop one reference to `frame`'s address space; frees it at zero.
pub fn mm_release(frame: PhysFrame) {
    let key = frame.start_address().as_u64();
    let last = {
        let mut map = MM_REFCNT.lock();
        match map.get_mut(&key) {
            Some(n) => {
                *n -= 1;
                if *n == 0 {
                    map.remove(&key);
                    true
                } else {
                    false
                }
            }
            None => true, // implicit single owner
        }
    };
    if last {
        release_user_address_space(frame);
    }
}

fn fill_frame(frame: PhysFrame, init_data: Option<&[u8]>) {
    let po = phys_offset();
    let frame_ptr = (po + frame.start_address().as_u64()).as_mut_ptr::<u8>();
    unsafe {
        core::ptr::write_bytes(frame_ptr, 0, 4096);
        if let Some(data) = init_data {
            let len = data.len().min(4096);
            core::ptr::copy_nonoverlapping(data.as_ptr(), frame_ptr, len);
        }
    }
}

fn map_allocated_frame(
    root_frame: Option<PhysFrame>,
    page: Page<x86_64::structures::paging::Size4KiB>,
    frame: PhysFrame,
    page_flags: PageTableFlags,
) -> Result<(), &'static str> {
    let po = phys_offset();
    let mut fa_guard = FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");

    if let Some(root_frame) = root_frame {
        let l4 = unsafe { frame_as_page_table_mut(root_frame) };
        let mut mapper = unsafe { OffsetPageTable::new(l4, po) };
        unsafe { map_or_replace(&mut mapper, page, frame, page_flags, fa) }
    } else {
        let mut guard = KERNEL_MAPPER.lock();
        let mapper = &mut guard
            .as_mut()
            .expect("KERNEL_MAPPER not initialized")
            .mapper;
        unsafe { map_or_replace(mapper, page, frame, page_flags, fa) }
    }
}

/// Returns true if any 4 KiB page in `[start, start + size)` is already present
/// in the page table rooted at `root_frame`. The ELF loader uses this to detect
/// user segments that would land on the kernel's cloned low-half mappings and
/// decide whether relocation is required.
pub fn range_overlaps_mapped(root_frame: Option<PhysFrame>, start: u64, size: u64) -> bool {
    let Some(root_frame) = root_frame else {
        return false;
    };
    let po = phys_offset();
    unsafe {
        let l4 = frame_as_page_table_mut(root_frame);
        let mut mapper = OffsetPageTable::new(l4, po);
        let end = start.saturating_add(size);
        let mut addr = start & !0xFFF;
        while addr < end {
            if mapper.translate_addr(VirtAddr::new(addr)).is_some() {
                return true;
            }
            addr += 0x1000;
        }
    }
    false
}

unsafe fn map_or_replace(
    mapper: &mut OffsetPageTable<'static>,
    page: Page<x86_64::structures::paging::Size4KiB>,
    frame: PhysFrame,
    page_flags: PageTableFlags,
    fa: &mut BootInfoFrameAllocator,
) -> Result<(), &'static str> {
    unsafe {
        match mapper.map_to(page, frame, page_flags, fa) {
            Ok(flusher) => {
                flusher.flush();
                Ok(())
            }
            Err(x86_64::structures::paging::mapper::MapToError::PageAlreadyMapped(_)) => {
                // Re-exec or a shared kernel identity page: take the address
                // over instead of failing the load.
                if let Ok((_old, old_flush)) = mapper.unmap(page) {
                    old_flush.flush();
                    if let Ok(flusher) = mapper.map_to(page, frame, page_flags, fa) {
                        flusher.flush();
                        return Ok(());
                    }
                }
                // Could not take it over: return the fresh frame.
                if let Some(pi) =
                    crate::memory::page_info::get_page_info(frame.start_address().as_u64())
                {
                    pi.mark_free();
                }
                unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                crate::println!(
                    "[MAP] page already mapped at {:#x}",
                    page.start_address().as_u64()
                );
                Err("Page already mapped")
            }
            Err(e) => {
                crate::println!(
                    "[MAP_ELF] map_to failed at {:#x}: {:?}",
                    page.start_address().as_u64(),
                    e
                );
                Err("map failed")
            }
        }
    }
}

pub fn map_elf_region(
    root_frame: Option<PhysFrame>,
    start: VirtAddr,
    size: usize,
    page_flags: PageTableFlags,
    binary: &[u8],
    file_offset: u64,
    file_size: u64,
) -> Result<(), &'static str> {
    let start_addr = start.as_u64();
    let page_count = (size + 4095) / 4096;
    // One-shot diagnostic: proves root is dedicated (not kernel shared) + PID.
    static LOGGED: spin::Once<()> = spin::Once::new();
    LOGGED.call_once(|| {
        let raw = crate::arch::x86_64::per_cpu::current_cpu()
            .current_process_raw
            .load(core::sync::atomic::Ordering::Acquire);
        let pid = if raw != 0 {
            unsafe { (*(raw as *const crate::process::Process)).pid.0 }
        } else {
            0u64
        };
        crate::println!(
            "[ELF_MAP] PID={} root_frame={:?} vaddr={:#x}..{:#x} size={:#x}",
            pid,
            root_frame.map(|f| f.start_address().as_u64()),
            start_addr,
            start_addr + size as u64,
            size
        );
    });
    for page_index in 0..page_count {
        let page_addr = VirtAddr::new(start_addr + (page_index as u64 * 4096));
        let page_file_offset = page_index as u64 * 4096;
        let frame = {
            let mut fa_guard = FRAME_ALLOCATOR.lock();
            let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");
            fa.allocate_frame().ok_or("OOM mapping ELF region")?
        };
        let init_data = if page_file_offset < file_size {
            let binary_offset = (file_offset + page_file_offset) as usize;
            if binary_offset < binary.len() {
                let copy_len = (file_size - page_file_offset)
                    .min(4096)
                    .min((binary.len() - binary_offset) as u64)
                    as usize;
                Some(&binary[binary_offset..binary_offset + copy_len])
            } else {
                None
            }
        } else {
            None
        };
        if page_flags.contains(PageTableFlags::USER_ACCESSIBLE) {
            if let Some(pi) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                pi.init_used(crate::memory::page_info::RefKind::Cow); // private mapping, one owner
            }
        }
        fill_frame(frame, init_data);
        if let Err(e) = map_allocated_frame(
            root_frame,
            Page::containing_address(page_addr),
            frame,
            page_flags,
        ) {
            // map_or_replace frees on PageAlreadyMapped (marks PageInfo free).
            if let Some(pi) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                if pi.is_used() {
                    pi.mark_free();
                    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                }
                // else: already freed by map_or_replace
            } else {
                unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
            }
            return Err(e);
        }
    }
    Ok(())
}
pub fn demand_page_for_root(
    root_frame: Option<PhysFrame>,
    fault_addr: VirtAddr,
    page_flags: PageTableFlags,
    init_data: Option<&[u8]>,
) -> bool {
    let frame = {
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");
        fa.allocate_frame()
    };
    let frame = match frame {
        Some(f) => f,
        None => return false,
    };
    if page_flags.contains(PageTableFlags::USER_ACCESSIBLE) {
        if let Some(pi) = crate::memory::page_info::get_page_info(frame.start_address().as_u64()) {
            pi.init_used(crate::memory::page_info::RefKind::Cow); // private mapping, one owner
        }
    }

    fill_frame(frame, init_data);
    match map_allocated_frame(
        root_frame,
        Page::containing_address(fault_addr),
        frame,
        page_flags,
    ) {
        Ok(()) => true,
        Err(_) => {
            // map_or_replace frees on PageAlreadyMapped (marks PageInfo free).
            if let Some(pi) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                if pi.is_used() {
                    pi.mark_free();
                    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                }
            } else {
                unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
            }
            false
        }
    }
}

/// Demand page using a process page table.
pub fn demand_page_for_frame(
    pt_frame: PhysFrame,
    fault_addr: VirtAddr,
    page_flags: PageTableFlags,
    init_data: Option<&[u8]>,
) -> bool {
    demand_page_for_root(Some(pt_frame), fault_addr, page_flags, init_data)
}

/// Map an already-allocated backing frame (memfd page) into a user address
/// space without allocating or re-initialising its PageInfo. The caller owns
/// the frame lifetime; shared frames are skipped by address-space teardown.
pub fn map_frame_at(
    root_frame: Option<PhysFrame>,
    vaddr: VirtAddr,
    frame: PhysFrame,
    page_flags: PageTableFlags,
) -> bool {
    map_allocated_frame(
        root_frame,
        Page::containing_address(vaddr),
        frame,
        page_flags,
    )
    .is_ok()
}

/// Convert MemoryRegionFlags to PageTableFlags
pub fn region_flags_to_page_flags(rf: &crate::memory::paging::MemoryRegionFlags) -> PageTableFlags {
    let mut pf = PageTableFlags::PRESENT;
    if rf.writable {
        pf |= PageTableFlags::WRITABLE;
    }
    if rf.user_accessible {
        pf |= PageTableFlags::USER_ACCESSIBLE;
    }
    if !rf.executable {
        pf |= PageTableFlags::NO_EXECUTE;
    }
    pf
}

/// Map pages for a brk expansion from `old_brk` to `new_brk`.
/// `page_table_frame` is an optional per-process page table.
pub fn handle_brk(
    page_table_frame: Option<PhysFrame>,
    old_brk: u64,
    new_brk: u64,
) -> Result<(), &'static str> {
    let start_page = (old_brk + 0xFFF) & !0xFFF;
    let end_page = new_brk & !0xFFF;
    if start_page >= end_page {
        return Ok(());
    }

    let po = phys_offset();
    let mut fa_guard = FRAME_ALLOCATOR.lock();
    let fa = fa_guard.as_mut().expect("FRAME_ALLOCATOR not initialized");

    // Determine which mapper to use
    if let Some(root_frame) = page_table_frame {
        let l4_virt = po + root_frame.start_address().as_u64();
        let l4 = unsafe { &mut *(l4_virt.as_mut_ptr()) };
        let mut mapper = unsafe { OffsetPageTable::new(l4, po) };

        for addr in (start_page..end_page).step_by(4096) {
            let page = Page::containing_address(VirtAddr::new(addr));
            if mapper.translate_addr(page.start_address()).is_some() {
                continue;
            }
            let frame = fa.allocate_frame().ok_or("OOM in brk")?;
            if let Some(pi) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                pi.init_used(crate::memory::page_info::RefKind::Cow); // private mapping, one owner
            }
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::USER_ACCESSIBLE
                | PageTableFlags::NO_EXECUTE;
            unsafe {
                mapper
                    .map_to(page, frame, flags, fa)
                    .map_err(|_| "map_to failed in brk")?
                    .flush();
            }
        }
    } else {
        let mut mapper = unsafe { current_mapper() };
        for addr in (start_page..end_page).step_by(4096) {
            let page = Page::containing_address(VirtAddr::new(addr));
            if mapper.translate_addr(page.start_address()).is_some() {
                continue;
            }
            let frame = fa.allocate_frame().ok_or("OOM in brk")?;
            if let Some(pi) =
                crate::memory::page_info::get_page_info(frame.start_address().as_u64())
            {
                pi.init_used(crate::memory::page_info::RefKind::Cow); // private mapping, one owner
            }
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::USER_ACCESSIBLE
                | PageTableFlags::NO_EXECUTE;
            unsafe {
                mapper
                    .map_to(page, frame, flags, fa)
                    .map_err(|_| "map_to failed in brk")?
                    .flush();
            }
        }
    }

    Ok(())
}

/// Create a new page table for a process by copying the kernel's L4.
///
/// Clones user-accessible L4 entries 0–255 into a fresh, isolated table and
/// shares the kernel's high-half (256–511) by pointer. Returns `None` only if
/// the frame allocator is exhausted — callers must NOT fall back to the kernel
/// CR3, since sharing it collides with kernel low-memory mappings (e.g. a
/// userspace ELF loaded at 0xfff000 would overlay kernel frames → #UD).
pub fn create_process_page_table() -> Option<PhysFrame> {
    // IRQs off for the whole clone: FRAME_ALLOCATOR stays locked across the
    // entire tree walk, and a timer preemption mid-clone lets another context
    // spin on FRAME_ALLOCATOR with IRQs off (page-fault/demand-page path) —
    // permanent deadlock, timer frozen. fork() already guards cow_fork_parent
    // the same way; do it here so direct callers (snapshot restore, tests)
    // are protected too.
    crate::arch::without_interrupts(|| {
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut()?;
        // Clone the *boot kernel* table, never the caller's CR3: execve/spawn
        // from a running process would otherwise inherit that process's user
        // mappings.
        let kernel_cr3 =
            crate::process::scheduler::KERNEL_CR3.load(core::sync::atomic::Ordering::SeqCst);
        let kernel_l4 = if kernel_cr3 != 0 {
            PhysFrame::containing_address(x86_64::PhysAddr::new(kernel_cr3))
        } else {
            Cr3::read().0
        };
        clone_user_table_tree(kernel_l4, 4, fa)
    })
}
