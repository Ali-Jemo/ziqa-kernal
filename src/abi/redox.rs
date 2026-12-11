//! Redox OS ABI Plugin for ZiqaKernel
//!
//! Handles Redox-specific syscall numbers and scheme protocol.
//! Redox uses a unified syscall number space with bitmask encoding:
//!   - Bits 32-63: scheme ID
//!   - Bits 16-31: flags (read/write, slice, etc.)
//!   - Bits 0-15: syscall number
//!
//! The critical syscall for Orbital is SYS_FMAP (0x20000384) which maps
//! the framebuffer into the process address space.
//!
//! Common I/O syscalls (open, read, write, close, mmap, etc.) use the
//! same numbers as Linux x86_64 and are delegated to the Linux ABI
//! handler modules for shared implementation.

use crate::abi::syscall::SyscallContext;
use crate::abi::{AbiError, AbiPlugin};
use crate::fs::vfs::VfsHandle;
use crate::println;
use crate::process::{AbiKind, Process};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// Redox syscall numbers (from Redox kernel syscall crate)
mod nr {
    /// Map a file into memory (fmap) - the critical one for Orbital
    pub const SYS_FMAP: u64 = 0x2100_0384;
    pub const SYS_FPATH: u64 = 0x2200_03a0;
    pub const SYS_CLOSE: u64 = 0x2000_0006;
    pub const SYS_READ: u64 = 0x2200_0003;
    pub const SYS_WRITE: u64 = 0x2100_0004;
    pub const SYS_OPENAT: u64 = 0x1010_0007;
    pub const SYS_OPENAT_INTO2: u64 = 0x1010_03da;
    pub const SYS_DUP: u64 = 0x2010_0029;
    pub const SYS_DUP_INTO: u64 = 0x2010_03dc;
    pub const SYS_FCNTL: u64 = 0x2000_0037;
    pub const SYS_FUNMAP: u64 = 0x2000_005c;
    pub const SYS_CALL: u64 = 0x2300_ca11;
}

/// Redox ABI plugin
pub struct RedoxAbiPlugin;

/// Static instance
pub static REDOX_PLUGIN: RedoxAbiPlugin = RedoxAbiPlugin;

impl AbiPlugin for RedoxAbiPlugin {
    fn name(&self) -> &'static str {
        "Redox ELF"
    }

    fn kind(&self) -> AbiKind {
        AbiKind::RedoxElf
    }

    fn can_load(&self, binary: &[u8]) -> bool {
        binary.len() >= 4
            && binary[0] == 0x7F
            && binary[1] == b'E'
            && binary[2] == b'L'
            && binary[3] == b'F'
    }

    fn load(&self, binary: &[u8], process: &mut Process) -> Result<(), AbiError> {
        crate::abi::linux::elf_loader::load_elf(binary, process)
    }

    fn handle_syscall(
        &self,
        _handler: &dyn crate::abi::handler::SyscallHandler,
        ctx: &mut SyscallContext,
    ) -> Result<u64, AbiError> {
        // Redox-specific syscalls checked first
        if ctx.number == nr::SYS_FMAP {
            return handle_fmap(ctx);
        }
        if ctx.number == nr::SYS_FPATH {
            // FIX: SYS_FPATH - get path for a file descriptor
            let fd = ctx.args[0] as usize;
            let buf_addr = ctx.args[1];
            let buf_len = ctx.args[2] as usize;

            let path = fd_path(ctx, fd);
            match path {
                Some(path_str) => {
                    let display_path = b"orbital:/800/600";
                    let bytes = if path_str == "orbital:99.0" {
                        display_path.as_slice()
                    } else {
                        path_str.as_bytes()
                    };
                    let copy_len = bytes.len().min(buf_len);
                    let user_buf = crate::abi::usercopy::UserSliceWo::wo(buf_addr, copy_len)?;
                    user_buf.copy_from_slice(&bytes[..copy_len])?;
                    return Ok(copy_len as u64);
                }
                None => return Ok(neg_errno(ERR_EBADF)),
            }
        }
        match ctx.number {
            nr::SYS_CLOSE => return handle_close(ctx),
            nr::SYS_READ => return handle_read(ctx),
            nr::SYS_WRITE => return handle_write(ctx),
            nr::SYS_FUNMAP => return delegate_linux_number(ctx, crate::abi::linux::nr::SYS_MUNMAP),
            nr::SYS_DUP => return handle_dup(ctx),
            nr::SYS_DUP_INTO => return handle_dup_into(ctx),
            nr::SYS_FCNTL => return handle_fcntl(ctx),
            nr::SYS_CALL => return handle_sys_call(ctx),
            nr::SYS_OPENAT | nr::SYS_OPENAT_INTO2 => return handle_openat(ctx),
            240 => return delegate_linux_number(ctx, crate::abi::linux::nr::SYS_FUTEX),
            162 => return delegate_linux_number(ctx, crate::abi::linux::nr::SYS_NANOSLEEP),
            265 => return delegate_linux_number(ctx, crate::abi::linux::nr::SYS_CLOCK_GETTIME),
            _ => {}
        }

        // Redox uses Linux-compatible syscall numbers for standard I/O,
        // memory, process, time, and signal operations. Delegate to the
        // shared Linux ABI handler modules so Orbital can open scheme
        // paths (display_v2:, input:), read/write FDs, map memory, etc.
        if let Some(result) = crate::abi::linux::memory::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::process::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::fs::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::time::handle(ctx) {
            return result;
        }
        #[cfg(feature = "net")]
        if let Some(result) = crate::abi::linux::net::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::signal::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::misc::handle(ctx) {
            return result;
        }
        #[cfg(feature = "ebpf")]
        if let Some(result) = crate::abi::linux::ebpf::handle(ctx) {
            return result;
        }

        klog_syscall("unhandled_redox_syscall", ctx.number);
        Err(AbiError::UnsupportedSyscall(ctx.number))
    }
}

