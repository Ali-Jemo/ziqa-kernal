use crate::abi::AbiError;
use crate::capability::ResourceKind;
use crate::process::scheduler::with_current_task;
use crate::scheme::{Scheme, SchemeResult};
use alloc::collections::BTreeMap;
use core::cmp::min;
use spin::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryType {
    Allocated(u64), // physical address of allocated frame
    Physical,
}

pub struct HandleState {
    pub owner: crate::process::Pid,
    pub mem_type: MemoryType,
    pub offset: u64,
    /// Whether the opening process held a *write*-capable Memory capability.
    /// Captured at open; `write()` refuses without it.
    pub can_write: bool,
}

pub struct MemoryScheme {
    next_id: core::sync::atomic::AtomicUsize,
    handles: Mutex<BTreeMap<usize, HandleState>>,
}

impl MemoryScheme {
    fn owner_ok(&self, id: usize) -> SchemeResult<MemoryType> {
        let cur = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let h = self.handles.lock();
        let st = h.get(&id).ok_or(AbiError::Other("Invalid descriptor"))?;
        if st.owner != cur && cur.0 != 0 {
            return Err(AbiError::PermissionDenied);
        }
        Ok(st.mem_type)
    }
}

impl MemoryScheme {
    pub const fn new() -> Self {
        Self {
            next_id: core::sync::atomic::AtomicUsize::new(1),
            handles: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Scheme for MemoryScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        // Read requires any Memory capability; write additionally requires the
        // capability to carry write permission (captured on the handle below).
        let (has_cap, can_write) = with_current_task(|proc| {
            (
                proc.capabilities
                    .has_permission(ResourceKind::Memory, false, false),
                proc.capabilities
                    .has_permission(ResourceKind::Memory, true, false),
            )
        })
        .unwrap_or((false, false));

        if !has_cap {
            return Err(AbiError::PermissionDenied);
        }

        // `memory:physical` exposes arbitrary physical RAM — kernel memory,
        // other processes' frames, MMIO. Every user process holds a
        // write-capable Memory grant, so Memory alone cannot gate it; require
        // DeviceIo, the same capability that guards raw port/MMIO access.
        // Only init/kernel-side processes hold it.
        if path == "physical" {
            let has_devio = with_current_task(|proc| {
                proc.capabilities
                    .has_permission(ResourceKind::DeviceIo, false, false)
            })
            .unwrap_or(false);
            if !has_devio {
                return Err(AbiError::PermissionDenied);
            }
        }

        let mem_type = match path {
            "physical" => MemoryType::Physical,
            _ => return Err(AbiError::Other("Invalid memory type")),
        };

        let owner = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let id = self
            .next_id
            .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        self.handles.lock().insert(
            id,
            HandleState {
                owner,
                mem_type,
                offset: 0,
                can_write,
            },
        );
        Ok(id)
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        self.owner_ok(id)?;
        let mut handles = self.handles.lock();
        let state = handles
            .get_mut(&id)
            .ok_or(AbiError::Other("Invalid descriptor"))?;
        let offset_u64 = state.offset;
        let phys_addr = match state.mem_type {
            MemoryType::Allocated(_) => return Err(AbiError::Other("Not supported")),
            MemoryType::Physical => offset_u64,
        };
        let to_read = min(buf.len(), buf.len());
        if to_read == 0 {
            return Ok(0);
        }
        // SAFETY: gated by Memory capability on open + owner check; physical mapping.
        unsafe {
            let virt_addr = crate::memory::VirtAddr::new(
                crate::memory::paging::phys_offset().as_u64() + phys_addr,
            );
            let src = core::slice::from_raw_parts(virt_addr.as_ptr::<u8>(), to_read);
            buf[..to_read].copy_from_slice(src);
        }
        state.offset = state.offset.saturating_add(to_read as u64);
        Ok(to_read)
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        self.owner_ok(id)?;
        let mut handles = self.handles.lock();
        let state = handles
            .get_mut(&id)
            .ok_or(AbiError::Other("Invalid descriptor"))?;
        // Arbitrary physical writes require a write-capable Memory capability,
        // checked at open and recorded here. A read-only cap cannot write.
        if !state.can_write {
            return Err(AbiError::PermissionDenied);
        }
        let offset_u64 = state.offset;
        let phys_addr = match state.mem_type {
            MemoryType::Allocated(_) => return Err(AbiError::Other("Not supported")),
            MemoryType::Physical => offset_u64,
        };
        let to_write = min(buf.len(), buf.len());
        if to_write == 0 {
            return Ok(0);
        }
        unsafe {
            let virt_addr = crate::memory::VirtAddr::new(
                crate::memory::paging::phys_offset().as_u64() + phys_addr,
            );
            let dst = core::slice::from_raw_parts_mut(virt_addr.as_mut_ptr::<u8>(), to_write);
            dst.copy_from_slice(&buf[..to_write]);
        }
        state.offset = state.offset.saturating_add(to_write as u64);
        Ok(to_write)
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        let cur = crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0));
        let mut h = self.handles.lock();
        if let Some(st) = h.get(&id) {
            if st.owner != cur && cur.0 != 0 {
                return Err(AbiError::PermissionDenied);
            }
        }
        h.remove(&id);
        Ok(())
    }
}
