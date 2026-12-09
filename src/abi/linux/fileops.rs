//! Linux ABI — the `*at` family, `dup3`, and the fd-based
//! metadata/sync calls that previously fell through to `-ENOSYS`.
//!
//! Every arm delegates to the same VFS operations the non-`at` handlers in
//! `super` use; the only new logic here is path resolution against a
//! directory fd and the usercopy of the path itself.

use super::{AbiError, SyscallContext, nr};
use crate::abi::syscall::errno;
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};

const PATH_MAX: usize = 4096;
/// Linux `AT_FDCWD`; every other negative `dirfd` is `-EBADF`.
const AT_FDCWD: i64 = -100;
const AT_REMOVEDIR: u64 = 0x200;
/// Linux `O_CLOEXEC` — the only flag `dup3` accepts.
const O_CLOEXEC: u64 = 0o2000000;
// Not present in `crate::abi::syscall::errno`.
const ENAMETOOLONG: u64 = 36;
const EOPNOTSUPP: u64 = 95;

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    match ctx.number {
        nr::SYS_DUP3 => Some(ret(sys_dup3(ctx))),
        nr::SYS_MKDIRAT => Some(ret(sys_mkdirat(ctx))),
        nr::SYS_UNLINKAT => Some(ret(sys_unlinkat(ctx))),
        nr::SYS_RENAMEAT => Some(ret(sys_renameat(ctx, false))),
        nr::SYS_RENAMEAT2 => Some(ret(sys_renameat(ctx, true))),
        nr::SYS_LINKAT => Some(ret(sys_linkat(ctx))),
        nr::SYS_SYMLINKAT => Some(ret(sys_symlinkat(ctx))),
        nr::SYS_READLINKAT => Some(ret(sys_readlinkat(ctx))),
        nr::SYS_FCHMOD => Some(ret(sys_fchmod(ctx))),
        nr::SYS_FCHOWN => Some(ret(sys_fchown(ctx))),
        nr::SYS_FSYNC | nr::SYS_FDATASYNC => Some(ret(sys_fsync(ctx))),
        nr::SYS_FTRUNCATE => Some(ret(sys_ftruncate(ctx))),
        nr::SYS_FALLOCATE => Some(ret(sys_fallocate(ctx))),
        nr::SYS_FCHDIR => Some(ret(sys_fchdir(ctx))),
        nr::SYS_MKNODAT => Some(ret(sys_mknodat(ctx))),
        nr::SYS_FCHOWNAT => Some(ret(sys_fchownat(ctx))),
        nr::SYS_FCHMODAT | nr::SYS_FCHMODAT2 => Some(ret(sys_fchmodat(ctx))),
        _ => None,
    }
}

/// errno-carrying arms report a negative errno in `Ok`, like the rest of the ABI.
fn ret(r: Result<u64, u64>) -> Result<u64, AbiError> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Ok(-(e as i64) as u64),
    }
}

/// Read a NUL-terminated user path, bounded to `PATH_MAX`.
///
/// Empty paths are `-ENOENT` (POSIX also gives ENOENT for `""`).
// ponytail: one byte per usercopy; real paths are < 100 bytes. Chunk it only
// if a workload ever passes multi-KB paths.
fn read_path(ptr: u64) -> Result<alloc::string::String, u64> {
    read_path_inner(ptr, false)
}

/// Same as `read_path` but permits the empty string (AT_EMPTY_PATH users).
fn read_path_allow_empty(ptr: u64) -> Result<alloc::string::String, u64> {
    read_path_inner(ptr, true)
}

fn read_path_inner(ptr: u64, allow_empty: bool) -> Result<alloc::string::String, u64> {
    let mut buf = alloc::vec::Vec::with_capacity(128);
    for i in 0..PATH_MAX {
        let addr = ptr.checked_add(i as u64).ok_or(errno::EFAULT)?;
        let mut byte = [0u8; 1];
        UserSliceRo::ro(addr, 1)
            .and_then(|s| s.copy_to_slice(&mut byte))
            .map_err(|_| errno::EFAULT)?;
        if byte[0] == 0 {
            if buf.is_empty() && !allow_empty {
                return Err(errno::ENOENT);
            }
            return alloc::string::String::from_utf8(buf).map_err(|_| errno::ENOENT);
        }
        buf.push(byte[0]);
    }
    Err(ENAMETOOLONG)
}