fn delegate_linux_number(ctx: &mut SyscallContext, linux_number: u64) -> Result<u64, AbiError> {
    let redox_number = ctx.number;
    ctx.number = linux_number;
    let result = if let Some(result) = crate::abi::linux::memory::handle(ctx) {
        result
    } else if let Some(result) = crate::abi::linux::process::handle(ctx) {
        result
    } else if let Some(result) = crate::abi::linux::fs::handle(ctx) {
        result
    } else if let Some(result) = crate::abi::linux::time::handle(ctx) {
        result
    } else if let Some(result) = crate::abi::linux::signal::handle(ctx) {
        result
    } else if let Some(result) = crate::abi::linux::misc::handle(ctx) {
        result
    } else {
        Err(AbiError::UnsupportedSyscall(redox_number))
    };
    ctx.number = redox_number;
    result
}

const ERR_EBADF: i64 = 9;
const ERR_ENOENT: i64 = 2;
const ERR_ENOMEM: i64 = 12;
const ERR_EFAULT: i64 = 14;
const ERR_EEXIST: i64 = 17;
const ERR_ENODEV: i64 = 19;
const ERR_EPERM: i64 = 1;
const ERR_EINVAL: i64 = 22;

const F_DUPFD: usize = 0;
const F_GETFD: usize = 1;
const F_SETFD: usize = 2;
const F_GETFL: usize = 3;
const F_SETFL: usize = 4;
const F_DUPFD_CLOEXEC: usize = 1030;

const REDOX_MAP_PROT_EXEC: usize = 0x0001_0000;
const REDOX_MAP_PROT_WRITE: usize = 0x0002_0000;
const REDOX_MAP_PROT_READ: usize = 0x0004_0000;

/// Redox upper-fd table tag (redox_syscall `UPPER_FDTBL_TAG`).
pub(crate) const REDOX_UPPER_FDTBL_TAG: usize = 1usize << (usize::BITS - 2);
pub(crate) const ZIQA_PROC_FD: usize = 0x7a69;
pub(crate) const ZIQA_THR_FD: usize = 0x7a6a;
pub(crate) const ZIQA_FILETABLE_FD: usize = 0x7a72;
const ZIQA_REGS_ENV_FD: usize = 0x7a70;
const ZIQA_SIGACTIONS_FD: usize = 0x7a71;
const REDOX_MAP_FIXED: usize = 0x0004;
const REDOX_MAP_SIZE: usize = core::mem::size_of::<usize>() * 4;

#[derive(Clone)]
enum UpperFdKind {
    /// Behaves like another (untagged) fd: pseudo fd or posix fd alias.
    Alias(usize),
    /// Owned VFS handle opened through `openat_into_upper`.
    Vfs(VfsHandle),
}

#[derive(Clone)]
struct UpperFdInfo {
    kind: UpperFdKind,
    path: Vec<u8>,
}

lazy_static::lazy_static! {
    static ref UPPER_FDS: spin::Mutex<BTreeMap<(u64, usize), UpperFdInfo>> =
        spin::Mutex::new(BTreeMap::new());
    static ref FILETABLE_SERVED: spin::Mutex<alloc::collections::BTreeSet<u64>> =
        spin::Mutex::new(alloc::collections::BTreeSet::new());
}

#[inline]
fn is_upper_fd(fd: usize) -> bool {
    fd & REDOX_UPPER_FDTBL_TAG != 0
}

#[inline]
fn strip_upper_tag(fd: usize) -> usize {
    fd & !REDOX_UPPER_FDTBL_TAG
}

fn upper_info(pid: u64, fd: usize) -> Option<UpperFdInfo> {
    UPPER_FDS.lock().get(&(pid, fd)).cloned()
}

fn remember_upper_fd(pid: u64, fd: usize, kind: UpperFdKind, path: &[u8]) {
    if is_upper_fd(fd) {
        UPPER_FDS.lock().insert(
            (pid, fd),
            UpperFdInfo {
                kind,
                path: path.to_vec(),
            },
        );
    }
}

fn forget_upper_fd(pid: u64, fd: usize) -> Option<UpperFdInfo> {
    UPPER_FDS.lock().remove(&(pid, fd))
}

/// Resolve an fd argument to the kernel-side fd used for normal I/O.
/// Tagged pseudo auxv fds (proc/thread/filetable) resolve to their pseudo id;
/// upper fds backed by a VFS handle stay tagged so callers can route them.
fn effective_fd(pid: u64, fd: usize) -> usize {
    if !is_upper_fd(fd) {
        return fd;
    }
    match upper_info(pid, fd).map(|info| info.kind) {
        Some(UpperFdKind::Alias(alias)) => alias,
        Some(UpperFdKind::Vfs(_)) => fd,
        None => strip_upper_tag(fd),
    }
}

/// Path associated with an fd for `openat` joins and `fpath`.
fn fd_path(ctx: &SyscallContext, fd: usize) -> Option<String> {
    let pid = ctx.process.pid.0;
    if is_upper_fd(fd) {
        if let Some(info) = upper_info(pid, fd) {
            return Some(String::from_utf8_lossy(&info.path).into_owned());
        }
    }
    let eff = effective_fd(pid, fd);
    ctx.process
        .fds
        .path_of(eff)
        .and_then(|bytes| core::str::from_utf8(bytes).ok())
        .map(String::from)
}

#[derive(Clone, Copy)]
struct RedoxMap {
    offset: usize,
    size: usize,
    flags: usize,
    address: usize,
}

#[inline(always)]
fn neg_errno(errno: i64) -> u64 {
    (-errno) as u64
}

fn decode_usize(buf: &[u8], offset: usize) -> usize {
    let mut raw = [0u8; core::mem::size_of::<usize>()];
    raw.copy_from_slice(&buf[offset..offset + core::mem::size_of::<usize>()]);
    usize::from_ne_bytes(raw)
}

