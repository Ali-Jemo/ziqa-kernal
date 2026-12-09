use crate::abi::AbiError;
/// Syscall dispatch context and handler for ZiqaKernel
///
/// Handles the core kernel syscalls directly, before delegating
/// ABI-specific syscalls to the registered plugin.
///
/// Linux x86_64 syscall numbers (subset):
///   1  = write(fd, buf, count)
///   39 = getpid()
///   60 = exit(code)
///   62 = kill(pid, sig)
///  230 = clock_nanosleep / nanosleep (simplified: ms in arg1)
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
use crate::capability::{Permissions, ResourceKind};
use crate::process::vma::Vma;
use crate::process::{Process, ProcessState};

/// Convert an AbiError to an errno value.
pub fn abi_error_to_errno(e: &crate::abi::AbiError) -> u64 {
    use crate::abi::AbiError;
    match e {
        AbiError::Other(s) => {
            if s.contains("EPERM") {
                errno::EPERM
            } else if s.contains("ENOENT") {
                errno::ENOENT
            } else if s.contains("ESRCH") {
                errno::ESRCH
            } else if s.contains("EINTR") {
                errno::EINTR
            } else if s.contains("EIO") {
                errno::EIO
            } else if s.contains("ENXIO") {
                errno::ENXIO
            } else if s.contains("E2BIG") {
                errno::E2BIG
            } else if s.contains("ENOMEM") {
                errno::ENOMEM
            } else if s.contains("EACCES") {
                errno::EACCES
            } else if s.contains("EBADFD") {
                // Before EBADF: "EBADFD" contains "EBADF".
                errno::EBADFD
            } else if s.contains("EBADF") {
                errno::EBADF
            } else if s.contains("EFAULT") {
                errno::EFAULT
            } else if s.contains("EBUSY") {
                errno::EBUSY
            } else if s.contains("EEXIST") {
                errno::EEXIST
            } else if s.contains("EXDEV") {
                errno::EXDEV
            } else if s.contains("ENODEV") {
                errno::ENODEV
            } else if s.contains("ENOTEMPTY") {
                errno::ENOTEMPTY
            } else if s.contains("EOPNOTSUPP") {
                errno::EOPNOTSUPP
            } else if s.contains("ENOTDIR") {
                errno::ENOTDIR
            } else if s.contains("EISDIR") {
                errno::EISDIR
            } else if s.contains("EINVAL") {
                errno::EINVAL
            } else if s.contains("ENFILE") {
                errno::ENFILE
            } else if s.contains("EMFILE") {
                errno::EMFILE
            } else if s.contains("ENOTTY") {
                errno::ENOTTY
            } else if s.contains("EFBIG") {
                errno::EFBIG
            } else if s.contains("ENOSPC") {
                errno::ENOSPC
            } else if s.contains("ESPIPE") {
                errno::ESPIPE
            } else if s.contains("EROFS") {
                errno::EROFS
            } else if s.contains("EMLINK") {
                errno::EMLINK
            } else if s.contains("ESTRPIPE") {
                // Before EPIPE: "ESTRPIPE" contains "EPIPE".
                errno::ESTRPIPE
            } else if s.contains("EPIPE") {
                errno::EPIPE
            } else if s.contains("EOVERFLOW") {
                errno::EOVERFLOW
            } else if s.contains("ENOPROTOOPT") {
                errno::ENOPROTOOPT
            } else if s.contains("ENOBUFS") {
                errno::ENOBUFS
            } else if s.contains("ETIMEDOUT") {
                errno::ETIMEDOUT
            } else if s.contains("ENOSYS") {
                errno::ENOSYS
            } else if s.contains("EAGAIN") {
                errno::EAGAIN
            } else {
                // Default to EPERM if we don't recognize the string
                errno::EPERM
            }
        }
        AbiError::UnsupportedSyscall(_) => errno::ENOSYS,
        AbiError::PermissionDenied => errno::EPERM,
        AbiError::OutOfMemory => errno::ENOMEM,
        AbiError::OutOfBounds => errno::EFAULT,
        AbiError::UnknownFormat | AbiError::ParseError => errno::ENOEXEC,
    }
}

/// The context passed to an ABI plugin's syscall handler
pub struct SyscallContext<'a> {
    /// The syscall number (RAX on x86_64)
    pub number: u64,
    /// Argument registers (RDI, RSI, RDX, R10, R8, R9 on Linux x86_64)
    pub args: [u64; 6],
    /// Mutable reference to the calling process
    pub process: &'a mut Process,
    /// Return value (set on exit)
    pub retval: u64,
}

impl<'a> SyscallContext<'a> {
    pub fn new(number: u64, args: [u64; 6], process: &'a mut Process) -> Self {
        Self {
            number,
            args,
            process,
            retval: 0,
        }
    }

    pub fn abi_kind(&self) -> crate::process::AbiKind {
        self.process.abi
    }

    /// Returns a decoupled info struct for eBPF tracepoints.
    #[cfg(feature = "ebpf")]
    pub fn info(&self) -> crate::ebpf::attach::SyscallInfo {
        crate::ebpf::attach::SyscallInfo {
            number: self.number,
            args: self.args,
            retval: self.retval,
        }
    }
}

// ── Linux x86_64 syscall numbers ──────────────────────────────────────────────
pub mod nr {
    pub const WRITE: u64 = 1;
    pub const GETPID: u64 = 39;
    pub const EXIT: u64 = 60;
    pub const EXIT_GROUP: u64 = 231;
    pub const KILL: u64 = 62;
    pub const NANOSLEEP: u64 = 35;
    pub const CLOCK_NANOSLEEP: u64 = 230;
    pub const GETPPID: u64 = 110;
    pub const SCHED_YIELD: u64 = 24;
    pub const FORK: u64 = 57;
    pub const EXECVE: u64 = 59;
    pub const WAITPID: u64 = 61; // wait4 in Linux; simplified as waitpid
    pub const MMAP: u64 = 9;
    pub const MUNMAP: u64 = 11;
    pub const NET_NOTIFY: u64 = 500;
    pub const NET_ACK: u64 = 501;

    // ── ZiqaKernel native IPC and SHM syscalls ────────────────────────────────
    /// Create SHM segment: [size] → id
    pub const ZIQA_SHM_CREATE: u64 = 1010;
    /// Attach SHM segment: [id] → addr
    pub const ZIQA_SHM_ATTACH: u64 = 1011;
    /// Create IPC channel: () → id
    pub const ZIQA_IPC_CREATE: u64 = 1020;
    /// Send IPC message: [chan_id, data_ptr, len] → 0 / -errno
    pub const ZIQA_IPC_SEND: u64 = 1021;
    /// Recv IPC message: [chan_id, data_ptr, max_len] → bytes_read / -errno
    pub const ZIQA_IPC_RECV: u64 = 1022;

