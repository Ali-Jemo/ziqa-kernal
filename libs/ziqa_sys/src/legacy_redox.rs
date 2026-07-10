use crate::error::Result;
use crate::{nr, syscall};

// ─── Open flags (Redox-compatible) ──────────────────────────────────

pub const O_RDONLY: usize = 0;
pub const O_WRONLY: usize = 1;
pub const O_RDWR: usize = 2;
pub const O_CREAT: usize = 0o100;
pub const O_EXCL: usize = 0o200;
pub const O_TRUNC: usize = 0o1000;
pub const O_APPEND: usize = 0o2000;
pub const O_NONBLOCK: usize = 0o4000;
pub const O_CLOEXEC: usize = 0o200_0000;


#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Map {
    pub offset: usize,
    pub size: usize,
    pub flags: usize,
    pub address: usize,
}

pub mod map_flags {
    pub const SHARED: usize = crate::nr::legacy_redox::MAP_SHARED;
    pub const FIXED: usize = crate::nr::legacy_redox::MAP_FIXED;
    pub const PROT_READ: usize = crate::nr::legacy_redox::MAP_PROT_READ;
    pub const PROT_WRITE: usize = crate::nr::legacy_redox::MAP_PROT_WRITE;
    pub const PROT_EXEC: usize = crate::nr::legacy_redox::MAP_PROT_EXEC;
}

/// Compatibility wrapper for the Redox `SYS_FMAP` number ZiqaKernel supports today.
///
/// New code should prefer higher-level display/SHM helpers. This stays explicit so
/// callers do not confuse it with a future native Ziqa display-map syscall.
#[inline]
pub fn fmap(fd: usize, map: &Map) -> Result<*mut u8> {
    syscall::checked3(
        nr::legacy_redox::FMAP,
        fd,
        map as *const Map as usize,
        core::mem::size_of::<Map>(),
    )
    .map(|addr| addr as *mut u8)
}

// ─── fd-based I/O wrappers (Redox-bitmask numbers) ──────────────────
//
// These match the `redox_syscall` crate's API so callers can migrate
// one call at a time.  They use Redox-bitmask syscall numbers which the
// kernel's Redox ABI plugin handles.

/// Open a path via the Redox-bitmask SYS_OPENAT.
///
/// `dirfd` is typically `usize::MAX` (AT_FDCWD).  `path` does not need
/// to be null-terminated — the Redox ABI `handle_openat` takes an
/// explicit path length.
#[inline]
pub fn openat(dirfd: usize, path: &str, flags: usize) -> Result<usize> {
    syscall::checked4(
        nr::legacy_redox::OPENAT,
        dirfd,
        path.as_ptr() as usize,
        path.len(),
        flags,
    )
}

/// Read from an fd via the Redox-bitmask SYS_READ.
#[inline]
pub fn read(fd: usize, buf: &mut [u8]) -> Result<usize> {
    syscall::checked3(
        nr::legacy_redox::READ,
        fd,
        buf.as_mut_ptr() as usize,
        buf.len(),
    )
}

/// Write to an fd via the Redox-bitmask SYS_WRITE.
#[inline]
pub fn write(fd: usize, buf: &[u8]) -> Result<usize> {
    syscall::checked3(
        nr::legacy_redox::WRITE,
        fd,
        buf.as_ptr() as usize,
        buf.len(),
    )
}

/// Close an fd via the Redox-bitmask SYS_CLOSE.
#[inline]
pub fn close(fd: usize) -> Result<()> {
    syscall::checked1(nr::legacy_redox::CLOSE, fd).map(|_| ())
}