/// The single path-resolution helper used by every `*at` arm.
///
/// Absolute paths ignore `dirfd`; relative paths are resolved against the
/// directory fd's stored path, which must be a directory.
fn resolve_at(ctx: &SyscallContext, dirfd: i64, path: &str) -> Result<alloc::string::String, u64> {
    let cwd = &ctx.process.cwd[..ctx.process.cwd_len.min(ctx.process.cwd.len())];
    if path.starts_with('/') || dirfd == AT_FDCWD {
        return Ok(crate::fs::resolve_path(cwd, cwd.len(), path));
    }
    if dirfd < 0 {
        return Err(errno::EBADF);
    }
    let fd = dirfd as usize;
    if ctx.process.fds.get(fd).is_none() {
        return Err(errno::EBADF);
    }
    let base = ctx.process.fds.path_of(fd).ok_or(errno::ENOTDIR)?;
    let base_str = core::str::from_utf8(base).map_err(|_| errno::ENOTDIR)?;
    if !crate::fs::vfs::VFS.read().is_dir(base_str) {
        return Err(errno::ENOTDIR);
    }
    Ok(crate::fs::resolve_path(base, base.len(), path))
}

/// Same File-write capability check the non-`at` handlers perform.
fn may_write(ctx: &SyscallContext) -> bool {
    ctx.process
        .capabilities
        .has_permission(crate::capability::ResourceKind::File, true, false)
}

fn sys_dup3(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let oldfd = ctx.args[0];
    let newfd = ctx.args[1];
    let flags = ctx.args[2];
    if flags & !O_CLOEXEC != 0 || oldfd == newfd {
        return Err(errno::EINVAL);
    }
    let pid = ctx.process.pid.0;
    match ctx.process.fds.dup(oldfd as usize, Some(newfd as usize)) {
        Some(fd) => {
            #[cfg(feature = "net")]
            crate::net::socket::clone_socket_for(pid, oldfd as usize, fd);
            Ok(fd as u64)
        }
        // matches sys_dup2's -EBADF for a bad source fd
        None => Err(errno::EBADF),
    }
}

fn sys_mkdirat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let path = read_path(ctx.args[1])?;
    let path = resolve_at(ctx, ctx.args[0] as i64, &path)?;
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    match crate::fs::vfs::VFS.write().mkdir(&path) {
        Ok(()) => Ok(0),
        Err(e) => Err(crate::abi::syscall::abi_error_to_errno(&e)),
    }
}

fn sys_unlinkat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let path = read_path(ctx.args[1])?;
    let path = resolve_at(ctx, ctx.args[0] as i64, &path)?;
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    let result = if ctx.args[2] & AT_REMOVEDIR != 0 {
        crate::fs::vfs::VFS.write().rmdir(&path)
    } else {
        crate::fs::vfs::VFS.write().remove(&path)
    };
    match result {
        Ok(()) => Ok(0),
        Err(e) => Err(crate::abi::syscall::abi_error_to_errno(&e)),
    }
}

fn sys_renameat(ctx: &mut SyscallContext, with_flags: bool) -> Result<u64, u64> {
    let old_path = read_path(ctx.args[1])?;
    let old_path = resolve_at(ctx, ctx.args[0] as i64, &old_path)?;
    let new_path = read_path(ctx.args[3])?;
    let new_path = resolve_at(ctx, ctx.args[2] as i64, &new_path)?;
    if with_flags && ctx.args[4] != 0 {
        // ponytail: RENAME_NOREPLACE / RENAME_EXCHANGE are not modelled; callers
        // that need them get EINVAL instead of a silent wrong answer.
        return Err(errno::EINVAL);
    }
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    match crate::fs::vfs::VFS.write().rename(&old_path, &new_path) {
        Ok(()) => Ok(0),
        Err(e) => Err(crate::abi::syscall::abi_error_to_errno(&e)),
    }
}

