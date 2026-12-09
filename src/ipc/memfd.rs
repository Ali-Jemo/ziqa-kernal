//! Anonymous shared-memory file objects ("memfd") for the Linux ABI.
//!
//! `memfd_create(2)` is the allocation primitive Wayland clients use for
//! `wl_shm` pools. A memfd is a kernel object with a logical size, a lazily
//! populated list of physical frames, and two independent reference counts:
//!
//! * `fd_refs`  — live file descriptors (including SCM_RIGHTS handoff)
//! * `map_refs` — live VMAs mapping the object
//!
//! The object (and its frames) stays alive until both drop to zero, matching
//! the Linux rule that an `mmap` keeps the underlying file alive after the fd
//! is closed. Frames are marked `RefKind::Shared` so user address-space
//! teardown never frees them; only this module releases them.
//!
//! This is intentionally small: memfd is anonymous shared memory, not a
//! general filesystem. No seals, no file offsets, no read/write page cache
//! beyond the frame list.

use crate::abi::AbiError;
use crate::memory::page_info::{RefKind, get_page_info};
use crate::memory::{FRAME_ALLOCATOR, IrqMutex};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use x86_64::structures::paging::{FrameAllocator, PhysFrame, Size4KiB};

pub type MemFdId = u32;

struct MemFd {
    size: usize,
    flags: u32,
    frames: Vec<PhysFrame<Size4KiB>>,
    fd_refs: usize,
    map_refs: usize,
    /// Physically contiguous run `(base, pages)`, freed as one buddy allocation.
    /// `None` for ordinary memfds whose frames come from the single-page allocator.
    contig: Option<(u64, usize)>,
}

struct MemFdTable {
    map: BTreeMap<MemFdId, MemFd>,
    next_id: MemFdId,
}

impl MemFdTable {
    const fn new() -> Self {
        Self {
            map: BTreeMap::new(),
            next_id: 1,
        }
    }
}

static MEMFDS: IrqMutex<MemFdTable> = IrqMutex::new(MemFdTable::new());

/// Translate a physical frame into the kernel's direct-map window.
fn frame_ptr(frame: PhysFrame<Size4KiB>) -> *mut u8 {
    (crate::memory::paging::phys_offset() + frame.start_address().as_u64()).as_mut_ptr()
}

/// Allocate one zeroed, shared-marked frame. Caller must be prepared to
/// release it with `free_frame` if it is not stored in a memfd.
fn alloc_frame() -> Option<PhysFrame<Size4KiB>> {
    let frame = {
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut()?;
        fa.allocate_frame()?
    };
    if let Some(info) = get_page_info(frame.start_address().as_u64()) {
        info.init_used(RefKind::Shared);
    }
    // SAFETY: freshly allocated frame is owned by us and reachable through
    // the direct physical map.
    unsafe {
        core::ptr::write_bytes(frame_ptr(frame), 0, 4096);
    }
    Some(frame)
}

fn free_frame(frame: PhysFrame<Size4KiB>) {
    if let Some(info) = get_page_info(frame.start_address().as_u64()) {
        info.mark_free();
    }
    // SAFETY: the memfd held the only remaining mapping-independent reference.
    unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
}

fn alloc_slot(table: &mut MemFdTable) -> Result<MemFdId, AbiError> {
    let mut id = table.next_id;
    for _ in 0..=u32::MAX {
        if id == 0 {
            id = 1;
        }
        if !table.map.contains_key(&id) {
            break;
        }
        id = id.wrapping_add(1);
        if id == table.next_id {
            return Err(AbiError::Other("EMFILE"));
        }
    }
    table.next_id = id.wrapping_add(1);
    if table.next_id == 0 {
        table.next_id = 1;
    }
    Ok(id)
}

/// Allocate a new memfd. The returned object starts with one fd reference;
/// the caller owns it and must install it in an fd table or `release_fd` it.
pub fn create(flags: u32) -> Result<MemFdId, AbiError> {
    let mut table = MEMFDS.lock();
    let id = alloc_slot(&mut table)?;
    table.map.insert(
        id,
        MemFd {
            size: 0,
            flags,
            frames: Vec::new(),
            fd_refs: 1,
            map_refs: 0,
            contig: None,
        },
    );
    Ok(id)
}