fn read_redox_map(ctx: &mut SyscallContext) -> Result<RedoxMap, u64> {
    if ctx.args[2] as usize != REDOX_MAP_SIZE {
        return Err(neg_errno(ERR_EINVAL));
    }

    let mut raw = [0u8; REDOX_MAP_SIZE];
    crate::abi::usercopy::UserSliceRo::ro(ctx.args[1], REDOX_MAP_SIZE)
        .and_then(|src| src.copy_to_slice(&mut raw))
        .map_err(|_| neg_errno(ERR_EFAULT))?;

    Ok(RedoxMap {
        offset: decode_usize(&raw, 0),
        size: decode_usize(&raw, core::mem::size_of::<usize>()),
        flags: decode_usize(&raw, core::mem::size_of::<usize>() * 2),
        address: decode_usize(&raw, core::mem::size_of::<usize>() * 3),
    })
}

fn read_user_u64(addr: u64) -> Result<u64, u64> {
    let mut raw = [0u8; core::mem::size_of::<u64>()];
    crate::abi::usercopy::UserSliceRo::ro(addr, raw.len())
        .and_then(|src| src.copy_to_slice(&mut raw))
        .map_err(|_| neg_errno(ERR_EFAULT))?;
    Ok(u64::from_ne_bytes(raw))
}

fn handle_filetable_call(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // FileTableVerb: Close=1, Dup2=2, Resize=4, Refresh=5, Move=6, Swap=7.
    // The kernel fd table is authoritative; the userspace filetable is only a
    // cache. Refresh/Resize/Swap are no-ops; Dup2/Move alias the source fd.
    let verb = match read_user_u64(ctx.args[4]) {
        Ok(verb) => verb,
        Err(errno) => return Ok(errno),
    };
    if verb != 2 && verb != 6 {
        return Ok(0);
    }

    let pid = ctx.process.pid.0;
    let src = match read_user_u64(ctx.args[1]) {
        Ok(v) => v as usize,
        Err(errno) => return Ok(errno),
    };
    let dst = match read_user_u64(ctx.args[1] + 8) {
        Ok(v) => v as usize,
        Err(errno) => return Ok(errno),
    };

    if is_upper_fd(dst) {
        if is_upper_fd(src) {
            if let Some(info) = upper_info(pid, src) {
                remember_upper_fd(pid, dst, info.kind, &info.path);
                return Ok(0);
            }
        }
        let eff = effective_fd(pid, src);
        if is_ziqa_pseudo_fd(eff) {
            remember_upper_fd(pid, dst, UpperFdKind::Alias(eff), &[]);
            return Ok(0);
        }
        if let Some(handle) = ctx.process.get_vfs_handle(eff) {
            let path = fd_path(ctx, eff).unwrap_or_default().into_bytes();
            remember_upper_fd(pid, dst, UpperFdKind::Vfs(handle), &path);
            if verb == 6 {
                // Move: the posix source is gone from the userspace table.
                ctx.process.fds.close(eff);
            }
            return Ok(0);
        }
        let path = fd_path(ctx, eff).unwrap_or_default().into_bytes();
        remember_upper_fd(pid, dst, UpperFdKind::Alias(eff), &path);
        return Ok(0);
    }

    // dst is a posix fd.
    if is_ziqa_pseudo_fd(effective_fd(pid, src)) {
        return Ok(0);
    }
    let eff = effective_fd(pid, src);
    let _ = ctx.process.fds.dup(eff, Some(dst));
    Ok(0)
}

fn handle_sys_call(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let call_fd = strip_upper_tag(ctx.args[0] as usize);
    if call_fd == ZIQA_FILETABLE_FD {
        return handle_filetable_call(ctx);
    }
    if call_fd == ZIQA_THR_FD {
        // ThreadCall::SyncSigTctl / SignalThread are userspace signal state only.
        return Ok(0);
    }

    let metadata_count = (ctx.args[3] as usize) & 0xff;
    let metadata_ptr = ctx.args[4];
    if metadata_count == 0 {
        return Ok(neg_errno(ERR_EINVAL));
    }

    let verb = match read_user_u64(metadata_ptr) {
        Ok(verb) => verb,
        Err(errno) => return Ok(errno),
    };

    match verb {
        // ProcCall::Exit
        2 => {
            let status = if metadata_count > 1 {
                read_user_u64(metadata_ptr + 8).unwrap_or(0)
            } else {
                0
            };
            ctx.process.state = crate::process::ProcessState::Exited((status & 0xff) as i64);
            Ok(0)
        }
        // ProcCall::Getppid
        12 => Ok(ctx.process.parent),
        // ProcCall::Setrens, Waitpgid, SetResugid, Setpgid, Getsid, Setsid,
        // Kill, Sigq, SyncSigPctl, Sigdeq, DisableSetpgid, credentials,
        // priority, terminal control, rlimit.
        // ponytail: Orbital only needs these as successful no-ops until
        // ZiqaKernel grows a real Redox proc scheme.
        0 | 1 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 13 | 14 | 15 | 16 | 17 | 18 | 19 => Ok(0),
        _ => Ok(neg_errno(ERR_EINVAL)),
    }
}

fn align_page(size: usize) -> Option<usize> {
    if size == 0 {
        return None;
    }
    size.checked_add(4095).map(|value| value & !4095)
}

fn parse_orbital_window_geometry(path: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = path.strip_prefix("orbital:")?.trim_start_matches('/');
    if rest.is_empty() || !rest.contains('/') {
        return None;
    }

    let mut parts = rest.splitn(6, '/');
    let _flags = parts.next()?;
    let x = parts.next()?.parse::<isize>().ok()?.max(0) as usize;
    let y = parts.next()?.parse::<isize>().ok()?.max(0) as usize;
    let w = parts.next()?.parse::<usize>().ok()?;
    let h = parts.next()?.parse::<usize>().ok()?;
    Some((x, y, w, h))
}