fn sys_linkat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let old_path = read_path(ctx.args[1])?;
    let old_path = resolve_at(ctx, ctx.args[0] as i64, &old_path)?;
    let new_path = read_path(ctx.args[3])?;
    let new_path = resolve_at(ctx, ctx.args[2] as i64, &new_path)?;
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    crate::fs::vfs::VFS
        .write()
        .link(old_path.as_str(), new_path.as_str())
        .map_err(|_| errno::EOPNOTSUPP)?;
    Ok(0)
}

fn sys_symlinkat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let target_bytes = read_path(ctx.args[0])?;
    let link_path = read_path(ctx.args[2])?;
    let link_path = resolve_at(ctx, ctx.args[1] as i64, &link_path)?;
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    if target_bytes.is_empty() {
        return Err(errno::ENOENT);
    }
    let target = target_bytes.as_str();
    if target.is_empty() {
        return Err(errno::ENOENT);
    }
    crate::fs::vfs::VFS
        .write()
        .symlink(target, link_path.as_str())
        .map_err(|_| errno::EIO)?;
    Ok(0)
}

fn sys_readlinkat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    // Empty path + a real dirfd is the AT_EMPTY_PATH form: report the fd's
    // own path, like readlink("/proc/self/fd/N") does. glibc realpath uses
    // this to canonicalize O_PATH directory fds.
    let raw = read_path_allow_empty(ctx.args[1])?;
    if raw.is_empty() {
        let dirfd = ctx.args[0] as i64;
        if dirfd < 0 {
            return Err(errno::EBADF);
        }
        let fd = dirfd as usize;
        let p = ctx.process.fds.path_of(fd).ok_or(errno::EINVAL)?;
        // Scheme fds carry their scheme path in the fd table (proc:, pty:, ...);
        // answer with it so realpath()/ls can resolve them.
        if p.is_empty() {
            return Err(errno::EINVAL);
        }
        let target: alloc::vec::Vec<u8> = p.to_vec();
        let n = target.len().min(ctx.args[3] as usize);
        if n > 0 {
            UserSliceWo::wo(ctx.args[2], n)
                .map_err(|_| errno::EFAULT)?
                .copy_from_slice(&target[..n])
                .map_err(|_| errno::EFAULT)?;
        }
        return Ok(target.len() as u64);
    }
    let path = resolve_at(ctx, ctx.args[0] as i64, &raw)?;
    if path.contains("/char/") || path.contains("/input/") {
        crate::println!("[READLINKAT-DIAG] path='{}'", path.as_str());
    }
    // /proc/self/fd/N for N >= 0 resolves to the fd's stored VFS path —
    // glibc readlink()/realpath() and systemd fd_get_path() depend on it.
    if let Some(rest) = path.as_str().strip_prefix("/proc/self/fd/") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = rest.parse::<usize>() {
                let target: alloc::vec::Vec<u8> = match ctx.process.fds.path_of(n) {
                    Some(p) => p.to_vec(),
                    None => return Err(errno::EBADF),
                };
                let n = target.len().min(ctx.args[3] as usize);
                if n > 0 {
                    UserSliceWo::wo(ctx.args[2], n)
                        .map_err(|_| errno::EFAULT)?
                        .copy_from_slice(&target[..n])
                        .map_err(|_| errno::EFAULT)?;
                }
                return Ok(target.len() as u64);
            }
        }
    }
    let target: alloc::vec::Vec<u8> = match path.as_str() {
        "/proc/self/exe" => {
            if ctx.process.exe_path.is_empty() {
                b"/bin/busybox".to_vec()
            } else {
                ctx.process.exe_path.as_bytes().to_vec()
            }
        }
        "/proc/self/fd/0" => b"/dev/stdin".to_vec(),
        "/proc/self/fd/1" => b"/dev/stdout".to_vec(),
        "/proc/self/fd/2" => b"/dev/stderr".to_vec(),
        // Virtual sysfs symlinks (e.g. <syspath>/subsystem) that the VFS
        // cannot store as real nodes — sd-device readlinks them for the
        // SUBSYSTEM property.
        _ => {
            if let Some(t) = super::sysfs_virtual_link(path.as_str()) {
                t.into_bytes()
            } else if let Ok(t) = crate::fs::vfs::VFS.read().read_link(&path) {
                t.into_bytes()
            } else if crate::fs::vfs::VFS.read().exists(&path) {
                return Err(errno::EINVAL);
            } else {
                return Err(errno::ENOENT);
            }
        }
    };
    let n = target.len().min(ctx.args[3] as usize);
    if n > 0 {
        UserSliceWo::wo(ctx.args[2], n)
            .map_err(|_| errno::EFAULT)?
            .copy_from_slice(&target[..n])
            .map_err(|_| errno::EFAULT)?;
    }
    // POSIX: return the untruncated target length
    Ok(target.len() as u64)
}