/// Allocate a memfd whose frames are one physically contiguous run.
///
/// The sound ring uses this so the device DMA address and the user mapping
/// (faulted through `frame_at`) are the same pages. Returns `(id, phys)`.
/// The object starts with one fd reference, same as `create`.
pub fn create_contiguous(bytes: usize) -> Result<(MemFdId, u64), AbiError> {
    let npages = bytes.div_ceil(4096).max(1);
    let phys = crate::memory::frame_allocator::allocate_contiguous_frames(npages)
        .ok_or(AbiError::OutOfMemory)?;
    let pa = phys.as_u64();
    // SAFETY: the run was just allocated and is direct-mapped.
    unsafe {
        core::ptr::write_bytes(
            (crate::memory::paging::phys_offset().as_u64() + pa) as *mut u8,
            0,
            npages * 4096,
        );
    }
    let mut frames = Vec::with_capacity(npages);
    for i in 0..npages {
        let addr = pa + (i as u64) * 4096;
        if let Some(info) = get_page_info(addr) {
            info.init_used(RefKind::Shared);
        }
        frames.push(PhysFrame::containing_address(x86_64::PhysAddr::new(addr)));
    }
    let mut table = MEMFDS.lock();
    let id = match alloc_slot(&mut table) {
        Ok(id) => id,
        Err(e) => {
            drop(table);
            for f in &frames {
                if let Some(info) = get_page_info(f.start_address().as_u64()) {
                    info.mark_free();
                }
            }
            // SAFETY: this is the allocation above; nothing else references it.
            unsafe { crate::memory::frame_allocator::free_contiguous_frames(phys, npages) };
            return Err(e);
        }
    };
    table.map.insert(
        id,
        MemFd {
            size: npages * 4096,
            flags: 0,
            frames,
            fd_refs: 1,
            map_refs: 0,
            contig: Some((pa, npages)),
        },
    );
    Ok((id, pa))
}

pub fn size(id: MemFdId) -> Option<usize> {
    MEMFDS.lock().map.get(&id).map(|m| m.size)
}

pub fn flags(id: MemFdId) -> Option<u32> {
    MEMFDS.lock().map.get(&id).map(|m| m.flags)
}

pub fn exists(id: MemFdId) -> bool {
    MEMFDS.lock().map.contains_key(&id)
}

/// Grow or shrink the file. New pages are zero-filled, matching ftruncate(2).
pub fn truncate(id: MemFdId, new_size: usize) -> Result<(), AbiError> {
    let mut table = MEMFDS.lock();
    let m = table.map.get_mut(&id).ok_or(AbiError::Other("EBADF"))?;
    if new_size == m.size {
        return Ok(());
    }
    // A contiguous run is one buddy allocation. Changing its page count would
    // free individual pages back into the single-page allocator.
    if m.contig.is_some() && new_size.div_ceil(4096) != m.frames.len() {
        return Err(AbiError::Other("EINVAL"));
    }

    let new_pages = new_size.div_ceil(4096);
    if new_pages < m.frames.len() {
        let removed = m.frames.split_off(new_pages);
        for f in removed {
            free_frame(f);
        }
    } else if new_pages > m.frames.len() {
        let old_len = m.frames.len();
        while m.frames.len() < new_pages {
            match alloc_frame() {
                Some(f) => m.frames.push(f),
                None => {
                    // Roll back the partial growth so size stays consistent.
                    let extra = m.frames.split_off(old_len);
                    for f in extra {
                        free_frame(f);
                    }
                    return Err(AbiError::Other("ENOMEM"));
                }
            }
        }
    }
    m.size = new_size;
    Ok(())
}

/// Read from the object at `offset`. Reads past EOF return a short count.
pub fn read(id: MemFdId, offset: usize, buf: &mut [u8]) -> usize {
    let table = MEMFDS.lock();
    let Some(m) = table.map.get(&id) else {
        return 0;
    };
    copy_range_to(m, offset, buf)
}

