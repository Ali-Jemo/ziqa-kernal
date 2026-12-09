//! User-memory access shim for the ported sound core.
//!
//! Ferrite's `uaccess` uses STAC/CLAC asm with page-fault fixups. Ziqa's
//! `memory::copy_from_user`/`copy_to_user` already validate the user range
//! via page-table walk and bracket the copy in `with_user_access` (SMAP), so
//! this shim is a thin `KResult` adapter — no asm needed.

use crate::sound::errno::*;

/// Copy `src.len()` bytes from user address `src` into `dst`.
#[inline]
pub fn copy_from_user(dst: &mut [u8], src: u64) -> KResult<()> {
    crate::memory::copy_from_user(dst, src).map_err(|_| EFAULT)
}

/// Copy `src.len()` bytes into user address `dst`.
#[inline]
pub fn copy_to_user(dst: u64, src: &[u8]) -> KResult<()> {
    crate::memory::copy_to_user(dst, src).map_err(|_| EFAULT)
}

/// Read a single `Copy` value from user memory.
#[inline]
pub fn read<T: Copy>(addr: u64) -> KResult<T> {
    let mut v: T = unsafe { core::mem::zeroed() };
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(&mut v as *mut T as *mut u8, core::mem::size_of::<T>())
    };
    copy_from_user(bytes, addr)?;
    Ok(v)
}

/// Write a single `Copy` value to user memory.
#[inline]
pub fn write<T: Copy>(addr: u64, v: &T) -> KResult<()> {
    let bytes = unsafe {
        core::slice::from_raw_parts(v as *const T as *const u8, core::mem::size_of::<T>())
    };
    copy_to_user(addr, bytes)
}
