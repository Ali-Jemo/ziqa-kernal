//! Linux eBPF (sys_bpf) syscall family.

use super::{AbiError, SyscallContext, nr};
use crate::ebpf::BpfInstruction;
use crate::ebpf::attach::{BpfProgram, EBPF_ATTACHMENTS, TracepointType};
use crate::ebpf::map::{BPF_MAPS, BpfMap, BpfMapType};
use alloc::vec::Vec;

/// Read `len` bytes from a userspace address into a kernel buffer.
///
/// Every `attr`/`key`/`value`/instruction pointer reaching `sys_bpf` is a
/// *user* address: the previous code dereferenced them raw, which let a
/// malicious process hand the kernel an arbitrary kernel pointer to read or
/// write. Route all of them through `copy_from_user` (VMA + page-table
/// validated) before any dereference.
fn read_user(addr: u64, len: usize) -> Result<Vec<u8>, AbiError> {
    let mut buf = alloc::vec![0u8; len];
    crate::memory::copy_from_user(&mut buf, addr).map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(buf)
}

/// Read a fixed-size attr struct from userspace.
fn read_user_attr<T: Copy>(addr: u64) -> Result<T, AbiError> {
    let bytes = read_user(addr, core::mem::size_of::<T>())?;
    // SAFETY: `bytes` is exactly size_of::<T>() long and T: Copy, so the
    // unaligned read stays in bounds.
    Ok(unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const T) })
}

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    Some(match ctx.number {
        nr::SYS_BPF => sys_bpf(ctx),
        _ => return None,
    })
}

/// Linux bpf(cmd, attr, size) syscall
fn sys_bpf(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let cmd = ctx.args[0] as u32;
    let attr_ptr = ctx.args[1] as *const u8;
    let size = ctx.args[2] as usize;

    if attr_ptr.is_null() || size == 0 {
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }

    // Loading/attaching BPF programs is a privileged operation: without this
    // any process could plant code in tracepoint paths (and read kernel memory).
    if !ctx.process.capabilities.has_permission(
        crate::capability::ResourceKind::DeviceIo,
        true,
        false,
    ) {
        return Ok(-(crate::abi::syscall::errno::EPERM as i64) as u64);
    }

    match cmd {
        0 => sys_bpf_prog_load(attr_ptr, size),
        1 => sys_bpf_prog_attach(attr_ptr, size),
        2 => sys_bpf_map_create(attr_ptr, size),
        3 => sys_bpf_map_lookup(attr_ptr, size),
        4 => sys_bpf_map_update(attr_ptr, size),
        5 => sys_bpf_map_delete(attr_ptr, size),
        _ => {
            crate::println!("[BPF] Unsupported command: {}", cmd);
            Ok(-(crate::abi::syscall::errno::ENOSYS as i64) as u64)
        }
    }
}

/// BPF_MAP_CREATE (2)
fn sys_bpf_map_create(attr_ptr: *const u8, _size: usize) -> Result<u64, AbiError> {
    // attr: [map_type: u32, key_size: u32, value_size: u32, max_entries: u32]
    let attr = read_user_attr::<[u32; 4]>(attr_ptr as u64)?;
    let map_type = match attr[0] {
        1 => BpfMapType::Array,
        2 => BpfMapType::Hash,
        3 => BpfMapType::RingBuf,
        4 => BpfMapType::ProgArray,
        _ => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };
    let (key_size, value_size, max_entries) = (attr[1], attr[2], attr[3]);
    // Prevent unbounded kernel allocation from user-controlled sizes.
    if key_size > 512 || value_size > 65536 || max_entries > 16384 {
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }
    let total = (value_size as usize)
        .saturating_mul(max_entries as usize)
        .saturating_add((key_size as usize).saturating_mul(max_entries as usize));
    if total > 16 * 1024 * 1024 {
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }

    let map = BpfMap::new(map_type, key_size, value_size, max_entries);
    let id = BPF_MAPS.register(map);
    Ok(id as u64)
}

/// BPF_MAP_LOOKUP_ELEM (3)
fn sys_bpf_map_lookup(attr_ptr: *const u8, _size: usize) -> Result<u64, AbiError> {
    // attr: [map_id: u64, key_ptr: u64, value_ptr: u64]
    let attr = read_user_attr::<[u64; 3]>(attr_ptr as u64)?;
    let map_id = attr[0] as usize;
    let key_ptr = attr[1];
    let value_ptr = attr[2];

    let map = match BPF_MAPS.get(map_id) {
        Some(m) => m,
        None => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };

    // Stage the key in kernel memory: map.lookup dereferences key_ptr.
    let key_buf = match read_user(key_ptr, map.key_size as usize) {
        Ok(b) => b,
        Err(_) => return Ok(-(crate::abi::syscall::errno::EFAULT as i64) as u64),
    };

    match map.lookup(key_buf.as_ptr() as u64) {
        Ok(ptr) if ptr != 0 => {
            // Copy result through the checked user-slice API: a raw
            // copy_nonoverlapping into value_ptr let a user pass a kernel
            // address and rewrite kernel memory.
            let src =
                unsafe { core::slice::from_raw_parts(ptr as *const u8, map.value_size as usize) };
            match crate::abi::usercopy::UserSliceWo::wo(value_ptr, map.value_size as usize)
                .and_then(|dst| dst.copy_from_slice(src))
            {
                Ok(()) => Ok(0),
                Err(_) => Ok(-(crate::abi::syscall::errno::EFAULT as i64) as u64),
            }
        }
        _ => Ok(-(crate::abi::syscall::errno::ENOENT as i64) as u64),
    }
}

