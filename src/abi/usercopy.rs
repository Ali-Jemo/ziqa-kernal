///
/// Minimal `usercopy` shim to satisfy existing syscall call sites
///
/// Provides `UserSliceRo` / `UserSliceWo` types with `ro()` / `wo()` constructors
/// plus `copy_to_slice()` / `copy_from_slice()` helpers used throughout
/// `src/abi/linux/mod.rs` and `src/abi/syscall.rs`.
///
/// Delegates the actual copies to `crate::memory::{copy_from_user, copy_to_user}`.
extern crate alloc;

use crate::abi::AbiError;
use crate::memory::copy_from_user;
use crate::memory::copy_to_user;

#[derive(Clone, Copy, Debug)]
pub struct UserSliceRo {
    addr: u64,
    len: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct UserSliceWo {
    addr: u64,
    len: usize,
}

impl UserSliceRo {
    pub fn ro(addr: u64, len: usize) -> Result<Self, AbiError> {
        // Reject NULL / kernel / unmapped ranges up front so callers cannot
        // skip validation when len is later trimmed to 0 after a short read.
        if len > 0 && !crate::memory::verify_user_region(addr, len) {
            return Err(AbiError::Other("EFAULT: bad read buffer"));
        }
        Ok(Self { addr, len })
    }

    pub fn addr(&self) -> u64 {
        self.addr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn copy_to_slice(&self, dst: &mut [u8]) -> Result<(), AbiError> {
        if self.len != dst.len() {
            return Err(AbiError::Other("usercopy len mismatch"));
        }
        copy_from_user(dst, self.addr).map_err(|_| AbiError::Other("EFAULT: read buffer"))
    }
}

impl UserSliceWo {
    pub fn wo(addr: u64, len: usize) -> Result<Self, AbiError> {
        if len > 0 && !crate::memory::verify_user_region_writable(addr, len) {
            return Err(AbiError::Other("EFAULT: bad write buffer"));
        }
        Ok(Self { addr, len })
    }

    pub fn addr(&self) -> u64 {
        self.addr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn copy_from_slice(&self, src: &[u8]) -> Result<(), AbiError> {
        if self.len != src.len() {
            return Err(AbiError::Other("usercopy len mismatch"));
        }
        copy_to_user(self.addr, src).map_err(|_| AbiError::Other("EFAULT: write buffer"))
    }
}

/// Read a NULL-terminated vector of user strings (argv/envp style).
///
/// `ptrs_addr` is a user address holding an array of u64 pointers, each
/// pointing to a NUL-terminated string, terminated by a NULL pointer.
/// Returns the strings in order. Capped at 256 entries / 4096 bytes each.
pub fn read_user_str_vector(
    ptrs_addr: u64,
) -> Result<alloc::vec::Vec<alloc::vec::Vec<u8>>, AbiError> {
    const MAX_ENTRIES: usize = 256;
    let mut out = alloc::vec::Vec::new();
    if ptrs_addr == 0 {
        return Ok(out);
    }
    for i in 0..MAX_ENTRIES {
        let slot = ptrs_addr + (i as u64) * 8;
        let mut ptr_buf = [0u8; 8];
        copy_from_user(&mut ptr_buf, slot).map_err(|_| AbiError::Other("EFAULT: argv pointer"))?;
        let str_ptr = u64::from_le_bytes(ptr_buf);
        if str_ptr == 0 {
            break;
        }
        out.push(read_user_string(str_ptr, 4096)?);
    }
    Ok(out)
}

/// Read a NUL-terminated string from userspace.
///
/// Returns an owned kernel-side string. On any fault/invalid access,
/// returns an empty `String`.
pub fn read_user_string(addr: u64, max_len: usize) -> Result<alloc::vec::Vec<u8>, AbiError> {
    let mut out = alloc::vec::Vec::new();
    let mut cur = addr;
    let end = addr.saturating_add(max_len as u64);
    let mut buf = [0u8; 4096];
    while cur < end {
        // Validate the user range once per page-sized chunk instead of once
        // per byte (each copy_from_user call walks the VMA list).
        let n = ((0x1000 - (cur & 0xFFF)) as usize).min((end - cur) as usize);
        if copy_from_user(&mut buf[..n], cur).is_ok() {
            match buf[..n].iter().position(|&b| b == 0) {
                Some(z) => {
                    out.extend_from_slice(&buf[..z]);
                    return Ok(out);
                }
                None => {
                    out.extend_from_slice(&buf[..n]);
                    cur += n as u64;
                }
            }
        } else {
            // Chunk may straddle a VMA boundary (verify_user_region requires
            // one VMA to cover the whole range); retry byte-wise so strings
            // spanning adjacent VMAs still read correctly.
            for _ in 0..n {
                let mut b = [0u8; 1];
                copy_from_user(&mut b, cur)
                    .map_err(|_| AbiError::Other("EFAULT: read_user_string"))?;
                cur += 1;
                if b[0] == 0 {
                    return Ok(out);
                }
                out.push(b[0]);
            }
        }
    }
    Ok(out)
}