/// Write into the object at `offset`, extending it zero-filled if necessary.
pub fn write(id: MemFdId, offset: usize, buf: &[u8]) -> Result<usize, AbiError> {
    if buf.is_empty() {
        return Ok(0);
    }
    let end = offset
        .checked_add(buf.len())
        .ok_or(AbiError::Other("EFBIG"))?;
    let mut table = MEMFDS.lock();
    let m = table.map.get_mut(&id).ok_or(AbiError::Other("EBADF"))?;

    if m.contig.is_some() {
        if end > m.frames.len() * 4096 {
            return Err(AbiError::Other("EINVAL"));
        }
        if end > m.size {
            m.size = end;
        }
    } else if end > m.size {
        let new_pages = end.div_ceil(4096);
        let old_len = m.frames.len();
        while m.frames.len() < new_pages {
            match alloc_frame() {
                Some(f) => m.frames.push(f),
                None => {
                    let extra = m.frames.split_off(old_len);
                    for f in extra {
                        free_frame(f);
                    }
                    return Err(AbiError::Other("ENOMEM"));
                }
            }
        }
        m.size = end;
    }

    let copied = copy_range_from(m, offset, buf);
    Ok(copied)
}

/// Copy `buf` out of the object (server-side wl_shm snapshot).
pub fn copy_out(id: MemFdId, offset: usize, dst: &mut [u8]) -> Result<usize, AbiError> {
    let table = MEMFDS.lock();
    let m = table.map.get(&id).ok_or(AbiError::Other("EBADF"))?;
    Ok(copy_range_to(m, offset, dst))
}

/// Physical frame backing `offset`, if the page exists in the object.
pub fn frame_at(id: MemFdId, offset: usize) -> Option<PhysFrame<Size4KiB>> {
    let table = MEMFDS.lock();
    let m = table.map.get(&id)?;
    if offset >= m.size {
        return None;
    }
    m.frames.get(offset / 4096).copied()
}

/// Whether `offset..offset+len` is fully backed by the object.
pub fn contains(id: MemFdId, offset: usize, len: usize) -> bool {
    match MEMFDS.lock().map.get(&id) {
        Some(m) => offset
            .checked_add(len)
            .map(|end| end <= m.size)
            .unwrap_or(false),
        None => false,
    }
}

/// object → caller.
fn copy_range_to(m: &MemFd, offset: usize, dst: &mut [u8]) -> usize {
    if offset >= m.size || dst.is_empty() {
        return 0;
    }
    let n = dst.len().min(m.size - offset);
    let mut done = 0usize;
    while done < n {
        let pos = offset + done;
        let page = pos / 4096;
        let in_page = pos % 4096;
        let chunk = (4096 - in_page).min(n - done);
        let Some(frame) = m.frames.get(page).copied() else {
            break;
        };
        // SAFETY: frame belongs to this locked memfd and is direct-mapped.
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame_ptr(frame).add(in_page),
                dst[done..].as_mut_ptr(),
                chunk,
            );
        }
        done += chunk;
    }
    done
}

/// caller → object. The caller guarantees `offset + src.len() <= m.size`.
fn copy_range_from(m: &MemFd, offset: usize, src: &[u8]) -> usize {
    if offset >= m.size || src.is_empty() {
        return 0;
    }
    let n = src.len().min(m.size - offset);
    let mut done = 0usize;
    while done < n {
        let pos = offset + done;
        let page = pos / 4096;
        let in_page = pos % 4096;
        let chunk = (4096 - in_page).min(n - done);
        let Some(frame) = m.frames.get(page).copied() else {
            break;
        };
        // SAFETY: frame belongs to this locked memfd and is direct-mapped.
        unsafe {
            core::ptr::copy_nonoverlapping(
                src[done..].as_ptr(),
                frame_ptr(frame).add(in_page),
                chunk,
            );
        }
        done += chunk;
    }
    done
}

pub fn add_fd_ref(id: MemFdId) {
    if let Some(m) = MEMFDS.lock().map.get_mut(&id) {
        m.fd_refs = m.fd_refs.saturating_add(1);
    }
}

pub fn add_map_ref(id: MemFdId) {
    if let Some(m) = MEMFDS.lock().map.get_mut(&id) {
        m.map_refs = m.map_refs.saturating_add(1);
    }
}

pub fn release_fd(id: MemFdId) {
    release(id, true);
}

pub fn release_map(id: MemFdId) {
    release(id, false);
}

