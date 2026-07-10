#![no_std]
//! ZiqaKernel userspace syscall ABI wrappers.
//!
//! This crate mirrors the syscall ABI implemented by the kernel today.  Native
//! wrappers use the current CAP/SHM/IPC numbers; Redox-bitmask compatibility is
//! kept in `legacy_redox` and named explicitly.

pub mod uapi;
pub mod display;
pub mod error;
pub mod gui;
pub mod compositor;
pub mod input;
pub mod legacy_redox;
pub mod nr;
pub mod shm;
pub mod syscall;
pub mod time;

pub use error::{Error, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenFlags(pub usize);

impl OpenFlags {
    pub const RDONLY: Self = Self(0);
    pub const WRONLY: Self = Self(1);
    pub const RDWR: Self = Self(2);
    pub const CREAT: Self = Self(0o100);
    pub const EXCL: Self = Self(0o200);
    pub const TRUNC: Self = Self(0o1000);
    pub const APPEND: Self = Self(0o2000);
    pub const NONBLOCK: Self = Self(0o4000);
    pub const CLOEXEC: Self = Self(0o200_0000);
}

impl core::ops::BitOr for OpenFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl core::ops::BitOrAssign for OpenFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Native Ziqa capability-backed handle.
///
/// `raw` is the kernel capability id returned by `ZIQA_CAP_REQUEST`.  `offset`
/// lives in userspace because the current CAP_READ/CAP_WRITE ABI takes an
/// explicit offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handle {
    raw: usize,
    offset: usize,
}

impl Handle {
    #[inline]
    pub const fn from_raw(raw: usize) -> Self {
        Self { raw, offset: 0 }
    }

    #[inline]
    pub const fn raw(self) -> usize {
        self.raw
    }

    #[inline]
    pub const fn offset(self) -> usize {
        self.offset
    }

    #[inline]
    pub fn set_offset(&mut self, offset: usize) {
        self.offset = offset;
    }
}

const RESOURCE_FILE: usize = 1;
const MAX_STACK_PATH: usize = 256;

/// Open a VFS path through Ziqa's native capability ABI.
#[inline]
pub fn open(path: &str, flags: OpenFlags) -> Result<Handle> {
    if path.len() >= MAX_STACK_PATH {
        return Err(Error::new(error::ENAMETOOLONG));
    }

    syscall::checked4(
        nr::ziqa::CAP_REQUEST,
        RESOURCE_FILE,
        path.as_ptr() as usize,
        path.len(),
        flags.0,
    )
    .map(Handle::from_raw)
}

/// Read using a native Ziqa capability handle.
#[inline]
pub fn read(handle: &mut Handle, buf: &mut [u8]) -> Result<usize> {
    let n = syscall::checked4(
        nr::ziqa::CAP_READ,
        handle.raw,
        buf.as_mut_ptr() as usize,
        buf.len(),
        handle.offset,
    )?;
    handle.offset = handle.offset.saturating_add(n);
    Ok(n)
}

/// Write using a native Ziqa capability handle.
#[inline]
pub fn write(handle: &mut Handle, buf: &[u8]) -> Result<usize> {
    let n = syscall::checked4(
        nr::ziqa::CAP_WRITE,
        handle.raw,
        buf.as_ptr() as usize,
        buf.len(),
        handle.offset,
    )?;
    handle.offset = handle.offset.saturating_add(n);
    Ok(n)
}

/// Close a native Ziqa capability handle and release its backing FD slot.
#[inline]
pub fn close(handle: Handle) -> Result<()> {
    syscall::checked2(
        nr::ziqa::CAP_CLOSE,
        handle.raw,
        nr::ziqa::CAP_CLOSE_BY_CAPABILITY,
    )
    .map(|_| ())
}

/// Write a diagnostic line to stderr through the core `write` syscall.
#[inline]
pub fn log(buf: &[u8]) -> Result<usize> {
    syscall::checked3(nr::linux::WRITE, 2, buf.as_ptr() as usize, buf.len())
}

/// Map process memory through the kernel's current mmap handler.
///
/// The current kernel path is anonymous/VMA-focused; `fd` and `offset` are
/// accepted for ABI shape but are not a portable file-mapping contract yet.
#[inline]
pub fn mmap(
    addr: usize,
    len: usize,
    prot: usize,
    flags: usize,
    fd: usize,
    offset: usize,
) -> Result<*mut u8> {
    syscall::checked6(nr::linux::MMAP, addr, len, prot, flags, fd, offset)
        .map(|addr| addr as *mut u8)
}

/// Unmap memory through the kernel's current munmap handler.
#[inline]
pub fn munmap(addr: *mut u8, len: usize) -> Result<()> {
    syscall::checked2(nr::linux::MUNMAP, addr as usize, len).map(|_| ())
}

/// Compatibility name for Redox `SYS_FMAP`; use display/SHM helpers for new code.
#[inline]
pub fn redox_fmap(fd: usize, map: &legacy_redox::Map) -> Result<*mut u8> {
    legacy_redox::fmap(fd, map)
}

/// Query display metadata with the current native/fallback display path.
#[inline]
pub fn display_info() -> Result<display::ZiqaDisplayInfo> {
    let mut info = display::ZiqaDisplayInfo::default();
    display::display_info(&mut info)?;
    Ok(info)
}

/// Map the display framebuffer. Only the compositor should write to it.
#[inline]
pub fn display_map_fb(fd: usize, size: usize) -> Result<*mut u8> {
    display::display_map_fb(fd, size)
}

pub use time::{sleep_ns, yield_now};