fn redox_map_flags_to_region_flags(flags: usize) -> crate::memory::paging::MemoryRegionFlags {
    let has_prot = flags & (REDOX_MAP_PROT_EXEC | REDOX_MAP_PROT_WRITE | REDOX_MAP_PROT_READ) != 0;
    crate::memory::paging::MemoryRegionFlags {
        readable: if has_prot {
            flags & REDOX_MAP_PROT_READ != 0
        } else {
            true
        },
        writable: if has_prot {
            flags & REDOX_MAP_PROT_WRITE != 0
        } else {
            true
        },
        executable: flags & REDOX_MAP_PROT_EXEC != 0,
        user_accessible: true,
        copy_on_write: false,
    }
}

fn is_ziqa_pseudo_fd(fd: usize) -> bool {
    fd == ZIQA_PROC_FD
        || fd == ZIQA_THR_FD
        || fd == ZIQA_FILETABLE_FD
        || fd == ZIQA_REGS_ENV_FD
        || fd == ZIQA_SIGACTIONS_FD
}

fn upper_vfs_handle(pid: u64, fd: usize) -> Option<VfsHandle> {
    if !is_upper_fd(fd) {
        return None;
    }
    match upper_info(pid, fd).map(|info| info.kind) {
        Some(UpperFdKind::Vfs(handle)) => Some(handle),
        _ => None,
    }
}

fn handle_upper_read(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let handle = match upper_vfs_handle(ctx.process.pid.0, fd) {
        Some(handle) => handle,
        None => return Ok(neg_errno(ERR_EBADF)),
    };
    let len = ctx.args[2] as usize;
    let mut buf = alloc::vec![0u8; len];
    let n = crate::fs::vfs::VFS
        .read()
        .read_handle(&handle, &mut buf, 0)
        .map_err(|e| {
            AbiError::Other(match e {
                AbiError::Other(s) => s,
                _ => "EIO",
            })
        })?;
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[1], n)?.copy_from_slice(&buf[..n])?;
    Ok(n as u64)
}

fn handle_upper_write(ctx: &mut SyscallContext, handle: &VfsHandle) -> Result<u64, AbiError> {
    let len = ctx.args[2] as usize;
    let mut buf = alloc::vec![0u8; len];
    crate::abi::usercopy::UserSliceRo::ro(ctx.args[1], len)?.copy_to_slice(&mut buf)?;
    crate::fs::vfs::VFS
        .read()
        .write_handle(handle, &buf, 0)
        .map(|n| n as u64)
        .map_err(|e| {
            AbiError::Other(match e {
                AbiError::Other(s) => s,
                _ => "EIO",
            })
        })
}

fn filetable_read(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = ctx.process.pid.0;
    {
        let mut served = FILETABLE_SERVED.lock();
        if !served.insert(pid) {
            return Ok(0);
        }
    }
    let len = ((ctx.args[2] as usize).min(24)) / 8 * 8;
    if len == 0 {
        return Ok(0);
    }
    let mut buf = [0u8; 24];
    for (i, slot) in buf.chunks_exact_mut(8).enumerate() {
        slot.copy_from_slice(&(i as u64).to_ne_bytes());
    }
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[1], len)?.copy_from_slice(&buf[..len])?;
    Ok(len as u64)
}

fn handle_pseudo_read(ctx: &mut SyscallContext, fd: usize) -> Result<u64, AbiError> {
    if fd == ZIQA_FILETABLE_FD {
        return filetable_read(ctx);
    }
    Ok(0)
}

fn handle_read(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    if is_upper_fd(raw_fd) {
        match upper_info(ctx.process.pid.0, raw_fd).map(|info| info.kind) {
            Some(UpperFdKind::Alias(alias)) => {
                ctx.args[0] = alias as u64;
                return handle_read(ctx);
            }
            Some(UpperFdKind::Vfs(_)) => return handle_upper_read(ctx),
            None => ctx.args[0] = strip_upper_tag(raw_fd) as u64,
        }
    }
    let fd = effective_fd(ctx.process.pid.0, ctx.args[0] as usize);
    if is_ziqa_pseudo_fd(fd) {
        return handle_pseudo_read(ctx, fd);
    }
    ctx.args[0] = fd as u64;
    delegate_linux_number(ctx, crate::abi::linux::nr::SYS_READ)
}

fn handle_close(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    let pid = ctx.process.pid.0;
    if is_upper_fd(raw_fd) {
        if let Some(info) = forget_upper_fd(pid, raw_fd) {
            if let UpperFdKind::Vfs(handle) = info.kind {
                let _ = crate::fs::vfs::VFS.read().close_handle(&handle);
            }
        }
        return Ok(0);
    }
    let fd = effective_fd(pid, raw_fd);
    if is_ziqa_pseudo_fd(fd) {
        return Ok(0);
    }
    ctx.args[0] = fd as u64;
    delegate_linux_number(ctx, crate::abi::linux::nr::SYS_CLOSE)
}

