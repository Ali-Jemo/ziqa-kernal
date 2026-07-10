use crate::error::Result;
use crate::{nr, syscall};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShmId(pub u32);

/// Create a native Ziqa shared-memory region.
#[inline]
pub fn create(size: usize) -> Result<ShmId> {
    syscall::checked1(nr::ziqa::SHM_CREATE, size).map(|id| ShmId(id as u32))
}

/// Attach a native Ziqa shared-memory region into the current address space.
#[inline]
pub fn attach(id: ShmId) -> Result<*mut u8> {
    syscall::checked1(nr::ziqa::SHM_MAP, id.0 as usize).map(|addr| addr as *mut u8)
}

/// Detach a native Ziqa shared-memory region from the current address space.
///
/// Kernel-side unmap is non-atomic: an error can leave an already-partial detach.
#[inline]
pub fn unmap(id: ShmId) -> Result<()> {
    syscall::checked1(nr::ziqa::SHM_UNMAP, id.0 as usize).map(|_| ())
}

/// Create and immediately attach a shared-memory region.
#[inline]
pub fn create_attached(size: usize) -> Result<(ShmId, *mut u8)> {
    let id = create(size)?;
    let addr = attach(id)?;
    Ok((id, addr))
}