fn sys_fchmod(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let fd = ctx.args[0] as i64;
    if fd < 0 || ctx.process.fds.get(fd as usize).is_none() {
        return Err(errno::EBADF);
    }
    let path = ctx.process.fds.path_of(fd as usize).ok_or(EOPNOTSUPP)?;
    let path = core::str::from_utf8(path).map_err(|_| EOPNOTSUPP)?;
    let mode = match ctx.process.fds.get(fd as usize) {
        Some(desc) => desc.flags & 0o7777,
        None => return Err(errno::EBADF),
    };
    match crate::fs::vfs::VFS.read().set_mode(path, mode) {
        Ok(()) => Ok(0),
        Err(_) => Err(errno::ENOENT),
    }
}

fn sys_fchown(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let fd = ctx.args[0] as i64;
    if fd < 0 || ctx.process.fds.get(fd as usize).is_none() {
        return Err(errno::EBADF);
    }
    // ponytail: the VFS stores no owner/group and there is no sys_chown to
    // mirror. Reporting 0 here would hide a real failure, so say so.
    Err(EOPNOTSUPP)
}

fn sys_fsync(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let fd = ctx.args[0] as i64;
    if fd < 0 || ctx.process.fds.get(fd as usize).is_none() {
        return Err(errno::EBADF);
    }
    // ponytail: the VFS exposes no flush hook (backing handles are already
    // in-memory), so there is nothing to push. Wire the guard's flush in here
    // once a real block device sits behind it.
    Ok(0)
}

fn sys_ftruncate(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let fd = ctx.args[0] as i64;
    let len = ctx.args[1] as i64;
    if fd < 0 || ctx.process.fds.get(fd as usize).is_none() {
        return Err(errno::EBADF);
    }
    if len < 0 {
        return Err(errno::EINVAL);
    }
    // Anonymous shared memory: resize the object directly. libwayland calls
    // this on the memfd returned by memfd_create before mmap/wl_shm_create_pool.
    if let Some(crate::process::FdTarget::MemFd(id)) =
        ctx.process.fds.get(fd as usize).map(|d| d.target)
    {
        return match crate::ipc::memfd::truncate(id, len as usize) {
            Ok(()) => Ok(0),
            Err(crate::abi::AbiError::PermissionDenied) => Err(errno::EACCES),
            Err(_) => Err(errno::ENOMEM),
        };
    }
    let path = ctx.process.fds.path_of(fd as usize).ok_or(EOPNOTSUPP)?;
    let path = core::str::from_utf8(path).map_err(|_| EOPNOTSUPP)?;
    let vfs = crate::fs::vfs::VFS.read();
    if vfs.is_dir(path) {
        return Err(errno::EISDIR);
    }
    if !vfs.exists(path) {
        return Err(errno::ENOENT);
    }
    match vfs.truncate(path, len as usize) {
        Ok(()) => Ok(0),
        // do not pretend the size changed on a filesystem that ignored it
        Err(_) => Err(EOPNOTSUPP),
    }
}