fn release(id: MemFdId, from_fd: bool) {
    let mut table = MEMFDS.lock();
    let drop_now = if let Some(m) = table.map.get_mut(&id) {
        if from_fd {
            if m.fd_refs > 0 {
                m.fd_refs -= 1;
            }
        } else if m.map_refs > 0 {
            m.map_refs -= 1;
        }
        m.fd_refs == 0 && m.map_refs == 0
    } else {
        false
    };
    if drop_now {
        if let Some(m) = table.map.remove(&id) {
            if let Some((pa, n)) = m.contig {
                for f in &m.frames {
                    if let Some(info) = get_page_info(f.start_address().as_u64()) {
                        info.mark_free();
                    }
                }
                // SAFETY: `pa`/`n` is the run `create_contiguous` allocated,
                // and both reference counts just hit zero.
                unsafe {
                    crate::memory::frame_allocator::free_contiguous_frames(
                        x86_64::PhysAddr::new(pa),
                        n,
                    );
                }
            } else {
                for f in m.frames {
                    free_frame(f);
                }
            }
        }
    }
}

/// Copy `out.len()` bytes starting at `offset` out of the object.
///
/// Used by the DRM scanout path, which has to read a dumb buffer's pixels out
/// of its memfd and push them to the display.
pub fn read_into(id: MemFdId, offset: usize, out: &mut [u8]) -> Result<(), AbiError> {
    let table = MEMFDS.lock();
    let m = table.map.get(&id).ok_or(AbiError::Other("EBADF"))?;
    if offset.saturating_add(out.len()) > m.size {
        return Err(AbiError::Other("EINVAL"));
    }
    copy_linear(m, offset, out.as_mut_ptr(), out.len());
    Ok(())
}

/// Copy one linear range from a locked memfd into `dst` (sparse → zero).
///
/// Caller holds `MEMFDS` and has already bounds-checked
/// `offset + len <= m.size`.
fn copy_linear(m: &MemFd, offset: usize, dst: *mut u8, len: usize) {
    let mut done = 0usize;
    while done < len {
        let pos = offset + done;
        let page_idx = pos / 4096;
        let page_off = pos % 4096;
        let n = (4096 - page_off).min(len - done);
        let Some(frame) = m.frames.get(page_idx).copied() else {
            // Sparse: unallocated means zero-filled.
            unsafe {
                core::ptr::write_bytes(dst.add(done), 0, n);
            }
            done += n;
            continue;
        };
        // Must use the direct-map window — a raw physical address is not a
        // valid kernel VA and #PF'd every page on the DRM present path.
        unsafe {
            core::ptr::copy_nonoverlapping(frame_ptr(frame).add(page_off), dst.add(done), n);
        }
        done += n;
    }
}

/// Copy `nrows` rows of `row_bytes` from a pitched memfd region straight into
/// a pitched destination. One lock for the whole call.
///
/// Row `i` is read from `src_off + i * src_pitch` and written to
/// `dst.add(i * dst_pitch)`. Skips page-aligned dumb-buffer pitch padding that
/// `read_into` of a full strip would otherwise copy (1280×4 useful vs 8192 pitch).
///
/// # Safety
/// `dst` must be valid for `nrows` writes of `row_bytes` at `dst_pitch` stride.
pub unsafe fn copy_strided(
    id: MemFdId,
    src_off: usize,
    src_pitch: usize,
    row_bytes: usize,
    nrows: usize,
    dst: *mut u8,
    dst_pitch: usize,
) -> Result<(), AbiError> {
    if row_bytes == 0 || nrows == 0 {
        return Ok(());
    }
    if src_pitch < row_bytes || dst_pitch < row_bytes {
        return Err(AbiError::Other("EINVAL"));
    }
    let end = src_off
        .checked_add((nrows - 1).saturating_mul(src_pitch))
        .and_then(|o| o.checked_add(row_bytes))
        .ok_or(AbiError::Other("EINVAL"))?;
    let table = MEMFDS.lock();
    let m = table.map.get(&id).ok_or(AbiError::Other("EBADF"))?;
    if end > m.size {
        return Err(AbiError::Other("EINVAL"));
    }
    for i in 0..nrows {
        let soff = src_off + i * src_pitch;
        let drow = unsafe { dst.add(i * dst_pitch) };
        copy_linear(m, soff, drow, row_bytes);
    }
    Ok(())
}