    // ── ZiqaKernel native hardware access syscalls ────────────────────────────
    /// Read from an I/O port. [port, size] → value
    pub const ZIQA_DEV_PORT_IN: u64 = 1031;
    /// Write to an I/O port. [port, size, value] → 0
    pub const ZIQA_DEV_PORT_OUT: u64 = 1032;
    /// Map a physical device region. [phys_addr, size] → virt_addr
    pub const ZIQA_DEV_MAP: u64 = 1033;
    /// Wait for a device interrupt. [irq] → 0
    pub const ZIQA_DEV_IRQ_WAIT: u64 = 1034;
    /// Find a PCI device.
    /// args: [vendor|0xffff, device|0xffff, class|0xffff, subclass|0xffff]
    /// → packed BDF (bus<<16 | dev<<8 | func) / -ENOENT
    pub const ZIQA_DEV_PCI_FIND: u64 = 1035;
    /// Read a PCI BAR for a packed BDF.
    /// args: [bdf, bar_index] → (is_io<<63 | bar_address) / -errno
    pub const ZIQA_DEV_PCI_BAR: u64 = 1036;
    /// Read PCI interrupt line for a packed BDF.
    /// args: [bdf] → irq line / -errno
    pub const ZIQA_DEV_PCI_IRQ: u64 = 1037;
    /// Translate virtual address to physical address for DMA
    /// args: [virt_addr] → phys_addr / -errno
    pub const ZIQA_DEV_VIRT_TO_PHYS: u64 = 1038;
    /// Get GPU IPC channel ID
    /// args: (none) → channel_id / 0 (no GPU)
    pub const ZIQA_DEV_GET_GPU_CHAN: u64 = 1040;
    /// Force-compress one user page on demand (lifecycle compression probe).
    /// args: [user_addr] → 0 / -errno. Compresses the containing page, marks
    /// its PTE COMPRESSED_BIT with PRESENT cleared; the next access
    /// transparently decompresses via the compressed-page fault handler.
    pub const ZIQA_MEM_COMPRESS_PAGE: u64 = 1050;

    // ── ZiqaKernel native capability syscalls (userspace libposix ABI) ────────
    /// Request a capability for a resource (e.g., File, Network).
    /// args: [resource_kind: u64, path_ptr: u64, path_len: u64, flags: u32] → id / -errno
    pub const ZIQA_CAP_REQUEST: u64 = 1000;
    /// Read from a capability-protected resource.
    /// args: [id: u64, buf_ptr: u64, count: u64, offset: u64] → bytes_read / -errno
    pub const ZIQA_CAP_READ: u64 = 1001;
    /// Write to a capability-protected resource.
    /// args: [id: u64, buf_ptr: u64, count: u64, offset: u64] → bytes_written / -errno
    pub const ZIQA_CAP_WRITE: u64 = 1002;
    /// Close a file capability and release its FD slot.
    /// args: [fd: usize] → 0 / -EBADF
    pub const ZIQA_CAP_CLOSE: u64 = 1003;
    /// Seek within a file capability.
    /// args: [fd: usize, offset: i64, whence: i32] → new_offset / -errno
    pub const ZIQA_CAP_SEEK: u64 = 1004;
    /// Revoke a capability and all its descendants system-wide.
    /// args: [id: u64] → 0 / -errno
    pub const ZIQA_CAP_REVOKE: u64 = 1005;

    // ── ZiqaKernel native signal syscalls (userspace libposix signal ABI) ─────
    /// Install or clear a signal action.
    /// args: [signum: u8, action_kind: u64, handler_ptr: u64, sa_mask: u32]
    ///   action_kind: 0=Default, 1=Ignore, 2=Custom(handler_ptr)
    /// → 0 / -EINVAL
    pub const ZIQA_SIG_SETACTION: u64 = 2000;
    /// Read the calling process's current signal block mask.
    /// args: (none) → mask: u32
    pub const ZIQA_SIG_GETMASK: u64 = 2001;
    /// Write the calling process's signal block mask.
    /// args: [new_mask: u32] → 0
    pub const ZIQA_SIG_SETMASK: u64 = 2002;
    /// Send signal to a process (ZiqaKernel IPC path).
    /// args: [pid: u64, signum: u8] → 0 / -ESRCH / -EINVAL
    pub const ZIQA_SIG_KILL: u64 = 2003;
    /// Suspend the calling process until an unblocked signal is received.
    /// args: (none) → always -EINTR
    pub const ZIQA_SIG_PAUSE: u64 = 2004;
}

/// Error codes (negated errno values)
pub mod errno {
    pub const EPERM: u64 = 1;
    pub const ENOENT: u64 = 2;
    pub const ESRCH: u64 = 3;
    pub const ENOEXEC: u64 = 8;
    pub const EINTR: u64 = 4;
    pub const EIO: u64 = 5;
    pub const ENXIO: u64 = 6;
    pub const E2BIG: u64 = 7;
    pub const ENOMEM: u64 = 12;
    pub const EACCES: u64 = 13;
    pub const EBADF: u64 = 9;
    pub const EFAULT: u64 = 14;
    pub const EBUSY: u64 = 16;
    pub const EEXIST: u64 = 17;
    pub const EXDEV: u64 = 18;
    pub const ENODEV: u64 = 19;
    pub const ENOTDIR: u64 = 20;
    pub const EISDIR: u64 = 21;
    pub const EINVAL: u64 = 22;
    pub const ENFILE: u64 = 23;
    pub const EMFILE: u64 = 24;
    pub const ENOTTY: u64 = 25;
    pub const EFBIG: u64 = 27;
    pub const ENOSPC: u64 = 28;
    pub const ESPIPE: u64 = 29;
    pub const EROFS: u64 = 30;
    pub const EMLINK: u64 = 31;
    pub const EPIPE: u64 = 32;
    pub const EOVERFLOW: u64 = 75;
    pub const EBADFD: u64 = 77;
    pub const ESTRPIPE: u64 = 86;
    pub const ENOPROTOOPT: u64 = 92;
    pub const ENOBUFS: u64 = 105;
    pub const ETIMEDOUT: u64 = 110;
    pub const ENOSYS: u64 = 38;
    pub const ENOTEMPTY: u64 = 39;
    pub const EOPNOTSUPP: u64 = 95;
    pub const EAGAIN: u64 = 11;
    pub const ECHILD: u64 = 10;
}

/// Check if a process has the required capability for a kernel syscall.
/// Returns true if the syscall is allowed, false if denied.
fn check_capability(
    proc: &Process,
    kind: ResourceKind,
    needs_write: bool,
    needs_exec: bool,
) -> bool {
    proc.capabilities
        .has_permission(kind, needs_write, needs_exec)
}