/// BPF_MAP_UPDATE_ELEM (4)
fn sys_bpf_map_update(attr_ptr: *const u8, _size: usize) -> Result<u64, AbiError> {
    // attr: [map_id: u64, key_ptr: u64, value_ptr: u64]
    let attr = read_user_attr::<[u64; 3]>(attr_ptr as u64)?;
    let map_id = attr[0] as usize;
    let key_ptr = attr[1];
    let value_ptr = attr[2];

    let map = match BPF_MAPS.get(map_id) {
        Some(m) => m,
        None => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };

    // Stage key and value in kernel memory: map.update dereferences both.
    let key_buf = match read_user(key_ptr, map.key_size as usize) {
        Ok(b) => b,
        Err(_) => return Ok(-(crate::abi::syscall::errno::EFAULT as i64) as u64),
    };
    let val_buf = match read_user(value_ptr, map.value_size as usize) {
        Ok(b) => b,
        Err(_) => return Ok(-(crate::abi::syscall::errno::EFAULT as i64) as u64),
    };

    match map.update(key_buf.as_ptr() as u64, val_buf.as_ptr() as u64) {
        Ok(0) => Ok(0),
        _ => Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    }
}

/// BPF_MAP_DELETE_ELEM (5)
fn sys_bpf_map_delete(attr_ptr: *const u8, _size: usize) -> Result<u64, AbiError> {
    // attr: [map_id: u64, key_ptr: u64]
    let attr = read_user_attr::<[u64; 2]>(attr_ptr as u64)?;
    let map_id = attr[0] as usize;
    let key_ptr = attr[1];

    let map = match BPF_MAPS.get(map_id) {
        Some(m) => m,
        None => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };

    let key_buf = match read_user(key_ptr, map.key_size as usize) {
        Ok(b) => b,
        Err(_) => return Ok(-(crate::abi::syscall::errno::EFAULT as i64) as u64),
    };

    match map.delete(key_buf.as_ptr() as u64) {
        Ok(0) => Ok(0),
        _ => Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    }
}

/// BPF_PROG_LOAD (0) - Load and verify a BPF program.
fn sys_bpf_prog_load(attr_ptr: *const u8, size: usize) -> Result<u64, AbiError> {
    if size % 8 != 0 {
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }

    let insn_count = size / 8;
    // Bound before allocation/copy; verifier enforces the same cap.
    const MAX_INSNS: usize = 4096;
    if insn_count == 0 || insn_count > MAX_INSNS {
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }
    let mut instructions = Vec::with_capacity(insn_count);

    // attr_ptr points at `size` bytes of BpfInstruction in *user* memory;
    // stage them through the checked usercopy path before verifying.
    let raw = read_user(attr_ptr as u64, insn_count * 8)?;
    // SAFETY: `raw` is exactly `size` bytes = insn_count * size_of::<BpfInstruction>()
    // (size % 8 == 0 checked above and BpfInstruction is 8 bytes).
    let src =
        unsafe { core::slice::from_raw_parts(raw.as_ptr() as *const BpfInstruction, insn_count) };
    instructions.extend_from_slice(src);

    if let Err(e) = crate::ebpf::verifier::BpfVerifier::new(&instructions).verify() {
        crate::println!("[BPF] Verification failed: {:?}", e);
        return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64);
    }

    let prog = BpfProgram::new(instructions);
    // Handle is a registry index, not a raw pointer: tail calls and attach
    // resolve it through BPF_PROGRAMS, so a forged ProgArray value cannot
    // turn into an arbitrary kernel dereference.
    Ok(crate::ebpf::attach::BPF_PROGRAMS.register(prog))
}

/// BPF_PROG_ATTACH (1) - Attach a loaded program to a tracepoint.
fn sys_bpf_prog_attach(attr_ptr: *const u8, _size: usize) -> Result<u64, AbiError> {
    let attr = read_user_attr::<[u64; 2]>(attr_ptr as u64)?;
    let handle = attr[0];
    let tp_raw = attr[1] as u32;

    let tp = match tp_raw {
        0 => TracepointType::SyscallEntry,
        1 => TracepointType::SyscallExit,
        _ => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };

    let prog = match crate::ebpf::attach::BPF_PROGRAMS.get(handle) {
        Some(p) => p,
        None => return Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    };

    let new_prog = BpfProgram::new(prog.instructions.clone());

    match EBPF_ATTACHMENTS.attach(tp, new_prog) {
        Ok(id) => Ok(id as u64),
        Err(_) => Ok(-(crate::abi::syscall::errno::EINVAL as i64) as u64),
    }
}
