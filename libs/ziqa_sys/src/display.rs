//! Display/framebuffer syscall wrappers.
//!
//! Mirrors `ZiqaDisplayInfo` from `src/abi/redox.rs`.

use crate::error::{self, Result};
use crate::legacy_redox;
use crate::{nr, syscall};

/// Display info struct — contract v1, must match kernel's `ZiqaDisplayInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ZiqaDisplayInfo {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bpp: u32,
    pub pixel_format: u32,
    pub fb_size: u64,
}

/// Query the active framebuffer's geometry and format from the kernel.
///
/// Tries the Ziqa-native syscall number (0x0400) first.  If the kernel
/// returns ENOSYS (the dispatcher doesn't know the number yet), falls
/// back to the Redox-bitmask path (0x2200_00D1) that routes through the
/// Redox ABI plugin.
#[inline]
pub fn display_info(info: &mut ZiqaDisplayInfo) -> Result<()> {
    let ret = syscall::checked1(
        nr::ziqa::DISPLAY_INFO,
        info as *mut ZiqaDisplayInfo as usize,
    );
    match ret {
        Err(e) if e.errno() == error::ENOSYS => {
            syscall::checked1(
                nr::legacy_redox::ZIQA_DISPLAY_INFO,
                info as *mut ZiqaDisplayInfo as usize,
            )
            .map(|_| ())
        }
        other => other.map(|_| ()),
    }
}

/// Map the compositor-accessible framebuffer into process address space.
///
/// `fd` is typically 0 (the kernel's BGA/VirtIO-GPU display device).
/// Returns a raw pointer to the framebuffer that only the compositor
/// should write to — application surfaces use SHM.
///
/// The kernel maps the physical framebuffer directly; the returned
/// address is a direct write-combining (or uncacheable) mapping.
#[inline]
pub fn display_map_fb(fd: usize, size: usize) -> Result<*mut u8> {
    // The kernel's handle_fmap expects a Redox-format Map struct.
    // Construct it inline for the native ABI call.
    let map = legacy_redox::Map {
        offset: 0,
        size,
        flags: legacy_redox::map_flags::SHARED,
        address: 0,
    };
    syscall::checked3(
        nr::ziqa::DISPLAY_MAP_FB,
        fd,
        &map as *const legacy_redox::Map as usize,
        core::mem::size_of::<legacy_redox::Map>(),
    )
    .map(|addr| addr as *mut u8)
}