/// Top-level syscall dispatcher
///
/// First tries to handle core kernel syscalls directly.
/// Falls back to the ABI plugin for ABI-specific syscalls.
pub fn dispatch_syscall(
    registry: &crate::abi::AbiRegistry,
    handler: &dyn crate::abi::handler::SyscallHandler,
    ctx: &mut SyscallContext,
) -> Result<u64, crate::abi::AbiError> {
    // ── Axiq-IQ native fast-path (Zero-Copy Pipeline) ─────────────────────────
    // Only for native processes: these numbers collide with Linux x86_64
    // syscalls (202 futex, 204 sched_getaffinity, ...) and must not hijack them.
    let native = ctx.process.abi == crate::process::AbiKind::ZiqaNative;
    match if native { ctx.number } else { u64::MAX } {
        200 => {
            // shm_get(size)
            let size = ctx.args[0] as usize;
            let id = crate::ipc::shm::SHM.lock().create(ctx.process.pid, size)?;
            klog_syscall("shm_get", id as u64);
            return Ok(id as u64);
        }
        201 => {
            // shm_at(id)
            let id = ctx.args[0] as u32;
            let vaddr = crate::ipc::shm::SHM.lock().attach(id, ctx.process.pid)?;
            klog_syscall("shm_at", vaddr);
            return Ok(vaddr);
        }
        202 => {
            // io_uring_setup(size)
            klog_syscall("io_uring_setup", 0);
            return Ok(0);
        }
        203 => {
            // io_uring_submit(entry_ptr): read one user SQE if provided, submit+process.
            let mut uring = crate::io::uring::IoUring::new(ctx.process.pid, 16);
            let entry_ptr = ctx.args[0];
            if entry_ptr != 0 && entry_ptr < crate::memory::USER_ADDR_MAX {
                let nbytes = core::mem::size_of::<crate::io::uring::SqEntry>();
                let mut buf = [0u8; core::mem::size_of::<crate::io::uring::SqEntry>()];
                if crate::abi::usercopy::UserSliceRo::ro(entry_ptr, nbytes)
                    .and_then(|s| s.copy_to_slice(&mut buf))
                    .is_ok()
                {
                    let sqe = unsafe {
                        core::ptr::read_unaligned(buf.as_ptr() as *const crate::io::uring::SqEntry)
                    };
                    let _ = uring.submit(sqe);
                }
            }
            let n = uring.process_requests();
            klog_syscall("io_uring_submit", n as u64);
            return Ok(n as u64);
        }
        204 => {
            // fb_blit(pixels, palette, w, h, dst_x, dst_y) - Doom FB blit (stub)
            let w = ctx.args[2] as u32;
            let h = ctx.args[3] as u32;
            klog_syscall("fb_blit", (w * h) as u64);
            return Ok(0);
        }
        205 => {
            // get_ticks() - Doom ticks
            let ticks = crate::timer::uptime_ms();
            klog_syscall("get_ticks", ticks);
            return Ok(ticks);
        }
        206 => {
            // get_key() - Doom key input (stub)
            klog_syscall("get_key", 0);
            return Ok(0);
        }
        _ => {}
    }

    // ── Core kernel syscalls (ABI-independent) ────────────────────────────────
    match ctx.number {
        nr::GETPID => {
            let pid = ctx.process.pid.0;
            klog_syscall("getpid", pid);
            return Ok(pid);
        }

        nr::GETPPID => {
            // The real parent pid (Process.parent); 0 for the boot process,
            // which Linux reports as init's childless case.
            return Ok(ctx.process.parent);
        }

        nr::EXIT | nr::EXIT_GROUP => {
            let code = ctx.args[0] as i64;
            klog_syscall("exit", code as u64);
            ctx.process.exit(code);
            // Stubs detect Exited and schedule away. SIGCHLD/join_waiters:
            // delivered by scheduler paths that can run without holding
            // the current process lock (see scheduler::exit_process).
            return Ok(0);
        }

        nr::KILL => {
            let target_pid = ctx.args[0];
            let signum = ctx.args[1] as u8;
            let ok = handler.kill(target_pid, signum);
            klog_syscall("kill", target_pid);
            if ok {
                return Ok(0);
            }
            return Err(crate::abi::AbiError::Other("ESRCH: no such process"));
        }

        nr::NANOSLEEP | nr::CLOCK_NANOSLEEP => {
            // Delegate to the Linux ABI handler: on this ABI `arg0` is a
            // `*timespec`, not a millisecond count, and the sleep must yield
            // the CPU or a blocking client waits forever.
            if let Some(result) = crate::abi::linux::time::handle(ctx) {
                return result;
            }
            // Non-Linux ABI: treat arg0 as milliseconds.
            let ms = ctx.args[0];
            let pid = ctx.process.pid;
            klog_syscall("nanosleep", ms);
            crate::timer::sleep_ms(pid, ms);
            crate::process::scheduler::SCHEDULER.schedule();
            return Ok(0);
        }

        nr::SCHED_YIELD => {
            // This arm runs before the ABI plugin for every ABI, so the
            // Linux sys_sched_yield is unreachable — the yield must happen
            // here or sched_yield(2) never switches.
            crate::process::scheduler::SCHEDULER.schedule();
            return Ok(0);
        }

        nr::FORK => {
            // Check ProcessCreate capability before forking
            if !check_capability(ctx.process, ResourceKind::ProcessCreate, false, false) {
                return Err(crate::abi::AbiError::Other(
                    "EPERM: no process creation capability",
                ));
            }
            // Clone the current process; child gets pid, parent gets child pid
            let parent_pid = ctx.process.pid.0;
            let child = handler.fork(parent_pid);
            klog_syscall("fork", child.unwrap_or(u64::MAX));
            match child {
                Some(child_pid) => return Ok(child_pid), // parent sees child pid
                None => return Err(crate::abi::AbiError::Other("fork: out of slots")),
            }
        }

        nr::WAITPID => {
            // wait4(pid, status, options, rusage) — blocks until a child
            // exits; WNOHANG (options & 1) returns 0 while children run.
            let child_arg = ctx.args[0] as i64;
            let options = ctx.args[2] as i32;
            let parent_pid = ctx.process.pid;
            match crate::process::scheduler::SCHEDULER
                .waitpid_blocking(parent_pid, child_arg, options)
            {
                Some((pid, code)) => {
                    if ctx.args[1] != 0 {
                        // wait status: exit code in bits 8..15, or a signal
                        // death in bits 0..7 so WIFSIGNALED/WTERMSIG work.
                        let status = crate::abi::encode_wait_status(code);
                        let _ = UserSliceWo::wo(ctx.args[1], 4)
                            .and_then(|s| s.copy_from_slice(&status.to_ne_bytes()));
                    }
                    return Ok(pid.0);
                }
                None => {
                    if options & 1 != 0
                        && crate::process::scheduler::SCHEDULER.has_child(parent_pid, child_arg)
                    {
                        return Ok(0); // WNOHANG: children still running
                    }
                    return Ok(-(errno::ECHILD as i64) as u64);
                }
            }
        }

        nr::EXECVE => {
            // NOTE: This core arm intentionally shadows linux::sys_execve for
            // nr 59. Delegating to the Linux plugin changed load/env layout
            // enough to USER-FAULT wterm inside libexpat; keep the proven
            // core path and log here so the wterm child shell is visible.
            crate::println!(
                "[execve] enter pid={} path_ptr={:#x} argv={:#x} envp={:#x}",
                ctx.process.pid.0,
                ctx.args[0],
                ctx.args[1],
                ctx.args[2]
            );
            if !check_capability(ctx.process, ResourceKind::ProcessCreate, false, false) {
                crate::println!("[execve] EPERM ProcessCreate pid={}", ctx.process.pid.0);
                return Err(crate::abi::AbiError::Other(
                    "EPERM: no process creation capability",
                ));
            }
            // Reading the executable image uses the unchecked VFS path, so the
            // File read right must be enforced here at the syscall boundary.
            if !check_capability(ctx.process, ResourceKind::File, false, false) {
                crate::println!("[execve] EPERM File pid={}", ctx.process.pid.0);
                return Err(crate::abi::AbiError::Other(
                    "EPERM: no file read capability",
                ));
            }

            let path_vec = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
                .map_err(|_| AbiError::Other("EFAULT"))?;
            if path_vec.is_empty() {
                crate::println!("[execve] ENOENT empty path pid={}", ctx.process.pid.0);
                return Ok(-(errno::ENOENT as i64) as u64);
            }
            let path_raw = core::str::from_utf8(&path_vec).unwrap_or("");
            // Match open()'s FHS→FAT map. Panel launchers exec
            // `/usr/local/bin/weston-terminal` while the binary lives at
            // `/fat/usr/local/bin/...` — without this, clicks get ENOENT.
            let path_mapped;
            let path_str: &str = if let Some(rest) = path_raw
                .strip_prefix("/usr/")
                .or_else(|| path_raw.strip_prefix("/etc/"))
                .or_else(|| path_raw.strip_prefix("/var/"))
            {
                let prefix = &path_raw[1..5]; // "usr/", "etc/", "var/"
                path_mapped = alloc::format!("/fat/{}{}", prefix, rest);
                path_mapped.as_str()
            } else {
                path_raw
            };
            crate::println!("[execve] path pid={} path={}", ctx.process.pid.0, path_str);

            let argv_vec =
                crate::abi::usercopy::read_user_str_vector(ctx.args[1]).map_err(|_| {
                    crate::println!(
                        "[execve] EFAULT argv pid={} path={}",
                        ctx.process.pid.0,
                        path_str
                    );
                    AbiError::Other("EFAULT")
                })?;
            let envp_vec =
                crate::abi::usercopy::read_user_str_vector(ctx.args[2]).map_err(|_| {
                    crate::println!(
                        "[execve] EFAULT envp pid={} path={}",
                        ctx.process.pid.0,
                        path_str
                    );
                    AbiError::Other("EFAULT")
                })?;
            crate::println!(
                "[execve] args pid={} argv={} envp={}",
                ctx.process.pid.0,
                argv_vec.len(),
                envp_vec.len()
            );

            klog_syscall("execve", ctx.args[0]);

            let buf = match crate::fs::vfs::VFS.read().read_raw_all(path_str) {
                Ok(b) if !b.is_empty() => b,
                Ok(_) => {
                    crate::println!(
                        "[execve] ENOEXEC empty pid={} path={}",
                        ctx.process.pid.0,
                        path_str
                    );
                    return Ok(-(errno::ENOENT as i64) as u64);
                }
                Err(e) => {
                    crate::println!(
                        "[execve] read fail pid={} path={} err={:?}",
                        ctx.process.pid.0,
                        path_str,
                        e
                    );
                    return Ok(-(errno::ENOENT as i64) as u64);
                }
            };

            let mut argv_refs: alloc::vec::Vec<&[u8]> =
                argv_vec.iter().map(|a| a.as_slice()).collect();
            if argv_refs.is_empty() {
                argv_refs.push(path_vec.as_slice());
            }
            let envp_refs: alloc::vec::Vec<&[u8]> = envp_vec.iter().map(|a| a.as_slice()).collect();

            let pid = ctx.process.pid;
            crate::println!("[execve] pid={} path={}", pid.0, path_str);
            return match crate::process::scheduler::exec_process(
                pid, path_str, &buf, &argv_refs, &envp_refs,
            ) {
                Ok(()) => {
                    crate::println!("[execve] ok pid={} path={}", pid.0, path_str);
                    Ok(0)
                }
                Err(e) => {
                    crate::println!("[execve] fail pid={} path={} err={}", pid.0, path_str, e);
                    Ok(-(errno::ENOENT as i64) as u64)
                }
            };
        }

        // MMAP/MUNMAP are handled by the ABI plugins (linux::memory), which
        // also unmap the underlying page-table pages. A core-level arm here
        // would shadow them and leak the PTE mappings.
        nr::NET_NOTIFY => {
            if !check_capability(ctx.process, ResourceKind::DeviceIo, true, false) {
                return Err(crate::abi::AbiError::Other("EPERM: no DeviceIo capability"));
            }
            #[cfg(feature = "net")]
            {
                let queue_index = ctx.args[0] as u16;
                if let Some(net) = crate::drivers::virtio_net::VIRTIO_NET.lock().as_mut() {
                    use x86_64::instructions::port::Port;
                    unsafe {
                        Port::<u16>::new(net.io_base + 0x10).write(queue_index);
                    }
                }
            }
            return Ok(0);
        }
        nr::NET_ACK => {
            if !check_capability(ctx.process, ResourceKind::DeviceIo, true, false) {
                return Err(crate::abi::AbiError::Other("EPERM: no DeviceIo capability"));
            }
            #[cfg(feature = "net")]
            {
                if let Some(net) = crate::drivers::virtio_net::VIRTIO_NET.lock().as_mut() {
                    use x86_64::instructions::port::Port;
                    unsafe {
                        Port::<u8>::new(net.io_base + 0x14).read();
                    }
                }
            }
            return Ok(0);
        }
        _ => {}
    }

    // ── ZiqaKernel native capability/signal syscalls ──────────────────────────
    // These are ABI-independent (not Linux-specific) and sit above the plugin
    // layer so that libposix can call them regardless of process ABI kind.
    match ctx.number {
        nr::ZIQA_CAP_REQUEST => return ziqa_cap_request(ctx),
        nr::ZIQA_CAP_READ => return ziqa_cap_read(ctx),
        nr::ZIQA_CAP_WRITE => return ziqa_cap_write(ctx),
        nr::ZIQA_CAP_CLOSE => return ziqa_cap_close(ctx),
        nr::ZIQA_CAP_SEEK => return ziqa_cap_seek(ctx),
        nr::ZIQA_CAP_REVOKE => return ziqa_cap_revoke(ctx),
        nr::ZIQA_SIG_SETACTION => return ziqa_sig_setaction(ctx),
        nr::ZIQA_SIG_GETMASK => return ziqa_sig_getmask(ctx),
        nr::ZIQA_SIG_SETMASK => return ziqa_sig_setmask(ctx),
        nr::ZIQA_SIG_KILL => return ziqa_sig_kill(ctx),
        nr::ZIQA_SIG_PAUSE => return ziqa_sig_pause(ctx),

        // ── Hardware access handlers ──
        nr::ZIQA_DEV_PORT_IN => return ziqa_dev_port_in(ctx),
        nr::ZIQA_DEV_VIRT_TO_PHYS => return ziqa_dev_virt_to_phys(ctx),
        nr::ZIQA_DEV_PORT_OUT => return ziqa_dev_port_out(ctx),
        nr::ZIQA_DEV_MAP => return ziqa_dev_map(ctx),
        nr::ZIQA_DEV_IRQ_WAIT => return ziqa_dev_irq_wait(ctx),
        nr::ZIQA_DEV_GET_GPU_CHAN => {
            let guard = crate::drivers::virtio_gpu::GPU_IPC_CHANNEL.lock();
            return match guard.as_ref() {
                Some(id) => Ok(*id as u64),
                None => Ok(0),
            };
        }
        nr::ZIQA_DEV_PCI_FIND => return ziqa_dev_pci_find(ctx),
        nr::ZIQA_DEV_PCI_BAR => return ziqa_dev_pci_bar(ctx),
        nr::ZIQA_DEV_PCI_IRQ => return ziqa_dev_pci_irq(ctx),
        nr::ZIQA_MEM_COMPRESS_PAGE => return ziqa_mem_compress_page(ctx),

        // ── SHM / IPC handlers ──
        nr::ZIQA_SHM_CREATE => {
            let size = ctx.args[0] as usize;
            if size == 0 || size > 16 * 1024 * 1024 {
                return Ok(-(errno::EINVAL as i64) as u64);
            }
            let pid = ctx.process.pid;
            match crate::ipc::shm::SHM.lock().create(pid, size) {
                Ok(id) => return Ok(id as u64),
                Err(e) => return Err(e),
            }
        }
        nr::ZIQA_SHM_ATTACH => {
            let id = ctx.args[0] as u32;
            let pid = ctx.process.pid;
            match crate::ipc::shm::SHM.lock().attach(id, pid) {
                Ok(addr) => return Ok(addr),
                Err(_) => return Ok(-(errno::EINVAL as i64) as u64),
            }
        }
        nr::ZIQA_IPC_CREATE => match crate::ipc::create_channel() {
            Some(id) => return Ok(id as u64),
            None => return Ok(-(errno::ENOSYS as i64) as u64),
        },
        nr::ZIQA_IPC_SEND => {
            let chan_id = ctx.args[0] as u32;
            let len = ctx.args[2] as usize;
            let sender = ctx.process.pid;

            if len > crate::ipc::MSG_MAX {
                return Ok(-(errno::EINVAL as i64) as u64);
            }

            let mut tmp = [0u8; crate::ipc::MSG_MAX];
            UserSliceRo::ro(ctx.args[1], len)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_to_slice(&mut tmp[..len])
                .map_err(|_| AbiError::Other("EFAULT"))?;

            match crate::ipc::send(chan_id, sender, &tmp[..len]) {
                Ok(_) => return Ok(0),
                Err(_) => return Ok(-(errno::EINVAL as i64) as u64),
            }
        }
        nr::ZIQA_IPC_RECV => {
            let chan_id = ctx.args[0] as u32;
            let max_len = ctx.args[2] as usize;

            match crate::ipc::recv(chan_id) {
                Ok(msg) => {
                    let copy_len = msg.len.min(max_len);
                    if copy_len > 0 {
                        UserSliceWo::wo(ctx.args[1], copy_len)
                            .map_err(|_| AbiError::Other("EFAULT"))?
                            .copy_from_slice(&msg.data[..copy_len])
                            .map_err(|_| AbiError::Other("EFAULT"))?;
                    }
                    return Ok(copy_len as u64);
                }
                Err(_) => return Ok(-(errno::EINVAL as i64) as u64),
            }
        }
        _ => {}
    }

    // ── ABI-specific syscalls ─────────────────────────────────────────────────
    let kind = ctx.abi_kind();
    match registry.get(kind) {
        Some(plugin) => plugin.handle_syscall(handler, ctx),
        None => Err(crate::abi::AbiError::UnsupportedSyscall(ctx.number)),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// ZiqaKernel Native Syscall Implementations
// ─────────────────────────────────────────────────────────────────────────────

/// ZIQA_CAP_CLOSE (1003) — close a file descriptor.
///
/// args[0] = fd (usize)
/// Returns 0 on success, -EBADF if fd is not open, -EPERM if fd is 0/1/2.
fn ziqa_cap_close(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    let fd = ctx.args[0] as usize;
    // Refuse to close stdin/stdout/stderr via this path — use dup2 to redirect.
    if fd < 3 {
        klog_syscall("ziqa_cap_close", fd as u64);
        return Ok((-1_i64) as u64); // -EPERM
    }

    if let Some(handle) = ctx.process.get_vfs_handle(fd) {
        let _ = crate::fs::vfs::VFS.read().close_handle(&handle);
    }

    let ok = ctx.process.fds.close(fd);
    klog_syscall("ziqa_cap_close", fd as u64);
    if ok {
        Ok(0)
    } else {
        Ok((-9_i64) as u64) // -EBADF
    }
}

/// ZIQA_CAP_SEEK (1004) — reposition file offset.
///
/// args[0] = fd (usize)
/// args[1] = offset (i64, sign-extended)
/// args[2] = whence: 0=SEEK_SET, 1=SEEK_CUR, 2=SEEK_END
/// Returns new offset / -EBADF / -EINVAL / -ESPIPE
fn ziqa_cap_seek(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::process::FdTarget;
    let fd = ctx.args[0] as usize;
    let offset = ctx.args[1] as i64;
    let whence = ctx.args[2] as i32;

    let mut desc = match ctx.process.fds.get_mut(fd) {
        Some(d) => d,
        None => return Ok((-9_i64) as u64), // -EBADF
    };

    // Only regular file FDs support seeking.
    let is_file = matches!(desc.target, FdTarget::File(_));
    if !is_file {
        return Ok((-29_i64) as u64); // -ESPIPE
    }

    // To get the file size for SEEK_END we'd need a VFS stat; for now we
    // cap SEEK_END at current offset (conservative — avoids unsound reads).
    let current = desc.offset as i64;
    let new_offset: i64 = match whence {
        0 => offset,                         // SEEK_SET
        1 => current.saturating_add(offset), // SEEK_CUR
        2 => current,                        // SEEK_END — clamp to current until VFS stat
        _ => return Ok((-22_i64) as u64),    // -EINVAL
    };

    if new_offset < 0 {
        return Ok((-22_i64) as u64); // -EINVAL: negative file position
    }

    desc.offset = new_offset as usize;
    klog_syscall("ziqa_cap_seek", new_offset as u64);
    Ok(new_offset as u64)
}

/// ZIQA_CAP_REVOKE (1005) — revoke a capability and all its system-wide descendants.
///
/// args[0] = id (u64)
/// Returns 0 on success, -EPERM if the process does not hold the capability.
fn ziqa_cap_revoke(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::capability::{CapabilityId, CapabilitySpace};
    let id = CapabilityId(ctx.args[0]);

    // Safety check: The calling process must own the capability to revoke it.
    if ctx.process.capabilities.lookup(id).is_some() {
        CapabilitySpace::revoke_global(id);
        klog_syscall("ziqa_cap_revoke", id.0);
        Ok(0)
    } else {
        Ok((-1_i64) as u64) // -EPERM
    }
}

/// ZIQA_SIG_SETACTION (2000) — install a signal action.
///
/// args[0] = signum (u8)
/// args[1] = action_kind: 0=Default, 1=Ignore, 2=Custom
/// args[2] = handler_ptr (u64, used only when action_kind == 2)
/// args[3] = sa_mask (u32) — signals to block during handler (stored for reference)
/// Returns 0 on success, -EINVAL on bad signum or attempt to catch SIGKILL/SIGSTOP.
fn ziqa_sig_setaction(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::process::signal::{SignalAction, sig};
    let signum = ctx.args[0] as u8;
    let action_kind = ctx.args[1];
    let handler_ptr = ctx.args[2];

    if signum == 0 || signum > sig::MAX {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    // SIGKILL (9) and SIGSTOP (19) cannot be caught or ignored.
    if signum == sig::SIGKILL || signum == sig::SIGSTOP {
        return Ok((-22_i64) as u64); // -EINVAL
    }

    let action = match action_kind {
        0 => SignalAction::Default,
        1 => SignalAction::Ignore,
        2 => SignalAction::Handler(handler_ptr),
        _ => return Ok((-22_i64) as u64), // -EINVAL
    };

    let ok = ctx.process.signals.set_action(signum, action);
    klog_syscall("ziqa_sig_setaction", signum as u64);
    if ok { Ok(0) } else { Ok((-22_i64) as u64) }
}

/// ZIQA_SIG_GETMASK (2001) — read the calling process's signal block mask.
///
/// Returns the current blocked mask as u32 (bit N = signal N+1 is blocked).
fn ziqa_sig_getmask(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    let mask = ctx.process.signals.blocked as u64;
    klog_syscall("ziqa_sig_getmask", mask);
    Ok(mask)
}

/// ZIQA_SIG_SETMASK (2002) — overwrite the signal block mask.
///
/// args[0] = new_mask (u32)
/// SIGKILL and SIGSTOP bits are always cleared (unblockable).
/// Returns 0.
fn ziqa_sig_setmask(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::process::signal::sig;
    let mut new_mask = ctx.args[0] as u32;
    // Force-clear unblockable signals.
    new_mask &= !((1u32 << (sig::SIGKILL - 1)) | (1u32 << (sig::SIGSTOP - 1)));
    ctx.process.signals.blocked = new_mask;
    klog_syscall("ziqa_sig_setmask", new_mask as u64);
    Ok(0)
}

/// ZIQA_SIG_KILL (2003) — IPC-native signal delivery.
///
/// args[0] = target_pid (u64); if 0, send to calling process.
/// args[1] = signum (u8)
/// Returns 0 / -ESRCH / -EINVAL
fn ziqa_sig_kill(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::process::signal::sig;
    let pid_arg = ctx.args[0];
    let signum = ctx.args[1] as u8;

    if signum > sig::MAX {
        return Ok((-22_i64) as u64); // -EINVAL
    }

    // pid 0 means "send to self".
    let target = if pid_arg == 0 {
        ctx.process.pid
    } else {
        crate::process::Pid(pid_arg)
    };

    // Self-signal: modify directly without scheduler lock.
    if target == ctx.process.pid {
        ctx.process.signals.send(signum);
        klog_syscall("ziqa_sig_kill(self)", signum as u64);
        return Ok(0);
    }

    // Remote signal: go through the scheduler.
    let ok = crate::process::scheduler::SCHEDULER.send_signal(target, signum);
    klog_syscall("ziqa_sig_kill", target.0);
    if ok {
        Ok(0)
    } else {
        Ok((-3_i64) as u64) // -ESRCH
    }
}

/// ZIQA_SIG_PAUSE (2004) — suspend until an unblocked signal is delivered.
///
/// Transitions the process to Blocked.  The scheduler will unblock it
/// when `deliver_signals()` detects a pending unblocked signal.
/// Always returns -EINTR (POSIX: pause only returns on signal delivery).
fn ziqa_sig_pause(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    // Only block if there is no already-pending unblocked signal.
    if !ctx.process.signals.has_pending() {
        ctx.process.state = crate::process::ProcessState::Blocked;
        klog_syscall("ziqa_sig_pause", ctx.process.pid.0);
    }
    // POSIX: pause() always returns -1/EINTR.
    Ok((-4_i64) as u64) // -EINTR
}

/// ZIQA_DEV_PORT_IN (1031) — Read from an I/O port.
///
/// ponytail: only the kernel init process (PID 0) may access the full I/O
/// port space. Userspace drivers with DeviceIo get nothing — they must use
/// PCI BAR mapping (ziqa_dev_map) instead. This prevents a compromised
/// userspace process from resetting the PCI bus, disk controller, etc.
fn ziqa_dev_port_in(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    let port = ctx.args[0] as u16;
    let size = ctx.args[1];

    // Whitelist: only kernel init (PID 0) can do raw port I/O.
    let is_kernel_init = ctx.process.pid.0 == 0;
    if !is_kernel_init {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    use x86_64::instructions::port::Port;
    let val = match size {
        1 => unsafe { Port::<u8>::new(port).read() as u64 },
        2 => unsafe { Port::<u16>::new(port).read() as u64 },
        4 => unsafe { Port::<u32>::new(port).read() as u64 },
        _ => return Ok(-(errno::EINVAL as i64) as u64),
    };
    Ok(val)
}

/// ZIQA_DEV_PORT_OUT (1032) — Write to an I/O port.
fn ziqa_dev_port_out(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, true, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    let port = ctx.args[0] as u16;
    let size = ctx.args[1];
    let val = ctx.args[2];

    // Whitelist: only kernel init (PID 0) can do raw port I/O.
    let is_kernel_init = ctx.process.pid.0 == 0;
    if !is_kernel_init {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    use x86_64::instructions::port::Port;
    match size {
        1 => unsafe { Port::<u8>::new(port).write(val as u8) },
        2 => unsafe { Port::<u16>::new(port).write(val as u16) },
        4 => unsafe { Port::<u32>::new(port).write(val as u32) },
        _ => return Ok(-(errno::EINVAL as i64) as u64),
    };
    Ok(0)
}

/// ZIQA_DEV_MAP (1033) — Map a physical device region.
fn ziqa_dev_map(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, true, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    let phys_addr = ctx.args[0];
    let size = ctx.args[1] as usize;

    // Align to 4KB
    let phys_start = phys_addr & !0xFFF;
    let phys_end = (phys_addr + size as u64 + 0xFFF) & !0xFFF;
    let aligned_size = (phys_end - phys_start) as usize;

    // ponytail: only allow mapping device MMIO regions, not kernel RAM.
    // PCI MMIO typically lives at phys >= 2GB. Reject anything below 1MB
    // (legacy ISA/BIOS) and anything in the low RAM range.
    const MIN_PHYS_MMIO: u64 = 0x1_0000_0000; // 4GB — typical PCI MMIO base
    if phys_start < MIN_PHYS_MMIO {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    // Also cap the total mappable region to 16MB to prevent exhaustion.
    const MAX_PHYS_MAP: usize = 16 * 1024 * 1024;
    if aligned_size > MAX_PHYS_MAP {
        return Ok(-(errno::EINVAL as i64) as u64);
    }

    // Find virtual slot (reuse mmap bump)
    let virt_start = (ctx.process.mmap_bump + 0xFFF) & !0xFFF;
    ctx.process.mmap_bump = virt_start + aligned_size as u64;

    use x86_64::{
        PhysAddr, VirtAddr,
        structures::paging::{Mapper, Page, PageTableFlags, PhysFrame},
    };

    let mut mapper = unsafe { crate::memory::paging::current_mapper() };
    let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
    let fa = fa_guard
        .as_mut()
        .ok_or(crate::abi::AbiError::Other("Frame allocator missing"))?;

    // NO_CACHE is important for MMIO to avoid caching device memory
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_CACHE;

    for offset in (0..aligned_size).step_by(4096) {
        let page: Page<x86_64::structures::paging::Size4KiB> =
            Page::containing_address(VirtAddr::new(virt_start + offset as u64));
        let frame = PhysFrame::containing_address(PhysAddr::new(phys_start + offset as u64));
        unsafe {
            mapper
                .map_to(page, frame, flags, fa)
                .map_err(|_| crate::abi::AbiError::Other("Map failed"))?
                .flush();
        }
    }

    // Register region in process for tracking
    ctx.process
        .add_region(Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(virt_start),
            size: aligned_size,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        }));

    klog_syscall("ziqa_dev_map", virt_start);
    Ok(virt_start)
}

/// ZIQA_DEV_IRQ_WAIT (1034) — Wait for a device interrupt.
fn ziqa_dev_irq_wait(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    let irq = ctx.args[0] as u8;

    // Register waiter in the interrupt module
    crate::arch::x86_64::interrupts::IRQ_WAITERS
        .lock()
        .insert(irq, ctx.process.pid);

    // Block the process until notified
    ctx.process.state = ProcessState::Blocked;

    klog_syscall("ziqa_dev_irq_wait", irq as u64);
    Ok(0)
}

fn pack_pci_bdf(bus: u8, dev: u8, func: u8) -> u64 {
    ((bus as u64) << 16) | ((dev as u64) << 8) | func as u64
}

fn unpack_pci_bdf(bdf: u64) -> (u8, u8, u8) {
    (
        ((bdf >> 16) & 0xFF) as u8,
        ((bdf >> 8) & 0xFF) as u8,
        (bdf & 0xFF) as u8,
    )
}

fn pci_matches(value: u16, requested: u64) -> bool {
    requested == 0xFFFF || value == requested as u16
}

fn pci_class_matches(value: u8, requested: u64) -> bool {
    requested == 0xFFFF || value == requested as u8
}

/// ZIQA_DEV_PCI_FIND (1035) — Locate a PCI device for a userspace driver.
fn ziqa_dev_pci_find(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    let vendor = ctx.args[0];
    let device = ctx.args[1];
    let class = ctx.args[2];
    let subclass = ctx.args[3];

    let devices = crate::drivers::pci::PCI_DEVICES.lock();
    for dev in devices.iter() {
        if pci_matches(dev.vendor_id, vendor)
            && pci_matches(dev.device_id, device)
            && pci_class_matches(dev.class, class)
            && pci_class_matches(dev.subclass, subclass)
        {
            let bdf = pack_pci_bdf(dev.bus, dev.dev, dev.func);
            klog_syscall("ziqa_dev_pci_find", bdf);
            return Ok(bdf);
        }
    }

    Ok(-(errno::ENOENT as i64) as u64)
}

fn find_pci_by_bdf(bdf: u64) -> Option<crate::drivers::pci::PciDevice> {
    let (bus, dev, func) = unpack_pci_bdf(bdf);
    crate::drivers::pci::PCI_DEVICES
        .lock()
        .iter()
        .find(|pci| pci.bus == bus && pci.dev == dev && pci.func == func)
        .cloned()
}

/// ZIQA_DEV_VIRT_TO_PHYS (1038) — Return the physical address for a virtual address.
fn ziqa_dev_virt_to_phys(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    let virt = ctx.args[0];
    let mapper = crate::memory::paging::KERNEL_MAPPER.lock();
    if let Some(m) = mapper.as_ref() {
        use x86_64::VirtAddr;
        if let Some(phys) = m.translate_addr(VirtAddr::new(virt)) {
            return Ok(phys.as_u64());
        }
    }
    Ok(-(errno::EFAULT as i64) as u64)
}
/// ZIQA_DEV_PCI_BAR (1036) — Return BAR address and type for a userspace driver.
fn ziqa_dev_pci_bar(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    let bdf = ctx.args[0];
    let index = ctx.args[1] as usize;
    if index >= 6 {
        return Ok(-(errno::EINVAL as i64) as u64);
    }

    let dev = match find_pci_by_bdf(bdf) {
        Some(dev) => dev,
        None => return Ok(-(errno::ENOENT as i64) as u64),
    };
    let raw = dev.bars[index];
    if raw == 0 {
        return Ok(-(errno::ENOENT as i64) as u64);
    }
    let (addr, is_io) = crate::drivers::pci::bar_address(raw);
    let encoded = addr | if is_io { 1 << 63 } else { 0 };
    klog_syscall("ziqa_dev_pci_bar", encoded);
    Ok(encoded)
}

/// ZIQA_DEV_PCI_IRQ (1037) — Return the legacy interrupt line for a PCI device.
fn ziqa_dev_pci_irq(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    if !check_capability(ctx.process, ResourceKind::DeviceIo, false, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    let dev = match find_pci_by_bdf(ctx.args[0]) {
        Some(dev) => dev,
        None => return Ok(-(errno::ENOENT as i64) as u64),
    };
    if dev.interrupt_line == 0 || dev.interrupt_line == 0xFF {
        return Ok(-(errno::ENOENT as i64) as u64);
    }
    klog_syscall("ziqa_dev_pci_irq", dev.interrupt_line as u64);
    Ok(dev.interrupt_line as u64)
}

/// ZIQA_MEM_COMPRESS_PAGE (1050) — force-compress one user page on demand.
///
/// Mirrors the compression daemon's per-page sequence (read content, classify,
/// compress, store keyed by this address space, clear PRESENT + set
/// COMPRESSED_BIT, TLB flush) but for a single page chosen by the caller, so
/// the lifecycle compression probe is deterministic instead of waiting for the
/// daemon's scan. The physical frame is deliberately not freed (the frame
/// allocator is bump-only; the daemon leaks it the same way).
fn ziqa_mem_compress_page(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    use crate::memory::compression::fault::COMPRESSED_BIT;
    use crate::memory::compression::{COMPRESSION_ENGINE, PAGE_STORE, classifier};
    use x86_64::VirtAddr;
    use x86_64::structures::paging::PageTableFlags;

    let page_addr = VirtAddr::new(ctx.args[0] & !((crate::memory::PAGE_SIZE as u64) - 1));
    if !crate::memory::verify_user_region(page_addr.as_u64(), crate::memory::PAGE_SIZE) {
        return Ok(-(errno::EINVAL as i64) as u64);
    }

    // The syscall runs with the calling process's CR3 active, so walking CR3
    // resolves this process's page table (shared kernel half included).
    let entry = match crate::memory::paging::get_leaf_entry_mut(page_addr) {
        Some(e) => e,
        None => return Ok(-(errno::EINVAL as i64) as u64),
    };
    let flags = entry.flags();
    if !flags.contains(PageTableFlags::PRESENT) || flags.contains(COMPRESSED_BIT) {
        return Ok(-(errno::EINVAL as i64) as u64);
    }
    // Never compress kernel mappings. The kernel heap sits below the nominal
    // user limit (0x4444_...), so without this a process could mark a kernel
    // PTE compressed and corrupt the kernel on the next access.
    if !flags.contains(PageTableFlags::USER_ACCESSIBLE) {
        return Ok(-(errno::EINVAL as i64) as u64);
    }

    let phys_addr = entry.addr();
    let virt = crate::memory::paging::phys_offset() + phys_addr.as_u64();
    let page_data =
        unsafe { core::slice::from_raw_parts(virt.as_ptr::<u8>(), crate::memory::PAGE_SIZE) };
    let classification = classifier::classify(page_data);
    if !classification.should_compress {
        return Ok(-(errno::ENOSPC as i64) as u64); // incompressible content
    }
    let compressed = match COMPRESSION_ENGINE.compress(page_data) {
        Some(c) => c,
        None => return Ok(-(errno::ENOSPC as i64) as u64),
    };
    let space = ctx
        .process
        .page_table_frame
        .map(|f| f.start_address().as_u64())
        .unwrap_or_else(|| crate::memory::compression::store::current_space());
    if !PAGE_STORE.store_in(
        space,
        page_addr,
        &compressed,
        classification.recommended_tier,
    ) {
        return Ok(-(errno::ENOMEM as i64) as u64);
    }

    let mut new_flags = flags;
    new_flags.remove(PageTableFlags::PRESENT);
    new_flags.insert(COMPRESSED_BIT);
    entry.set_addr(phys_addr, new_flags);
    crate::memory::paging::smp_tlb_flush(page_addr);
    klog_syscall("ziqa_mem_compress_page", page_addr.as_u64());
    Ok(0)
}

#[inline(always)]
fn klog_syscall(name: &'static str, val: u64) {
    crate::klog!(crate::klog::Level::Debug, "syscall {} -> {}", name, val);
}

// ── New Capability Handlers for libposix ──────────────────────────────────────

fn ziqa_cap_request(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    let kind_val = ctx.args[0];
    let path_ptr = ctx.args[1] as *const u8;
    let path_len = ctx.args[2] as usize;
    if path_len > 4096 {
        return Ok(-(errno::EINVAL as i64) as u64);
    }
    let flags = ctx.args[3] as u32;
    let kind = match kind_val {
        1 => ResourceKind::File,
        _ => return Ok(-(errno::EINVAL as i64) as u64),
    };
    // O_WRONLY=1, O_RDWR=2. A caller without the matching File capability
    // must not be able to mint an fd (and a capability for it) via this
    // syscall. The check result was previously discarded entirely.
    let needs_write = (flags & 0x3) != 0;
    if !check_capability(ctx.process, kind, needs_write, false) {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    // Read path from userspace
    let user = UserSliceRo::ro(path_ptr as u64, path_len)
        .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_request path"))?;
    let mut tmp = alloc::vec![0u8; path_len];
    user.copy_to_slice(&mut tmp)
        .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_request path"))?;

    let path_str =
        core::str::from_utf8(&tmp).map_err(|_| crate::abi::AbiError::Other("Invalid UTF-8"))?;

    // Handle special stdio paths
    if path_str == "stdin" {
        let id = ctx
            .process
            .capabilities
            .grant(kind, Permissions::read_only(), 0, None)
            .ok_or(crate::abi::AbiError::Other("Cap space full"))?;
        klog_syscall("ziqa_cap_request(stdin)", id.0);
        return Ok(id.0);
    }
    if path_str == "stdout" {
        let id = ctx
            .process
            .capabilities
            .grant(kind, Permissions::read_write(), 1, None)
            .ok_or(crate::abi::AbiError::Other("Cap space full"))?;
        klog_syscall("ziqa_cap_request(stdout)", id.0);
        return Ok(id.0);
    }
    if path_str == "stderr" {
        let id = ctx
            .process
            .capabilities
            .grant(kind, Permissions::read_write(), 2, None)
            .ok_or(crate::abi::AbiError::Other("Cap space full"))?;
        klog_syscall("ziqa_cap_request(stderr)", id.0);
        return Ok(id.0);
    }

    // Open path via unified VFS (supports both files and schemes).
    // The caller's File capability was enforced above.
    // Scoped: this read guard must not outlive the call. Leaving it live for
    // the whole match (as a bare temporary does) leaks a reader when the arm
    // returns, and spin::RwLock readers starve every later writer forever.
    let handle_result = {
        let vfs = crate::fs::vfs::VFS.read();
        vfs.open(path_str, flags as usize)
    };
    let handle = match handle_result {
        Ok(h) => h,
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            return Ok((errno as i64).wrapping_neg() as u64);
        }
    };

    // Allocate the FD based on the opened VfsHandle type
    let fd = match handle {
        crate::fs::vfs::VfsHandle::File(_) => {
            ctx.process.fds.alloc_file(path_str.as_bytes(), flags)
        }
        crate::fs::vfs::VfsHandle::Scheme {
            scheme: _,
            handle_id,
        } => ctx
            .process
            .fds
            .alloc_scheme(path_str.as_bytes(), flags, handle_id),
    };

    match fd {
        Some(fd_num) => {
            // Grant exactly the rights the open asked for; a read-only fd
            // must not carry a write-capable token.
            let perms = if needs_write {
                Permissions::read_write()
            } else {
                Permissions::read_only()
            };
            let cap_id = ctx
                .process
                .capabilities
                .grant(kind, perms, fd_num as u64, None)
                .ok_or(crate::abi::AbiError::Other("Cap space full"))?;

            klog_syscall("ziqa_cap_request", cap_id.0);
            Ok(cap_id.0)
        }
        None => Ok(-(errno::EMFILE as i64) as u64),
    }
}

fn ziqa_cap_read(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    let cap_id = crate::capability::CapabilityId(ctx.args[0]);
    let buf_ptr = ctx.args[1] as *mut u8;
    let count = ctx.args[2] as usize;
    let offset = ctx.args[3] as usize;

    let cap = match ctx.process.capabilities.lookup(cap_id) {
        Some(c) => c,
        None => return Ok(-(errno::EBADF as i64) as u64),
    };

    if cap.resource != ResourceKind::File || !cap.permissions.read {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    let fd = cap.target as usize;
    let target = match ctx.process.fds.get(fd) {
        Some(d) => d.target,
        None => return Ok(-(errno::EBADF as i64) as u64),
    };

    match target {
        crate::process::FdTarget::Stdin => {
            let rcount = count.min(1024 * 1024);
            let mut buf = alloc::vec![0u8; rcount];
            let n = crate::drivers::keyboard::read_stdin(&mut buf);
            let user = UserSliceWo::wo(buf_ptr as u64, n)
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_read stdin"))?;
            user.copy_from_slice(&buf[..n])
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_read stdin"))?;
            Ok(n as u64)
        }
        crate::process::FdTarget::File(_) | crate::process::FdTarget::Scheme(_, _) => {
            let handle = match ctx.process.get_vfs_handle(fd) {
                Some(h) => h,
                None => return Ok(-(errno::EBADF as i64) as u64),
            };

            let rcount = count.min(1024 * 1024);
            let mut buf = alloc::vec![0u8; rcount];
            // Never hold the VFS read guard across the read: a scheme read
            // (`irq:`) blocks until an interrupt arrives, and a blocked task
            // holding a reader starves every VFS writer — file creation then
            // never completes. Schemes need no VFS guard at all.
            let read_result = match &handle {
                crate::fs::vfs::VfsHandle::Scheme { scheme, handle_id } => {
                    crate::fs::vfs::drop_scheme_read(scheme, *handle_id, &mut buf)
                }
                _ => {
                    let vfs = crate::fs::vfs::VFS.read();
                    vfs.read_handle(&handle, &mut buf, offset)
                }
            };
            match read_result {
                Ok(n) => {
                    if n > 0 {
                        let user = UserSliceWo::wo(buf_ptr as u64, n)
                            .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_read"))?;
                        user.copy_from_slice(&buf[..n])
                            .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_read"))?;
                    }
                    if let Some(mut desc_mut) = ctx.process.fds.get_mut(fd) {
                        desc_mut.offset = offset + n;
                    }
                    klog_syscall("ziqa_cap_read", n as u64);
                    Ok(n as u64)
                }
                Err(_) => Ok(-(errno::EIO as i64) as u64),
            }
        }
        _ => Ok(0),
    }
}

fn ziqa_cap_write(ctx: &mut SyscallContext) -> Result<u64, crate::abi::AbiError> {
    let cap_id = crate::capability::CapabilityId(ctx.args[0]);
    let buf_ptr = ctx.args[1] as *const u8;
    let count = ctx.args[2] as usize;
    let offset = ctx.args[3] as usize;

    let cap = match ctx.process.capabilities.lookup(cap_id) {
        Some(c) => c,
        None => return Ok(-(errno::EBADF as i64) as u64),
    };

    if cap.resource != ResourceKind::File || !cap.permissions.write {
        return Ok(-(errno::EPERM as i64) as u64);
    }

    let fd = cap.target as usize;
    let target = match ctx.process.fds.get(fd) {
        Some(d) => d.target,
        None => return Ok(-(errno::EBADF as i64) as u64),
    };

    match target {
        crate::process::FdTarget::Stdout | crate::process::FdTarget::Stderr => {
            let wcount = count.min(1024 * 1024);
            let user = UserSliceRo::ro(buf_ptr as u64, wcount)
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_write stdout"))?;
            let mut buf = alloc::vec![0u8; wcount];
            user.copy_to_slice(&mut buf)
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_write stdout"))?;
            if let Ok(s) = core::str::from_utf8(&buf) {
                crate::print!("{}", s);
                klog_syscall("ziqa_cap_write(stdout)", wcount as u64);
                Ok(wcount as u64)
            } else {
                Ok(wcount as u64)
            }
        }
        crate::process::FdTarget::File(_) | crate::process::FdTarget::Scheme(_, _) => {
            let handle = match ctx.process.get_vfs_handle(fd) {
                Some(h) => h,
                None => return Ok(-(errno::EBADF as i64) as u64),
            };

            let wcount = count.min(1024 * 1024);
            let mut buf = alloc::vec![0u8; wcount];
            let user = UserSliceRo::ro(buf_ptr as u64, wcount)
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_write file"))?;
            user.copy_to_slice(&mut buf)
                .map_err(|_| crate::abi::AbiError::Other("EFAULT: cap_write file"))?;

            match crate::fs::vfs::VFS
                .read()
                .write_handle(&handle, &buf, offset)
            {
                Ok(n) => {
                    if let Some(mut desc_mut) = ctx.process.fds.get_mut(fd) {
                        desc_mut.offset = offset + n;
                    }
                    klog_syscall("ziqa_cap_write", n as u64);
                    Ok(n as u64)
                }
                Err(_) => Ok(-(errno::EIO as i64) as u64),
            }
        }
        _ => Ok(0),
    }
}