fn handle_write(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    if is_upper_fd(raw_fd) {
        let pid = ctx.process.pid.0;
        match upper_info(pid, raw_fd).map(|info| info.kind) {
            Some(UpperFdKind::Alias(alias)) => {
                ctx.args[0] = alias as u64;
                return handle_write(ctx);
            }
            Some(UpperFdKind::Vfs(handle)) => return handle_upper_write(ctx, &handle),
            None => ctx.args[0] = strip_upper_tag(raw_fd) as u64,
        }
    }
    let fd = ctx.args[0] as usize;
    let count = ctx.args[2];
    #[cfg(feature = "redox-debug")]
    if fd == 1 || fd == 2 {
        let len = (count as usize).min(256);
        let mut buf = [0u8; 256];
        if crate::abi::usercopy::UserSliceRo::ro(ctx.args[1], len)
            .and_then(|src| src.copy_to_slice(&mut buf[..len]))
            .is_ok()
        {
            let text = core::str::from_utf8(&buf[..len]).unwrap_or("<non-utf8>");
            crate::println!("[redox fd{}] {}", fd, text);
        }
    }
    if fd == ZIQA_REGS_ENV_FD && count >= 8 {
        let fs_base = match read_user_u64(ctx.args[1]) {
            Ok(value) => value,
            Err(errno) => return Ok(errno),
        };
        ctx.process.fs_base = fs_base;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            x86_64::registers::model_specific::Msr::new(0xC000_0100).write(fs_base);
        }
        return Ok(count);
    }
    if fd <= 2 || is_ziqa_pseudo_fd(fd) {
        return Ok(count);
    }
    delegate_linux_number(ctx, crate::abi::linux::nr::SYS_WRITE)
}

fn dup_buf_alias(buf: &[u8]) -> Option<usize> {
    if buf == b"regs/env" {
        Some(ZIQA_REGS_ENV_FD)
    } else if buf == b"sighandler" || buf == b"sigactions" {
        Some(ZIQA_SIGACTIONS_FD)
    } else if buf == b"filetable" || buf == b"current-filetable" {
        Some(ZIQA_FILETABLE_FD)
    } else {
        None
    }
}

fn handle_dup(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    if is_upper_fd(raw_fd) {
        match upper_info(ctx.process.pid.0, raw_fd).map(|info| info.kind) {
            Some(UpperFdKind::Alias(alias)) => {
                ctx.args[0] = alias as u64;
                return handle_dup(ctx);
            }
            Some(UpperFdKind::Vfs(_)) => return Ok(neg_errno(ERR_EBADF)),
            None => ctx.args[0] = strip_upper_tag(raw_fd) as u64,
        }
    }
    let fd = ctx.args[0] as usize;
    if is_ziqa_pseudo_fd(fd) {
        return Ok(fd as u64);
    }
    if fd < 3 && ctx.args[2] != 0 {
        let len = (ctx.args[2] as usize).min(32);
        let mut path = [0u8; 32];
        crate::abi::usercopy::UserSliceRo::ro(ctx.args[1], len)?.copy_to_slice(&mut path[..len])?;
        if let Some(alias) = dup_buf_alias(&path[..len]) {
            return Ok(alias as u64);
        }
        return Ok(fd as u64);
    }
    match ctx.process.fds.dup(fd, None) {
        Some(new_fd) => Ok(new_fd as u64),
        None => Ok(neg_errno(ERR_EBADF)),
    }
}

fn handle_dup_into(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    let out = ctx.args[3] as usize;
    let pid = ctx.process.pid.0;

    // Duplicating an upper VFS fd into another upper fd clones the handle.
    if is_upper_fd(raw_fd) {
        if let Some(UpperFdKind::Vfs(handle)) = upper_info(pid, raw_fd).map(|info| info.kind) {
            if is_upper_fd(out) {
                let path = fd_path(ctx, raw_fd).unwrap_or_default().into_bytes();
                remember_upper_fd(pid, out, UpperFdKind::Vfs(handle), &path);
                return Ok(out as u64);
            }
            return Ok(neg_errno(ERR_EBADF));
        }
    }

    let fd = effective_fd(pid, raw_fd);
    let buf_len = (ctx.args[2] as usize).min(32);
    let mut buf = [0u8; 32];
    if buf_len > 0 {
        crate::abi::usercopy::UserSliceRo::ro(ctx.args[1], buf_len)?
            .copy_to_slice(&mut buf[..buf_len])?;
    }

    let pseudo_alias = dup_buf_alias(&buf[..buf_len]).or(if is_ziqa_pseudo_fd(fd) {
        Some(fd)
    } else {
        None
    });

    if let Some(alias) = pseudo_alias {
        if is_upper_fd(out) {
            remember_upper_fd(pid, out, UpperFdKind::Alias(alias), &buf[..buf_len]);
        }
        return Ok(out as u64);
    }

    if is_upper_fd(out) {
        let path = fd_path(ctx, fd).unwrap_or_default().into_bytes();
        remember_upper_fd(pid, out, UpperFdKind::Alias(fd), &path);
        return Ok(out as u64);
    }

    match ctx.process.fds.dup(fd, Some(out)) {
        Some(_) => Ok(out as u64),
        None => Ok(neg_errno(ERR_EBADF)),
    }
}

fn handle_fcntl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    let cmd = ctx.args[1] as usize;
    let arg = ctx.args[2] as usize;

    if is_upper_fd(raw_fd) {
        let pid = ctx.process.pid.0;
        match upper_info(pid, raw_fd).map(|info| info.kind) {
            Some(UpperFdKind::Alias(alias)) => {
                ctx.args[0] = alias as u64;
                return handle_fcntl(ctx);
            }
            Some(UpperFdKind::Vfs(_)) => return Ok(0),
            None => ctx.args[0] = strip_upper_tag(raw_fd) as u64,
        }
    }
    let fd = effective_fd(ctx.process.pid.0, ctx.args[0] as usize);

    if is_ziqa_pseudo_fd(fd) {
        return Ok(0);
    }
    if ctx.process.fds.get(fd).is_none() {
        return Ok(neg_errno(ERR_EBADF));
    }

    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => match ctx.process.fds.dup(fd, None) {
            Some(new_fd) => Ok(new_fd as u64),
            None => Ok(neg_errno(ERR_EBADF)),
        },
        F_GETFD => Ok(0),
        F_SETFD => Ok(0),
        F_GETFL => Ok(ctx
            .process
            .fds
            .get(fd)
            .map(|desc| desc.flags as u64)
            .unwrap_or(0)),
        F_SETFL => {
            if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                desc.flags = arg as u32;
            }
            Ok(0)
        }
        _ => Ok(neg_errno(ERR_EINVAL)),
    }
}