/// sys_fallocate(fd, mode, offset, len) → 0 / -errno
///
/// Weston's os_create_anonymous_file() reserves space on the memfd it just
/// made for a compiled keymap. The backing store here is RAM, so succeeding
/// after validating the arguments is the honest behaviour; reporting ENOSYS
/// made Weston abort keymap setup ("failed to create anonymous file").
fn sys_fallocate(ctx: &mut SyscallContext) -> Result<u64, u64> {
    const EINVAL: u64 = 22;
    const EBADF: u64 = 9;
    const EFBIG: u64 = 27;

    let fd = ctx.args[0] as usize;
    let mode = ctx.args[1] as u32;
    let offset = ctx.args[2] as i64;
    let len = ctx.args[3] as i64;

    let Some(desc) = ctx.process.fds.get(fd) else {
        return Err(EBADF);
    };
    if offset < 0 || len <= 0 || mode != 0 {
        // Non-zero modes (punch-hole, collapse, zero-range, keep-size) need
        // real block management; only plain allocation is meaningful here.
        return Err(EINVAL);
    }

    let id = match desc.target {
        crate::process::FdTarget::MemFd(id) => id,
        _ => return Err(EINVAL),
    };

    // Plain fallocate EXTENDS the file. Returning success without growing it
    // left the object shorter than the mapping that followed, so the first
    // write into the new range was an unbacked page (fatal for Weston's
    // keymap and shadow buffers).
    let end = (offset as u64).saturating_add(len as u64);
    let Some(cur) = crate::ipc::memfd::size(id) else {
        return Err(EBADF);
    };
    if end > (i32::MAX as u64) * 4096 {
        return Err(EFBIG);
    }
    if (end as usize) > cur {
        if crate::ipc::memfd::truncate(id, end as usize).is_err() {
            return Err(EINVAL);
        }
    }
    Ok(0)
}

/// sys_fchdir(fd) → 0 / -errno. Changes the working directory to the
/// directory the fd refers to (its stored path).
fn sys_fchdir(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let fd = ctx.args[0] as i64;
    if fd < 0 || ctx.process.fds.get(fd as usize).is_none() {
        return Err(errno::EBADF);
    }
    let path = ctx.process.fds.path_of(fd as usize).ok_or(errno::ENOTDIR)?;
    let path = core::str::from_utf8(path).map_err(|_| errno::ENOTDIR)?;
    if !crate::fs::vfs::VFS.read().is_dir(path) {
        return Err(errno::ENOTDIR);
    }
    let n = path.len().min(ctx.process.cwd.len());
    ctx.process.cwd[..n].copy_from_slice(&path.as_bytes()[..n]);
    ctx.process.cwd_len = n;
    Ok(0)
}

/// sys_mknodat(dirfd, path, mode, dev) → 0 / -errno. Same node-creation
/// semantics as sys_mknod, resolved against dirfd.
fn sys_mknodat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let path = read_path(ctx.args[1])?;
    let path = resolve_at(ctx, ctx.args[0] as i64, &path)?;
    let mode = ctx.args[2] as u32;
    if !may_write(ctx) {
        return Err(errno::EACCES);
    }
    match mode & 0o170000 {
        0o010000 | 0 => match crate::fs::vfs::VFS.write().create(&path) {
            Ok(_) => Ok(0),
            Err(e) => Err(crate::abi::syscall::abi_error_to_errno(&e)),
        },
        0o020000 => match crate::fs::vfs::VFS.write().create(&path) {
            Ok(_) => Ok(0),
            Err(e) => Err(crate::abi::syscall::abi_error_to_errno(&e)),
        },
        _ => Err(EOPNOTSUPP),
    }
}

/// sys_fchownat(dirfd, path, owner, group, flags) → 0 / -errno. The VFS
/// stores no owner/group (same limitation as sys_fchown).
fn sys_fchownat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    let path = read_path(ctx.args[1])?;
    let _ = resolve_at(ctx, ctx.args[0] as i64, &path)?;
    Err(EOPNOTSUPP)
}

/// sys_fchmodat(dirfd, path, mode, flags) → 0 / -errno. dirfd variant of
/// sys_chmod; fchmodat2 shares the implementation (flags are advisory here).
fn sys_fchmodat(ctx: &mut SyscallContext) -> Result<u64, u64> {
    // HEAD chmod is a no-op on mode (single-user VFS stores no permission
    // bits yet); fchmodat/fchmodat2 match it: resolve the path, then report
    // success iff the node exists.
    let _mode = ctx.args[2];
    let path = read_path(ctx.args[1])?;
    let path = resolve_at(ctx, ctx.args[0] as i64, &path)?;
    if crate::fs::vfs::VFS.read().exists(&path) {
        Ok(0)
    } else {
        Err(errno::ENOENT)
    }
}