fn map_redox_anonymous(ctx: &mut SyscallContext, map: RedoxMap) -> Result<u64, AbiError> {
    if !ctx.process.capabilities.has_permission(
        crate::capability::ResourceKind::Memory,
        true,
        false,
    ) {
        return Err(AbiError::PermissionDenied);
    }

    let size = match align_page(map.size) {
        Some(size) => size,
        None => return Ok(neg_errno(ERR_EINVAL)),
    };
    let fixed = map.flags & REDOX_MAP_FIXED != 0;
    let start_hint = if map.address != 0 {
        // VirtAddr::new panics on non-canonical input; map.address is
        // user-controlled, so a Ring3 caller could panic the kernel.
        // Reject non-canonical / kernel-half hints instead (the FIXED
        // guard below also checks the range end).
        match crate::memory::VirtAddr::try_new(map.address as u64) {
            Ok(a) if (map.address as u64) < crate::memory::USER_ADDR_MAX => a,
            _ => return Ok(neg_errno(ERR_EINVAL)),
        }
    } else {
        crate::memory::VirtAddr::new(ctx.process.mmap_bump)
    };
    let base = if fixed && map.address != 0 {
        // Never allow fixed mappings into kernel/higher-half space.
        let end = start_hint
            .as_u64()
            .checked_add(size as u64)
            .unwrap_or(u64::MAX);
        if start_hint.as_u64() >= crate::memory::USER_ADDR_MAX || end > crate::memory::USER_ADDR_MAX
        {
            return Ok(neg_errno(ERR_EINVAL));
        }
        if !crate::process::vma::is_range_free(&ctx.process.vmas, start_hint, size) {
            return Ok(neg_errno(ERR_EEXIST));
        }
        start_hint
    } else {
        match crate::process::vma::find_free_range(&ctx.process.vmas, size, start_hint) {
            Some(base) => base,
            None => return Ok(neg_errno(ERR_ENOMEM)),
        }
    };

    // Kernel heap sits below USER_ADDR_MAX; never let a user VMA claim it.
    let heap_start = crate::memory::heap::HEAP_START as u64;
    let heap_end = heap_start + crate::memory::heap::HEAP_SIZE as u64;
    if (base.as_u64()) < heap_end && (base.as_u64() + size as u64) > heap_start {
        return Ok(neg_errno(ERR_ENOMEM));
    }

    ctx.process.mmap_bump = core::cmp::max(ctx.process.mmap_bump, base.as_u64() + size as u64);
    let region_flags = redox_map_flags_to_region_flags(map.flags);
    let page_flags = crate::memory::paging::region_flags_to_page_flags(&region_flags);
    let mut mapped = 0usize;
    while mapped < size {
        if !crate::memory::paging::demand_page_for_root(
            ctx.process.page_table_frame,
            base + mapped as u64,
            page_flags,
            None,
        ) {
            return Ok(neg_errno(ERR_ENOMEM));
        }
        mapped += 4096;
    }
    ctx.process.add_region(crate::process::vma::Vma {
        start: base,
        end: base + size as u64,
        flags: region_flags,
        is_file_backed: false,
        file_path: None,
        file_offset: map.offset as u64,
        file_size: 0,
        memfd: None,
        bco_hook: None,
        grows_down: false,
    });

    Ok(base.as_u64())
}

fn translate_open_path(ctx: &SyscallContext, dirfd: usize, path: &str) -> String {
    if let Some(rest) = path.strip_prefix("/scheme/") {
        return match rest.find('/') {
            Some(pos) => {
                let mut out = String::from(&rest[..pos]);
                out.push(':');
                out.push_str(&rest[pos + 1..]);
                out
            }
            None => {
                let mut out = String::from(rest);
                out.push(':');
                out
            }
        };
    }
    if path.contains(':') || path.starts_with('/') {
        return String::from(path);
    }

    match fd_path(ctx, dirfd) {
        Some(base) if base.contains(':') => {
            if base.ends_with(':') {
                let mut out = base;
                out.push_str(path);
                out
            } else {
                let mut out = base;
                out.push('/');
                out.push_str(path);
                out
            }
        }
        Some(base) if !base.is_empty() => {
            let mut out = base;
            out.push('/');
            out.push_str(path);
            out
        }
        _ => String::from(path),
    }
}

fn handle_openat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(crate::capability::ResourceKind::File, false, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    let into2 = ctx.number == nr::SYS_OPENAT_INTO2;
    let dirfd = ctx.args[0] as usize;
    let path_ptr = ctx.args[1];
    let raw_len = ctx.args[2] as usize;
    let path_len = if into2 { raw_len & 0xffff } else { raw_len };
    let flags = ctx.args[3] as usize;
    let out = if into2 {
        Some(ctx.args[4] as usize)
    } else {
        None
    };
    if path_len > 4096 {
        return Err(AbiError::Other("EINVAL"));
    }
    let mut path_buf = alloc::vec![0u8; path_len];
    crate::abi::usercopy::UserSliceRo::ro(path_ptr, path_len)?.copy_to_slice(&mut path_buf)?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    let translated_path = translate_open_path(ctx, dirfd, path_str);
    let pid = ctx.process.pid.0;

    // openat_into_upper: keep a VFS handle in the upper-fd map so posix fd
    // numbering is not disturbed by hidden kernel fds.
    if let Some(out_fd) = out {
        if is_upper_fd(out_fd) {
            return match crate::fs::vfs::VFS.read().open(&translated_path, flags) {
                Ok(handle) => {
                    remember_upper_fd(
                        pid,
                        out_fd,
                        UpperFdKind::Vfs(handle),
                        translated_path.as_bytes(),
                    );
                    Ok(out_fd as u64)
                }
                Err(_) => Ok(neg_errno(ERR_ENOENT)),
            };
        }
    }

    if let Some(result) = crate::fs::vfs::VFS
        .read()
        .handle_scheme(&translated_path, flags)
    {
        return match result {
            Ok(id) => {
                let fd = match out {
                    Some(out_fd) => ctx.process.fds.alloc_scheme_at(
                        out_fd,
                        translated_path.as_bytes(),
                        flags as u32,
                        id,
                    ),
                    None => {
                        ctx.process
                            .fds
                            .alloc_scheme(translated_path.as_bytes(), flags as u32, id)
                    }
                };
                fd.ok_or(AbiError::Other("EMFILE")).map(|fd| fd as u64)
            }
            Err(err) => Err(err),
        };
    }

    if crate::fs::vfs::VFS
        .read()
        .read_raw(&translated_path, &mut [0u8; 1], 0)
        .is_ok()
    {
        let fd = match out {
            Some(out_fd) => {
                ctx.process
                    .fds
                    .alloc_file_at(out_fd, translated_path.as_bytes(), flags as u32)
            }
            None => ctx
                .process
                .fds
                .alloc_file(translated_path.as_bytes(), flags as u32),
        };
        return fd.ok_or(AbiError::Other("EMFILE")).map(|fd| fd as u64);
    }

    Ok(neg_errno(ERR_ENOENT))
}

/// Handle the Redox SYS_FMAP call: maps the physical framebuffer into the
/// process address space and returns the user-space virtual address.
fn handle_fmap(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw_fd = ctx.args[0] as usize;
    let fd = if raw_fd == usize::MAX {
        usize::MAX
    } else {
        effective_fd(ctx.process.pid.0, raw_fd)
    };
    let map = match read_redox_map(ctx) {
        Ok(map) => map,
        Err(errno) => return Ok(errno),
    };

    println!(
        "[SYS_FMAP] called fd={} offset={} size={} flags={:#x} address={:#x}",
        fd, map.offset, map.size, map.flags, map.address
    );

    if fd == usize::MAX {
        return map_redox_anonymous(ctx, map);
    }

    // Option A: Check if this file descriptor is a window scheme handle and map its SHM instead of BGA
    let mut shm_id_opt = None;
    if let Some(desc) = ctx.process.fds.get(fd) {
        if let crate::process::FdTarget::Scheme(_, handle_id) = desc.target {
            if let Some(path_bytes) = ctx.process.fds.path_of(fd) {
                if let Ok(path) = core::str::from_utf8(path_bytes) {
                    if path.starts_with("orbital:")
                        || path.starts_with("display:")
                        || path.starts_with("display_v2:")
                    {
                        let windows = crate::scheme::orbital_bridge::WINDOWS.lock();
                        if let Some(w) = windows.get(&handle_id) {
                            shm_id_opt = Some(w.lock().shm_id);
                        }
                    }
                }
            }
        }
    }

    if let Some(shm_id) = shm_id_opt {
        if shm_id > 0 {
            let res = crate::ipc::shm::SHM.lock().attach(shm_id, ctx.process.pid);
            match res {
                Ok(vaddr) => {
                    let size = crate::ipc::shm::SHM
                        .lock()
                        .get_region(shm_id)
                        .map(|r| r.size)
                        .unwrap_or(0);
                    ctx.process.add_region(crate::process::vma::Vma {
                        start: crate::memory::VirtAddr::new(vaddr),
                        end: crate::memory::VirtAddr::new(vaddr + size as u64),
                        flags: crate::memory::paging::MemoryRegionFlags {
                            readable: true,
                            writable: true,
                            executable: false,
                            user_accessible: true,
                            copy_on_write: false,
                        },
                        is_file_backed: false,
                        file_path: None,
                        file_offset: 0,
                        file_size: 0,
                        memfd: None,
                        bco_hook: None,
                        grows_down: false,
                    });
                    println!(
                        "[SYS_FMAP] SUCCESS: attached window shm_id={} at user address {:#x}",
                        shm_id, vaddr
                    );
                    return Ok(vaddr);
                }
                Err(crate::abi::AbiError::Other("SHM slot already mapped")) => {
                    // Statically, the virtual address slot for a shm_id is 0x8000_0000 + (id * 16MB)
                    let vaddr = 0x8000_0000 + (shm_id as u64 * 0x100_0000);
                    println!(
                        "[SYS_FMAP] SUCCESS: window shm_id={} already attached; returning existing address {:#x}",
                        shm_id, vaddr
                    );
                    return Ok(vaddr);
                }
                Err(e) => {
                    println!(
                        "[SYS_FMAP] ERROR: failed to attach window shm_id={}: {:?}",
                        shm_id, e
                    );
                    return Ok(neg_errno(ERR_ENOMEM));
                }
            }
        }
    }

    // Physical-FB mapping is raw device access: require DeviceIo (write).
    // The window-SHM path above is fd-bound and owner/capability-checked
    // inside SHM attach; the anonymous path checks Memory. Without this
    // gate any process could fmap any fd and get the whole physical FB
    // mapped RW into its address space.
    // ponytail: the ziqa-bga-direct consumer (Orbital) is deleted from the
    // tree (gui/LIVE_PATH.md); a restored launcher must grant DeviceIo at
    // spawn (the UL harness in main.rs already does).
    if !ctx.process.capabilities.has_permission(
        crate::capability::ResourceKind::DeviceIo,
        true,
        false,
    ) {
        println!(
            "[SYS_FMAP] ERROR: pid={} lacks DeviceIo capability for direct FB mapping",
            ctx.process.pid.0
        );
        return Ok(neg_errno(ERR_EPERM));
    }

    // Orbital's ziqa-bga-direct path calls fmap on fd 0.  Treat any
    // non-anonymous fmap as the current display framebuffer until ZiqaKernel
    // has real file-backed mmap support.
    let (fb_kernel_virt, width, height, bpp) = match crate::drivers::virtio_gpu::get_fb_info()
        .or_else(|| crate::drivers::framebuffer::get_bga_fb_info())
    {
        Some(info) => {
            println!(
                "[SYS_FMAP] fb_info: virt={:#x} {}x{} {}bpp",
                info.0, info.1, info.2, info.3
            );
            info
        }
        None => {
            println!("[SYS_FMAP] ERROR: no framebuffer available!");
            return Ok(neg_errno(ERR_ENODEV));
        }
    };

    let bpp = bpp as usize;
    let fb_size = (width as usize) * (height as usize) * (bpp / 8);
    let map_size = align_page(map.size.min(fb_size)).unwrap_or(fb_size);
    let page_count = (map_size + 4095) / 4096;

    let po = crate::memory::paging::phys_offset().as_u64();
    let mut fb_phys = fb_kernel_virt.wrapping_sub(po);
    if let Some(path_bytes) = ctx.process.fds.path_of(fd) {
        if let Ok(path) = core::str::from_utf8(path_bytes) {
            if let Some((x, y, _w, _h)) = parse_orbital_window_geometry(path) {
                if x >= width as usize || y >= height as usize {
                    return map_redox_anonymous(ctx, map);
                }
                let byte_offset = ((y * width as usize) + x) * (bpp / 8);
                fb_phys = fb_phys.saturating_add((byte_offset & !4095) as u64);
            }
        }
    }

    println!(
        "[SYS_FMAP] phys={:#x} size={} ({} pages)",
        fb_phys, map_size, page_count
    );

    let fb_user_virt = if map.address != 0 {
        map.address as u64
    } else {
        0x4000_0000_000u64
    };
    // map.address is user-controlled: VirtAddr::new panics on non-canonical
    // input (Ring3 → kernel panic), and a kernel-half target must never be
    // mapped (mirrors map_redox_anonymous's USER_ADDR_MAX guard).
    let user_start = match x86_64::VirtAddr::try_new(fb_user_virt) {
        Ok(a) if fb_user_virt < crate::memory::USER_ADDR_MAX => a,
        _ => return Ok(neg_errno(ERR_EINVAL)),
    };

    use x86_64::structures::paging::{
        Mapper, OffsetPageTable, Page, PageTableFlags, PhysFrame, Size4KiB,
    };

    let offset = crate::memory::paging::phys_offset();
    let mut mapper = match ctx.process.page_table_frame {
        Some(pt_frame) => {
            println!(
                "[SYS_FMAP] page_table_frame: {:#x}",
                pt_frame.start_address().as_u64()
            );
            let l4_virt = offset + pt_frame.start_address().as_u64();
            let l4 = unsafe { &mut *(l4_virt.as_mut_ptr()) };
            unsafe { OffsetPageTable::new(l4, offset) }
        }
        None => {
            println!("[SYS_FMAP] using shared kernel page table");
            unsafe { crate::memory::paging::current_mapper() }
        }
    };
    // ponytail: Write-Combining (WC) for framebuffer. Bit 7 = PAT in leaf PTEs.
    // PAT index 1 (bit7=1,PCD=0,PWT=0) = WC. UC would trap every pixel write to QEMU.
    // We map without HUGE_PAGE first (set_frame asserts it), then add PAT bit via update_flags.
    let base_flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
    let fa = match fa_guard.as_mut() {
        Some(fa) => fa,
        None => {
            println!("[SYS_FMAP] ERROR: no frame allocator!");
            return Ok(neg_errno(ERR_ENOMEM));
        }
    };

    for i in 0..page_count {
        let page = Page::<Size4KiB>::containing_address(user_start + (i * 4096) as u64);
        let frame =
            PhysFrame::containing_address(x86_64::PhysAddr::new(fb_phys + (i * 4096) as u64));
        let result = unsafe { mapper.map_to(page, frame, base_flags, fa) };
        match result {
            Ok(mapping) => mapping.flush(),
            Err(e) => {
                println!("[SYS_FMAP] ERROR mapping page {}: {:?}", i, e);
                return Ok(neg_errno(ERR_ENOMEM));
            }
        }
    }

    // Set WC (PAT bit 7 = HUGE_PAGE flag) on all pages after mapping.
    // In leaf PTEs, bit 7 is PAT[0], not the huge-page indicator.
    let wc_flags = base_flags | PageTableFlags::HUGE_PAGE;
    for i in 0..page_count {
        let page = Page::<Size4KiB>::containing_address(user_start + (i * 4096) as u64);
        if let Err(e) = unsafe { mapper.update_flags(page, wc_flags) } {
            println!(
                "[SYS_FMAP] WARNING: WC flag update failed for page {}: {:?}",
                i, e
            );
        }
    }

    ctx.process.add_region(crate::process::vma::Vma {
        start: crate::memory::VirtAddr::new(fb_user_virt),
        end: crate::memory::VirtAddr::new(fb_user_virt + map_size as u64),
        flags: crate::memory::paging::MemoryRegionFlags {
            readable: true,
            writable: true,
            executable: false,
            user_accessible: true,
            copy_on_write: false,
        },
        is_file_backed: false,
        file_path: None,
        file_offset: 0,
        file_size: 0,
        memfd: None,
        bco_hook: None,
        grows_down: false,
    });

    println!(
        "[SYS_FMAP] SUCCESS: mapped at user {:#x} ({}.{} MiB)",
        fb_user_virt,
        map_size / (1024 * 1024),
        (map_size % (1024 * 1024)) * 100 / (1024 * 1024)
    );
    Ok(fb_user_virt)
}

#[inline(always)]
fn klog_syscall(name: &'static str, val: u64) {
    crate::klog!(crate::klog::Level::Debug, "syscall {} -> {}", name, val);
}
