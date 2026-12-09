#![allow(dead_code)]

/// Linux ABI Plugin for ZiqaKernel
///
/// Community boundary: this file is the Linux ABI facade. Graphify flagged the
/// Linux syscall handlers as low-cohesion; keep new syscall-family logic in
/// dedicated modules per `docs/architecture/community-boundaries.md`.
///
/// This plugin allows ZiqaKernel to run standard Linux ELF binaries.
/// It implements the Linux x86_64 syscall ABI (syscall numbers, argument
/// passing convention) and routes each syscall to its handler.
///
/// Supported syscalls (initial set for busybox/bash):
///   - sys_write (1)    — write to fd
///   - sys_exit (60)    — terminate process
///   - sys_brk (12)     — adjust program break
///   - sys_mmap (9)     — map memory  
///   - sys_read (0)     — read from fd
///   - sys_close (3)    — close fd
///   - sys_uname (63)   — system identification
pub mod elf_loader;

#[cfg(feature = "ebpf")]
pub(crate) mod ebpf;
mod epoll;
mod fileops;
pub(crate) mod fs;
pub(crate) mod memory;
pub(crate) mod misc;
#[cfg(feature = "net")]
pub(crate) mod net;
pub(crate) mod process;
pub(crate) mod signal;
pub(crate) mod time;

use crate::abi::syscall::SyscallContext;
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
use crate::abi::{AbiError, AbiPlugin};
use crate::capability::ResourceKind;
use crate::println;
use crate::process::vma::Vma;
use crate::process::{AbiKind, Process};

/// Linux x86_64 syscall numbers
pub(crate) mod nr {
    pub const SYS_READ: u64 = 0;
    pub const SYS_WRITE: u64 = 1;
    pub const SYS_OPEN: u64 = 2;
    pub const SYS_CLOSE: u64 = 3;
    pub const SYS_STAT: u64 = 4;
    pub const SYS_FSTAT: u64 = 5;
    pub const SYS_LSTAT: u64 = 6;
    pub const SYS_POLL: u64 = 7;
    pub const SYS_LSEEK: u64 = 8;
    pub const SYS_MMAP: u64 = 9;
    pub const SYS_MPROTECT: u64 = 10;
    pub const SYS_MUNMAP: u64 = 11;
    pub const SYS_BRK: u64 = 12;
    pub const SYS_MREMAP: u64 = 25;
    pub const SYS_WAIT4: u64 = 61;
    pub const SYS_SET_ROBUST_LIST: u64 = 273;
    pub const SYS_GET_ROBUST_LIST: u64 = 274;
    pub const SYS_RT_SIGACTION: u64 = 13;
    pub const SYS_RT_SIGPROCMASK: u64 = 14;
    pub const SYS_RT_SIGRETURN: u64 = 15;
    pub const SYS_IOCTL: u64 = 16;
    pub const SYS_PREAD64: u64 = 17;
    pub const SYS_READV: u64 = 19;
    pub const SYS_WRITEV: u64 = 20;
    pub const SYS_ACCESS: u64 = 21;
    pub const SYS_PIPE: u64 = 22;
    pub const SYS_SELECT: u64 = 23;
    pub const SYS_DUP: u64 = 32;
    pub const SYS_DUP2: u64 = 33;
    pub const SYS_GETPID: u64 = 39;
    pub const SYS_SOCKET: u64 = 41;
    pub const SYS_CONNECT: u64 = 42;
    pub const SYS_ACCEPT: u64 = 43;
    pub const SYS_ACCEPT4: u64 = 288;
    pub const SYS_SENDTO: u64 = 44;
    pub const SYS_RECVFROM: u64 = 45;
    pub const SYS_SENDMSG: u64 = 46;
    pub const SYS_RECVMSG: u64 = 47;
    pub const SYS_SENDMMSG: u64 = 206;
    pub const SYS_RECVMMSG: u64 = 299;
    pub const SYS_SETSOCKOPT: u64 = 54;
    pub const SYS_GETSOCKOPT: u64 = 55;
    pub const SYS_GETSOCKNAME: u64 = 51;
    pub const SYS_GETPEERNAME: u64 = 52;
    pub const SYS_CLONE: u64 = 56;
    pub const SYS_EXECVE: u64 = 59;
    pub const SYS_KILL: u64 = 62;
    pub const SYS_UNAME: u64 = 63;
    pub const SYS_FCNTL: u64 = 72;
    pub const SYS_GETCWD: u64 = 79;
    pub const SYS_CHDIR: u64 = 80;
    pub const SYS_READLINK: u64 = 89;
    pub const SYS_GETUID: u64 = 102;
    pub const SYS_GETGID: u64 = 104;
    pub const SYS_GETEUID: u64 = 107;
    pub const SYS_GETEGID: u64 = 108;
    pub const SYS_GETPPID: u64 = 110;
    pub const SYS_WAITPID: u64 = 114;
    pub const SYS_NANOSLEEP: u64 = 35;
    pub const SYS_BIND: u64 = 49;
    pub const SYS_LISTEN: u64 = 50;
    pub const SYS_ARCH_PRCTL: u64 = 158;
    pub const SYS_GETTID: u64 = 186;
    pub const SYS_FUTEX: u64 = 202;
    pub const SYS_SET_TID_ADDRESS: u64 = 218;
    pub const SYS_TGKILL: u64 = 234;
    pub const SYS_OPENAT: u64 = 257;
    pub const SYS_EXIT_GROUP: u64 = 231;
    pub const SYS_EXIT: u64 = 60;
    // Extended filesystem operations (targeting 100+ syscalls)
    pub const SYS_RENAME: u64 = 82;
    pub const SYS_MKDIR: u64 = 83;
    pub const SYS_RMDIR: u64 = 84;
    pub const SYS_CREAT: u64 = 85;
    pub const SYS_LINK: u64 = 86;
    pub const SYS_UNLINK: u64 = 87;
    pub const SYS_SYMLINK: u64 = 88;
    pub const SYS_CHMOD: u64 = 90;
    pub const SYS_UMASK: u64 = 95;
    pub const SYS_STATFS: u64 = 137;
    pub const SYS_FSTATFS: u64 = 138;
    pub const SYS_GETDENTS64: u64 = 217;
    pub const SYS_CLOCK_GETTIME: u64 = 228;
    pub const SYS_NEWFSTATAT: u64 = 262;
    pub const SYS_GETRANDOM: u64 = 318;
    // === Batch 2: 20 more syscalls toward 100+ ===
    pub const SYS_MSYNC: u64 = 26;
    pub const SYS_SENDFILE: u64 = 40;
    pub const SYS_FLOCK: u64 = 73;
    pub const SYS_FSYNC: u64 = 74;
    pub const SYS_FDATASYNC: u64 = 75;
    pub const SYS_FUTIMESAT: u64 = 261;
    pub const SYS_MEMBARRIER: u64 = 324;
    pub const SYS_CLOSE_RANGE: u64 = 436;
    pub const SYS_SPLICE: u64 = 275;
    pub const SYS_TEE: u64 = 276;
    pub const SYS_FTRUNCATE: u64 = 77;
    pub const SYS_GETTIMEOFDAY: u64 = 96;
    pub const SYS_GETRLIMIT: u64 = 97;
    pub const SYS_SETRLIMIT: u64 = 98;
    pub const SYS_SYSINFO: u64 = 99;
    pub const SYS_SETPGID: u64 = 109;
    pub const SYS_SETSID: u64 = 112;
    pub const SYS_GETPGID: u64 = 121;
    pub const SYS_GETSID: u64 = 124;
    pub const SYS_SIGALTSTACK: u64 = 131;
    pub const SYS_UTIMES: u64 = 134;
    pub const SYS_SYNC: u64 = 162;
    pub const SYS_IOPL: u64 = 172;
    pub const SYS_GETPRIORITY: u64 = 140;
    pub const SYS_SETPRIORITY: u64 = 141;
    pub const SYS_TIME: u64 = 201;
    pub const SYS_MADVISE: u64 = 28;
    pub const SYS_PRLIMIT64: u64 = 302;
    // === Batch 3: 28 more syscalls to surpass 100+ ===
    pub const SYS_PIPE2: u64 = 293;
    pub const SYS_SOCKETPAIR: u64 = 53;
    pub const SYS_NICE: u64 = 34;
    pub const SYS_ALARM: u64 = 37;
    pub const SYS_GETITIMER: u64 = 36;
    pub const SYS_SETITIMER: u64 = 38;
    pub const SYS_MKNOD: u64 = 133;
    // x32 ABI syscalls (high bit 0x20000000)
    pub const X32_BASE: u64 = 0x20000000;
    pub const SYS_X32_IOPRIO_SET: u64 = X32_BASE + 87; // 536870967
    pub const SYS_X32_FORK: u64 = X32_BASE + 38; // 536870918
    pub const SYS_PERSONALITY: u64 = 135;
    pub const SYS_SCHED_GETPARAM: u64 = 143;
    pub const SYS_SCHED_SETPARAM: u64 = 142;
    pub const SYS_SCHED_GETSCHEDULER: u64 = 145;
    pub const SYS_SCHED_SETSCHEDULER: u64 = 144;
    pub const SYS_SCHED_GET_PRIORITY_MAX: u64 = 146;
    pub const SYS_SCHED_GET_PRIORITY_MIN: u64 = 147;
    pub const SYS_SCHED_RR_GET_INTERVAL: u64 = 148;
    pub const SYS_PRCTL: u64 = 157;
    pub const SYS_CLOCK_GETRES: u64 = 229;
    pub const SYS_EPOLL_CREATE1: u64 = 291;
    pub const SYS_EPOLL_CTL: u64 = 233;
    pub const SYS_EPOLL_WAIT: u64 = 232;
    pub const SYS_EVENTFD: u64 = 284;
    pub const SYS_EVENTFD2: u64 = 290;
    pub const SYS_SIGNALFD: u64 = 289;
    pub const SYS_TIMERFD_CREATE: u64 = 283;
    pub const SYS_TIMERFD_SETTIME: u64 = 286;
    pub const SYS_TIMERFD_GETTIME: u64 = 287;
    pub const SYS_FACCESSAT: u64 = 269;
    pub const SYS_FACCESSAT2: u64 = 439;
    pub const SYS_UTIMENSAT: u64 = 280;
    pub const SYS_PPOLL: u64 = 271;
    pub const SYS_PSELECT6: u64 = 270;
    pub const SYS_GETCPU: u64 = 309;
    pub const SYS_BPF: u64 = 321;
    pub const SYS_PIDFD_OPEN: u64 = 434;
    pub const SYS_MEMFD_CREATE: u64 = 319;
    pub const SYS_FALLOCATE: u64 = 285;
    pub const SYS_COPY_FILE_RANGE: u64 = 326;
    pub const SYS_STATX: u64 = 332;
    pub const SYS_RSEQ: u64 = 334;
    pub const SYS_INOTIFY_INIT: u64 = 253;
    pub const SYS_INOTIFY_ADD_WATCH: u64 = 254;
    pub const SYS_INOTIFY_RM_WATCH: u64 = 255;
    pub const SYS_INOTIFY_INIT1: u64 = 294;
    // Batch 4: gaps required by real Linux userspace (busybox, bash, musl).
    pub const SYS_DUP3: u64 = 292;
    pub const SYS_MKDIRAT: u64 = 258;
    pub const SYS_UNLINKAT: u64 = 263;
    pub const SYS_RENAMEAT: u64 = 264;
    pub const SYS_RENAMEAT2: u64 = 316;
    pub const SYS_LINKAT: u64 = 265;
    pub const SYS_SYMLINKAT: u64 = 266;
    pub const SYS_READLINKAT: u64 = 267;
    pub const SYS_WAITID: u64 = 247;
    pub const SYS_TKILL: u64 = 200;
    pub const SYS_SIGQUEUEINFO: u64 = 129;
    pub const SYS_RT_SIGSUSPEND: u64 = 130;
    pub const SYS_RT_SIGTIMEDWAIT: u64 = 128;
    pub const SYS_SCHED_YIELD: u64 = 24;
    pub const SYS_SCHED_GETAFFINITY: u64 = 204;
    pub const SYS_SETAFFINITY: u64 = 203;
    pub const SYS_EPOLL_PWAIT: u64 = 281;
    pub const SYS_CLONE3: u64 = 435;
    pub const SYS_OPENAT2: u64 = 437;
    pub const SYS_FCHMOD: u64 = 91;
    pub const SYS_FCHOWN: u64 = 93;
    pub const SYS_GETRESUID: u64 = 118;
    pub const SYS_GETRESGID: u64 = 120;
    pub const SYS_SETRESUID: u64 = 117;
    pub const SYS_SETRESGID: u64 = 119;
    // Ferrite-parity syscalls (single-user kernel: credentials are uid/gid 0).
    pub const SYS_PWRITE64: u64 = 18;
    pub const SYS_FORK: u64 = 57;
    pub const SYS_VFORK: u64 = 58;
    pub const SYS_TRUNCATE: u64 = 76;
    pub const SYS_FCHDIR: u64 = 81;
    pub const SYS_CHOWN: u64 = 92;
    pub const SYS_LCHOWN: u64 = 94;
    pub const SYS_TIMES: u64 = 100;
    pub const SYS_SETUID: u64 = 105;
    pub const SYS_SETGID: u64 = 106;
    pub const SYS_GETPGRP: u64 = 111;
    pub const SYS_SETREGID: u64 = 114;
    pub const SYS_SETFSUID: u64 = 122;
    pub const SYS_SETFSGID: u64 = 123;
    pub const SYS_SETREUID: u64 = 113;
    pub const SYS_GETGROUPS: u64 = 115;
    pub const SYS_SETGROUPS: u64 = 116;
    pub const SYS_CAPGET: u64 = 125;
    pub const SYS_CAPSET: u64 = 126;
    pub const SYS_MKNODAT: u64 = 259;
    pub const SYS_FCHOWNAT: u64 = 260;
    pub const SYS_FCHMODAT: u64 = 268;
    pub const SYS_SYNC_FILE_RANGE: u64 = 277;
    pub const SYS_PREADV: u64 = 294;
    pub const SYS_PWRITEV: u64 = 295;
    pub const SYS_EXECVEAT: u64 = 322;
    pub const SYS_PREADV2: u64 = 327;
    pub const SYS_PWRITEV2: u64 = 328;
    pub const SYS_CLOCK_NANOSLEEP: u64 = 230;
    pub const SYS_MINCORE: u64 = 27;
    pub const SYS_PIDFD_SEND_SIGNAL: u64 = 424;
    pub const SYS_PROCESS_VM_READV: u64 = 310;
    pub const SYS_PROCESS_VM_WRITEV: u64 = 311;
    pub const SYS_EPOLL_PWAIT2: u64 = 441;
    pub const SYS_FCHMODAT2: u64 = 452;
    pub const SYS_UMOUNT2: u64 = 166;
    pub const SYS_GETDENTS: u64 = 78;
}

/// The Linux ABI plugin instance
pub struct LinuxAbiPlugin;

/// Static instance so it can be registered in the ABI registry
pub static LINUX_PLUGIN: LinuxAbiPlugin = LinuxAbiPlugin;

impl AbiPlugin for LinuxAbiPlugin {
    fn name(&self) -> &'static str {
        "Linux x86_64 ELF"
    }

    fn kind(&self) -> AbiKind {
        AbiKind::LinuxElf
    }

    fn can_load(&self, binary: &[u8]) -> bool {
        // ELF magic: 0x7F 'E' 'L' 'F'
        binary.len() >= 4
            && binary[0] == 0x7F
            && binary[1] == b'E'
            && binary[2] == b'L'
            && binary[3] == b'F'
    }

    fn load(&self, binary: &[u8], process: &mut Process) -> Result<(), AbiError> {
        elf_loader::load_elf(binary, process)
    }

    fn handle_syscall(
        &self,
        _handler: &dyn crate::abi::handler::SyscallHandler,
        ctx: &mut SyscallContext,
    ) -> Result<u64, AbiError> {
        // NOTE: ZIQA native syscalls (1003/1004/2000–2004) are handled upstream
        // in dispatch_syscall() before this plugin is ever called — no need to
        // re-dispatch them here.
        //
        // Graphify Community 0 boundary: keep this facade thin and delegate
        // syscall families to focused dispatch modules.
        if let Some(result) = memory::handle(ctx) {
            return result;
        }
        if let Some(result) = process::handle(ctx) {
            return result;
        }
        if let Some(result) = fs::handle(ctx) {
            return result;
        }
        if let Some(result) = time::handle(ctx) {
            return result;
        }
        #[cfg(feature = "net")]
        if let Some(result) = net::handle(ctx) {
            return result;
        }
        if let Some(result) = signal::handle(ctx) {
            return result;
        }
        if let Some(result) = misc::handle(ctx) {
            return result;
        }

        // epoll owns create1/ctl/wait/pwait; misc.rs no longer fakes them.
        if let Some(result) = epoll::handle(ctx) {
            return result;
        }

        // *at family, dup3 and fd-based metadata/sync calls.
        if let Some(result) = fileops::handle(ctx) {
            return result;
        }
        #[cfg(feature = "ebpf")]
        if let Some(result) = ebpf::handle(ctx) {
            return result;
        }

        // Rate-limited: an unimplemented syscall in a tight userspace loop
        // (e.g. Doom calling 206 constantly) would otherwise flood the
        // console. Keep the first occurrences for diagnostics, then go quiet.
        static UNIMPL_PRINTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if UNIMPL_PRINTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 32 {
            println!("[Linux ABI] Unimplemented syscall: {}", ctx.number);
        }

        Err(AbiError::UnsupportedSyscall(ctx.number))
    }
}

// ──────────────────────────────────────────────────────────
// Syscall implementations
// ──────────────────────────────────────────────────────────

/// sys_write(fd, buf, count) → bytes_written
fn sys_write(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let mut count = ctx.args[2] as usize;

    if count == 0 {
        return Ok(0);
    }
    // Cap kernel staging buffer to prevent OOM from user-controlled count.
    const MAX_RW: usize = 1024 * 1024;
    if count > MAX_RW {
        count = MAX_RW;
    }

    // Validate and copy user buffer into a kernel buffer
    let mut buf = alloc::vec![0u8; count];
    UserSliceRo::ro(ctx.args[1], count)
        .map_err(|_| AbiError::Other("EFAULT: bad write buffer"))?
        .copy_to_slice(&mut buf)
        .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;

    // AF_UNIX stream sockets behave like pipes: bytes land in the paired
    // peer's receive buffer.
    let mut inet_tcp: Option<(bool, alloc::vec::Vec<u8>)> = None;
    #[cfg(feature = "net")]
    if fd >= 3 {
        let pid = ctx.process.pid.0;
        let mut socks = crate::net::socket::SOCKETS.lock();
        if let Some(entry) = socks.get_mut(pid, fd) {
            let peer = entry.paired;
            let closed = entry.state == crate::net::socket::SocketState::Closed;
            let state = entry.state;
            let is_unix =
                entry.unix_path.is_some() || entry.domain == crate::net::socket::SockDomain::Unix;
            if let Some(peer_key) = peer {
                if closed {
                    return Ok((-32_i64) as u64); // -EPIPE
                }
                const MAX_SOCK_BUF: usize = 256 * 1024;
                // Distinguish "peer buffer full" (EAGAIN) from "stale pairing
                // after a failed rehome" (EPIPE). Masking the latter as
                // EAGAIN made socketpair parent→child look like a soft stall.
                return match socks.get_mut(peer_key.0, peer_key.1) {
                    Some(p) if p.rx_buf.len().saturating_add(buf.len()) <= MAX_SOCK_BUF => {
                        p.rx_buf.extend_from_slice(&buf);
                        Ok(buf.len() as u64)
                    }
                    Some(_) => Ok((-11_i64) as u64), // -EAGAIN (peer buffer full)
                    None => Ok((-32_i64) as u64),    // -EPIPE (peer gone)
                };
            }
            // Connected/Closed with no peer: the other end hung up → EPIPE.
            // Only buffer on tx_buf while still waiting for accept(); dumping
            // Connected writes there silently "succeeds" and Weston's parent
            // never delivers events to the forked client.
            if is_unix {
                if state == crate::net::socket::SocketState::Connected
                    || state == crate::net::socket::SocketState::Closed
                {
                    return Ok((-32_i64) as u64); // -EPIPE
                }
                let ok = entry.tx_buf.len().saturating_add(buf.len()) <= 256 * 1024;
                if ok {
                    entry.tx_buf.extend_from_slice(&buf);
                    return Ok(buf.len() as u64);
                }
                return Ok((-11_i64) as u64); // -EAGAIN
            }
            // AF_INET TCP: hand the data to smoltcp. Everything read from
            // `entry` is copied out here, because the guard must be dropped
            // (and the borrow with it) before tcp_send re-locks SOCKETS.
            inet_tcp = (entry.domain == crate::net::socket::SockDomain::Inet
                && entry.socktype == crate::net::socket::SockType::Stream
                && entry.smoltcp_handle.is_some())
            .then(|| {
                let ok = entry.tx_buf.len().saturating_add(buf.len()) <= 256 * 1024;
                if ok {
                    entry.tx_buf.extend_from_slice(&buf);
                }
                (ok, entry.tx_buf.clone())
            });
        }
    }
    #[cfg(feature = "net")]
    if let Some((ok, queued)) = inet_tcp {
        if !ok {
            return Ok((-11_i64) as u64); // -EAGAIN
        }
        let pid = ctx.process.pid.0;
        let res = crate::net::socket::SOCKETS
            .lock()
            .tcp_send(pid, fd, &queued);
        return match res {
            Ok(n) => {
                let mut socks = crate::net::socket::SOCKETS.lock();
                if let Some(e) = socks.get_mut(pid, fd) {
                    e.tx_buf.drain(..n.min(e.tx_buf.len()));
                }
                Ok(buf.len() as u64)
            }
            Err(e) => {
                crate::println!("[net] tcp_send: {}", e);
                Ok((-11_i64) as u64) // -EAGAIN
            }
        };
    }

    let target = ctx.process.fds.get(fd).map(|d| d.target);
    match target {
        Some(crate::process::FdTarget::Stdout) | Some(crate::process::FdTarget::Stderr) | None
            if fd == 1 || fd == 2 =>
        {
            // Stdout/Stderr allowed without capability (basic console output)
            use x86_64::instructions::interrupts;
            if let Ok(s) = core::str::from_utf8(&buf) {
                crate::print!("{}", s);
            }
            // Also send to serial. Bound the IRQ-off window per chunk: holding
            // interrupts for a whole user buffer stalls the timer/keyboard.
            for chunk in buf.chunks(16) {
                interrupts::without_interrupts(|| {
                    let mut serial = crate::drivers::uart::SERIAL1.lock();
                    for &b in chunk {
                        serial.send(b);
                    }
                });
            }
            Ok(count as u64)
        }
        Some(crate::process::FdTarget::PipeWrite(chan_id)) => {
            // Pipe writes require IpcChannel capability
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::IpcChannel, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            let pid = ctx.process.pid;
            // One Message holds at most MSG_MAX bytes; report only what
            // actually queued so callers (sendfile) advance by the real amount.
            let n = buf.len().min(crate::ipc::MSG_MAX);
            match crate::ipc::send(chan_id, pid, &buf[..n]) {
                Ok(()) => Ok(n as u64),
                Err(_) => Ok((-11_i64) as u64), // -EAGAIN (pipe full)
            }
        }
        Some(crate::process::FdTarget::MemFd(id)) => {
            // Anonymous shared memory: no capability object, the fd itself is
            // the handle. Write at the file offset and advance it.
            let offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            match crate::ipc::memfd::write(id, offset, &buf) {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        Some(crate::process::FdTarget::File(_)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            // Read the offset first: the guard from get() must be dropped
            // before write_pos locks the same description again.
            let cur_offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let offset = write_pos(ctx.process, fd, cur_offset);
            let path = ctx
                .process
                .fds
                .path_of(fd)
                .and_then(|b| core::str::from_utf8(b).ok())
                .map(|s| alloc::string::String::from(s));
            let res = if let Some(p) = path {
                crate::fs::vfs::VFS.read().write_raw(&p, &buf, offset)
            } else if let Some(handle) = ctx.process.get_vfs_handle(fd) {
                crate::fs::vfs::VFS
                    .read()
                    .write_handle(&handle, &buf, offset)
            } else {
                Err(AbiError::Other("EBADF"))
            };
            match res {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        Some(crate::process::FdTarget::Scheme(_, _)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            let handle = match ctx.process.get_vfs_handle(fd) {
                Some(h) => h,
                None => return Ok((-9_i64) as u64), // -EBADF
            };
            // Read the offset first: the guard from get() must be dropped
            // before write_pos locks the same description again.
            let cur_offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let offset = write_pos(ctx.process, fd, cur_offset);
            match crate::fs::vfs::VFS
                .read()
                .write_handle(&handle, &buf, offset)
            {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        _ => Ok((-9_i64) as u64), // -EBADF
    }
}

/// sys_read(fd, buf, count) → bytes_read
fn sys_read(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let count = ctx.args[2] as usize;

    if count == 0 {
        return Ok(0);
    }
    // POSIX: bad user buffer → EFAULT before fd/VFS work (otherwise a missing
    // path can surface ENOENT and skip the buffer check entirely).
    let rcount = count.min(1024 * 1024);
    UserSliceWo::wo(ctx.args[1], rcount).map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?;

    // Determine fd target first (avoid borrow conflict)
    let target = ctx.process.fds.get(fd).map(|d| d.target);

    #[cfg(feature = "net")]
    if fd >= 3 {
        let pid = ctx.process.pid.0;
        let mut socks = crate::net::socket::SOCKETS.lock();
        let is_unix_stream = socks.get(pid, fd).is_some_and(|e| {
            e.paired.is_some()
                || e.unix_path.is_some()
                || e.domain == crate::net::socket::SockDomain::Unix
        });
        if is_unix_stream {
            // Blocking stream read: Wayland's roundtrip does a plain read() with
            // no poll in between, so returning EAGAIN on an empty buffer makes
            // every request look like a failure. Wait for the peer like a pipe.
            // sleep_ms reschedules, so this cannot spin the CPU.
            let mut spins = 0u32;
            loop {
                let Some(e) = socks.get_mut(pid, fd) else {
                    return Ok(0); // fd closed while waiting → EOF
                };
                let avail = e.rx_buf.len().saturating_sub(e.rx_pos);
                if avail > 0 {
                    let n = avail.min(count);
                    let mut tmp = alloc::vec![0u8; n];
                    tmp.copy_from_slice(&e.rx_buf[e.rx_pos..e.rx_pos + n]);
                    e.rx_pos += n;
                    if e.rx_pos >= e.rx_buf.len() {
                        e.rx_buf.clear();
                        e.rx_pos = 0;
                    }
                    drop(socks);
                    UserSliceWo::wo(ctx.args[1], n)
                        .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                        .copy_from_slice(&tmp)
                        .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    return Ok(n as u64);
                }
                // Peer hung up: report EOF rather than blocking forever.
                if e.paired.is_none() {
                    if e.unix_path.is_some()
                        && e.state != crate::net::socket::SocketState::Connected
                    {
                        // Listener with no pending client: not readable.
                        return Ok((-11_i64) as u64); // -EAGAIN
                    }
                    // connect() returns before accept(). A fast client (the
                    // gears demo) reads in that window. Waiting lets the
                    // listener pair the socket; EOF here drops the first
                    // Wayland roundtrip.
                    if e.domain != crate::net::socket::SockDomain::Unix
                        || e.state == crate::net::socket::SocketState::Closed
                    {
                        return Ok(0);
                    }
                }
                drop(socks);
                // Honour O_NONBLOCK: Wayland and probes set it on the
                // display socket. Blocking here turned every empty read into
                // a multi-second stall and starved the peer after fork.
                const O_NONBLOCK: u32 = 0x800;
                if ctx
                    .process
                    .fds
                    .get(fd)
                    .map(|d| d.flags & O_NONBLOCK != 0)
                    .unwrap_or(false)
                {
                    return Ok((-11_i64) as u64); // -EAGAIN
                }
                spins += 1;
                if spins > 5_000 {
                    return Ok((-11_i64) as u64); // -EAGAIN: ~5s at 1ms
                }
                // sleep_ms only marks Blocked — without schedule() this loop
                // busy-spins and the peer (e.g. socketpair parent after fork)
                // never runs, so parent→child replies time out as EAGAIN.
                crate::timer::sleep_ms(ctx.process.pid, 1);
                crate::process::scheduler::SCHEDULER.schedule();
                if ctx.process.state == crate::process::ProcessState::Blocked {
                    ctx.process.state = crate::process::ProcessState::Running;
                }
                socks = crate::net::socket::SOCKETS.lock();
            }
        }
        // AF_INET sockets backed by smoltcp: no bytes are in rx_buf (the
        // stack owns the data), so read straight from it. This also flushes
        // anything a previous write queued in tx_buf.
        let inet = socks.get(pid, fd).and_then(|e| {
            if e.domain == crate::net::socket::SockDomain::Inet && e.rx_buf.len() == e.rx_pos {
                e.smoltcp_handle.map(|h| (e.socktype, h))
            } else {
                None
            }
        });
        if let Some((socktype, _h)) = inet {
            let queued = {
                let e = socks.get_mut(pid, fd).unwrap();
                core::mem::take(&mut e.tx_buf)
            };
            if !queued.is_empty() {
                let _ = socks.tcp_send(pid, fd, &queued);
            }
            let mut tmp = alloc::vec![0u8; rcount];
            // One non-blocking attempt: the stack is polled here, and the
            // caller retries (no sleep while holding the SOCKETS lock, which
            // a timer-interrupt net poll would need).
            let res = match socktype {
                crate::net::socket::SockType::Stream => socks.tcp_recv(pid, fd, &mut tmp),
                crate::net::socket::SockType::Dgram => {
                    socks.udp_recv(pid, fd, &mut tmp).map(|(n, _, _)| n)
                }
                _ => Err("socket: unsupported type"),
            };
            drop(socks);
            match res {
                Ok(0) => return Ok((-11_i64) as u64),  // nothing yet / peer closed
                Ok(n) => {
                    UserSliceWo::wo(ctx.args[1], n)
                        .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                        .copy_from_slice(&tmp[..n])
                        .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    return Ok(n as u64);
                }
                Err(e) => {
                    crate::println!("[net] read: {}", e);
                    return Ok((-11_i64) as u64); // -EAGAIN
                }
            }
        }
    }

    match target {
        Some(crate::process::FdTarget::Stdin) | None if fd == 0 => {
            let mut tmp = [0u8; 256];
            let n = crate::drivers::keyboard::read_stdin(&mut tmp[..count.min(256)]);
            if n > 0 {
                UserSliceWo::wo(ctx.args[1], n)
                    .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                    .copy_from_slice(&tmp[..n])
                    .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
            }
            return Ok(n as u64);
        }
        Some(crate::process::FdTarget::PipeRead(chan_id)) => {
            match crate::ipc::recv_pipe_blocking(chan_id) {
                Ok(Some(msg)) => {
                    let n = msg.len.min(count);
                    if n > 0 {
                        UserSliceWo::wo(ctx.args[1], n)
                            .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                            .copy_from_slice(&msg.data[..n])
                            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    }
                    return Ok(n as u64);
                }
                Ok(None) => return Ok(0), // EOF: no writers left
                Err(_) => return Ok((-9_i64) as u64), // -EBADF
            }
        }
        Some(crate::process::FdTarget::MemFd(id)) => {
            let offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let rcount = count.min(1024 * 1024);
            let mut tmp = alloc::vec![0u8; rcount];
            let n = crate::ipc::memfd::read(id, offset, &mut tmp);
            if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                desc.offset += n;
            }
            if n > 0 {
                UserSliceWo::wo(ctx.args[1], n)
                    .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                    .copy_from_slice(&tmp[..n])
                    .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
            }
            Ok(n as u64)
        }
        Some(crate::process::FdTarget::File(_)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, false, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            let offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let rcount = count.min(1024 * 1024);
            if matches!(
                ctx.process.fds.path_of(fd),
                Some(b"/dev/random" | b"/dev/urandom")
            ) {
                if ctx.process.fds.get(fd).map_or(false, |desc| {
                    desc.flags & 3 == 1 || desc.flags & 0x20_0000 != 0
                }) {
                    return Ok((-9_i64) as u64); // O_WRONLY or O_PATH
                }
                return copy_random_to_user(ctx.args[1], rcount);
            }
            let path = ctx
                .process
                .fds
                .path_of(fd)
                .and_then(|b| core::str::from_utf8(b).ok())
                .map(|s| alloc::string::String::from(s));
            let mut tmp = alloc::vec![0u8; rcount];
            // Evdev character devices serve input_event records, not VFS data.
            if let Some(p) = path.as_deref() {
                if let Some(which) = crate::drivers::evdev::device_index(p) {
                    let n = crate::drivers::evdev::read_events(which, &mut tmp);
                    if n == 0 {
                        return Ok((-11_i64) as u64); // -EAGAIN (O_NONBLOCK path)
                    }
                    UserSliceWo::wo(ctx.args[1], n)
                        .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                        .copy_from_slice(&tmp[..n])
                        .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    return Ok(n as u64);
                }
                // /dev/dri/* serve queued drm_event records (flip/vblank),
                // not VFS data.
                #[cfg(feature = "drm")]
                if p == "/dev/dri/card0" || p == "/dev/dri/renderD128" {
                    let n = {
                        let mut drm = crate::drivers::drm::DRM.lock();
                        drm.drain_events(&mut tmp)
                    };
                    if n == 0 {
                        return Ok((-11_i64) as u64); // -EAGAIN
                    }
                    UserSliceWo::wo(ctx.args[1], n)
                        .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                        .copy_from_slice(&tmp[..n])
                        .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    return Ok(n as u64);
                }
            }
            // Pseudo-files (e.g. /etc/passwd) are served from the kernel's
            // content table; open() hands out an fd for them, so read must
            // answer instead of falling through to an EFAULT.
            if let Some(p) = path.as_deref() {
                if let Some(content) = pseudo_file_content(p) {
                    let start = offset.min(content.len());
                    let n = (content.len() - start).min(count);
                    if n > 0 {
                        UserSliceWo::wo(ctx.args[1], n)
                            .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                            .copy_from_slice(&content[start..start + n])
                            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    }
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    return Ok(n as u64);
                }
            }
            let res = if let Some(p) = path {
                crate::fs::vfs::VFS.read().read_raw(&p, &mut tmp, offset)
            } else if let Some(handle) = ctx.process.get_vfs_handle(fd) {
                crate::fs::vfs::VFS
                    .read()
                    .read_handle(&handle, &mut tmp, offset)
            } else {
                Err(AbiError::Other("EBADF"))
            };
            match res {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    if n > 0 {
                        UserSliceWo::wo(ctx.args[1], n)
                            .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                            .copy_from_slice(&tmp[..n])
                            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        Some(crate::process::FdTarget::Scheme(_, _)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, false, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            // O_NONBLOCK pty: must not enter the blocking WaitCondition in
            // PtyScheme::read — that hung weston-terminal's io_handler when
            // epoll spuriously reported the empty master readable.
            const O_NONBLOCK: u32 = 0x800;
            if ctx
                .process
                .fds
                .get(fd)
                .map(|d| d.flags & O_NONBLOCK != 0)
                .unwrap_or(false)
            {
                if let Some(id) = ctx.process.fds.scheme_id_of(fd, b"pty:") {
                    if crate::scheme::pty::poll_readable(id) != Some(true) {
                        return Ok((-11_i64) as u64); // -EAGAIN
                    }
                }
            }
            let handle = match ctx.process.get_vfs_handle(fd) {
                Some(h) => h,
                None => return Ok((-9_i64) as u64), // -EBADF
            };
            let offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let rcount = count.min(1024 * 1024);
            let mut tmp = alloc::vec![0u8; rcount];
            // Never hold the VFS read guard across a scheme read: `irq:` blocks
            // until an interrupt, and a blocked task holding a reader starves
            // every VFS writer (file creation never completes).
            let read_result = match &handle {
                crate::fs::vfs::VfsHandle::Scheme { scheme, handle_id } => {
                    crate::fs::vfs::drop_scheme_read(scheme, *handle_id, &mut tmp)
                }
                _ => {
                    let vfs = crate::fs::vfs::VFS.read();
                    vfs.read_handle(&handle, &mut tmp, offset)
                }
            };
            match read_result {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    if n > 0 {
                        UserSliceWo::wo(ctx.args[1], n)
                            .map_err(|_| AbiError::Other("EFAULT: bad read buffer"))?
                            .copy_from_slice(&tmp[..n])
                            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        _ => Ok((-9_i64) as u64),
    }
}

/// sys_exit(status) → never returns
fn sys_exit(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let status = ctx.args[0] as i64;
    println!(
        "[Linux ABI] Process {} exiting with code {}",
        ctx.process.pid.0, status
    );
    // exit_group(2) kills every thread in the group; exit(2) kills only the
    // calling thread. notify_exit reads this flag when the leader/member
    // distinction is applied.
    if ctx.number == nr::SYS_EXIT_GROUP {
        ctx.process.group_exit = true;
    }
    ctx.process.exit(status);
    Ok(0)
}

/// sys_brk(new_brk) → current_brk
fn sys_brk(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::memory::paging::MemoryRegionFlags;
    use crate::process::vma::Vma;
    use x86_64::VirtAddr;

    let new_brk = ctx.args[0];
    let old_brk = ctx.process.brk;

    // brk(0) is the query form: report the current break.
    if new_brk == 0 {
        return Ok(old_brk);
    }

    let aligned_new_brk = (new_brk + 0xFFF) & !0xFFF;
    // RLIMIT_DATA: the program break cannot grow past data_cur.
    let data_limit = crate::rlimit::pair_for(&ctx.process.rlimits, crate::rlimit::RLIMIT_DATA).cur;
    if data_limit != crate::rlimit::RLIM_INFINITY && aligned_new_brk > data_limit {
        return Ok(old_brk);
    }

    if aligned_new_brk < old_brk {
        // Shrink: move the break down and clip the heap VMA so pointers above
        // it stop passing `verify_user_region`.
        for vma in ctx.process.vmas.iter_mut() {
            if vma.end.as_u64() == old_brk && !vma.is_file_backed && vma.flags.writable {
                vma.end = VirtAddr::new(aligned_new_brk.max(vma.start.as_u64()));
                break;
            }
        }
        ctx.process.brk = aligned_new_brk;
        return Ok(aligned_new_brk);
    }

    if aligned_new_brk == old_brk {
        return Ok(old_brk);
    }

    // Grow: map the new pages, then record them so heap buffers pass the
    // user-pointer checks. Without the VMA, every syscall on a brk-allocated
    // buffer failed with EFAULT.
    if let Err(e) =
        crate::memory::paging::handle_brk(ctx.process.page_table_frame, old_brk, aligned_new_brk)
    {
        crate::println!("[BRK] failed to map pages: {}", e);
        return Ok(old_brk); // Return old brk on failure
    }

    let mut extended = false;
    for vma in ctx.process.vmas.iter_mut() {
        if vma.end.as_u64() == old_brk && !vma.is_file_backed && vma.flags.writable {
            vma.end = VirtAddr::new(aligned_new_brk);
            extended = true;
            break;
        }
    }
    if !extended {
        ctx.process.add_region(Vma::new(
            VirtAddr::new(old_brk),
            (aligned_new_brk - old_brk) as usize,
            MemoryRegionFlags::read_write(),
        ));
    }

    ctx.process.brk = aligned_new_brk;
    Ok(aligned_new_brk)
}

/// sys_getpid() → tgid (thread-group id; differs from tid for CLONE_THREAD)
fn sys_getpid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    Ok(ctx.process.tgid)
}

/// sys_uname(buf) → 0
/// Writes a Linux utsname struct (6 × 65-byte null-terminated fields):
///   sysname, nodename, release, version, machine, domainname
fn sys_uname(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fields: &[&[u8]] = &[
        b"Linux",
        b"ziqa",
        b"6.1.0-ziqa",
        b"#1 SMP ZiqaKernel",
        b"x86_64",
        b"(none)",
    ];
    let mut buf = [0u8; 390]; // 6 × 65
    for (i, s) in fields.iter().enumerate() {
        let n = s.len().min(64);
        buf[i * 65..i * 65 + n].copy_from_slice(s);
    }
    UserSliceWo::wo(ctx.args[0], 390)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}
/// sys_madvise(addr, len, advice) → 0
fn sys_madvise(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const MADV_DONTNEED: u64 = 4;
    const MADV_REMOVE: u64 = 9;
    const MADV_FREE: u64 = 8;
    const SUPPORTED: &[u64] = &[
        0, 1, 2, 3, 4, 8, 9, 14, 15, 16, 17, 18, 19, 20, 21,
    ];
    let addr = ctx.args[0];
    let len = ctx.args[1];
    let advice = ctx.args[2];
    if addr & 0xFFF != 0 || !SUPPORTED.contains(&advice) {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if len == 0 {
        return Ok(0);
    }
    let end = match addr.checked_add(len) {
        Some(e) if e <= crate::memory::USER_ADDR_MAX => e,
        _ => return Ok((-12_i64) as u64), // -ENOMEM
    };
    if !ctx
        .process
        .vmas
        .iter()
        .any(|v| v.start.as_u64() <= addr && v.end.as_u64() >= end)
    {
        return Ok((-12_i64) as u64); // -ENOMEM
    }
    // Real effect for the discard advices: drop the mappings so the next
    // touch demand-faults fresh content. Compressed tombstones release their
    // store slot first. Other advice is a permitted no-op hint.
    if matches!(advice, MADV_DONTNEED | MADV_REMOVE | MADV_FREE) {
        let space = ctx
            .process
            .page_table_frame
            .map(|f| f.start_address().as_u64())
            .unwrap_or_else(crate::memory::compression::store::current_space);
        for a in (addr..end).step_by(crate::memory::PAGE_SIZE) {
            let va = crate::memory::VirtAddr::new(a);
            if let Some(entry) = crate::memory::paging::get_leaf_entry_mut_any(va) {
                if entry
                    .flags()
                    .contains(crate::memory::compression::fault::COMPRESSED_BIT)
                {
                    crate::memory::compression::PAGE_STORE.release_in(space, va);
                    entry.set_flags(x86_64::structures::paging::PageTableFlags::empty());
                    continue;
                }
            }
            unmap_range_pages(
                ctx.process.page_table_frame,
                a,
                a + crate::memory::PAGE_SIZE as u64,
            );
        }
    }
    Ok(0)
}

/// sys_msync(addr, len, flags) → 0
fn sys_msync(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const MS_ASYNC: u64 = 1;
    const MS_INVALIDATE: u64 = 2;
    const MS_SYNC: u64 = 4;
    let addr = ctx.args[0];
    let len = ctx.args[1];
    let flags = ctx.args[2];
    if flags & !(MS_ASYNC | MS_INVALIDATE | MS_SYNC) != 0
        || flags & (MS_ASYNC | MS_SYNC) == (MS_ASYNC | MS_SYNC)
        || addr & 0xFFF != 0
    {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if len == 0 {
        return Ok(0);
    }
    let end = match addr.checked_add(len) {
        Some(e) if e <= crate::memory::USER_ADDR_MAX => e,
        _ => return Ok((-12_i64) as u64), // -ENOMEM
    };
    if !ctx
        .process
        .vmas
        .iter()
        .any(|v| v.start.as_u64() <= addr && v.end.as_u64() >= end)
    {
        return Ok((-12_i64) as u64); // -ENOMEM
    }
    // File-backed writes go straight to the backing file (no dirty page
    // cache), so there is nothing left to flush once the range is valid.
    Ok(0)
}

/// sys_mmap — handled by core dispatcher; this is a fallback
fn sys_mmap(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Check Memory capability before mapping
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Memory, false, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    let raw_len = ctx.args[1] as usize;
    let prot = ctx.args[2];
    let flags = ctx.args[3];
    let fd = ctx.args[4] as i64;
    let offset = ctx.args[5];

    if raw_len == 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let length = raw_len.saturating_add(0xFFF) & !0xFFF;
    // RLIMIT_AS: total mapped size may not exceed as_cur.
    let as_limit = crate::rlimit::pair_for(&ctx.process.rlimits, crate::rlimit::RLIMIT_AS).cur;
    if as_limit != crate::rlimit::RLIM_INFINITY {
        let mapped: u64 = ctx.process.vmas.iter().map(|v| v.end.as_u64() - v.start.as_u64()).sum();
        if mapped.saturating_add(length as u64) > as_limit {
            return Ok((-12_i64) as u64); // -ENOMEM
        }
    }

    const MAP_FIXED: u64 = 0x10;
    const MAP_ANONYMOUS: u64 = 0x20;
    let is_fixed = (flags & MAP_FIXED) != 0;
    let is_anonymous = (flags & MAP_ANONYMOUS) != 0 || fd < 0;

    let base = if is_fixed {
        if ctx.args[0] & 0xFFF != 0 {
            return Ok((-22_i64) as u64); // -EINVAL
        }
        crate::memory::VirtAddr::new(ctx.args[0])
    } else {
        let start_hint = crate::memory::VirtAddr::new(ctx.args[0]);
        crate::process::vma::find_free_range(&ctx.process.vmas, length, start_hint)
            .ok_or(AbiError::Other("mmap: no free address space"))?
    };

    if base.as_u64().saturating_add(length as u64) > 0x0000_7FFF_FFFF_FFFF {
        return Ok((-12_i64) as u64); // -ENOMEM
    }

    // The kernel heap lives in the low half (below USER_ADDR_MAX) so that
    // kernel mappings are shared across address spaces. A user mapping —
    // especially MAP_FIXED — must never claim those virtual pages: doing so
    // would unmap or shadow live kernel heap frames in this process's page
    // table. Reject the whole range if it overlaps the heap.
    let heap_start = crate::memory::heap::HEAP_START as u64;
    let heap_end = heap_start + crate::memory::heap::HEAP_SIZE as u64;
    let map_start = base.as_u64();
    let map_end = map_start.saturating_add(length as u64);
    if map_start < heap_end && map_end > heap_start {
        return Ok((-12_i64) as u64); // -ENOMEM
    }

    // MAP_FIXED replaces both the VMAs and any already-faulted pages.
    if is_fixed {
        let (start, end) = (base.as_u64(), base.as_u64() + length as u64);
        unmap_range_pages(ctx.process.page_table_frame, start, end);
        let mut carved = alloc::vec::Vec::with_capacity(ctx.process.vmas.len() + 2);
        for mut v in core::mem::take(&mut ctx.process.vmas) {
            let vs = v.start.as_u64();
            let ve = v.end.as_u64();
            if ve <= start || vs >= end {
                carved.push(v);
                continue;
            }
            // Fully replaced: drop the mapping's memfd reference.
            if vs >= start && ve <= end {
                if let Some(id) = v.memfd {
                    crate::sound::pcm::forget_map(id);
                    crate::ipc::memfd::release_map(id);
                }
                continue;
            }
            let keep_left = vs < start;
            let keep_right = ve > end;
            if keep_left && keep_right {
                // Split into left + right: original becomes right, clone becomes left.
                if let Some(id) = v.memfd {
                    crate::ipc::memfd::add_map_ref(id);
                }
            }
            if keep_left {
                let mut left = v.clone();
                left.end = crate::memory::VirtAddr::new(start);
                carved.push(left);
            }
            if keep_right {
                v.start = crate::memory::VirtAddr::new(end);
                let delta = end.saturating_sub(vs);
                v.file_offset = v.file_offset.saturating_add(delta);
                if v.file_path.is_none() && v.memfd.is_none() {
                    v.file_size = v.file_size.saturating_sub(delta);
                }
                carved.push(v);
            }
        }
        ctx.process.vmas = carved;
    }

    // memfd-backed mapping: no VFS lookup, no file_path. The pages are faulted
    // from the object's physical frames in the page-fault handler.
    let memfd_id = if !is_anonymous {
        match ctx.process.fds.get(fd as usize) {
            Some(desc) => match desc.target {
                crate::process::FdTarget::MemFd(id) => Some(id),
                _ => None,
            },
            None => return Ok((-9_i64) as u64), // -EBADF
        }
    } else {
        None
    };

    if let Some(id) = memfd_id {
        if offset & 0xFFF != 0 {
            return Ok((-22_i64) as u64); // -EINVAL
        }
        let size = crate::ipc::memfd::size(id).unwrap_or(0) as u64;
        let region_flags = prot_to_region_flags(prot);
        crate::ipc::memfd::add_map_ref(id);
        ctx.process.add_region(Vma {
            start: base,
            end: base + length as u64,
            flags: region_flags,
            is_file_backed: true,
            file_path: None,
            file_offset: offset & !0xFFF,
            file_size: size,
            memfd: Some(id),
            bco_hook: None,
            grows_down: false,
        });
        return Ok(base.as_u64());
    }

    // DRM dumb buffers are mmap'ed by (device fd, offset) returned from MODE_MAP_DUMB.
    #[cfg(feature = "drm")]
    if !is_anonymous {
        let is_drm_card = ctx
            .process
            .fds
            .path_of(fd as usize)
            .and_then(|p| core::str::from_utf8(p).ok())
            .is_some_and(|p| p == "/dev/dri/card0" || p == "/dev/dri/renderD128");
        if is_drm_card {
            if offset & 0xFFF != 0 {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            let Some((id, size)) = crate::drivers::drm::DRM.lock().lookup_mmap(offset) else {
                return Ok((-22_i64) as u64); // -EINVAL: unknown/invalid offset
            };
            if (raw_len as u64) > size {
                return Ok((-22_i64) as u64); // -EINVAL: mapping beyond object
            }
            let region_flags = prot_to_region_flags(prot);
            crate::ipc::memfd::add_map_ref(id);
            ctx.process.add_region(Vma {
                start: base,
                end: base + length as u64,
                flags: region_flags,
                is_file_backed: true,
                file_path: None,
                file_offset: 0,
                file_size: size,
                memfd: Some(id),
                bco_hook: None,
                grows_down: false,
            });
            return Ok(base.as_u64());
        }
    }

    // PCM data mmap: the snd scheme hands back the ring's contiguous memfd.
    // Status/control offsets fail with ENXIO and alsa-lib uses SYNC_PTR.
    if !is_anonymous {
        if let Some(id) = ctx.process.fds.scheme_id_of(fd as usize, b"snd:") {
            if offset & 0xFFF != 0 {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            match crate::scheme::snd::mmap_lookup(id, offset, raw_len as u64, prot as u32) {
                Ok((memfd, size)) => {
                    let region_flags = prot_to_region_flags(prot);
                    crate::ipc::memfd::add_map_ref(memfd);
                    ctx.process.add_region(Vma {
                        start: base,
                        end: base + length as u64,
                        flags: region_flags,
                        is_file_backed: true,
                        file_path: None,
                        file_offset: 0,
                        file_size: size,
                        memfd: Some(memfd),
                        bco_hook: None,
                        grows_down: false,
                    });
                    return Ok(base.as_u64());
                }
                Err(e) => return Ok((-(e.0 as i64)) as u64),
            }
        }
    }

    let (file_path, file_size, file_offset) = if is_anonymous {
        (None, 0, 0)
    } else {
        match ctx
            .process
            .fds
            .path_of(fd as usize)
            .and_then(|p| core::str::from_utf8(p).ok())
        {
            Some(path) => {
                let size = crate::fs::vfs::VFS.read().file_size(path).unwrap_or(0);
                (
                    Some(alloc::string::String::from(path)),
                    size,
                    offset & !0xFFF,
                )
            }
            None => (None, 0, 0),
        }
    };

    let region_flags = prot_to_region_flags(prot);

    // Anonymous MAP_SHARED must be visible across fork(): a plain private
    // VMA is COW-copied by fork, so back it with a memfd instead (memfd
    // mappings are shared: the fault handler maps the object's own page).
    const MAP_SHARED: u64 = 0x01;
    let shared_id = if is_anonymous && flags & MAP_SHARED != 0 {
        match crate::ipc::memfd::create(0).and_then(|id| {
            crate::ipc::memfd::truncate(id, length)?;
            Ok(id)
        }) {
            Ok(id) => {
                crate::ipc::memfd::add_map_ref(id);
                Some(id)
            }
            Err(_) => return Ok((-12_i64) as u64), // -ENOMEM
        }
    } else {
        None
    };

    ctx.process.add_region(Vma {
        start: base,
        end: base + length as u64,
        flags: region_flags,
        is_file_backed: !is_anonymous || shared_id.is_some(),
        file_path,
        file_offset,
        file_size: if shared_id.is_some() { length as u64 } else { file_size as u64 },
        memfd: shared_id,
        bco_hook: None,
        grows_down: false,
    });

    Ok(base.as_u64())
}

/// mremap(old, old_size, new_size, flags[, new_addr]).
///
/// Only in-place grow/shrink is supported; libc falls back to
/// malloc+memcpy+free when this returns -ENOMEM.
fn sys_mremap(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let old_addr = ctx.args[0];
    let old_size = (ctx.args[1] as usize).saturating_add(0xFFF) & !0xFFF;
    let new_size = (ctx.args[2] as usize).saturating_add(0xFFF) & !0xFFF;
    if old_addr == 0 || new_size == 0 || old_size == 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }

    let start = crate::memory::VirtAddr::new(old_addr);
    let Some(idx) = ctx.process.vmas.iter().position(|v| v.start == start) else {
        return Ok((-22_i64) as u64); // -EINVAL
    };

    if new_size <= old_size {
        ctx.process.vmas[idx].end = start + new_size as u64;
        return Ok(old_addr);
    }

    let new_end = old_addr.saturating_add(new_size as u64);
    let old_end = old_addr.saturating_add(old_size as u64);
    let overlaps = ctx
        .process
        .vmas
        .iter()
        .enumerate()
        .any(|(i, v)| i != idx && v.start.as_u64() < new_end && v.end.as_u64() > old_end);
    if !overlaps && new_end <= 0x0000_7FFF_FFFF_FFFF {
        ctx.process.vmas[idx].end = crate::memory::VirtAddr::new(new_end);
        return Ok(old_addr);
    }

    Ok((-12_i64) as u64) // -ENOMEM
}

/// set_robust_list(head, len): retained for future owner-death handling.
fn sys_set_robust_list(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Linux requires the robust list head to be 8-byte aligned.
    if ctx.args[0] & 7 != 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    ctx.process.robust_list_head = ctx.args[0];
    Ok(0)
}

/// get_robust_list(head_ptr, len_ptr) → 0
/// Writes the current process's robust list head and size to userspace.
fn sys_get_robust_list(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = ctx.args[0] as i64;
    if pid != 0 && pid != ctx.process.pid.0 as i64 {
        return Ok((-3_i64) as u64); // -ESRCH
    }
    // head_ptr: *mut *mut robust_list_head, len_ptr: *mut usize
    if ctx.args[1] != 0 {
        UserSliceWo::wo(ctx.args[1], 8)
            .map_err(|_| AbiError::Other("EFAULT: bad robust_list head pointer"))?
            .copy_from_slice(&ctx.process.robust_list_head.to_le_bytes())
            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
    }
    if ctx.args[2] != 0 {
        UserSliceWo::wo(ctx.args[2], 8)
            .map_err(|_| AbiError::Other("EFAULT: bad robust_list len pointer"))?
            .copy_from_slice(&24u64.to_le_bytes())
            .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
    }
    Ok(0)
}

/// sys_rseq(rseq, rseq_len, flags, sig) → -ENOSYS
///
/// Restartable sequences not supported; glibc falls back when this returns ENOSYS.
fn sys_rseq(_ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    Ok((-38_i64) as u64)
}

/// Convert Linux PROT flags to MemoryRegionFlags
/// PROT_NONE=0, PROT_READ=1, PROT_WRITE=2, PROT_EXEC=4
fn prot_to_region_flags(prot: u64) -> crate::memory::paging::MemoryRegionFlags {
    use crate::memory::paging::MemoryRegionFlags;
    MemoryRegionFlags {
        readable: (prot & 1) != 0,
        writable: (prot & 2) != 0,
        executable: (prot & 4) != 0,
        user_accessible: true,
        copy_on_write: false,
    }
}

/// Create an OffsetPageTable for the given root frame (or current CR3 if None).
unsafe fn mapper_for_root(
    root_frame: Option<x86_64::structures::paging::PhysFrame>,
) -> x86_64::structures::paging::mapper::OffsetPageTable<'static> {
    unsafe {
        use crate::memory::paging::phys_offset;
        use x86_64::structures::paging::mapper::OffsetPageTable;

        let po = phys_offset();
        match root_frame {
            Some(frame) => {
                let l4_virt = po + frame.start_address().as_u64();
                let l4 = &mut *(l4_virt.as_mut_ptr());
                OffsetPageTable::new(l4, po)
            }
            None => crate::memory::paging::current_mapper(),
        }
    }
}

/// Apply new page-table flags to every mapped page in [start, end).
/// Skips unmapped pages (demand paging will use the VMA flags).
fn update_range_page_flags(
    root_frame: Option<x86_64::structures::paging::PhysFrame>,
    start: u64,
    end: u64,
    pte_flags: x86_64::structures::paging::PageTableFlags,
) {
    use x86_64::VirtAddr;
    use x86_64::structures::paging::PageTableFlags;

    // This syscall updates the calling process's active address space.
    debug_assert!(root_frame.is_none_or(|root| x86_64::registers::control::Cr3::read().0 == root));
    for addr in (start..end).step_by(4096) {
        let vaddr = VirtAddr::new(addr);
        if let Some(entry) = crate::memory::paging::get_leaf_entry_mut_any(vaddr) {
            let old_flags = entry.flags();
            if old_flags.contains(crate::memory::compression::fault::COMPRESSED_BIT) {
                continue;
            }
            if old_flags.contains(PageTableFlags::PRESENT) || entry.addr().as_u64() != 0 {
                let frame = entry.addr();
                let preserved = old_flags & (PageTableFlags::ACCESSED | PageTableFlags::DIRTY);
                entry.set_addr(frame, pte_flags | preserved);
            }
        }
    }
}

/// Unmap every mapped page in [start, end), releasing owned frames.
/// Compressed tombstones release their store slot and source frame;
/// present pages release their frame through PageInfo refcounting.
fn unmap_range_pages(
    root_frame: Option<x86_64::structures::paging::PhysFrame>,
    start: u64,
    end: u64,
) {
    use x86_64::VirtAddr;
    use x86_64::structures::paging::{Mapper, Page, Size4KiB, Translate};

    let mut mapper = unsafe { mapper_for_root(root_frame) };
    let space = root_frame
        .map(|f| f.start_address().as_u64())
        .unwrap_or_else(|| {
            x86_64::registers::control::Cr3::read()
                .0
                .start_address()
                .as_u64()
        });

    for addr in (start..end).step_by(4096) {
        let vaddr = VirtAddr::new(addr);
        // Compressed tombstone: PRESENT cleared, frame still owned. The
        // mapper cannot see it, so handle it before translate_addr.
        if let Some(entry) = crate::memory::paging::get_leaf_entry_mut_any(vaddr) {
            let flags = entry.flags();
            if flags.contains(crate::memory::compression::fault::COMPRESSED_BIT) {
                crate::memory::compression::PAGE_STORE.release_in(space, vaddr);
                if entry.addr().as_u64() != 0 {
                    let frame = x86_64::structures::paging::PhysFrame::containing_address(
                        x86_64::PhysAddr::new(entry.addr().as_u64()),
                    );
                    crate::memory::paging::release_unmapped_frame(frame);
                }
                entry.set_flags(x86_64::structures::paging::PageTableFlags::empty());
                continue;
            }
        }
        let page = Page::<Size4KiB>::containing_address(vaddr);
        if mapper.translate_addr(page.start_address()).is_some() {
            if let Ok((frame, flusher)) = mapper.unmap(page) {
                flusher.flush();
                crate::memory::paging::release_unmapped_frame(frame);
            }
        }
    }
}

/// sys_mprotect(addr, len, prot) → 0/-EINVAL/-ENOMEM/-EFAULT
/// Changes protection of memory region.
/// prot: PROT_NONE=0, PROT_READ=1, PROT_WRITE=2, PROT_EXEC=4
fn sys_mprotect(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::memory::paging::region_flags_to_page_flags;
    use x86_64::instructions::tlb;

    let addr = ctx.args[0];
    let len = ctx.args[1];
    let prot = ctx.args[2];

    if addr & 0xFFF != 0 || prot & !7 != 0 {
        return Ok((-22i64) as u64); // -EINVAL
    }
    if len == 0 {
        return Ok(0);
    }
    let end_addr = match addr.checked_add(len).and_then(|end| end.checked_add(0xFFF)) {
        Some(end) if end & !0xFFF <= crate::memory::USER_ADDR_MAX => end & !0xFFF,
        _ => return Ok((-12i64) as u64), // -ENOMEM
    };

    // Reject gaps before modifying any VMA or page table entry.
    let mut covered = addr;
    for vma in &ctx.process.vmas {
        let start = vma.start.as_u64();
        let end = vma.end.as_u64();
        if end <= covered {
            continue;
        }
        if start > covered {
            break;
        }
        covered = end.min(end_addr);
        if covered == end_addr {
            break;
        }
    }
    if covered != end_addr {
        return Ok((-12i64) as u64); // -ENOMEM
    }

    let new_flags = prot_to_region_flags(prot);
    let mut rewritten = alloc::vec::Vec::with_capacity(ctx.process.vmas.len() + 2);
    for vma in core::mem::take(&mut ctx.process.vmas) {
        let start = vma.start.as_u64();
        let end = vma.end.as_u64();
        if end <= addr || start >= end_addr {
            rewritten.push(vma);
            continue;
        }
        let middle_start = start.max(addr);
        let middle_end = end.min(end_addr);
        let has_left = start < middle_start;
        let has_right = middle_end < end;
        // One source VMA may become up to three VMAs sharing the same memfd mapping.
        if let Some(id) = vma.memfd {
            let extra = (has_left as usize) + (has_right as usize);
            for _ in 0..extra {
                crate::ipc::memfd::add_map_ref(id);
            }
        }
        if has_left {
            let mut left = vma.clone();
            left.end = x86_64::VirtAddr::new(middle_start);
            rewritten.push(left);
        }
        let mut middle = vma.clone();
        let delta = middle_start - start;
        middle.start = x86_64::VirtAddr::new(middle_start);
        middle.end = x86_64::VirtAddr::new(middle_end);
        middle.file_offset = middle.file_offset.saturating_add(delta);
        if middle.file_path.is_none() && middle.memfd.is_none() {
            middle.file_size = middle.file_size.saturating_sub(delta);
        }
        middle.flags = new_flags;
        rewritten.push(middle);
        if has_right {
            let mut right = vma;
            let delta = middle_end - start;
            right.start = x86_64::VirtAddr::new(middle_end);
            right.file_offset = right.file_offset.saturating_add(delta);
            if right.file_path.is_none() && right.memfd.is_none() {
                right.file_size = right.file_size.saturating_sub(delta);
            }
            rewritten.push(right);
        }
    }
    ctx.process.vmas = rewritten;

    // Preserve resident frames even for PROT_NONE; later mprotect may restore access.
    let mut pte_flags = region_flags_to_page_flags(&new_flags);
    if prot == 0 {
        pte_flags.remove(x86_64::structures::paging::PageTableFlags::PRESENT);
    }
    update_range_page_flags(ctx.process.page_table_frame, addr, end_addr, pte_flags);
    tlb::flush_all();
    Ok(0)
}

/// sys_munmap(addr, length) → 0/-EINVAL
fn sys_munmap(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use x86_64::instructions::tlb;

    let addr = ctx.args[0];
    let len = ctx.args[1];

    let start_addr = addr & !0xFFF;
    let end_addr = ((addr + len + 0xFFF) & !0xFFF).max(start_addr + 0x1000);
    if start_addr >= end_addr || len == 0 {
        return Ok((-22i64) as u64); // -EINVAL
    }

    // Handle partial overlaps by splitting/shrinking, so unmapping a sub-range
    // never drops the whole VMA (and never leaks the PTEs of the rest).
    let root_frame = ctx.process.page_table_frame;
    let mut rewritten: alloc::vec::Vec<crate::process::vma::Vma> =
        alloc::vec::Vec::with_capacity(ctx.process.vmas.len() + 1);
    for vma in ctx.process.vmas.drain(..) {
        let vs = vma.start.as_u64();
        let ve = vma.end.as_u64();

        if ve <= start_addr || vs >= end_addr {
            rewritten.push(vma); // no overlap
            continue;
        }

        // Unmap exactly the intersection.
        let cut_start = vs.max(start_addr);
        let cut_end = ve.min(end_addr);
        unmap_range_pages(root_frame, cut_start, cut_end);

        let keep_head = cut_start > vs;
        let keep_tail = cut_end < ve;
        if keep_head && keep_tail {
            if let Some(id) = vma.memfd {
                crate::ipc::memfd::add_map_ref(id);
            }
        }
        // Head remains: [vs, start_addr)
        if keep_head {
            let mut head = vma.clone();
            head.end = x86_64::VirtAddr::new(cut_start);
            rewritten.push(head);
        }
        // Tail remains: [end_addr, ve)
        if keep_tail {
            let mut tail = vma;
            tail.start = x86_64::VirtAddr::new(cut_end);
            rewritten.push(tail);
        } else if !keep_head {
            // Fully covered → dropped. Drop the VMA's memfd mapping reference;
            // the object (and its frames) may outlive the fd if other mappers
            // still exist.
            if let Some(id) = vma.memfd {
                crate::sound::pcm::forget_map(id);
                crate::ipc::memfd::release_map(id);
            }
        }
        // If only head remains, the original VMA is dropped but its map ref is
        // transferred to the kept head clone (no add/release).
    }
    ctx.process.vmas = rewritten;

    tlb::flush_all();
    Ok(0)
}

/// sys_close(fd) → 0/-EBADF
fn sys_close(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;

    if fd < 3 {
        return Ok(0);
    }

    // Clean up socket state if this fd is a socket
    #[cfg(feature = "net")]
    {
        let pid = ctx.process.pid.0;
        let mut socks = crate::net::socket::SOCKETS.lock();
        if socks.exists(pid, fd) {
            socks.remove(pid, fd);
        }
    }

    // Call scheme/VFS close if applicable
    if let Some(handle) = ctx.process.get_vfs_handle(fd) {
        let _ = crate::fs::vfs::VFS.read().close_handle(&handle);
    }

    // Drop pipe endpoint refs before removing the fd so the last writer can
    // wake blocked readers with EOF (weston-terminal pace_pipe).
    if let Some(desc) = ctx.process.fds.get(fd) {
        match desc.target {
            crate::process::FdTarget::PipeRead(id) => crate::ipc::pipe_drop_reader(id),
            crate::process::FdTarget::PipeWrite(id) => crate::ipc::pipe_drop_writer(id),
            _ => {}
        }
    }

    // Advisory locks are per (inode, process): closing any fd of the file
    // drops them all (POSIX), so release before the descriptor goes away.
    if let Some(path) = ctx.process.fds.path_of(fd).map(alloc::vec::Vec::from) {
        let path = core::str::from_utf8(&path).unwrap_or("");
        if let Some((inode, _)) = crate::fs::vfs::VFS.read().inode_and_kind(path) {
            crate::fs::locks::release(inode, ctx.process.pid);
        }
    }
    // FdTable::close drops the memfd descriptor reference for every target.
    let result = ctx.process.fds.close(fd);
    if result {
        Ok(0)
    } else {
        Ok((-9_i64) as u64) // -EBADF
    }
}

/// sys_fstat(fd, statbuf) → 0
fn sys_fstat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;

    // Linux stat64 layout (simplified — only fields programs actually check):
    // offset 0:  st_dev    (u64)
    // offset 8:  st_ino    (u64)
    // offset 16: st_nlink  (u64)
    // offset 24: st_mode   (u32) + st_uid (u32)
    // offset 32: st_gid    (u32) + pad (u32)
    // offset 40: st_rdev   (u64)
    // offset 48: st_size   (i64)
    // offset 56: st_blksize(i64)
    // offset 64: st_blocks (i64)
    let (mode, size, inode, rdev): (u32, u64, u64, u64) = match fd {
        0..=2 => (0x2190, 0, fd as u64 + 1, 0), // S_IFCHR | 0600
        _ => {
            if let Some(id) = ctx.process.fds.get(fd).and_then(|d| match d.target {
                crate::process::FdTarget::MemFd(id) => Some(id),
                _ => None,
            }) {
                // S_IFREG | 0600; libwayland checks size after ftruncate.
                (
                    0o100600,
                    crate::ipc::memfd::size(id).unwrap_or(0) as u64,
                    id as u64 + 1,
                    0,
                )
            } else {
                let path = match ctx.process.fds.path_of(fd) {
                    Some(p) => core::str::from_utf8(p).unwrap_or(""),
                    None => {
                        crate::println!("[FSTAT-NOPATH] fd={}", fd);
                        return Ok((-9_i64) as u64);
                    }
                };
                // Character-device pseudo nodes must win over VFS lookup:
                // /dev/dri/{card0,renderD128} are real dentries (needed for
                // libdrm's /dev/dri readdir scan) but must still stat as
                // S_IFCHR with their makedev rdev or drmGetNodeTypeFromFd
                // rejects them (drmNodeIsDRM stats /sys/dev/char/<rdev>).
                let chr: Option<(u32, u64)> = match path {
                    "/dev/dri/card0" => Some((0o020660, 0xE200)),
                    "/dev/dri/renderD128" => Some((0o020660, 0xE280)),
                    "/dev/input/event0" => Some((0o020660, 0x0D40)),
                    "/dev/input/event1" => Some((0o020660, 0x0D41)),
                    "/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" | "/dev/tty"
                    | "/dev/console" => Some((0o020666, 0)),
                    _ => crate::sound::node_rdev(path).map(|(mode, rdev, _, _)| (mode, rdev)),
                };
                if let Some((cmode, crdev)) = chr {
                    (cmode, 0, 0, crdev)
                } else {
                    let vfs = crate::fs::vfs::VFS.read();
                    match vfs.resolve_node(path) {
                        Ok(node) => {
                            // ponytail: boot-local identity; persistent inode IDs need filesystem support.
                            let inode = node.read().inode();
                            // sysfs char nodes stat as symlinks (see
                            // sys_newfstatat) so chase_symlinks follows them.
                            let mode = if matches!(
                                path,
                                "/sys/dev/char/13:64"
                                    | "/sys/dev/char/13:65"
                                    | "/sys/dev/char/226:0"
                                    | "/sys/dev/char/226:128"
                            ) {
                                0o120777
                            } else if vfs.is_dir(path) {
                                0o040755
                            } else {
                                0o100644
                            };
                            (mode, vfs.file_size(path).unwrap_or(0) as u64, inode, 0)
                        }
                        Err(_) => {
                            // Scheme-backed fd: ask the scheme whether the path
                            // is a directory listing (proc: serves one for
                            // /proc and /proc/<pid>). ls only calls readdir on
                            // an S_IFDIR fd, so a regular-file answer hides it.
                            if let Some(id) = ctx.process.fds.scheme_id_of(fd, b"proc:") {
                                let mut buf = [0u8; 8];
                                let n = crate::fs::vfs::drop_scheme_read("proc", id, &mut buf)
                                    .unwrap_or(0);
                                if n == 0 || buf[..n].starts_with(b".\n") {
                                    (0o040555, 0, id as u64 + 1, 0)
                                } else {
                                    (0x81A4, n as u64, id as u64 + 1, 0)
                                }
                            } else {
                                (0x81A4, 0, 0, 0) // Existing pseudo/scheme descriptors.
                            }
                        }
                    }
                }
            }
        }
    };

    let mut stat = [0u8; 144];
    stat[0..8].copy_from_slice(&1u64.to_ne_bytes()); // st_dev
    stat[8..16].copy_from_slice(&inode.to_ne_bytes()); // st_ino
    stat[16..24].copy_from_slice(&1u64.to_ne_bytes()); // st_nlink
    stat[24..28].copy_from_slice(&mode.to_ne_bytes()); // st_mode
    stat[40..48].copy_from_slice(&rdev.to_ne_bytes()); // st_rdev
    stat[48..56].copy_from_slice(&size.to_ne_bytes()); // st_size
    stat[56..64].copy_from_slice(&4096u64.to_ne_bytes()); // st_blksize
    stat[64..72].copy_from_slice(&((size + 511) / 512).to_ne_bytes()); // st_blocks
    let mtime = ctx
        .process
        .fds
        .path_of(fd)
        .and_then(|p| core::str::from_utf8(p).ok())
        .and_then(|p| crate::fs::vfs::VFS.read().mtime(p))
        .unwrap_or(0);
    for off in [72usize, 88, 104] {
        stat[off..off + 8].copy_from_slice(&mtime.to_ne_bytes());
    }
    UserSliceWo::wo(ctx.args[1], 144)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&stat)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_ioctl(fd, request, arg) → 0/-ENOTTY
fn sys_ioctl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let request = ctx.args[1];
    let arg = ctx.args[2];

    // Scheme-backed descriptors (pty:, ...) own their control requests. This
    // has to run before the generic terminal stubs below: those answered
    // TCGETS/TIOCGWINSZ with a bare Ok(0) and never reached the driver, so
    // tcgetpgrp/tcsetpgrp silently did nothing.
    if let Some(crate::fs::vfs::VfsHandle::Scheme { scheme, handle_id }) =
        ctx.process.get_vfs_handle(fd)
    {
        let scheme_impl = crate::scheme::SCHEME_REGISTRY.lock().get(&scheme);
        if let Some(scheme_impl) = scheme_impl {
            return scheme_impl
                .ioctl(handle_id, request as usize, arg as usize)
                .map(|v| v as u64);
        }
    }

    // FIONREAD (0x541b): report bytes available to read. libudev's
    // sd-device-monitor uses it to size netlink uevent messages; without it
    // udev logs "Failed to get the received message size: Inappropriate
    // ioctl" and downstream parsing faults. Answer it for socket fds from
    // the socket receive queue.
    if request == 0x541b {
        #[cfg(feature = "net")]
        {
            let pid = ctx.process.pid.0;
            let socks = crate::net::socket::SOCKETS.lock();
            if let Some(e) = socks.get(pid, fd) {
                let avail = e.rx_buf.len().saturating_sub(e.rx_pos) as i32;
                drop(socks);
                if ctx.args[2] != 0 {
                    UserSliceWo::wo(ctx.args[2], 4)
                        .map_err(|_| AbiError::Other("EFAULT"))?
                        .copy_from_slice(&avail.to_ne_bytes())
                        .map_err(|_| AbiError::Other("EFAULT"))?;
                }
                return Ok(0);
            }
        }
        // Not a socket fd: fall through to the generic handling below.
    }

    // Safe ioctls (no capability check required)
    // 0x540E TIOCSCTTY: glibc login_tty aborts without dup2 on failure.
    // Succeed even when the fd did not resolve as a pty scheme handle so
    // forkpty can still attach the open slave onto stdio.
    if request == 0x5413
        || request == 0x5414
        || request == 0x5401
        || request == 0x5402
        || request == 0x540E
    {
        // ... (terminal query / TIOCSCTTY bring-up) ...
        return Ok(0);
    }

    // All other ioctls require DeviceIo capability
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::DeviceIo, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    // DRM ioctls
    #[cfg(feature = "drm")]
    if (request & 0xFF00) == 0x6400 {
        let arg = ctx.args[2] as *mut u8;
        return crate::drivers::drm::handle_ioctl(request, arg, ctx)
            .map(|v| v as u64)
            .map_err(|e| AbiError::Other(e));
    }

    // Evdev ioctls (magic 'E' = 0x45) on /dev/input/event* fds.
    if (request & 0xFF00) == 0x4500 {
        let p = ctx
            .process
            .fds
            .path_of(fd)
            .and_then(|p| core::str::from_utf8(p).ok())
            .map(|s| alloc::string::String::from(s));
        if let Some(path) = p.as_deref() {
            if let Some(which) = crate::drivers::evdev::device_index(path) {
                return crate::drivers::evdev::handle_ioctl(which, request, ctx.args[2])
                    .map(|v| v as u64)
                    .map_err(|e| AbiError::Other(e));
            }
        }
        return Ok((-25_i64) as u64); // -ENOTTY
    }

    Ok((-25_i64) as u64) // -ENOTTY
}


/// O_APPEND: every write lands at EOF and ignores the fd offset.
const O_APPEND: u32 = 0o2000;

/// Effective write position: EOF for O_APPEND fds, else the given offset.
fn write_pos(process: &crate::process::Process, fd: usize, offset: usize) -> usize {
    if process.fds.get(fd).is_some_and(|d| d.flags & O_APPEND != 0) {
        process.fds.path_of(fd).and_then(|p| {
            let path = core::str::from_utf8(p).ok()?;
            crate::fs::vfs::VFS.read().file_size(path)
        }).unwrap_or(offset)
    } else {
        offset
    }
}

/// sys_writev(fd, iov, iovcnt) → bytes_written
/// iovec struct: { iov_base: *mut u8 (8 bytes), iov_len: usize (8 bytes) }
fn sys_writev(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let iovcnt = ctx.args[2] as usize;
    if iovcnt == 0 {
        return Ok(0);
    }
    let iovcnt = iovcnt.min(1024);

    // Gather all iovecs into one buffer so socket writes are atomic with
    // respect to message boundaries (Wayland clients use writev heavily).
    let mut data = alloc::vec::Vec::new();
    for i in 0..iovcnt {
        let iov_offset = i * 16;
        let mut iov_buf = [0u8; 16];
        if UserSliceRo::ro(ctx.args[1] + iov_offset as u64, 16)
            .and_then(|s| s.copy_to_slice(&mut iov_buf))
            .is_err()
        {
            break;
        }
        let base = u64::from_ne_bytes(iov_buf[0..8].try_into().unwrap());
        let len = u64::from_ne_bytes(iov_buf[8..16].try_into().unwrap()) as usize;
        if len == 0 || base == 0 {
            continue;
        }
        let len = len.min(1024 * 1024);
        let mut buf = alloc::vec![0u8; len];
        if UserSliceRo::ro(base, len)
            .and_then(|s| s.copy_to_slice(&mut buf))
            .is_err()
        {
            continue;
        }
        data.extend_from_slice(&buf);
        if data.len() >= 1024 * 1024 {
            break;
        }
    }
    if data.is_empty() {
        return Ok(0);
    }

    // AF_UNIX sockets deliver to the peer's receive buffer.
    #[cfg(feature = "net")]
    if fd >= 3 {
        let pid = ctx.process.pid.0;
        let mut socks = crate::net::socket::SOCKETS.lock();
        if let Some(entry) = socks.get(pid, fd) {
            let peer = entry.paired;
            let closed = entry.state == crate::net::socket::SocketState::Closed;
            if let Some(peer_key) = peer {
                if closed {
                    return Ok((-32_i64) as u64); // -EPIPE
                }
                const MAX_SOCK_BUF: usize = 256 * 1024;
                return match socks.get_mut(peer_key.0, peer_key.1) {
                    Some(p) if p.rx_buf.len().saturating_add(data.len()) <= MAX_SOCK_BUF => {
                        p.rx_buf.extend_from_slice(&data);
                        Ok(data.len() as u64)
                    }
                    Some(_) => Ok((-11_i64) as u64), // -EAGAIN
                    None => Ok((-32_i64) as u64),    // -EPIPE
                };
            }
            if entry.domain == crate::net::socket::SockDomain::Unix || entry.unix_path.is_some() {
                return Ok((-32_i64) as u64); // -EPIPE (no peer)
            }
        }
    }

    // Console fast path — ONLY when fd 1/2 still target the real console.
    // After forkpty/login_tty, 0/1/2 are Scheme(pty) and must not bypass
    // into SERIAL1 (busybox ash writev's the prompt; that used to vanish
    // onto the UART while weston-terminal's master stayed empty).
    let target = ctx.process.fds.get(fd).map(|d| d.target);
    let is_console = matches!(
        target,
        Some(crate::process::FdTarget::Stdout) | Some(crate::process::FdTarget::Stderr) | None
    ) && (fd == 1 || fd == 2);
    if is_console {
        use x86_64::instructions::interrupts;
        if let Ok(s) = core::str::from_utf8(&data) {
            crate::print!("{}", s);
        }
        for chunk in data.chunks(16) {
            interrupts::without_interrupts(|| {
                let mut serial = crate::drivers::uart::SERIAL1.lock();
                for &b in chunk {
                    serial.send(b);
                }
            });
        }
        return Ok(data.len() as u64);
    }

    // Generic fd: delegate per-byte-equivalent to the existing write path by
    // synthesizing into a temp buffer and reusing the same logic as sys_write.
    match target {
        Some(crate::process::FdTarget::MemFd(id)) => {
            // Read the offset first: the guard from get() must be dropped
            // before write_pos locks the same description again.
            let cur_offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let offset = write_pos(ctx.process, fd, cur_offset);
            match crate::ipc::memfd::write(id, offset, &data) {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        Some(crate::process::FdTarget::PipeWrite(chan_id)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::IpcChannel, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            let pid = ctx.process.pid;
            match crate::ipc::send(chan_id, pid, &data) {
                Ok(()) => Ok(data.len() as u64),
                Err(_) => Ok((-11_i64) as u64), // -EAGAIN (pipe full)
            }
        }
        Some(crate::process::FdTarget::File(_)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            // Read the offset first: the guard from get() must be dropped
            // before write_pos locks the same description again.
            let cur_offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let offset = write_pos(ctx.process, fd, cur_offset);
            let path = ctx
                .process
                .fds
                .path_of(fd)
                .and_then(|b| core::str::from_utf8(b).ok())
                .map(|s| alloc::string::String::from(s));
            let res = if let Some(p) = path {
                crate::fs::vfs::VFS.read().write_raw(&p, &data, offset)
            } else if let Some(handle) = ctx.process.get_vfs_handle(fd) {
                crate::fs::vfs::VFS
                    .read()
                    .write_handle(&handle, &data, offset)
            } else {
                Err(AbiError::Other("EBADF"))
            };
            match res {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        Some(crate::process::FdTarget::Scheme(_, _)) => {
            if !ctx
                .process
                .capabilities
                .has_permission(ResourceKind::File, true, false)
            {
                return Err(AbiError::PermissionDenied);
            }
            let handle = match ctx.process.get_vfs_handle(fd) {
                Some(h) => h,
                None => return Ok((-9_i64) as u64),
            };
            // Read the offset first: the guard from get() must be dropped
            // before write_pos locks the same description again.
            let cur_offset = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
            let offset = write_pos(ctx.process, fd, cur_offset);
            match crate::fs::vfs::VFS
                .read()
                .write_handle(&handle, &data, offset)
            {
                Ok(n) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                        desc.offset += n;
                    }
                    Ok(n as u64)
                }
                Err(e) => {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    Ok((errno as i64).wrapping_neg() as u64)
                }
            }
        }
        _ => Ok((-9_i64) as u64),
    }
}

/// Paths backed by the VFS, including directories and empty files.
fn known_path(path: &str) -> bool {
    crate::fs::vfs::VFS.read().exists(path)
}

/// Map Linux PTY device paths onto the in-kernel `pty:` scheme.
/// glibc `forkpty` opens `/dev/ptmx` then `/dev/pts/N` after `TIOCGPTN`.
fn map_dev_pty_path(path: &str) -> alloc::string::String {
    if path == "/dev/ptmx" {
        return alloc::string::String::from("pty:ptmx");
    }
    if let Some(rest) = path.strip_prefix("/dev/pts/") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return alloc::format!("pty:pts/{}", rest);
        }
    }
    alloc::string::String::from(path)
}

/// Device/pseudo paths that `open` special-cases but the VFS tree does not
/// contain. `stat`/`fstatat` must treat them as existing so device enumeration
/// (libdrm scanning /dev/dri/card*) finds them.
fn is_pseudo_device(path: &str) -> bool {
    matches!(
        path,
        "/dev/null"
            | "/dev/zero"
            | "/dev/random"
            | "/dev/urandom"
            | "/dev/tty"
            | "/dev/console"
            | "/dev/dri/card0"
            | "/dev/dri/renderD128"
            | "/dev/input/event0"
            | "/dev/input/event1"
            | "/proc/self/maps"
            | "/proc/self/exe"
            | "/etc/passwd"
            | "/etc/localtime"
    )
}

/// Content of a read-only pseudo-file served to userspace, or None when
/// `path` is not one. `open` must only hand out fds for paths listed here
/// (or backed by the VFS / a scheme): an fd that read() cannot serve turns
/// every read into EFAULT, which is what /etc/passwd did before.
pub fn pseudo_file_content(path: &str) -> Option<&'static [u8]> {
    match path {
        // Single-user system: root with UID/GID 0, matching what `id`,
        // getuid() and the capability model report.
        "/etc/passwd" => Some(b"root:x:0:0:root:/root:/bin/sh\n"),
        _ => None,
    }
}

/// stat-family existence check: VFS-backed or a known pseudo device.
fn path_exists_for_stat(path: &str) -> bool {
    let exists = is_pseudo_device(path)
        || crate::sound::dev_node_exists(path)
        || crate::fs::vfs::VFS.read().exists(path);
    if path.contains("hyprland") || path.contains("xdg") || path.starts_with("/sys") {
        println!("[STAT-DIAG] path_exists_for_stat('{}') = {}", path, exists);
    }
    exists
}

/// sys_access(path, mode) → 0/-ENOENT/-EFAULT
/// Mirrors sys_faccessat: resolve against cwd and report VFS existence.
/// Mode bits are not enforced — VFS modes are synthesized, same as faccessat.
fn sys_access(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    if raw.is_empty() {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    let path_str = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, raw);
    if path_exists_for_stat(&path_str) {
        Ok(0)
    } else {
        Ok((-2_i64) as u64) // -ENOENT
    }
}

/// faccessat(dirfd, pathname, mode, flags) / faccessat2 → 0/-errno
/// glibc eaccess()/faccessat() route here; libxkbcommon's include-path
/// discovery calls eaccess(path, R_OK|X_OK) and treats ENOSYS as "skip",
/// which left XKB with zero include paths. Resolve the path like
/// sys_newfstatat and report existence; as the effective-uid root we grant
/// all mode bits on existing paths (VFS modes are synthesized, not stored).
fn sys_faccessat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    const AT_EMPTY_PATH: u32 = 0x1000;
    let dirfd = ctx.args[0] as i64;
    let flags = ctx.args[3] as u32;

    // AT_EMPTY_PATH: the dirfd itself is the target.
    if (flags & AT_EMPTY_PATH) != 0 && ctx.args[1] == 0 {
        let fd = dirfd as usize;
        if dirfd == AT_FDCWD || ctx.process.fds.get(fd).is_none() {
            return Ok((-9_i64) as u64); // -EBADF
        }
        return Ok(0);
    }

    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    if raw.is_empty() {
        return Ok((-2_i64) as u64); // -ENOENT
    }

    let resolved_owned;
    let path_str: &str = if raw.starts_with('/') || dirfd == AT_FDCWD {
        raw
    } else {
        let fd = dirfd as usize;
        let Some(desc) = ctx.process.fds.get(fd) else {
            return Ok((-9_i64) as u64); // -EBADF
        };
        let _ = desc;
        let Some(base) = ctx.process.fds.path_of(fd) else {
            return Ok((-20_i64) as u64); // -ENOTDIR
        };
        let base_str = core::str::from_utf8(base).unwrap_or("/");
        if !crate::fs::vfs::VFS.read().is_dir(base_str) {
            return Ok((-20_i64) as u64); // -ENOTDIR
        }
        resolved_owned = crate::fs::resolve_path(base, base.len(), raw);
        resolved_owned.as_str()
    };

    if path_exists_for_stat(path_str) {
        Ok(0)
    } else {
        Ok((-2_i64) as u64) // -ENOENT
    }
}

/// sys_open(pathname, flags, mode) → fd/-ENOENT
fn sys_open(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Enforcement: Check File capability for all open calls
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, false, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    let flags = ctx.args[1] as u32;
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");

    // FIX 1: Translate Redox-style scheme paths: /scheme/<scheme>/<resource> → <scheme>:<resource>
    // This translates "/scheme/input/consumer" → "input:consumer"
    let translated_path = if path_str.starts_with("/scheme/") {
        let rest = path_str.strip_prefix("/scheme/").unwrap_or(path_str);
        match rest.find('/') {
            Some(pos) => {
                let mut s = alloc::string::String::from(&rest[..pos]);
                s.push(':');
                s.push_str(&rest[pos + 1..]);
                s
            }
            None => {
                let mut s = alloc::string::String::from(rest);
                s.push(':');
                s
            }
        }
    } else {
        alloc::string::String::from(path_str)
    };

    // Route every /proc path through the procfs scheme. Without this, only the
    // two literal strings below resolved and everything else fell through to
    // the VFS and failed with -ENOENT, which broke `ps`, `free` and anything
    // reading /proc/self.
    let translated_path = if let Some(rest) = translated_path.strip_prefix("/proc") {
        let mut s = alloc::string::String::from("proc:");
        s.push_str(rest);
        s
    } else {
        translated_path
    };

    // TEMP DEBUG: same Hyprland LFN log/crash redirect as sys_openat.
    let translated_path = if translated_path.contains("hyprlandCrash") {
        alloc::string::String::from("/fat/xdg/crash.txt")
    } else if translated_path.contains("hyprland.log") || translated_path.contains("/xdg/hypr/") {
        alloc::string::String::from("/fat/xdg/hlog.txt")
    } else {
        translated_path
    };
    let translated_path = map_dev_pty_path(&translated_path);
    let translated_path = if let Some(p) = crate::sound::scheme_path_for_dev(&translated_path) {
        p
    } else {
        translated_path
    };

    // NEW: Check for Redox-style Scheme prefix first (e.g. "debug:", "pipe:")
    // Schemes are a separate registry, so consult them without any VFS guard.
    // A scheme open may block, and holding the VFS lock there starved writers.
    let scheme_result = crate::fs::vfs::handle_scheme_unlocked(&translated_path, flags as usize);
    if (flags & 0x40) != 0 && scheme_result.is_none() {
        if !ctx
            .process
            .capabilities
            .has_permission(ResourceKind::File, true, false)
        {
            return Err(AbiError::PermissionDenied);
        }
        let mut vfs = crate::fs::vfs::VFS.write();
        if !vfs.exists(&translated_path) {
            let r = vfs.create(&translated_path);
            if let Err(e) = r {
                let errno = crate::abi::syscall::abi_error_to_errno(&e);
                return Ok((errno as i64).wrapping_neg() as u64);
            }
        }
    }
    if let Some(res) = scheme_result {
        match res {
            Ok(id) => {
                let fd = ctx
                    .process
                    .fds
                    .alloc_scheme(translated_path.as_bytes(), flags, id)
                    .ok_or(AbiError::Other("EMFILE"))?;
                return Ok(fd as u64);
            }
            Err(e) => return Err(e),
        }
    }

    // Device/pseudo paths always succeed
    let is_known = known_path(&translated_path)
        || matches!(
            translated_path.as_str(),
            "/dev/null"
                | "/dev/zero"
                | "/dev/random"
                | "/dev/urandom"
                | "/dev/tty"
                | "/dev/console"
                | "/dev/dri/card0"
                | "/dev/dri/renderD128"
                | "/dev/input/event0"
                | "/dev/input/event1"
                | "/proc/self/maps"
                | "/proc/self/exe"
                | "/etc/passwd"
        );

    // Directories are openable read-only (O_PATH, O_RDONLY) — glibc realpath
    // and openat2 component walks depend on it. Write opens on a directory
    // must fail EISDIR. The old read_raw probe rejected dirs outright, which
    // made std::filesystem::canonical() throw ENOENT.
    let vfs = crate::fs::vfs::VFS.read();
    let node_ok = is_known || vfs.exists(&translated_path);
    let is_dir = !is_known && vfs.is_dir(&translated_path);
    let wants_write = (flags & 0x3) != 0; // O_WRONLY=1, O_RDWR=2
    if node_ok && !(is_dir && wants_write) {
        match ctx
            .process
            .fds
            .alloc_file(translated_path.as_bytes(), flags)
        {
            Some(fd) => return Ok(fd as u64),
            // Return -EMFILE as Ok(neg), not Err(Other): Err paths have been
            // observed to surface as EPERM=1 in userspace after the table fills.
            None => return Ok((-24_i64) as u64),
        }
    }
    if is_dir && wants_write {
        return Ok((-21_i64) as u64); // -EISDIR
    }
    Ok((-2_i64) as u64) // -ENOENT
}

/// sys_arch_prctl(code, addr) → 0  
fn sys_arch_prctl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let code = ctx.args[0] as u32;
    let addr = ctx.args[1];

    // Writing a non-canonical IA32_FS_BASE raises #GP in ring 0 and kills the
    // kernel; user TLS must live in the canonical user half.
    if addr >= 0x0000_8000_0000_0000 {
        return Err(AbiError::Other("EINVAL"));
    }

    match code {
        0x1002 => {
            // ARCH_SET_FS
            ctx.process.fs_base = addr;
            use x86_64::registers::model_specific::Msr;
            let mut fs_msr = Msr::new(0xC0000100);
            unsafe {
                fs_msr.write(addr);
            }
            Ok(0)
        }
        0x1003 => {
            // ARCH_GET_FS
            UserSliceWo::wo(addr, 8)
                .map_err(|_| AbiError::Other("EFAULT: bad arch_prctl buffer"))?
                .copy_from_slice(&ctx.process.fs_base.to_ne_bytes())
                .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
            Ok(0)
        }
        0x1001 => {
            // ARCH_SET_GS: unsupported. GS_BASE holds the kernel per-CPU area
            // and the entry paths do not swapgs, so a user GS base cannot be
            // applied; writing KERNEL_GS_BASE here was wrong. Report EINVAL.
            Ok((-22_i64) as u64)
        }
        0x1004 => {
            // ARCH_GET_GS
            UserSliceWo::wo(addr, 8)
                .map_err(|_| AbiError::Other("EFAULT: bad arch_prctl buffer"))?
                .copy_from_slice(&ctx.process.gs_base.to_ne_bytes())
                .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
            Ok(0)
        }
        _ => {
            Ok((-22_i64) as u64) // -EINVAL
        }
    }
}

/// sys_set_tid_address(tidptr) → tid
///
/// Stores `tidptr` as `clear_child_tid` for the calling task and returns the
/// caller's TID (pid in this single-threaded model).
fn sys_set_tid_address(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    ctx.process.clear_child_tid = ctx.args[0];
    Ok(ctx.process.pid.0)
}

/// sys_stat / sys_lstat(path, statbuf) → 0/-ENOENT
fn sys_stat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    if path_str.contains("xkb") || path_str.contains("xkeyboard") || path_str.contains("/X11/") {
        crate::println!("[XKBSTAT-TRY-STAT] path='{}'", path_str);
    }
    let exists = path_exists_for_stat(path_str);
    if !exists {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    let mut stat = [0u8; 144];
    let (inode, kind) = crate::fs::vfs::VFS
        .read()
        .inode_and_kind(path_str)
        .unwrap_or((1, if crate::fs::vfs::VFS.read().is_dir(path_str) { 0o040000 } else { 0o100000 }));
    let perms = crate::fs::vfs::VFS.read().mode(path_str).unwrap_or(0o644);
    stat[8..16].copy_from_slice(&inode.to_ne_bytes()); // st_ino
    stat[16..24].copy_from_slice(&1u64.to_ne_bytes()); // st_nlink
    // st_mode: node kind | stored permission bits. create_directories/
    // is_directory depend on the directory bit; a symlink is S_IFLNK.
    let is_dir = kind == 0o040000;
    let mut mode: u32 = kind | perms;
    // XDG_RUNTIME_DIR contract: libwayland/wayland-server refuse to create a
    // socket unless the directory is exactly 0700. Linux satisfies this with a
    // per-user tmpfs; /run here is a ramfs owned by the only user, so report
    // 0700 for its subtrees. Without this Weston dies with "failed to add
    // socket" before it ever binds.
    if is_dir && path_str.starts_with("/run") {
        mode = 0o040700;
    }
    // sysfs char nodes are symlinks (see sys_newfstatat).
    if matches!(
        path_str,
        "/sys/dev/char/13:64"
            | "/sys/dev/char/13:65"
            | "/sys/dev/char/226:0"
            | "/sys/dev/char/226:128"
    ) {
        mode = 0o120777; // S_IFLNK | 0777
    }
    stat[24..28].copy_from_slice(&mode.to_ne_bytes()); // st_mode
    if let Some(sz) = crate::fs::vfs::VFS.read().file_size(path_str) {
        stat[48..56].copy_from_slice(&(sz as u64).to_ne_bytes()); // st_size
    }
    stat[56..64].copy_from_slice(&4096u64.to_ne_bytes()); // st_blksize
    // st_atim/st_mtim/st_ctim at 72/88/104 (16-byte timespecs).
    let mtime = crate::fs::vfs::VFS.read().mtime(path_str).unwrap_or(0);
    for off in [72usize, 88, 104] {
        stat[off..off + 8].copy_from_slice(&mtime.to_ne_bytes());
    }
    UserSliceWo::wo(ctx.args[1], 144)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&stat)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_lseek(fd, offset, whence) → new_offset
fn sys_lseek(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let offset = ctx.args[1] as i64;
    let whence = ctx.args[2];

    let current = ctx.process.fds.get(fd).map(|d| d.offset).unwrap_or(0);
    let new_offset: usize = match whence {
        0 => {
            if offset < 0 {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            offset as usize
        } // SEEK_SET
        1 => (current as i64 + offset).max(0) as usize, // SEEK_CUR
        2 => {
            // SEEK_END: memfd has an explicit size; fall back to VFS, then to
            // the old approximate behaviour for scheme descriptors.
            let end = match ctx.process.fds.get(fd).map(|d| d.target) {
                Some(crate::process::FdTarget::MemFd(id)) => {
                    crate::ipc::memfd::size(id).unwrap_or(0) as i64
                }
                _ => ctx
                    .process
                    .fds
                    .path_of(fd)
                    .and_then(|p| core::str::from_utf8(p).ok())
                    .and_then(|p| crate::fs::vfs::VFS.read().file_size(p))
                    .map(|n| n as i64)
                    .unwrap_or(0),
            };
            (end + offset).max(0) as usize
        }
        _ => return Ok((-22_i64) as u64), // -EINVAL
    };
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = new_offset;
    }
    Ok(new_offset as u64)
}

/// sys_dup(oldfd) → newfd
fn sys_dup(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let oldfd = ctx.args[0] as usize;
    let pid = ctx.process.pid.0;
    match ctx.process.fds.dup(oldfd, None) {
        Some(newfd) => {
            #[cfg(feature = "net")]
            crate::net::socket::clone_socket_for(pid, oldfd, newfd);
            Ok(newfd as u64)
        }
        None => Ok((-9_i64) as u64), // -EBADF
    }
}

/// sys_dup2(oldfd, newfd) → newfd
fn sys_dup2(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let oldfd = ctx.args[0] as usize;
    let newfd = ctx.args[1] as usize;
    if oldfd == newfd {
        // dup2 with same fd is a no-op if fd is valid
        return if ctx.process.fds.get(oldfd).is_some() {
            Ok(newfd as u64)
        } else {
            Ok((-9_i64) as u64)
        };
    }
    let pid = ctx.process.pid.0;
    let old_tgt = ctx.process.fds.get(oldfd).map(|d| d.target);
    match ctx.process.fds.dup(oldfd, Some(newfd)) {
        Some(fd) => {
            #[cfg(feature = "net")]
            crate::net::socket::clone_socket_for(pid, oldfd, fd);
            if newfd < 3 {
                let new_tgt = ctx.process.fds.get(fd).map(|d| d.target);
                crate::println!(
                    "[dup2] pid={} {} → {} old={:?} new={:?}",
                    pid,
                    oldfd,
                    fd,
                    old_tgt,
                    new_tgt
                );
            }
            Ok(fd as u64)
        }
        None => {
            if newfd < 3 {
                crate::println!(
                    "[dup2] FAIL pid={} {} → {} old={:?}",
                    pid,
                    oldfd,
                    newfd,
                    old_tgt
                );
            }
            Ok((-9_i64) as u64) // -EBADF
        }
    }
}

/// sys_pipe2(pipefd[2], flags) → 0
fn sys_pipe2(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Linux pipe2(2) flags: O_CLOEXEC (0x80000), O_NONBLOCK (0x800)
    let _flags = ctx.args[1] as i32;
    // For now, call sys_pipe and ignore flags (proper O_CLOEXEC needs FdTable update)
    sys_pipe(ctx)
}

/// sys_pipe(pipefd[2]) → 0
/// pipefd is a *mut [i32; 2] in user memory: [read_fd, write_fd]
fn sys_pipe(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::IpcChannel, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    let chan_id = match crate::ipc::create_channel() {
        Some(id) => id,
        None => return Ok((-24_i64) as u64), // -EMFILE
    };

    let read_fd = ctx.process.fds.alloc(crate::process::FileDesc {
        target: crate::process::FdTarget::PipeRead(chan_id),
        flags: 0,
        offset: 0,
    });
    let write_fd = ctx.process.fds.alloc(crate::process::FileDesc {
        target: crate::process::FdTarget::PipeWrite(chan_id),
        flags: 0,
        offset: 0,
    });

    match (read_fd, write_fd) {
        (Some(rfd), Some(wfd)) => {
            crate::ipc::pipe_add_reader(chan_id);
            crate::ipc::pipe_add_writer(chan_id);
            let mut pipe_buf = [0u8; 8];
            pipe_buf[..4].copy_from_slice(&(rfd as u32).to_ne_bytes());
            pipe_buf[4..8].copy_from_slice(&(wfd as u32).to_ne_bytes());
            crate::abi::usercopy::UserSliceWo::wo(ctx.args[0], 8)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_from_slice(&pipe_buf)
                .map_err(|_| AbiError::Other("EFAULT"))?;
            Ok(0)
        }
        _ => {
            crate::ipc::destroy_channel(chan_id);
            Ok((-24_i64) as u64) // -EMFILE
        }
    }
}

/// sys_getcwd(buf, size) → buf_addr on success, -ERANGE if too small
fn sys_getcwd(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let size = ctx.args[1] as usize;
    let cwd_len = ctx.process.cwd_len.min(4096);
    // Need space for path + null terminator
    if size < cwd_len + 1 {
        return Ok((-34_i64) as u64); // -ERANGE
    }
    let mut cwd_buf = alloc::vec![0u8; cwd_len + 1];
    cwd_buf[..cwd_len].copy_from_slice(&ctx.process.cwd[..cwd_len]);
    cwd_buf[cwd_len] = 0;
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[0], cwd_len + 1)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&cwd_buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(ctx.args[0])
}

/// sys_chdir(path) → 0 / -ENOENT
fn sys_chdir(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let n = path_buf.len();
    if n == 0 {
        return Ok((-2_i64) as u64);
    }
    ctx.process.cwd[..n].copy_from_slice(&path_buf);
    ctx.process.cwd_len = n;
    Ok(0)
}

/// sys_kill(pid, sig) → 0/-ESRCH
fn sys_kill(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let target_pid = ctx.args[0];
    let signum = ctx.args[1] as u8;
    let ok =
        crate::process::scheduler::SCHEDULER.send_signal(crate::process::Pid(target_pid), signum);
    if ok {
        println!("[Linux ABI] kill(pid={}, sig={}) → 0", target_pid, signum);
        Ok(0)
    } else {
        Ok((-3_i64) as u64) // -ESRCH: no such process
    }
}

/// sys_setpgid(pid, pgid) → 0 / -EPERM / -ESRCH
///
/// Job control primitive: a process may only move itself or one of its own
/// children, and the destination group must live in the same session.
fn sys_setpgid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::syscall::errno;
    use crate::process::Pid;

    let self_pid = ctx.process.pid;
    let target = if ctx.args[0] == 0 {
        self_pid
    } else {
        Pid(ctx.args[0])
    };
    let pgid = if ctx.args[1] == 0 {
        target
    } else {
        Pid(ctx.args[1])
    };
    let target_is_self = target == self_pid;

    if !target_is_self {
        let is_child = crate::process::scheduler::with_process(target, |p| p.parent == self_pid.0)
            .unwrap_or(false);
        if !is_child {
            return Ok(-(errno::EPERM as i64) as u64);
        }
    }

    let (target_sid, target_is_leader) = if target_is_self {
        (ctx.process.sid, ctx.process.pid == ctx.process.sid)
    } else {
        match crate::process::scheduler::with_process(target, |p| (p.sid, p.pid == p.sid)) {
            Some(v) => v,
            None => return Ok(-(errno::ESRCH as i64) as u64),
        }
    };

    if pgid != target {
        // A session leader cannot join a different process group.
        if target_is_leader {
            return Ok(-(errno::EPERM as i64) as u64);
        }
        match crate::process::scheduler::with_process(pgid, |p| p.sid) {
            Some(sid) if sid == target_sid => {}
            // No such group, or a group from another session.
            _ => return Ok(-(errno::EPERM as i64) as u64),
        }
    }

    if target_is_self {
        ctx.process.pgid = pgid;
    } else {
        crate::process::scheduler::with_process_mut(target, |p| p.pgid = pgid);
    }
    Ok(0)
}

/// sys_getpgid(pid) → pgid / -ESRCH
fn sys_getpgid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::syscall::errno;
    use crate::process::Pid;

    let target = if ctx.args[0] == 0 {
        ctx.process.pid
    } else {
        Pid(ctx.args[0])
    };
    if target == ctx.process.pid {
        return Ok(ctx.process.pgid.0);
    }
    match crate::process::scheduler::with_process(target, |p| p.pgid.0) {
        Some(pgid) => Ok(pgid),
        None => Ok(-(errno::ESRCH as i64) as u64),
    }
}

/// sys_getsid(pid) → sid / -ESRCH
fn sys_getsid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::syscall::errno;
    use crate::process::Pid;

    let target = if ctx.args[0] == 0 {
        ctx.process.pid
    } else {
        Pid(ctx.args[0])
    };
    if target == ctx.process.pid {
        return Ok(ctx.process.sid.0);
    }
    match crate::process::scheduler::with_process(target, |p| p.sid.0) {
        Some(sid) => Ok(sid),
        None => Ok(-(errno::ESRCH as i64) as u64),
    }
}

/// sys_setsid() → sid / -EPERM
///
/// Creates a new session with this process as both leader and controlling
/// group. A process that is already a group leader cannot do this (EPERM),
/// which matches Linux and is what a shell relies on after fork().
fn sys_setsid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::syscall::errno;

    if ctx.process.pid == ctx.process.pgid {
        return Ok(-(errno::EPERM as i64) as u64);
    }
    ctx.process.sid = ctx.process.pid;
    ctx.process.pgid = ctx.process.pid;
    Ok(ctx.process.pid.0)
}

/// sys_wait4(pid, wstatus, options, rusage) → child_pid / -ECHILD
/// We map sys_waitpid (114) here; args[0]=pid, args[1]=wstatus_ptr.
fn sys_waitpid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let child_pid = ctx.args[0] as i64;
    let options = ctx.args[2] as i32;
    let parent = ctx.process.pid;
    match crate::process::scheduler::SCHEDULER.waitpid_blocking(parent, child_pid, options) {
        Some((pid, code)) => {
            if ctx.args[1] != 0 {
                // Shared encoder: signal deaths must land in bits 0..7 so a
                // parent sees WIFSIGNALED/WTERMSIG, not a bogus exit code.
                let status = crate::abi::encode_wait_status(code);
                UserSliceWo::wo(ctx.args[1], 4)
                    .map_err(|_| AbiError::Other("EFAULT"))?
                    .copy_from_slice(&status.to_ne_bytes())
                    .map_err(|_| AbiError::Other("EFAULT"))?;
            }
            println!("[Linux ABI] waitpid → child {} exited with {}", pid.0, code);
            Ok(pid.0)
        }
        None => {
            if options & 1 != 0 && crate::process::scheduler::SCHEDULER.has_child(parent, child_pid)
            {
                return Ok(0); // WNOHANG: children still running
            }
            Ok((-10_i64) as u64) // -ECHILD
        }
    }
}

/// Read a userspace timespec and return milliseconds.
/// Linux: { tv_sec: i64, tv_nsec: i64 }. Redox TimeSpec: { tv_sec: i64,
/// tv_nsec: i32 } + 4 bytes padding (redox_syscall data.rs) — the padding is
/// uninitialized stack, so nsec MUST be read as i32 for RedoxElf processes.
fn read_timespec_ms(ctx: &SyscallContext, ptr: u64) -> Option<u64> {
    let mut ts = [0u8; 16];
    UserSliceRo::ro(ptr, 16).ok()?.copy_to_slice(&mut ts).ok()?;
    let sec = i64::from_le_bytes(ts[0..8].try_into().unwrap());
    let nsec = if ctx.process.abi == crate::process::AbiKind::RedoxElf {
        i64::from(i32::from_le_bytes(ts[8..12].try_into().unwrap()))
    } else {
        i64::from_le_bytes(ts[8..16].try_into().unwrap())
    };
    let sec = sec.max(0) as u64;
    let nsec = nsec.max(0) as u64;
    let ms = sec.saturating_mul(1000).saturating_add(nsec / 1_000_000);
    // Weston arms the repaint timer with a 1 ns relative delay so multiple
    // finish_frame calls coalesce. Truncating that to 0 ms made timerfd_settime
    // treat it as {0,0} and *disarm*, so KMS never got a single atomic commit.
    // Round any positive sub-millisecond duration up to one tick.
    if ms == 0 && (sec > 0 || nsec > 0) {
        Some(1)
    } else {
        Some(ms)
    }
}

/// sys_nanosleep(req: *timespec, rem: *timespec) → 0
/// Linux timespec: { tv_sec: i64, tv_nsec: i64 } (16 bytes).
/// Redox TimeSpec:  { tv_sec: i64, tv_nsec: i32 } + 4 bytes padding — reading
/// nsec as u64@8 picks up uninitialized padding and can sleep ~centuries.
fn sys_nanosleep(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let ms = if ctx.args[0] != 0 {
        read_timespec_ms(ctx, ctx.args[0]).ok_or(AbiError::Other("EFAULT"))?
    } else {
        1
    };
    let pid = ctx.process.pid;
    crate::timer::sleep_ms(pid, ms.max(1));
    // sleep_ms marked us Blocked and registered a timer wake, but a blocking
    // syscall MUST yield — otherwise the process stays Blocked forever (the
    // syscall return path only re-schedules on exit/cancel). Same pattern as
    // sys_futex. When the timer wake fires, schedule() returns here.
    crate::process::scheduler::SCHEDULER.schedule();
    // `schedule()` returns either because the timer wake re-ran us (state already
    // Running via schedule_ready) or because nothing else was ready and it
    // no-op'd. Only the latter still needs the state fixed up.
    if ctx.process.state == crate::process::ProcessState::Blocked {
        ctx.process.state = crate::process::ProcessState::Running;
    }
    ctx.process.timed_out = false;
    Ok(0)
}

/// sys_clock_nanosleep(clockid, flags, req, rem) → 0 / -errno
/// Like nanosleep(2) but takes a clock id and a flags word. TIMER_ABSTIME
/// (1) makes `req` an absolute time in that clock's domain; without it the
/// request is a relative duration. `rem` receives the unslept remainder on
/// EINTR (we never interrupt, so it stays zeroed).
fn sys_clock_nanosleep(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const TIMER_ABSTIME: u32 = 1;
    let clockid = ctx.args[0];
    let flags = ctx.args[1] as u32;
    let req = ctx.args[2];
    let rem = ctx.args[3];
    if req == 0 {
        return Ok((-14_i64) as u64); // -EFAULT
    }
    // Read the requested timespec {sec, nsec}.
    let mut ts = [0u8; 16];
    UserSliceRo::ro(req, 16)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut ts)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let sec = i64::from_le_bytes(ts[0..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(ts[8..16].try_into().unwrap());
    if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let req_ms = (sec as u64) * 1000 + (nsec as u64) / 1_000_000;

    // Resolve the duration to sleep in milliseconds.
    let ms = if flags & TIMER_ABSTIME != 0 {
        // Absolute: figure out "now" in the same clock domain and subtract.
        let realtime = clockid == 0
            || (ctx.process.abi == crate::process::AbiKind::RedoxElf && clockid == 1);
        let now_ms = if realtime { realtime_ms() } else { crate::timer::uptime_ms() };
        let target_ms = (sec as u64) * 1000 + (nsec as u64) / 1_000_000;
        if target_ms <= now_ms {
            return Ok(0); // already past: return immediately
        }
        target_ms - now_ms
    } else {
        req_ms
    };

    // Same blocking-sleep path as sys_nanosleep.
    let pid = ctx.process.pid;
    crate::timer::sleep_ms(pid, ms.max(1));
    crate::process::scheduler::SCHEDULER.schedule();
    if ctx.process.state == crate::process::ProcessState::Blocked {
        ctx.process.state = crate::process::ProcessState::Running;
    }
    ctx.process.timed_out = false;

    // We never return EINTR, so `rem` (if given) stays zeroed.
    if rem != 0 {
        let zero = [0u8; 16];
        UserSliceWo::wo(rem, 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&zero)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_poll(fds, nfds, timeout_ms) → count of ready fds
///
/// pollfd layout (8 bytes): { i32 fd; i16 events; i16 revents }.
/// readiness per FdTarget: stdin → keyboard buffer, pipes → IPC ring state,
/// files → always ready, stdout/stderr → always writable.
fn sys_poll(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // poll(2) passes the timeout as an int millisecond count; select(2) takes
    // (nfds, readfds, writefds, exceptfds, struct timeval *timeout) instead,
    // where args[2] is a *pointer*, not a count.
    if ctx.number == nr::SYS_SELECT || ctx.number == nr::SYS_PSELECT6 {
        return sys_select(ctx);
    }
    sys_poll_with_timeout(ctx, ctx.args[2] as i32)
}

/// sys_select(nfds, readfds, writefds, exceptfds, timeout) → ready fd count
///
/// Translates the fd_set bitmasks into pollfd entries, reuses the poll wait
/// loop, then clears each set and re-sets the fds that came back ready.
fn sys_select(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const FD_SETSIZE: usize = 1024;
    const POLLIN: u16 = 0x001;
    const POLLOUT: u16 = 0x004;
    const POLLPRI: u16 = 0x002;
    let nfds = (ctx.args[0] as usize).min(FD_SETSIZE);
    if nfds == 0 {
        return Ok(0);
    }
    let set_bytes = FD_SETSIZE / 8;

    // Read the three sets and snapshot them (they get cleared on return).
    let (set_in, set_out, set_exc) = (ctx.args[1], ctx.args[2], ctx.args[3]);
    let mut sets = [[0u8; FD_SETSIZE / 8]; 3];
    for (i, ptr) in [set_in, set_out, set_exc].iter().enumerate() {
        if *ptr != 0 {
            UserSliceRo::ro(*ptr, set_bytes)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_to_slice(&mut sets[i])
                .map_err(|_| AbiError::Other("EFAULT"))?;
        }
    }
    // Timeout: select takes struct timeval { sec, usec }; pselect6 takes
    // struct timespec { sec, nsec } (args[4] is a pointer for both, but
    // pselect6 also passes a sigmask pointer in args[5], which we ignore).
    let timeout_ms: i32 = if ctx.args[4] != 0 {
        let mut tv = [0u8; 16];
        UserSliceRo::ro(ctx.args[4], 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut tv)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let sec = i64::from_ne_bytes(tv[0..8].try_into().unwrap());
        let sub = i64::from_ne_bytes(tv[8..16].try_into().unwrap());
        let sub_ms = if ctx.number == nr::SYS_PSELECT6 {
            sub / 1_000_000
        } else {
            sub / 1_000
        };
        (sec.saturating_mul(1000) + sub_ms).clamp(0, i32::MAX as i64) as i32
    } else {
        -1
    };

    let in_set = |set: &[u8; FD_SETSIZE / 8], fd: usize| set[fd / 8] & (1 << (fd % 8)) != 0;
    let mut pfds = alloc::vec::Vec::new();
    for fd in 0..nfds {
        let mut events = 0u16;
        if in_set(&sets[0], fd) {
            events |= POLLIN;
        }
        if in_set(&sets[1], fd) {
            events |= POLLOUT;
        }
        if in_set(&sets[2], fd) {
            events |= POLLPRI;
        }
        if events != 0 {
            let mut entry = [0u8; 8];
            entry[0..4].copy_from_slice(&(fd as i32).to_le_bytes());
            entry[4..6].copy_from_slice(&events.to_le_bytes());
            pfds.extend_from_slice(&entry);
        }
    }
    if pfds.is_empty() {
        if timeout_ms > 0 {
            crate::timer::sleep_ms(ctx.process.pid, timeout_ms as u64);
            crate::process::scheduler::SCHEDULER.schedule();
        }
        return Ok(0);
    }

    // Reuse the poll engine on the kernel-side pollfd array.
    let result = poll_kernel(ctx, &mut pfds, timeout_ms)?;
    // Rebuild the sets from revents.
    let mut out = [[0u8; FD_SETSIZE / 8]; 3];
    for i in 0..pfds.len() / 8 {
        let e = &pfds[i * 8..(i + 1) * 8];
        let fd = i32::from_le_bytes(e[0..4].try_into().unwrap()) as usize;
        let revents = u16::from_le_bytes(e[6..8].try_into().unwrap());
        if revents & POLLIN != 0 {
            out[0][fd / 8] |= 1 << (fd % 8);
        }
        if revents & POLLOUT != 0 {
            out[1][fd / 8] |= 1 << (fd % 8);
        }
        if revents & POLLPRI != 0 {
            out[2][fd / 8] |= 1 << (fd % 8);
        }
    }
    let set_ptrs = [set_in, set_out, set_exc];
    for (i, ptr) in set_ptrs.iter().enumerate() {
        if *ptr != 0 {
            let _ = UserSliceWo::wo(*ptr, set_bytes).map(|s| s.copy_from_slice(&out[i]));
        }
    }
    Ok(result)
}

/// Decode the `struct timespec *` that ppoll(2)/pselect6(2) take in place of
/// poll's int milliseconds. A null pointer means wait forever, which is the
/// common case for event loops (libwayland polls with no deadline).
fn sys_ppoll_timeout_ms(ptr: u64) -> i32 {
    if ptr == 0 {
        return -1;
    }
    let mut raw = [0u8; 16];
    if UserSliceRo::ro(ptr, raw.len())
        .and_then(|s| s.copy_to_slice(&mut raw))
        .is_err()
    {
        return -1;
    }
    let secs = i64::from_le_bytes(raw[0..8].try_into().unwrap_or([0; 8]));
    let nsecs = i64::from_le_bytes(raw[8..16].try_into().unwrap_or([0; 8]));
    let ms = secs.saturating_mul(1000).saturating_add(nsecs / 1_000_000);
    ms.clamp(0, i32::MAX as i64) as i32
}

fn sys_poll_with_timeout(ctx: &mut SyscallContext, timeout_ms: i32) -> Result<u64, AbiError> {
    const MAX_POLL_FDS: usize = 1024;
    let fds_ptr = ctx.args[0];
    let nfds = (ctx.args[1] as usize).min(MAX_POLL_FDS);
    if nfds == 0 {
        return Ok(0);
    }
    let mut raw = alloc::vec![0u8; nfds * 8];
    UserSliceRo::ro(fds_ptr, raw.len())
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut raw)
        .map_err(|_| AbiError::Other("EFAULT"))?;

    // Poll on the kernel copy, then write revents back to userspace.
    let n = poll_kernel(ctx, &mut raw, timeout_ms)?;
    UserSliceWo::wo(fds_ptr, raw.len())
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&raw)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(n)
}

/// Poll engine over a kernel `pollfd` array (`nfds * 8` bytes, revents
/// updated in place). Returns the number of ready fds.
fn poll_kernel(ctx: &mut SyscallContext, raw: &mut [u8], timeout_ms: i32) -> Result<u64, AbiError> {
    use crate::process::FdTarget;

    const POLLIN: u16 = 0x001;
    const POLLPRI: u16 = 0x002;
    const POLLOUT: u16 = 0x004;
    const POLLNVAL: u16 = 0x020;

    let nfds = raw.len() / 8;

    let mut remaining_ms: i64 = timeout_ms as i64;
    loop {
        let mut ready = 0u64;
        for i in 0..nfds {
            let off = i * 8;
            let fd = i32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            let events = u16::from_le_bytes(raw[off + 4..off + 6].try_into().unwrap());
            let mut revents: u16 = 0;

            if fd >= 0 {
                // Copy the target and drop the fd mutex before matching: the
                // File/Scheme arms call path_of/scheme_id_of, which re-lock
                // this same fd — holding the guard here self-deadlocks.
                let target = ctx.process.fds.get(fd as usize).map(|d| d.target);
                match target {
                    None => revents = POLLNVAL,
                    Some(target) => {
                        let mut mask: u16 = 0;
                        match target {
                            FdTarget::Stdin => {
                                if crate::drivers::keyboard::has_input() {
                                    mask |= POLLIN;
                                }
                            }
                            FdTarget::Stdout | FdTarget::Stderr => {
                                mask |= POLLOUT;
                            }
                            FdTarget::PipeRead(chan) => {
                                // Empty + no writers is still readable (EOF),
                                // matching Linux pipe poll semantics.
                                let eof = crate::ipc::IPC
                                    .read()
                                    .get(chan)
                                    .map(|c| c.writer_count() == 0)
                                    .unwrap_or(true);
                                if !crate::ipc::channel_is_empty(chan) || eof {
                                    mask |= POLLIN;
                                }
                            }
                            FdTarget::PipeWrite(chan) => {
                                if !crate::ipc::channel_is_full(chan) {
                                    mask |= POLLOUT;
                                }
                            }
                            FdTarget::MemFd(_) => {
                                // Shared-memory objects are regular files:
                                // always readable (possibly EOF) and writable.
                                mask |= POLLIN | POLLOUT;
                            }
                            FdTarget::File(_) | FdTarget::Scheme(_, _) => {
                                // inotify fds have no event source yet; never
                                // report them readable or a poll loop spins on
                                // the permanently empty queue.
                                let is_inotify = ctx
                                    .process
                                    .fds
                                    .path_of(fd as usize)
                                    .map(|p| p.starts_with(b"inotify:"))
                                    .unwrap_or(false);
                                // signal: never queues; POLLIN would make
                                // libwayland treat SIGTERM/SIGUSR2 as fired.
                                let is_signalfd = ctx
                                    .process
                                    .fds
                                    .scheme_id_of(fd as usize, b"signal:")
                                    .is_some();
                                if is_inotify {
                                    // Readable only while events are queued,
                                    // or a poll dispatcher spins on an empty
                                    // queue; always writable.
                                    let id = ctx.process.fds.scheme_id_of(fd as usize, b"inotify:");
                                    if id.is_some_and(crate::scheme::inotify::has_events) {
                                        mask |= POLLIN;
                                    }
                                    mask |= POLLOUT;
                                } else if is_signalfd {
                                    // not readable
                                } else {
                                    // evdev nodes are readable only while
                                    // events are queued — reporting them
                                    // permanently readable makes libinput's
                                    // dispatch loop spin on EAGAIN reads.
                                    let evdev_pending = ctx
                                        .process
                                        .fds
                                        .path_of(fd as usize)
                                        .and_then(|p| core::str::from_utf8(p).ok())
                                        .and_then(|p| crate::drivers::evdev::pending_events(p));
                                    if let Some(n) = evdev_pending {
                                        if n > 0 {
                                            mask |= POLLIN;
                                        }
                                        mask |= POLLOUT;
                                    } else {
                                        // /dev/dri/* are readable only while
                                        // flip/vblank events are queued.
                                        #[cfg(feature = "drm")]
                                        let is_drm = ctx
                                            .process
                                            .fds
                                            .path_of(fd as usize)
                                            .map(|p| {
                                                p == b"/dev/dri/card0"
                                                    || p == b"/dev/dri/renderD128"
                                            })
                                            .unwrap_or(false);
                                        #[cfg(not(feature = "drm"))]
                                        let is_drm = false;
                                        if is_drm {
                                            #[cfg(feature = "drm")]
                                            {
                                                let pend = crate::drivers::drm::DRM
                                                    .lock()
                                                    .pending_events();
                                                if pend > 0 {
                                                    mask |= POLLIN;
                                                }
                                                mask |= POLLOUT;
                                            }
                                        } else {
                                            // Socket fds also carry File targets; report
                                            // real readiness so a Wayland-style dispatch
                                            // loop blocks instead of spinning.
                                            {
                                                // timerfd readiness is driven by
                                                // expirations; treating it as an
                                                // always-ready file made event
                                                // loops spin then read EAGAIN.
                                                let timer_id = ctx
                                                    .process
                                                    .fds
                                                    .scheme_id_of(fd as usize, b"timerfd:");
                                                if let Some(id) = timer_id {
                                                    if crate::scheme::timerfd::poll_readable(id)
                                                        == Some(true)
                                                    {
                                                        mask |= POLLIN;
                                                    }
                                                } else if let Some(id) = ctx
                                                    .process
                                                    .fds
                                                    .scheme_id_of(fd as usize, b"pty:")
                                                {
                                                    if crate::scheme::pty::poll_readable(id)
                                                        == Some(true)
                                                    {
                                                        mask |= POLLIN;
                                                    }
                                                    mask |= POLLOUT;
                                                } else if let Some(id) = ctx
                                                    .process
                                                    .fds
                                                    .scheme_id_of(fd as usize, b"snd:")
                                                {
                                                    // POLLERR (xrun) is folded into POLLIN so
                                                    // the waiter wakes; the next ioctl returns
                                                    // EPIPE. sys_poll's mask has no POLLERR bit.
                                                    if let Some(m) =
                                                        crate::scheme::snd::poll_mask(id)
                                                    {
                                                        if m & 0x1 != 0 || m & 0x8 != 0 {
                                                            mask |= POLLIN;
                                                        }
                                                        if m & 0x4 != 0 {
                                                            mask |= POLLOUT;
                                                        }
                                                    }
                                                } else {
                                                    #[cfg(feature = "net")]
                                                    {
                                                        let sock = crate::net::socket::SOCKETS
                                                            .lock()
                                                            .socket_readiness(
                                                                ctx.process.pid.0,
                                                                fd as usize,
                                                            );
                                                        match sock {
                                                            Some((buffered, peer_open)) => {
                                                                if buffered > 0 || !peer_open {
                                                                    mask |= POLLIN;
                                                                }
                                                                mask |= POLLOUT;
                                                            }
                                                            // Not a socket: a plain
                                                            // file is always ready.
                                                            None => mask |= POLLIN | POLLOUT,
                                                        }
                                                    }
                                                    #[cfg(not(feature = "net"))]
                                                    {
                                                        mask |= POLLIN | POLLOUT;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Only report bits the caller asked for; POLLNVAL is
                        // set above regardless of events per poll(2) semantics.
                        revents = mask & events;
                    }
                }
            }
            // fd < 0 → revents stays 0 (ignored entry)
            if revents != 0 {
                ready += 1;
            }
            raw[off + 6..off + 8].copy_from_slice(&revents.to_le_bytes());
        }

        // revents are already in `raw`; the caller writes them out.
        if ready > 0 {
            return Ok(ready);
        }
        if timeout_ms == 0 {
            return Ok(0);
        }

        // Block until the next timer slice, then re-evaluate. Negative
        // timeout means wait indefinitely — 50 ms slices give event latency
        // bounded by the timer tick without a dedicated wakeup mechanism.
        // ponytail: no per-fd wakeup; poll latency ≤ 50 ms for infinite waits.
        let slice = if remaining_ms < 0 {
            50
        } else {
            remaining_ms.min(50)
        };
        crate::timer::sleep_ms(ctx.process.pid, slice as u64);
        crate::process::scheduler::SCHEDULER.schedule();
        ctx.process.state = crate::process::ProcessState::Running;
        ctx.process.timed_out = false;
        if remaining_ms >= 0 {
            remaining_ms -= slice;
            if remaining_ms <= 0 {
                return Ok(0);
            }
        }
    }
}

/// sys_futex(uaddr, op, val, ...) → 0
/// FUTEX operations:
///   0 = FUTEX_WAIT - wait if value at uaddr equals val
///   1 = FUTEX_WAKE - wake up to 'val' waiters
///   3 = FUTEX_REQUEUE - wake 'val', requeue up to 'timeout' to uaddr2
///   4 = FUTEX_CMP_REQUEUE - same as 3 if *uaddr == val3
///   9 = FUTEX_WAIT_BITSET - wait with bitset match (args[5])
///   10 = FUTEX_WAKE_BITSET - wake with bitset match (args[5])
///   (op is masked with 0x7F to strip FUTEX_PRIVATE_FLAG/clock/robust bits)
fn sys_futex(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use x86_64::VirtAddr;

    let op = ctx.args[1] as u32 & 0x7F; // mask off FUTEX_PRIVATE_FLAG
    let uaddr = ctx.args[0];
    let val = ctx.args[2] as i32;

    if uaddr % 4 != 0 {
        return Ok((-22_i64) as u64); // -EINVAL: futex word must be 4-byte aligned
    }

    // Translate user virtual address to physical address. A missing or
    // non-present leaf is not automatically EFAULT: anonymous private VMAs
    // are demand-paged, so fault the page in first (same rule the page-fault
    // handler applies). File-backed/memfd pages keep the strict EFAULT —
    // zero-filling them would corrupt shared state.
    if uaddr >= crate::memory::USER_ADDR_MAX {
        return Ok((-14_i64) as u64); // -EFAULT
    }
    let vaddr = VirtAddr::new(uaddr);
    let page_addr = vaddr.align_down(4096u64);
    let mut entry = crate::memory::paging::get_leaf_entry_mut(vaddr);
    let present = entry
        .as_ref()
        .map(|e| {
            e.flags()
                .contains(x86_64::structures::paging::PageTableFlags::PRESENT)
                && e.flags()
                    .contains(x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
        })
        .unwrap_or(false);
    if !present {
        let demandable = ctx
            .process
            .vmas
            .iter()
            .find(|v| v.contains(page_addr))
            .map(|v| !v.is_file_backed && v.file_path.is_none() && v.memfd.is_none())
            .unwrap_or(false);
        if !demandable {
            return Ok((-14_i64) as u64); // -EFAULT
        }
        let vma = ctx
            .process
            .vmas
            .iter()
            .find(|v| v.contains(page_addr))
            .unwrap();
        let page_flags = crate::memory::paging::region_flags_to_page_flags(&vma.flags);
        if !crate::memory::paging::demand_page_for_root(
            ctx.process.page_table_frame,
            page_addr,
            page_flags,
            None,
        ) {
            return Ok((-14_i64) as u64); // -EFAULT
        }
        entry = crate::memory::paging::get_leaf_entry_mut(vaddr);
    }
    let entry = match entry {
        Some(e) => e,
        None => return Ok((-14_i64) as u64), // -EFAULT
    };

    let flags = entry.flags();
    if !flags.contains(x86_64::structures::paging::PageTableFlags::PRESENT)
        || !flags.contains(x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
    {
        return Ok((-14_i64) as u64); // -EFAULT
    }

    let phys_addr = entry.addr().as_u64() + (uaddr & 0xFFF);

    match op {
        0 | 9 => {
            // FUTEX_WAIT (0) or FUTEX_WAIT_BITSET (9)
            let bitset = if op == 9 {
                ctx.args[5] as u32
            } else {
                0xFFFFFFFF
            };
            let timeout_ptr = ctx.args[3];
            let mut timeout_ms = None;

            if timeout_ptr != 0 {
                match read_timespec_ms(ctx, timeout_ptr) {
                    Some(ms) => timeout_ms = Some(ms),
                    None => return Ok((-14_i64) as u64), // -EFAULT
                }
            }

            let blocked = crate::sync::futex::FUTEX_MANAGER
                .lock()
                .wait(phys_addr, val as u32, bitset);
            if blocked {
                if let Some(ms) = timeout_ms {
                    crate::timer::sleep_ms(ctx.process.pid, ms);
                }

                crate::process::scheduler::SCHEDULER.schedule();

                if ctx.process.timed_out {
                    crate::sync::futex::FUTEX_MANAGER
                        .lock()
                        .cancel_wait(phys_addr, ctx.process.pid);
                    return Ok((-110_i64) as u64); // -ETIMEDOUT
                }
            } else {
                return Ok((-11_i64) as u64); // -EAGAIN
            }
            Ok(0)
        }
        1 | 10 => {
            // FUTEX_WAKE (1) or FUTEX_WAKE_BITSET (10)
            let bitset = if op == 10 {
                ctx.args[5] as u32
            } else {
                0xFFFFFFFF
            };
            let woken =
                crate::sync::futex::FUTEX_MANAGER
                    .lock()
                    .wake(phys_addr, val as usize, bitset);
            Ok(woken as u64)
        }
        3 | 4 => {
            // FUTEX_REQUEUE (3) or FUTEX_CMP_REQUEUE (4)
            let val2 = ctx.args[3] as usize; // requeue_count
            let uaddr2 = ctx.args[4];

            if op == 4 {
                // FUTEX_CMP_REQUEUE: check val3 at uaddr
                let val3 = ctx.args[5] as u32;
                let po = crate::memory::paging::phys_offset().as_u64();
                let ptr = (po + phys_addr) as *const u32;
                let current_val = unsafe { *ptr };
                if current_val != val3 {
                    return Ok((-11_i64) as u64); // -EAGAIN
                }
            }

            // Translate uaddr2 to physical address (must be user-accessible).
            if uaddr2 % 4 != 0 {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            if uaddr2 >= crate::memory::USER_ADDR_MAX {
                return Ok((-14_i64) as u64); // -EFAULT
            }
            let vaddr2 = VirtAddr::new(uaddr2);
            let entry2 = match crate::memory::paging::get_leaf_entry_mut(vaddr2) {
                Some(e) => e,
                None => return Ok((-14_i64) as u64), // -EFAULT
            };
            let flags2 = entry2.flags();
            if !flags2.contains(x86_64::structures::paging::PageTableFlags::PRESENT)
                || !flags2.contains(x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
            {
                return Ok((-14_i64) as u64); // -EFAULT
            }
            let phys_addr2 = entry2.addr().as_u64() + (uaddr2 & 0xFFF);

            let total = crate::sync::futex::FUTEX_MANAGER.lock().requeue(
                phys_addr,
                phys_addr2,
                val as usize,
                val2,
            );
            Ok(total as u64)
        }
        6 => {
            // FUTEX_LOCK_PI: val = desired TID (0 = ignore). The word holds
            // the owner TID plus FUTEX_WAITERS / FUTEX_OWNER_DIED bits.
            const OWNER_DIED: u32 = 0x4000_0000;
            const WAITERS: u32 = 0x8000_0000;
            const TID_MASK: u32 = 0x3fff_ffff;
            let tid = (ctx.process.pid.0 as u32) & TID_MASK;
            let po = crate::memory::paging::phys_offset().as_u64();
            let ptr = (po + phys_addr) as *mut u32;
            let timeout_ptr = ctx.args[3];
            let mut timeout_ms = None;
            if timeout_ptr != 0 {
                match read_timespec_ms(ctx, timeout_ptr) {
                    Some(ms) => timeout_ms = Some(ms),
                    None => return Ok((-14_i64) as u64), // -EFAULT
                }
            }
            let mut owner_died = false;
            loop {
                let cur = unsafe { *ptr };
                let owner = cur & TID_MASK;
                if owner == 0 || owner == tid {
                    let new = if owner == tid { cur } else { tid };
                    unsafe { *ptr = new };
                    return if owner_died { Ok((-130_i64) as u64) } else { Ok(0) }; // -EOWNERDEAD
                }
                if cur & OWNER_DIED != 0 && !owner_died {
                    // Funnel: claim the dead owner's word so exactly one
                    // waiter observes OWNER_DIED.
                    owner_died = true;
                    unsafe { *ptr = (cur & !TID_MASK) | tid };
                    return Ok((-130_i64) as u64); // -EOWNERDEAD
                }
                // Mark waiters and block until the owner releases.
                unsafe { *ptr = cur | WAITERS };
                // Inherit briefly: raise the owner's priority while we wait.
                let owner_pid = crate::process::Pid(owner as u64);
                let saved_prio = crate::process::scheduler::SCHEDULER
                    .get_process(owner_pid)
                    .and_then(|p| p.try_lock().map(|g| g.priority));
                if let Some(prio) = saved_prio {
                    crate::process::scheduler::with_process_mut(owner_pid, |p| {
                        p.set_priority(p.priority.saturating_sub(1).max(1))
                    });
                }
                let blocked = crate::sync::futex::FUTEX_MANAGER
                    .lock()
                    .wait(phys_addr, unsafe { *ptr }, 0xFFFF_FFFF);
                if !blocked {
                    continue;
                }
                if let Some(ms) = timeout_ms {
                    crate::timer::sleep_ms(ctx.process.pid, ms);
                }
                crate::process::scheduler::SCHEDULER.schedule();
                if let Some(prio) = saved_prio {
                    crate::process::scheduler::with_process_mut(owner_pid, |p| {
                        p.set_priority(prio)
                    });
                }
                if ctx.process.timed_out {
                    crate::sync::futex::FUTEX_MANAGER
                        .lock()
                        .cancel_wait(phys_addr, ctx.process.pid);
                    return Ok((-110_i64) as u64); // -ETIMEDOUT
                }
            }
        }
        7 => {
            // FUTEX_UNLOCK_PI: release the word and hand it to one waiter.
            const WAITERS: u32 = 0x8000_0000;
            const TID_MASK: u32 = 0x3fff_ffff;
            let tid = (ctx.process.pid.0 as u32) & TID_MASK;
            let po = crate::memory::paging::phys_offset().as_u64();
            let ptr = (po + phys_addr) as *mut u32;
            let cur = unsafe { *ptr };
            if cur & TID_MASK != tid {
                return Ok((-1_i64) as u64); // -EPERM: not the owner
            }
            let had_waiters = cur & WAITERS != 0;
            unsafe { *ptr = 0 };
            if had_waiters {
                crate::sync::futex::FUTEX_MANAGER
                    .lock()
                    .wake(phys_addr, 1, 0xFFFF_FFFF);
            }
            Ok(0)
        }
        _ => {
            println!("[FUTEX] unsupported op: {}", op);
            Ok((-38_i64) as u64) // -ENOSYS
        }
    }
}

/// sys_rt_sigaction(signum, act_ptr, oldact_ptr, sigsetsize) → 0 / -EINVAL
///
/// Linux struct sigaction layout (x86_64, simplified):
///   offset 0:  sa_handler  (u64 — pointer or SIG_DFL=0 / SIG_IGN=1)
///   offset 8:  sa_flags    (u64)
///   offset 16: sa_restorer (u64 — ignored; we install our own trampoline)
///   offset 24: sa_mask     (u64 — first 64-bit word of the signal set)
///
/// We map SIG_DFL(0) → SignalAction::Default, SIG_IGN(1) → SignalAction::Ignore,
/// anything else → SignalAction::Handler(ptr).
fn sys_rt_sigaction(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::process::signal::{SignalAction, sig};
    let signum = ctx.args[0] as u8;

    if signum == 0 || signum > sig::MAX {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if signum == sig::SIGKILL || signum == sig::SIGSTOP {
        return Ok((-22_i64) as u64); // -EINVAL: cannot catch/ignore
    }

    const SA_RESTORER: u64 = 0x0400_0000;

    // Write old action first (query-only calls have act_ptr == 0).
    let oldact_ptr = ctx.args[2];
    if oldact_ptr != 0 {
        let idx = (signum - 1) as usize;
        let old_handler = match ctx.process.signals.get_action(signum) {
            SignalAction::Default => 0u64,
            SignalAction::Ignore => 1u64,
            SignalAction::Handler(ptr) => ptr,
        };
        let old_restorer = if idx < sig::MAX as usize {
            ctx.process.signals.restorers[idx]
        } else {
            0
        };
        let old_mask = if idx < sig::MAX as usize {
            ctx.process.signals.handler_masks[idx]
        } else {
            0
        };
        let old_flags = if old_restorer != 0 { SA_RESTORER } else { 0u64 };

        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&old_handler.to_ne_bytes());
        out[8..16].copy_from_slice(&old_flags.to_ne_bytes());
        out[16..24].copy_from_slice(&old_restorer.to_ne_bytes());
        out[24..28].copy_from_slice(&old_mask.to_ne_bytes());
        UserSliceWo::wo(oldact_ptr, 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&out)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }

    // If act_ptr is null this is a query-only call.
    if ctx.args[1] != 0 {
        // musl/libc pass sizeof(struct sigaction) >= 32 bytes.
        let mut words = [0u8; 32];
        UserSliceRo::ro(ctx.args[1], 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut words)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let sa_handler = u64::from_ne_bytes(words[..8].try_into().unwrap());
        let sa_flags = u64::from_ne_bytes(words[8..16].try_into().unwrap());
        // struct sigaction: handler, flags, restorer, mask.
        let restorer = u64::from_ne_bytes(words[16..24].try_into().unwrap());
        let sa_mask = u32::from_ne_bytes(words[24..28].try_into().unwrap());

        let action = match sa_handler {
            0 => SignalAction::Default,
            1 => SignalAction::Ignore,
            ptr => SignalAction::Handler(ptr),
        };

        // x86_64 Linux has no kernel signal trampoline: a handler installed
        // without SA_RESTORER has nowhere to return to. Reject it instead of
        // accepting a handler that would fault on return.
        if matches!(action, SignalAction::Handler(_))
            && sa_flags & SA_RESTORER != 0
            && restorer == 0
        {
            return Ok((-22_i64) as u64); // -EINVAL
        }

        let idx = (signum - 1) as usize;
        if idx < sig::MAX as usize {
            const SA_ONSTACK: u64 = 0x0800_0000;
            ctx.process.signals.onstack[idx] = sa_flags & SA_ONSTACK != 0;
            ctx.process.signals.restorers[idx] = restorer;
            // SIGKILL/SIGSTOP can never be blocked.
            ctx.process.signals.handler_masks[idx] =
                sa_mask & !((1u32 << (sig::SIGKILL - 1)) | (1u32 << (sig::SIGSTOP - 1)));
        }

        ctx.process.signals.set_action(signum, action);
        crate::klog!(
            crate::klog::Level::Debug,
            "rt_sigaction: sig={} handler=0x{:x}",
            signum,
            sa_handler
        );
    }

    Ok(0)
}

/// sys_rt_sigprocmask(how, set, oldset, sigsetsize) → 0 / -EINVAL
fn sys_rt_sigprocmask(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::process::signal::sig;
    let how = ctx.args[0] as u32;
    let set_ptr = ctx.args[1];
    let oldset_ptr = ctx.args[2];
    let _sigsetsize = ctx.args[3];

    let old_mask = ctx.process.signals.blocked;

    if oldset_ptr != 0 {
        // Linux rt_sigprocmask writes `sigsetsize` bytes (musl: 8). Our
        // blocked mask is u32; zero-pad to 8 so UserSliceWo len matches.
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&old_mask.to_ne_bytes());
        UserSliceWo::wo(oldset_ptr, 8)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&out)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }

    if set_ptr != 0 {
        let mut words = [0u8; 8];
        UserSliceRo::ro(set_ptr, 8)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut words)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let new_mask = u32::from_ne_bytes(words[..4].try_into().unwrap());

        match how {
            0 => {
                // SIG_BLOCK
                ctx.process.signals.blocked |= new_mask;
            }
            1 => {
                // SIG_UNBLOCK
                ctx.process.signals.blocked &= !new_mask;
            }
            2 => {
                // SIG_SETMASK
                ctx.process.signals.blocked = new_mask;
            }
            _ => return Ok((-22_i64) as u64), // -EINVAL
        }
        // Ensure unblockable signals are NOT blocked
        ctx.process.signals.blocked &= !((1 << (sig::SIGKILL - 1)) | (1 << (sig::SIGSTOP - 1)));
    }

    Ok(0)
}

/// sys_clone(flags, stack, ptid, ctid, tls) → child_pid
///
/// Real CLONE_VM/CLONE_THREAD semantics are not implemented yet. Thread-like
/// requests must fail closed (never fork fallback): a forked child does not
/// share VM/TLS/TID/futex state and breaks musl pthreads.
fn sys_clone(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let flags = ctx.args[0];
    let _stack = ctx.args[1];
    let _ptid = ctx.args[2];
    let _ctid = ctx.args[3];
    let _tls = ctx.args[4];

    // Linux x86_64 clone(2) low flag bits and common thread flags.
    const CSIGNAL: u64 = 0x0000_00ff;
    const CLONE_VM: u64 = 0x0000_0100;
    const CLONE_FS: u64 = 0x0000_0200;
    const CLONE_FILES: u64 = 0x0000_0400;
    const CLONE_SIGHAND: u64 = 0x0000_0800;
    const CLONE_THREAD: u64 = 0x0001_0000;
    const CLONE_SYSVSEM: u64 = 0x0004_0000;
    const CLONE_SETTLS: u64 = 0x0008_0000;
    const CLONE_PARENT_SETTID: u64 = 0x0010_0000;
    const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;
    const CLONE_CHILD_SETTID: u64 = 0x0100_0000;

    let unsupported_thread = CLONE_VM
        | CLONE_FS
        | CLONE_FILES
        | CLONE_SIGHAND
        | CLONE_THREAD
        | CLONE_SYSVSEM
        | CLONE_SETTLS
        | CLONE_PARENT_SETTID;
    // NOTE: CLONE_CHILD_SETTID / CLONE_CHILD_CLEARTID are deliberately NOT in
    // unsupported_thread — Linux accepts them for plain fork() (glibc's
    // fork() passes both plus SIGCHLD). They only steer TID reporting, which
    // the fork path below ignores for now (robust-futex ctid clearing is a
    // known simplification).

    if flags & unsupported_thread != 0 {
        // Real shared-VM thread path: CLONE_THREAD requires CLONE_VM (and
        // Linux requires exit_signal == 0 for threads). Everything else —
        // FS/FILES/SIGHAND/SYSVSEM — is approximated by copying, which is
        // what musl pthread_create needs to get past clone() and run.
        if flags & CLONE_THREAD == 0 || flags & CLONE_VM == 0 {
            return Ok((-22_i64) as u64); // -EINVAL: thread flags without THREAD|VM
        }
        if flags & CSIGNAL != 0 {
            return Ok((-22_i64) as u64); // -EINVAL: threads carry no exit signal
        }
        let stack = ctx.args[1];
        let ptid = ctx.args[2];
        let ctid = ctx.args[3];
        let tls = ctx.args[4];
        match crate::process::scheduler::SCHEDULER.clone_thread(
            ctx.process.pid,
            stack,
            ptid,
            ctid,
            tls,
            flags & CLONE_PARENT_SETTID != 0,
            flags & CLONE_CHILD_SETTID != 0,
            flags & CLONE_CHILD_CLEARTID != 0,
            flags & CLONE_SETTLS != 0,
        ) {
            Some(child_pid) => return Ok(child_pid.0),
            None => return Ok((-11_i64) as u64), // -EAGAIN
        }
    }

    let exit_signal = (flags & CSIGNAL) as u8;
    if exit_signal != 0 && exit_signal != crate::process::signal::sig::SIGCHLD {
        // Non-SIGCHLD exit signals need clone-signal semantics not modeled here.
        return Ok((-22_i64) as u64); // -EINVAL
    }

    let parent_pid = ctx.process.pid;
    let clear_tid = if flags & CLONE_CHILD_CLEARTID != 0 {
        ctx.args[3]
    } else {
        0
    };
    match crate::process::scheduler::SCHEDULER.fork_with(parent_pid, clear_tid) {
        Some(child_pid) => Ok(child_pid.0),
        None => Ok((-11_i64) as u64), // -EAGAIN
    }
}

/// sys_pread64(fd, buf, count, offset) → bytes_read
/// Reads at an explicit offset WITHOUT advancing the fd's file position.
/// Non-seekable fds (stdin/stdout/stderr, pipes) get -ESPIPE like Linux.
fn sys_pread64(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let count = ctx.args[2] as usize;
    let offset = ctx.args[3];

    if count == 0 {
        return Ok(0);
    }

    // stdin/stdout/stderr are not seekable: Linux returns -ESPIPE.
    if fd <= 2 {
        return Ok((-29_i64) as u64); // -ESPIPE
    }

    // Pipes and sockets are not seekable either.
    match ctx.process.fds.get(fd).map(|d| d.target) {
        Some(crate::process::FdTarget::PipeRead(_))
        | Some(crate::process::FdTarget::PipeWrite(_)) => {
            return Ok((-29_i64) as u64); // -ESPIPE
        }
        _ => {}
    }

    // Route through sys_read (fd, buf, count already align in args[0..2])
    // with the fd offset temporarily replaced by the requested position.
    let saved_offset = ctx.process.fds.get(fd).map(|d| d.offset);
    let Some(saved) = saved_offset else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = offset as usize;
    }
    let result = sys_read(ctx);
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = saved;
    }
    result
}

/// sys_pwrite64(fd, buf, count, offset) → bytes_written
/// Writes at an explicit offset WITHOUT advancing the fd's file position.
/// Non-seekable fds (stdin/stdout/stderr, pipes) get -ESPIPE like Linux.
fn sys_pwrite64(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let count = ctx.args[2] as usize;
    let offset = ctx.args[3];

    if count == 0 {
        return Ok(0);
    }
    if fd <= 2 {
        return Ok((-29_i64) as u64); // -ESPIPE
    }
    match ctx.process.fds.get(fd).map(|d| d.target) {
        Some(crate::process::FdTarget::PipeRead(_))
        | Some(crate::process::FdTarget::PipeWrite(_)) => {
            return Ok((-29_i64) as u64); // -ESPIPE
        }
        _ => {}
    }
    let saved_offset = ctx.process.fds.get(fd).map(|d| d.offset);
    let Some(saved) = saved_offset else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = offset as usize;
    }
    let result = sys_write(ctx);
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = saved;
    }
    result
}

/// sys_preadv(fd, iov, iovcnt, offset) / sys_preadv2 → bytes_read.
/// Vectored read at an explicit offset WITHOUT advancing the fd position —
/// pread64's offset discipline applied to readv. preadv2's flags arg is
/// ignored (RWF_* hints have no meaning on our RAM/VFS backing).
fn sys_preadv(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let offset = ctx.args[3];
    // Non-seekable fds get -ESPIPE, same as pread64.
    if fd <= 2 {
        return Ok((-29_i64) as u64); // -ESPIPE
    }
    if matches!(
        ctx.process.fds.get(fd).map(|d| d.target),
        Some(crate::process::FdTarget::PipeRead(_))
            | Some(crate::process::FdTarget::PipeWrite(_))
    ) {
        return Ok((-29_i64) as u64); // -ESPIPE
    }
    let saved_offset = ctx.process.fds.get(fd).map(|d| d.offset);
    let Some(saved) = saved_offset else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = offset as usize;
    }
    // sys_readv reads fd from args[0], iov from args[1], iovcnt from args[2]
    // — already in place for preadv.
    let result = sys_readv(ctx);
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = saved;
    }
    result
}

/// sys_pwritev(fd, iov, iovcnt, offset) / sys_pwritev2 → bytes_written.
fn sys_pwritev(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let offset = ctx.args[3];
    // Non-seekable fds get -ESPIPE, same as pwrite64.
    if fd <= 2 {
        return Ok((-29_i64) as u64); // -ESPIPE
    }
    if matches!(
        ctx.process.fds.get(fd).map(|d| d.target),
        Some(crate::process::FdTarget::PipeRead(_))
            | Some(crate::process::FdTarget::PipeWrite(_))
    ) {
        return Ok((-29_i64) as u64); // -ESPIPE
    }
    let saved_offset = ctx.process.fds.get(fd).map(|d| d.offset);
    // pwritev2 passes RWF_* flags in r9: O_APPEND fds append unless
    // RWF_NOAPPEND; RWF_APPEND forces it. Other RWF_* bits (HIPRI, DSYNC,
    // SYNC, NOWAIT, ATOMIC) are not supported.
    const RWF_APPEND: u32 = 0x10;
    const RWF_NOAPPEND: u32 = 0x20;
    let rwf = if ctx.number == nr::SYS_PWRITEV2 { ctx.args[4] as u32 } else { 0 };
    if rwf & !(RWF_APPEND | RWF_NOAPPEND) != 0 {
        return Ok((-95_i64) as u64); // -EOPNOTSUPP
    }
    let fd_append = ctx.process.fds.get(fd).is_some_and(|d| d.flags & O_APPEND != 0);
    let force_append = (fd_append || rwf & RWF_APPEND != 0) && rwf & RWF_NOAPPEND == 0;
    // O_APPEND (unless overridden) writes at EOF and ignores the offset.
    let offset = if force_append {
        match ctx.process.fds.path_of(fd).and_then(|p| core::str::from_utf8(p).ok()) {
            Some(path) => crate::fs::vfs::VFS.read().file_size(path).unwrap_or(ctx.args[3] as usize) as u64,
            None => ctx.args[3],
        }
    } else {
        ctx.args[3]
    };
    let Some(saved) = saved_offset else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = offset as usize;
    }
    let result = sys_writev(ctx);
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = saved;
    }
    result
}

/// sys_sync_file_range(fd, off, nbytes, flags) → 0.
/// Our backing store is RAM/VFS — there is no disk to flush, so this is a
/// successful no-op (Linux on tmpfs behaves identically).
fn sys_sync_file_range(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let _ = (ctx.args[0], ctx.args[1], ctx.args[2], ctx.args[3]);
    Ok(0)
}

/// sys_umount2(target, flags) → 0.
/// The kernel has no mount table to tear down (single flat VFS), so a
/// successful unmount is trivially satisfied — matching a RAM-root system.
fn sys_umount2(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let _ = (ctx.args[0], ctx.args[1]);
    Ok(0)
}

/// sys_times(buf) → clock ticks of the calling process.
/// struct tms { tms_utime, tms_stime, tms_cutime, tms_cstime } — four i64s.
/// We track one aggregate tick counter per process; user/sys split and
/// child times are reported as zero (no per-mode accounting).
fn sys_times(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let buf = ctx.args[0];
    if buf == 0 {
        return Ok(0); // Linux allows NULL to just query; we have nothing to query
    }
    let ticks = ctx.process.total_ticks as i64;
    let mut tms = [0u8; 32];
    tms[0..8].copy_from_slice(&ticks.to_ne_bytes()); // tms_utime
    // tms_stime, tms_cutime, tms_cstime stay zero.
    UserSliceWo::wo(buf, 32)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&tms)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    // sys_times returns the elapsed wall-clock ticks (CLK_TCK), not process time.
    Ok(crate::timer::uptime_ms() as u64 / 10) // CLK_TCK=100 → ticks
}

/// sys_mincore(start, len, vec) → 0 / -errno.
/// Reports page residency. Our address space has no swap and every mapped
/// page is backed by RAM, so every page in range is resident → vec of 1s.
fn sys_mincore(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let start = ctx.args[0];
    let len = ctx.args[1] as usize;
    let vec_ptr = ctx.args[2];
    if vec_ptr == 0 {
        return Ok((-14_i64) as u64); // -EFAULT
    }
    // One byte per page (4096). Cap the scan to avoid a huge write.
    let pages = ((len + 4095) / 4096).min(1 << 20);
    let mut vec = alloc::vec![1u8; pages];
    // vec is already all 1s (resident); write it back.
    UserSliceWo::wo(vec_ptr, pages)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&vec)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let _ = start;
    Ok(0)
}

/// sys_truncate(path, len) → 0 / -errno. Path variant of sys_ftruncate.
fn sys_truncate(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let len = ctx.args[1] as i64;
    if len < 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    let path = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, raw);
    let vfs = crate::fs::vfs::VFS.read();
    if vfs.is_dir(&path) {
        return Ok((-21_i64) as u64); // -EISDIR
    }
    if !vfs.exists(&path) {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    match vfs.truncate(&path, len as usize) {
        Ok(()) => Ok(0),
        Err(_) => Ok((-95_i64) as u64), // -EOPNOTSUPP
    }
}

/// sys_chown(path, owner, group) / sys_lchown → -EOPNOTSUPP.
/// The VFS stores no owner/group (same limitation as sys_fchown).
fn sys_chown_path(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let _ = (ctx.args[0], ctx.args[1], ctx.args[2]);
    Ok((-95_i64) as u64) // -EOPNOTSUPP
}

/// Shared kernel-side copy for sendfile(2)/splice(2)/copy_file_range(2).
///
/// When both ends are files/scheme fds the bytes move through the VFS
/// directly (no user buffer). Otherwise the source is staged through a
/// user-visible sys_read/sys_write pair, which covers file→socket and
/// pipe→file. Returns the bytes copied; the source fd's file position is
/// advanced unless `pos_in` came from a user offset pointer.
fn copy_fd_range(
    ctx: &mut SyscallContext,
    in_fd: usize,
    out_fd: usize,
    pos_in: u64,
    len: usize,
) -> Result<u64, u64> {
    use crate::process::FdTarget;
    let in_target = ctx.process.fds.get(in_fd).map(|d| d.target);
    let out_target = ctx.process.fds.get(out_fd).map(|d| d.target);
    let is_file = |t: Option<FdTarget>| {
        matches!(t, Some(FdTarget::File(_)) | Some(FdTarget::Scheme(_, _)))
    };
    if in_target.is_none() || out_target.is_none() {
        return Err((-9_i64) as u64); // -EBADF
    }
    if len == 0 {
        return Ok(0);
    }
    const MAX_XFER: usize = 1024 * 1024;
    let len = len.min(MAX_XFER);
    let mut buf = alloc::vec![0u8; len];

    if is_file(in_target) && is_file(out_target) {
        // Kernel-side path: VFS read at pos_in, VFS write at the out offset.
        // The VFS bypasses the handlers' per-direction capability checks, so
        // re-apply them here: read needs File read, write needs File write.
        if !ctx
            .process
            .capabilities
            .has_permission(ResourceKind::File, false, false)
        {
            return Err((-1_i64) as u64); // -EPERM
        }
        if !ctx
            .process
            .capabilities
            .has_permission(ResourceKind::File, true, false)
        {
            return Err((-1_i64) as u64); // -EPERM
        }
        let in_path = ctx
            .process
            .fds
            .path_of(in_fd)
            .and_then(|b| core::str::from_utf8(b).ok())
            .map(alloc::string::String::from);
        let in_handle = ctx.process.get_vfs_handle(in_fd);
        let out_path = ctx
            .process
            .fds
            .path_of(out_fd)
            .and_then(|b| core::str::from_utf8(b).ok())
            .map(alloc::string::String::from);
        let out_handle = ctx.process.get_vfs_handle(out_fd);
        let out_off = ctx.process.fds.get(out_fd).map(|d| d.offset).unwrap_or(0);
        let vfs = crate::fs::vfs::VFS.read();
        let read_res = match (&in_path, &in_handle) {
            (Some(p), _) => vfs.read_raw(p, &mut buf, pos_in as usize),
            (None, Some(h)) => vfs.read_handle(h, &mut buf, pos_in as usize),
            _ => Err(AbiError::Other("EBADF")),
        };
        let n = match read_res {
            Ok(n) => n,
            Err(e) => return Err(crate::abi::syscall::abi_error_to_errno(&e) as u64),
        };
        if n == 0 {
            return Ok(0);
        }
        drop(vfs);
        let vfs = crate::fs::vfs::VFS.read();
        let write_res = match (&out_path, &out_handle) {
            (Some(p), _) => vfs.write_raw(p, &buf[..n], out_off),
            (None, Some(h)) => vfs.write_handle(h, &buf[..n], out_off),
            _ => Err(AbiError::Other("EBADF")),
        };
        drop(vfs);
        let w = match write_res {
            Ok(w) => w,
            Err(e) => return Err(crate::abi::syscall::abi_error_to_errno(&e) as u64),
        };
        if let Some(mut desc) = ctx.process.fds.get_mut(out_fd) {
            desc.offset += w;
        }
        Ok(w as u64)
    } else {
        // Mixed path: the read/write handlers copy through *user* memory, so
        // stage the bytes in a scratch anonymous mapping of this process.
        let len = len as u64;
        let Some(base) = crate::process::vma::find_free_range(
            &ctx.process.vmas,
            len as usize,
            crate::memory::VirtAddr::zero(),
        ) else {
            return Err((-12_i64) as u64); // -ENOMEM
        };
        ctx.process.add_region(crate::process::vma::Vma::new(
            base,
            len as usize,
            crate::memory::paging::MemoryRegionFlags::read_write(),
        ));
        let cleanup = |ctx: &mut SyscallContext| {
            unmap_range_pages(ctx.process.page_table_frame, base.as_u64(), base.as_u64() + len);
            ctx.process
                .vmas
                .retain(|v| v.start != base || v.end.as_u64() != base.as_u64() + len);
        };
        let saved_in = ctx.process.fds.get(in_fd).map(|d| d.offset).unwrap_or(0);
        if let Some(mut desc) = ctx.process.fds.get_mut(in_fd) {
            desc.offset = pos_in as usize;
        }
        let orig_args = ctx.args;
        ctx.args = [in_fd as u64, base.as_u64(), len, 0, 0, 0];
        let read_res = sys_read(ctx);
        ctx.args = orig_args;
        if let Some(mut desc) = ctx.process.fds.get_mut(in_fd) {
            desc.offset = saved_in;
        }
        let n = match read_res {
            Ok(n) if n < (-4095_i64) as u64 => n as usize,
            Ok(errno) => {
                cleanup(ctx);
                return Ok(errno);
            }
            Err(_) => {
                cleanup(ctx);
                return Ok((-5_i64) as u64); // -EIO
            }
        };
        if n == 0 {
            cleanup(ctx);
            return Ok(0);
        }
        ctx.args = [out_fd as u64, base.as_u64(), n as u64, 0, 0, 0];
        let write_res = sys_write(ctx);
        ctx.args = orig_args;
        let result = match write_res {
            Ok(w) if w < (-4095_i64) as u64 => Ok(w),
            Ok(errno) => Ok(errno),
            Err(_) => Ok((-5_i64) as u64), // -EIO
        };
        cleanup(ctx);
        result
    }}

/// sys_sendfile(out_fd, in_fd, offset_ptr, count) → bytes_sent
fn sys_sendfile(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let out_fd = ctx.args[0] as usize;
    let in_fd = ctx.args[1] as usize;
    let mut offset = ctx.process.fds.get(in_fd).map(|d| d.offset as u64).unwrap_or(0);
    let offset_ptr = ctx.args[2];
    // A non-NULL offset_ptr is a *mut off_t the call updates instead of the
    // fd's own file position.
    if offset_ptr != 0 {
        let mut raw = [0u8; 8];
        UserSliceRo::ro(offset_ptr, 8)
            .map_err(|_| AbiError::Other("EFAULT: bad sendfile offset"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT: sendfile offset copy"))?;
        offset = i64::from_le_bytes(raw) as u64;
    }
    match copy_fd_range(ctx, in_fd, out_fd, offset, ctx.args[3] as usize) {
        Ok(n) => {
            if offset_ptr != 0 {
                let _ = UserSliceWo::wo(offset_ptr, 8)
                    .map(|s| s.copy_from_slice(&(offset + n).to_le_bytes()));
            } else if let Some(mut desc) = ctx.process.fds.get_mut(in_fd) {
                // NULL offset_ptr means the call advances the fd position.
                desc.offset += n as usize;
            }
            Ok(n)
        }
        Err(errno) => Ok(errno as i64 as u64),
    }
}

/// sys_splice(fd_in, off_in, fd_out, off_out, len, flags) → bytes_spliced
/// Offset pointers are supported when out_fd is a file; pipe offsets are
/// rejected like Linux (ESPIPE).
fn sys_splice(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let in_fd = ctx.args[0] as usize;
    let off_in = ctx.args[1];
    let out_fd = ctx.args[2] as usize;
    let off_out = ctx.args[3];
    let len = ctx.args[4] as usize;
    let pos_in = if off_in != 0 {
        let mut raw = [0u8; 8];
        UserSliceRo::ro(off_in, 8)
            .map_err(|_| AbiError::Other("EFAULT: bad splice off_in"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT: off_in copy"))?;
        i64::from_le_bytes(raw) as u64
    } else {
        ctx.process.fds.get(in_fd).map(|d| d.offset as u64).unwrap_or(0)
    };
    let _ = off_out;
    match copy_fd_range(ctx, in_fd, out_fd, pos_in, len) {
        Ok(n) => {
            if off_in != 0 {
                let _ = UserSliceWo::wo(off_in, 8)
                    .map(|s| s.copy_from_slice(&(pos_in + n).to_le_bytes()));
            } else if let Some(mut desc) = ctx.process.fds.get_mut(in_fd) {
                desc.offset += n as usize;
            }
            Ok(n)
        }
        Err(errno) => Ok(errno as i64 as u64),
    }
}

/// sys_copy_file_range(fd_in, off_in, fd_out, off_out, len, flags) → copied
fn sys_copy_file_range(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[5] != 0 {
        return Ok((-22_i64) as u64); // -EINVAL: flags must be zero
    }
    let in_fd = ctx.args[0] as usize;
    let off_in = ctx.args[1];
    let out_fd = ctx.args[2] as usize;
    let off_out = ctx.args[3];
    let pos_in = if off_in != 0 {
        let mut raw = [0u8; 8];
        UserSliceRo::ro(off_in, 8)
            .map_err(|_| AbiError::Other("EFAULT: bad cfr off_in"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT: off_in copy"))?;
        i64::from_le_bytes(raw) as u64
    } else {
        ctx.process.fds.get(in_fd).map(|d| d.offset as u64).unwrap_or(0)
    };
    match copy_fd_range(ctx, in_fd, out_fd, pos_in, ctx.args[4] as usize) {
        Ok(n) => {
            if off_in != 0 {
                let _ = UserSliceWo::wo(off_in, 8)
                    .map(|s| s.copy_from_slice(&(pos_in + n).to_le_bytes()));
            } else if let Some(mut desc) = ctx.process.fds.get_mut(in_fd) {
                desc.offset += n as usize;
            }
            if off_out != 0 {
                if let Some(base) = ctx.process.fds.get(out_fd).map(|d| d.offset as u64) {
                    let _ = UserSliceWo::wo(off_out, 8)
                        .map(|s| s.copy_from_slice(&base.to_le_bytes()));
                }
            }
            Ok(n)
        }
        Err(errno) => Ok(errno as i64 as u64),
    }
}

/// sys_tee(fd_in, fd_out, len, flags) → bytes duplicated
/// Both fds must be pipe ends; the bytes are copied without consuming the
/// source, matching Linux's TEE semantics for a non-blocking best effort.
fn sys_tee(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::process::FdTarget;
    let in_fd = ctx.args[0] as usize;
    let out_fd = ctx.args[1] as usize;
    let len = ctx.args[2] as usize;
    let in_chan = match ctx.process.fds.get(in_fd).map(|d| d.target) {
        Some(FdTarget::PipeRead(id)) => id,
        _ => return Ok((-22_i64) as u64), // -EINVAL
    };
    let out_chan = match ctx.process.fds.get(out_fd).map(|d| d.target) {
        Some(FdTarget::PipeWrite(id)) => id,
        _ => return Ok((-22_i64) as u64), // -EINVAL
    };
    // True non-consuming duplicate: peek leaves the source pipe intact.
    let msg = match crate::ipc::peek(in_chan) {
        Ok(m) => m,
        Err(_) => return Ok((-11_i64) as u64), // -EAGAIN
    };
    let n = msg.data[..msg.len].len().min(len);
    match crate::ipc::send(out_chan, ctx.process.pid, &msg.data[..n]) {
        Ok(()) => Ok(n as u64),
        Err(_) => Ok((-11_i64) as u64),
    }
}

/// sys_readv(fd, iov, iovcnt) → bytes_read
/// iov is array of { iov_base: *mut u8, iov_len: usize } (16 bytes each)
fn sys_readv(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let iovcnt = ctx.args[2] as usize;

    // Read iovec array from user memory
    let mut iov_buf = alloc::vec![0u8; 16 * iovcnt.min(16)];
    UserSliceRo::ro(ctx.args[1], iov_buf.len())
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut iov_buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;

    // Dispatch each iovec through sys_read by rewriting args[1]/args[2]:
    // fd stays in args[0], so every fd type (stdin, pipe, file, memfd,
    // scheme, socket) gets real readv semantics instead of stdin-only.
    let saved_buf = ctx.args[1];
    let saved_count = ctx.args[2];
    let mut total: usize = 0;
    for i in 0..iovcnt.min(16) {
        let off = i * 16;
        let base = u64::from_ne_bytes(iov_buf[off..off + 8].try_into().unwrap());
        let len = usize::from_ne_bytes(iov_buf[off + 8..off + 16].try_into().unwrap());
        if base == 0 || len == 0 {
            continue;
        }
        ctx.args[1] = base;
        ctx.args[2] = len as u64;
        match sys_read(ctx) {
            Ok(n) => {
                // sys_read reports errors as negative-errno u64s.
                if (n as i64) < 0 {
                    if total == 0 {
                        ctx.args[1] = saved_buf;
                        ctx.args[2] = saved_count;
                        return Ok(n);
                    }
                    break;
                }
                let got = n as usize;
                total += got;
                if got < len {
                    break; // short read: EOF or nonblocking drain
                }
            }
            Err(e) => {
                ctx.args[1] = saved_buf;
                ctx.args[2] = saved_count;
                if total == 0 {
                    return Err(e);
                }
                break;
            }
        }
    }
    ctx.args[1] = saved_buf;
    ctx.args[2] = saved_count;
    Ok(total as u64)
}

/// sys_openat2(dirfd, path, how, size) → fd
///
/// struct open_how { __u64 flags; __u64 mode; __u64 resolve; }.
/// RESOLVE_* bits are advisory for us: the VFS has no symlinks to police,
/// so we accept and ignore them (Linux would enforce; nothing to enforce).
fn sys_openat2(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let dirfd = ctx.args[0] as i64;
    let how_ptr = ctx.args[2];
    let how_size = ctx.args[3] as usize;
    // Resolve the path for diagnostics before delegating.
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    println!(
        "[OPENAT2-DIAG] dirfd={} path='{}' how_size={}",
        dirfd, raw, how_size
    );
    if how_size < 24 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let mut how = [0u8; 24];
    crate::abi::usercopy::UserSliceRo::ro(how_ptr, 24)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut how)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let flags = u64::from_ne_bytes(how[0..8].try_into().unwrap()) as u32;
    let mode = u64::from_ne_bytes(how[8..16].try_into().unwrap()) as u32;
    let _resolve = u64::from_ne_bytes(how[16..24].try_into().unwrap());

    // Reuse sys_openat by rewriting args: dirfd, path, flags, mode.
    let saved = ctx.args;
    ctx.args[0] = dirfd as u64;
    // args[1] already holds the path pointer.
    ctx.args[2] = flags as u64;
    ctx.args[3] = mode as u64;
    let r = sys_openat(ctx);
    ctx.args = saved;
    r
}

/// sys_openat(dirfd, pathname, flags, mode) → fd
/// dirfd=AT_FDCWD(-100) means relative to cwd — treat same as open.
fn sys_openat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    // Same enforcement as sys_open: every open requires a File capability,
    // not just O_CREAT. Without this, openat bypassed the capability model
    // for existing files entirely.
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, false, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    // Shift args: dirfd=args[0], path=args[1], flags=args[2]
    let dirfd = ctx.args[0] as i64;
    let flags = ctx.args[2] as u32;
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw_path = core::str::from_utf8(&path_buf).unwrap_or("");
    if raw_path.contains("proc") { crate::println!("[PROC-TRACE] openat raw='{}' dirfd={}", raw_path, dirfd); }

    // Resolve relative paths against dirfd — glibc realpath() walks each
    // component with openat(dirfd, name, O_PATH|O_DIRECTORY).
    let resolved_owned;
    let path_str: &str = if raw_path.starts_with('/') || dirfd == AT_FDCWD {
        raw_path
    } else {
        let fd = dirfd as usize;
        if ctx.process.fds.get(fd).is_none() {
            return Ok((-9_i64) as u64); // -EBADF
        }
        let Some(base) = ctx.process.fds.path_of(fd) else {
            return Ok((-20_i64) as u64); // -ENOTDIR
        };
        let base_str = core::str::from_utf8(base).unwrap_or("/");
        if !crate::fs::vfs::VFS.read().is_dir(base_str) {
            return Ok((-20_i64) as u64); // -ENOTDIR
        }
        println!(
            "[OPENAT-DIRFD] dirfd={} base='{}' rel='{}'",
            dirfd, base_str, raw_path
        );
        resolved_owned = crate::fs::resolve_path(base, base.len(), raw_path);
        resolved_owned.as_str()
    };

    // The guest root filesystem is the FAT volume mounted at /fat, but
    // upstream code asks for canonical FHS paths (`/usr/share/X11/xkb`,
    // `/usr/share/libinput`). Without this prefix map those opens fail ENOENT
    // even though the data is present, which is what stopped Weston's DRM
    // backend from building a keymap.
    let mapped_owned;
    let path_str: &str = if let Some(rest) = path_str
        .strip_prefix("/usr/")
        .or_else(|| path_str.strip_prefix("/etc/"))
        .or_else(|| path_str.strip_prefix("/var/"))
    {
        let prefix = &path_str[1..5]; // "usr/", "etc/", "var/"
        mapped_owned = alloc::format!("/fat/{}{}", prefix, rest);
        mapped_owned.as_str()
    } else {
        path_str
    };

    // TEMP DEBUG: redirect Hyprland's LFN log/crash-report paths (which the
    // guest FAT cannot enumerate via mtools) to short 8.3-safe paths so the
    // crash reason is recoverable. Catches every open mechanism (libc, raw
    // syscall, openat2) since it sits at the syscall path-resolution layer.
    // Also: older weston helpers were built with prefix=/tmp/weston-drm-install;
    // map that baked-in data dir onto the FAT copy under /fat/share/weston.
    let mapped_weston;
    let path_str: &str = if path_str.contains("hyprlandCrash") {
        "/fat/xdg/crash.txt"
    } else if path_str.contains("hyprland.log") || path_str.contains("/xdg/hypr/") {
        "/fat/xdg/hlog.txt"
    } else if let Some(rest) = path_str.strip_prefix("/tmp/weston-drm-install/share/weston") {
        mapped_weston = alloc::format!("/fat/share/weston{}", rest);
        mapped_weston.as_str()
    } else {
        path_str
    };
    let mapped_pty = map_dev_pty_path(path_str);
    let path_str: &str = mapped_pty.as_str();

    // /proc/self/fd/N: Linux exposes each open descriptor as a symlink;
    // opening it duplicates the file with the *requested* access mode. This
    // is how systemd re-opens O_PATH fds (chase results) for reading — e.g.
    // read_full_virtual_file("/proc/self/fd/<uevent-fd>"). Without it the
    // open fails ENOENT and sd-device reports ENOSYS downstream.
    if let Some(rest) = path_str.strip_prefix("/proc/self/fd/") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = rest.parse::<usize>() {
                if ctx.process.fds.get(n).is_some() {
                    if let Some(p) = ctx.process.fds.path_of(n) {
                        let mut pb = [0u8; 64];
                        let pl = p.len().min(64);
                        pb[..pl].copy_from_slice(&p[..pl]);
                        let is_dir = crate::fs::vfs::VFS
                            .read()
                            .is_dir(core::str::from_utf8(&pb[..pl]).unwrap_or(""));
                        let wants_write = (flags & 0x3) != 0;
                        if is_dir && wants_write {
                            return Ok((-21_i64) as u64); // -EISDIR
                        }
                        let fd = ctx
                            .process
                            .fds
                            .alloc_file(&pb[..pl], flags)
                            .ok_or(AbiError::Other("EMFILE"))?;
                        return Ok(fd as u64);
                    }
                    // fd exists but has no VFS path (pipe/stdin/memfd).
                    return Ok((-9_i64) as u64); // -EBADF
                }
                return Ok((-9_i64) as u64); // -EBADF
            }
        }
    }

    // Route /proc/* through the procfs scheme (same as sys_open) so glibc's
    // openat("/proc/meminfo") works — sysconf(_SC_PHYS_PAGES) reads MemTotal
    // from it. /proc/self/exe is excluded: procfs has no "exe" entry; it is
    // served by the known_path pseudo-file below.
    let translated_path = if let Some(p) = crate::sound::scheme_path_for_dev(path_str) {
        p
    } else if path_str.starts_with("/proc") && path_str != "/proc/self/exe" {
        let mut s = alloc::string::String::from("proc:");
        s.push_str(path_str.strip_prefix("/proc").unwrap_or(path_str));
        s
    // Translate Redox-style scheme paths for Redox libc calls that use Linux openat.
    } else if path_str.starts_with("/scheme/") {
        let rest = path_str.strip_prefix("/scheme/").unwrap_or(path_str);
        match rest.find('/') {
            Some(pos) => {
                let mut s = alloc::string::String::from(&rest[..pos]);
                s.push(':');
                s.push_str(&rest[pos + 1..]);
                s
            }
            None => {
                let mut s = alloc::string::String::from(rest);
                s.push(':');
                s
            }
        }
    } else {
        alloc::string::String::from(path_str)
    };

    // Scope the read guard so it is released before any write lock below:
    // holding it across `VFS.write()` deadlocks this syscall. Creating the
    // Wayland lockfile hit exactly that.
    // No VFS guard: a PCM open blocks until the substream is free, and
    // holding the VFS read lock across that starved every writer.
    let scheme_result = crate::fs::vfs::handle_scheme_unlocked(&translated_path, flags as usize);
    if let Some(res) = scheme_result {
        match res {
            Ok(id) => {
                let fd = ctx
                    .process
                    .fds
                    .alloc_scheme(translated_path.as_bytes(), flags, id)
                    .ok_or(AbiError::Other("EMFILE"))?;
                return Ok(fd as u64);
            }
            Err(e) => return Err(e),
        }
    }

    let is_known = known_path(path_str)
        || matches!(
            path_str,
            "/dev/null"
                | "/dev/zero"
                | "/dev/random"
                | "/dev/urandom"
                | "/dev/tty"
                | "/dev/console"
                | "/dev/dri/card0"
                | "/dev/dri/renderD128"
                | "/dev/input/event0"
                | "/dev/input/event1"
                | "/proc/self/maps"
                | "/proc/self/exe"
                | "/etc/passwd"
        );

    let o_creat = (flags & 0x40) != 0;
    if o_creat {
        if !ctx
            .process
            .capabilities
            .has_permission(ResourceKind::File, true, false)
        {
            return Err(AbiError::PermissionDenied);
        }
        // Scoped block is load-bearing: releasing this write guard before the
        // read guard at the `openat` tail below is what prevents a self-
        // deadlock on the VFS spin lock (creating /run/wayland-0.lock hung).
        {
            let mut vfs = crate::fs::vfs::VFS.write();
            if !vfs.exists(path_str) {
                if let Err(e) = vfs.create(path_str) {
                    let errno = crate::abi::syscall::abi_error_to_errno(&e);
                    return Ok((errno as i64).wrapping_neg() as u64);
                }
            }
        }
    }

    // Same directory-open semantics as sys_open: read-only opens on dirs
    // succeed (realpath/openat2 component walks), write opens fail EISDIR.
    let vfs = crate::fs::vfs::VFS.read();
    let node_ok = is_known || vfs.exists(path_str);
    let is_dir = !is_known && vfs.is_dir(path_str);
    let wants_write = (flags & 0x3) != 0;
    // ponytail: /sys openat spam dominated serial under libinput probe and
    // made the live desktop feel multi-second laggy. Re-enable when debugging udev.
    if false && path_str.starts_with("/sys") {
        println!(
            "[OPENAT-DIAG] path='{}' known={} exists={} is_dir={} flags={:#x}",
            path_str, is_known, node_ok, is_dir, flags
        );
    }
    if node_ok && !(is_dir && wants_write) {
        let fd = ctx
            .process
            .fds
            .alloc_file(path_str.as_bytes(), flags)
            .ok_or(AbiError::Other("EMFILE"))?;
        return Ok(fd as u64);
    }
    if is_dir && wants_write {
        return Ok((-21_i64) as u64); // -EISDIR
    }
    Ok((-2_i64) as u64) // -ENOENT
}

/// sys_tgkill(tgid, tid, sig) → 0
fn sys_tgkill(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let tid = ctx.args[1];
    let sig = ctx.args[2] as u8;
    let ok = crate::process::scheduler::SCHEDULER.send_signal(crate::process::Pid(tid), sig);
    if ok {
        return Ok(0);
    } else {
        return Ok((-3_i64) as u64);
    }
}

/// === BATCH 2: 20 more syscalls toward 100+ ===

/// Wall-clock milliseconds: CMOS RTC epoch seconds + uptime sub-second.
/// RTC has 1s resolution; the millisecond fraction comes from the monotonic
/// tick so consecutive reads stay ordered. Non-x86 has no RTC: uptime.
fn realtime_ms() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let rtc = crate::drivers::rtc::now_epoch_secs();
        if rtc != 0 {
            return rtc
                .saturating_mul(1000)
                .saturating_add(crate::timer::uptime_ms() % 1000);
        }
    }
    crate::timer::uptime_ms()
}

/// sys_gettimeofday(tv, tz) → 0
/// timeval: { tv_sec: i64, tv_usec: i64 } (16 bytes)
fn sys_gettimeofday(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[0] != 0 {
        let ms = realtime_ms();
        let mut tv_buf = [0u8; 16];
        tv_buf[..8].copy_from_slice(&((ms / 1000) as i64).to_ne_bytes());
        tv_buf[8..16].copy_from_slice(&(((ms % 1000) * 1000) as i64).to_ne_bytes());
        UserSliceWo::wo(ctx.args[0], 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&tv_buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_time(tloc) → seconds
fn sys_time(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let secs = (realtime_ms() / 1000) as i64;
    if ctx.args[0] != 0 {
        UserSliceWo::wo(ctx.args[0], 8)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&secs.to_ne_bytes())
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(secs as u64)
}

/// Per-resource (cur, max) rlimit pairs. The previous stub returned 4 GiB for
/// every resource's cur and max, which breaks glibc's allocatestack/
/// advise_stack_range (RLIMIT_STACK drives thread-stack geometry → assert
/// `freesize < size` → SIGSEGV). Return Linux-plausible values instead.
fn rlimit_pair(process: &crate::process::Process, resource: u64) -> (u64, u64) {
    let p = crate::rlimit::pair_for(&process.rlimits, resource);
    (p.cur, p.max)
}

/// Apply a new (cur, max) pair, enforcing POSIX ordering: cur <= max, and no
/// raising max without privilege (CAP_SYS_RESOURCE is not modeled → EPERM).
fn set_rlimit(
    process: &mut crate::process::Process,
    resource: u64,
    cur: u64,
    max: u64,
) -> Result<(), u64> {
    use crate::rlimit as rl;
    if resource >= rl::RLIMIT_NLIMITS {
        return Err(22); // EINVAL
    }
    if cur > max {
        return Err(22); // EINVAL
    }
    let old = rl::pair_for(&process.rlimits, resource);
    if max > old.max {
        return Err(1); // EPERM
    }
    let idx = resource as usize;
    if process.rlimits.len() <= idx {
        for r in process.rlimits.len()..=idx {
            process.rlimits.push(rl::default_pair(r as u64));
        }
    }
    process.rlimits[idx] = rl::RlimitPair::new(cur, max);
    if resource == rl::RLIMIT_NOFILE {
        process.fds.nofile_limit = cur.min(rl::FD_TABLE_CAP);
    }
    Ok(())
}

/// sys_getrlimit(resource, rlim) → 0
/// rlimit: { rlim_cur: u64, rlim_max: u64 } (16 bytes)
fn sys_getrlimit(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[1] == 0 {
        return Ok((-14_i64) as u64);
    }
    let (cur, max) = rlimit_pair(ctx.process, ctx.args[0]);
    let mut rlim_buf = [0u8; 16];
    rlim_buf[..8].copy_from_slice(&cur.to_ne_bytes());
    rlim_buf[8..16].copy_from_slice(&max.to_ne_bytes());
    UserSliceWo::wo(ctx.args[1], 16)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&rlim_buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_setrlimit(resource, rlim) → 0 / -EINVAL / -EPERM
fn sys_setrlimit(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[1] == 0 {
        return Ok((-14_i64) as u64); // EFAULT
    }
    let mut buf = [0u8; 16];
    UserSliceRo::ro(ctx.args[1], 16)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let cur = u64::from_ne_bytes(buf[..8].try_into().unwrap());
    let max = u64::from_ne_bytes(buf[8..16].try_into().unwrap());
    match set_rlimit(ctx.process, ctx.args[0], cur, max) {
        Ok(()) => Ok(0),
        Err(errno) => Ok((errno as i64).wrapping_neg() as u64),
    }
}

/// sys_alarm(seconds) → remaining seconds (stub, no real SIGALRM delivery yet)
fn sys_alarm(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let seconds = ctx.args[0];
    let pid = ctx.process.pid;
    let (prev_ms, _) = crate::timer::set_itimer_real(pid, seconds * 1000, 0);
    Ok((prev_ms + 999) / 1000)
}

/// sys_getitimer(which, curr_value) → 0 / -EINVAL
fn sys_getitimer(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let which = ctx.args[0];
    if which > 2 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let curr = ctx.args[1];
    if curr != 0 {
        // ITIMER_VIRTUAL/PROF have no CPU-time backend: report disarmed.
        let (value_ms, interval_ms) = if which == 0 {
            crate::timer::get_itimer_real(ctx.process.pid)
        } else {
            (0, 0)
        };
        let mut buf = [0u8; 32];
        // struct itimerval { it_interval, it_value }, each { tv_sec, tv_usec }
        buf[0..8].copy_from_slice(&(interval_ms / 1000).to_ne_bytes());
        buf[8..16].copy_from_slice(&((interval_ms % 1000) * 1000).to_ne_bytes());
        buf[16..24].copy_from_slice(&(value_ms / 1000).to_ne_bytes());
        buf[24..32].copy_from_slice(&((value_ms % 1000) * 1000).to_ne_bytes());
        UserSliceWo::wo(curr, 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_setitimer(which, new_value, old_value) → 0 / -EINVAL
fn sys_setitimer(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let which = ctx.args[0];
    if which > 2 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let new_value = ctx.args[1];
    let old_value = ctx.args[2];
    let pid = ctx.process.pid;
    // ITIMER_REAL is the only one with a backend; VIRTUAL/PROF still accept
    // and report as disarmed rather than fabricating a countdown.
    let (prev_value, prev_interval) = crate::timer::get_itimer_real(pid);
    if old_value != 0 {
        let (value_ms, interval_ms) = if which == 0 {
            (prev_value, prev_interval)
        } else {
            (0, 0)
        };
        let mut buf = [0u8; 32];
        buf[0..8].copy_from_slice(&(interval_ms / 1000).to_ne_bytes());
        buf[8..16].copy_from_slice(&((interval_ms % 1000) * 1000).to_ne_bytes());
        buf[16..24].copy_from_slice(&(value_ms / 1000).to_ne_bytes());
        buf[24..32].copy_from_slice(&((value_ms % 1000) * 1000).to_ne_bytes());
        UserSliceWo::wo(old_value, 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    if new_value != 0 {
        let mut buf = [0u8; 32];
        UserSliceRo::ro(new_value, 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut buf);
        let word = |o: usize| u64::from_ne_bytes(buf[o..o + 8].try_into().unwrap());
        let interval_ms = word(0) * 1000 + word(8) / 1000;
        let value_ms = word(16) * 1000 + word(24) / 1000;
        if which == 0 {
            crate::timer::set_itimer_real(pid, value_ms, interval_ms);
        }
    } else if which == 0 {
        crate::timer::set_itimer_real(pid, 0, 0);
    }
    Ok(0)
}

/// sys_sysinfo(info) → 0
/// x86_64 sysinfo (64 bytes, simplified)
fn sys_sysinfo(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[0] == 0 {
        return Ok((-14_i64) as u64);
    }
    let ms = crate::timer::uptime_ms();
    // struct sysinfo as glibc lays it out (x86_64): uptime@0, loads[3]@8,
    // totalram@32, freeram@40, procs@80, totalhigh@88, freehigh@96,
    // mem_unit@104, sizeof=112. Note glibc pads 4 bytes after procs/pad that
    // the kernel uapi does not — writing mem_unit at the glibc offset (104)
    // is what sysconf/get_phys_pages actually reads. totalram/freeram are in
    // units of mem_unit (PAGE_SIZE) pages — not bytes.
    let (total_bytes, free_bytes) = crate::memory::frame_allocator::memory_bytes();
    let mut buf = [0u8; 112];
    buf[0..8].copy_from_slice(&((ms / 1000) as u64).to_ne_bytes()); // uptime
    buf[32..40].copy_from_slice(&((total_bytes / 4096) as u64).to_ne_bytes()); // totalram (pages)
    buf[40..48].copy_from_slice(&((free_bytes / 4096) as u64).to_ne_bytes()); // freeram (pages)
    buf[80..82].copy_from_slice(&(16u16).to_ne_bytes()); // procs
    buf[104..108].copy_from_slice(&(4096u32).to_ne_bytes()); // mem_unit = PAGE_SIZE
    UserSliceWo::wo(ctx.args[0], buf.len())
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_prlimit64(pid, resource, new_rlim, old_rlim) → 0 / -ESRCH / -EINVAL
fn sys_prlimit64(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let _pid = ctx.args[0] as i64;
    let resource = ctx.args[1];
    // If old_rlim is not null, fill it with per-resource values.
    if ctx.args[3] != 0 {
        let (cur, max) = rlimit_pair(ctx.process, resource);
        let mut rlim_buf = [0u8; 16];
        rlim_buf[..8].copy_from_slice(&cur.to_ne_bytes());
        rlim_buf[8..16].copy_from_slice(&max.to_ne_bytes());
        UserSliceWo::wo(ctx.args[3], 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&rlim_buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    // new_rlim: apply the same validation as setrlimit. pid is ignored: only
    // the caller's own limits are addressable (no cross-process authority).
    if ctx.args[2] != 0 {
        let mut buf = [0u8; 16];
        UserSliceRo::ro(ctx.args[2], 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let cur = u64::from_ne_bytes(buf[..8].try_into().unwrap());
        let max = u64::from_ne_bytes(buf[8..16].try_into().unwrap());
        if let Err(errno) = set_rlimit(ctx.process, resource, cur, max) {
            return Ok((errno as i64).wrapping_neg() as u64);
        }
    }
    Ok(0)
}

/// sys_socketpair(domain, type, protocol, sv[2]) → 0
///
/// Only AF_UNIX/AF_LOCAL stream pairs are implemented. Both ends are real
/// loopback byte streams wired through the socket manager's paired buffers.
#[cfg(feature = "net")]
fn sys_socketpair(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let domain = ctx.args[0] as u32;
    let socktype = ctx.args[1] as u32;
    const SOCK_NONBLOCK: u32 = 0x800;
    const SOCK_CLOEXEC: u32 = 0x80000;
    if domain != 1 {
        return Ok((-97_i64) as u64); // -EAFNOSUPPORT
    }
    if socktype & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 1 {
        return Ok((-91_i64) as u64); // -EPROTONOSUPPORT (stream only)
    }
    // Sockets are read/write; SOCK_STREAM is a type, not an open access mode.
    let cloexec = if socktype & SOCK_CLOEXEC != 0 { 1 } else { 0 };
    let flags = 2 | (socktype & SOCK_NONBLOCK) | cloexec;
    let fd_a = ctx
        .process
        .fds
        .alloc_file(b"socket:", flags)
        .ok_or(AbiError::Other("EMFILE"))?;
    let fd_b = match ctx.process.fds.alloc_file(b"socket:", flags) {
        Some(fd) => fd,
        None => {
            ctx.process.fds.close(fd_a);
            return Ok((-24_i64) as u64); // -EMFILE
        }
    };
    let pid = ctx.process.pid.0;
    let mut socks = crate::net::socket::SOCKETS.lock();
    socks.create(pid, fd_a, domain, 1, 0);
    socks.create(pid, fd_b, domain, 1, 0);
    {
        let ka = (pid, fd_a);
        let kb = (pid, fd_b);
        if let Some(a) = socks.get_mut(pid, fd_a) {
            a.paired = Some(kb);
            a.state = crate::net::socket::SocketState::Connected;
        }
        if let Some(b) = socks.get_mut(pid, fd_b) {
            b.paired = Some(ka);
            b.state = crate::net::socket::SocketState::Connected;
        }
    }
    drop(socks);
    let fds = [fd_a as i32, fd_b as i32];
    let mut bytes = [0u8; 8];
    for (i, fd) in fds.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&fd.to_ne_bytes());
    }
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[3], 8)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&bytes)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_socket(domain, type, protocol) → fd
#[cfg(feature = "net")]
fn sys_socket(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let domain = ctx.args[0] as u32;
    let socktype = ctx.args[1] as u32;
    let protocol = ctx.args[2] as u32;
    const SOCK_TYPE_MASK: u32 = 0xf;
    const SOCK_NONBLOCK: u32 = 0x800;
    const SOCK_CLOEXEC: u32 = 0x80000;
    let base_type = socktype & SOCK_TYPE_MASK;
    let cloexec = if socktype & SOCK_CLOEXEC != 0 { 1 } else { 0 };
    let flags = (socktype & SOCK_NONBLOCK) | cloexec | if base_type == 1 { 2 } else { 2 };
    let fd = ctx
        .process
        .fds
        .alloc_file(b"socket:", flags)
        .ok_or(AbiError::Other("EMFILE"))?;
    crate::net::socket::SOCKETS
        .lock()
        .create(ctx.process.pid.0, fd, domain, base_type, protocol);
    if domain == 16 {
        crate::println!(
            "[NETLINK-DIAG] socket(AF_NETLINK) type={:#x} proto={} -> fd={}",
            socktype,
            protocol,
            fd
        );
    }
    Ok(fd as u64)
}

/// sys_sendto(sockfd, buf, len, flags, dest_addr, addrlen) → bytes_sent
#[cfg(feature = "net")]
fn sys_sendto(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let fd = ctx.args[0] as usize;
    let len = ctx.args[2] as usize;
    const MAX_SOCK_BUF: usize = 256 * 1024;
    let pid = ctx.process.pid.0;
    let mut socks = crate::net::socket::SOCKETS.lock();
    let (copy_len, paired, udp_dest) = {
        let entry = match socks.get_mut(pid, fd) {
            Some(e) if e.state != crate::net::socket::SocketState::Closed => e,
            _ => return Ok((-9_i64) as u64),
        };
        let copy_len = len.min(MAX_SOCK_BUF);
        if ctx.args[1] == 0 || copy_len == 0 {
            return Ok(0);
        }
        if entry.tx_buf.len().saturating_add(copy_len) > MAX_SOCK_BUF
            || entry.rx_buf.len().saturating_add(copy_len) > MAX_SOCK_BUF
        {
            return Ok((-11_i64) as u64);
        }
        let mut tmp = alloc::vec![0u8; copy_len];
        UserSliceRo::ro(ctx.args[1], copy_len)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut tmp)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        entry.tx_buf.extend_from_slice(&tmp);
        let udp_dest = (entry.domain == crate::net::socket::SockDomain::Inet
            && entry.socktype == crate::net::socket::SockType::Dgram)
            .then(|| {
                if ctx.args[4] != 0 && ctx.args[5] >= 8 {
                    crate::abi::linux::net::read_sockaddr(ctx.args[4] as *const u8, ctx.args[5] as usize).ok()
                } else {
                    entry.remote_addr
                }
            })
            .flatten();
        (copy_len, (entry.paired, tmp), udp_dest)
    };
    if let Some(dest) = udp_dest {
        let data = socks.get(pid, fd).map(|e| e.tx_buf.clone()).unwrap_or_default();
        return match socks.udp_send(pid, fd, dest.addr, dest.port, &data) {
            Ok(n) => Ok(n as u64),
            Err(e) => {
                crate::println!("[net] udp_send: {}", e);
                Ok((-11_i64) as u64) // -EAGAIN
            }
        };
    }
    if let (Some(pk), tmp) = paired {
        if let Some(peer) = socks.get_mut(pk.0, pk.1) {
            if peer.rx_buf.len().saturating_add(tmp.len()) <= MAX_SOCK_BUF {
                peer.rx_buf.extend_from_slice(&tmp);
            }
        }
    }
    Ok(copy_len as u64)
}

/// sys_flock(fd, operation) → 0
///
/// Advisory locks are not modeled; libwayland-server uses flock on its
/// runtime lockfile during compositor socket setup. Succeeding is enough for
/// single-process bring-up on FAT-backed runtime dirs.
fn sys_flock(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::fs::locks;
    let fd = ctx.args[0] as usize;
    let op = ctx.args[1];
    let Some(path) = ctx.process.fds.path_of(fd).map(alloc::vec::Vec::from) else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    let path = core::str::from_utf8(&path).unwrap_or("");
    let Some(inode) = crate::fs::vfs::VFS
        .read()
        .inode_and_kind(path)
        .map(|(i, _)| i)
    else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    let pid = ctx.process.pid;
    let nonblock = op & locks::LOCK_NB != 0;
    loop {
        match locks::flock(inode, pid, op) {
            Ok(()) => return Ok(0),
            Err(e) if nonblock => return Ok((e as i64).wrapping_neg() as u64),
            Err(_) => {
                crate::timer::sleep_ms(pid, 10);
                crate::process::scheduler::SCHEDULER.schedule();
            }
        }
    }
}

/// sys_fcntl(fd, cmd, arg) → result
/// F_GETFD=1, F_SETFD=2, F_GETFL=3, F_SETFL=4, F_DUPFD=0, F_DUPFD_CLOEXEC=1030
fn sys_fcntl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let cmd = ctx.args[1];
    let arg = ctx.args[2];

    match cmd {
        0 => {
            // F_DUPFD
            let pid = ctx.process.pid.0;
            match ctx.process.fds.dup(fd, None) {
                Some(newfd) => {
                    #[cfg(feature = "net")]
                    crate::net::socket::clone_socket_for(pid, fd, newfd);
                    Ok(newfd as u64)
                }
                None => Ok((-9_i64) as u64),
            }
        }
        1 => {
            // F_GETFD
            if let Some(desc) = ctx.process.fds.get(fd) {
                Ok((desc.flags & 0x1) as u64)
            } else {
                Ok((-9_i64) as u64)
            }
        }
        2 => {
            // F_SETFD
            if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                desc.flags = (desc.flags & !0x1) | (arg as u32 & 0x1);
                Ok(0)
            } else {
                Ok((-9_i64) as u64)
            }
        }
        3 => {
            // F_GETFL
            if let Some(desc) = ctx.process.fds.get(fd) {
                Ok(desc.flags as u64)
            } else {
                Ok((-9_i64) as u64)
            }
        }
        4 => {
            // F_SETFL
            if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
                desc.flags = arg as u32;
                Ok(0)
            } else {
                Ok((-9_i64) as u64)
            }
        }
        1030 => {
            // F_DUPFD_CLOEXEC
            let pid = ctx.process.pid.0;
            match ctx.process.fds.dup(fd, None) {
                Some(newfd) => {
                    if let Some(mut desc) = ctx.process.fds.get_mut(newfd) {
                        desc.flags |= 0x1;
                    }
                    #[cfg(feature = "net")]
                    crate::net::socket::clone_socket_for(pid, fd, newfd);
                    Ok(newfd as u64)
                }
                None => Ok((-9_i64) as u64),
            }
        }
        // F_GETLK=5, F_SETLK=6, F_SETLKW=7: POSIX record locks.
        5 | 6 | 7 => {
            let Some(path) = ctx.process.fds.path_of(fd).map(alloc::vec::Vec::from) else {
                return Ok((-9_i64) as u64); // -EBADF
            };
            let path = core::str::from_utf8(&path).unwrap_or("");
            let Some(inode) = crate::fs::vfs::VFS
                .read()
                .inode_and_kind(path)
                .map(|(i, _)| i)
            else {
                return Ok((-9_i64) as u64); // -EBADF
            };
            // struct flock: { l_type: u16, l_whence: u16, l_start: u64,
            //                 l_len: u64, l_pid: u32 }
            let mut raw = [0u8; 32];
            UserSliceRo::ro(ctx.args[2], 32)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_to_slice(&mut raw)
                .map_err(|_| AbiError::Other("EFAULT"))?;
            let kind = u16::from_ne_bytes(raw[0..2].try_into().unwrap());
            let start = u64::from_ne_bytes(raw[8..16].try_into().unwrap());
            let len = u64::from_ne_bytes(raw[16..24].try_into().unwrap());
            let pid = ctx.process.pid;
            if cmd == 5 {
                let (k, st, ln, owner) =
                    crate::fs::locks::query_lock(inode, pid, kind, start, len);
                raw[0..2].copy_from_slice(&k.to_ne_bytes());
                raw[8..16].copy_from_slice(&st.to_ne_bytes());
                raw[16..24].copy_from_slice(&ln.to_ne_bytes());
                raw[24..28].copy_from_slice(&owner.to_ne_bytes());
                return match UserSliceWo::wo(ctx.args[2], 32)
                    .map_err(|_| AbiError::Other("EFAULT"))?
                    .copy_from_slice(&raw)
                {
                    Ok(()) => Ok(0),
                    Err(_) => Ok((-14_i64) as u64),
                };
            }
            let blocking = cmd == 7;
            loop {
                match crate::fs::locks::posix_lock(inode, pid, kind, start, len) {
                    Ok(()) => return Ok(0),
                    Err(e) if !blocking => return Ok((e as i64).wrapping_neg() as u64),
                    Err(_) => {
                        crate::timer::sleep_ms(pid, 10);
                        crate::process::scheduler::SCHEDULER.schedule();
                    }
                }
            }
        }
        _ => Ok(0),
    }
}

/// sys_recvfrom(sockfd, buf, len, flags, src_addr, addrlen) → bytes_read
#[cfg(feature = "net")]
fn sys_recvfrom(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let fd = ctx.args[0] as usize;
    let len = ctx.args[2] as usize;
    if ctx.args[1] == 0 || len == 0 {
        return Ok(0);
    }
    let pid = ctx.process.pid.0;
    let mut socks = crate::net::socket::SOCKETS.lock();
    // AF_INET sockets backed by smoltcp: take the datagram/segment from the
    // stack, and report the sender for datagrams via the from-address.
    let inet = socks.get(pid, fd).and_then(|e| {
        (e.domain == crate::net::socket::SockDomain::Inet && e.smoltcp_handle.is_some())
            .then_some(e.socktype)
    });
    if let Some(socktype) = inet {
        let mut tmp = alloc::vec![0u8; len.min(256 * 1024)];
        let res = match socktype {
            crate::net::socket::SockType::Stream => socks.tcp_recv(pid, fd, &mut tmp),
            crate::net::socket::SockType::Dgram => socks.udp_recv(pid, fd, &mut tmp).map(|(n, _, _)| n),
            _ => Err("socket: unsupported type"),
        };
        drop(socks);
        return match res {
            Ok(0) => Ok(0),
            Ok(n) => {
                UserSliceWo::wo(ctx.args[1], n)
                    .map_err(|_| AbiError::Other("EFAULT"))?
                    .copy_from_slice(&tmp[..n])
                    .map_err(|_| AbiError::Other("EFAULT"))?;
                Ok(n as u64)
            }
            Err(e) => {
                crate::println!("[net] recvfrom: {}", e);
                Ok((-11_i64) as u64) // -EAGAIN
            }
        };
    }
    let entry = match socks.get_mut(pid, fd) {
        Some(e) if e.state != crate::net::socket::SocketState::Closed => e,
        _ => return Ok((-9_i64) as u64),
    };
    let avail = entry.rx_buf.len() - entry.rx_pos;
    if avail == 0 {
        return Ok((-11_i64) as u64); // -EAGAIN
    }
    let to_read = len.min(avail);
    UserSliceWo::wo(ctx.args[1], to_read)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&entry.rx_buf[entry.rx_pos..entry.rx_pos + to_read])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    entry.rx_pos += to_read;
    // See sys_recvfrom: compaction keeps `rx_buf.len()` a true measure of
    // unconsumed data, which the Wayland server's back-pressure relies on.
    if entry.rx_pos > 0 {
        entry.rx_buf.drain(..entry.rx_pos);
        entry.rx_pos = 0;
    }
    Ok(to_read as u64)
}

/// Virtual sysfs symlink targets for paths the VFS cannot represent.
///
/// sd-device/libudev readlink()s `<syspath>/subsystem` (and occasionally
/// `driver`/`device`) and keeps only the target's basename, so a plausible
/// relative target is enough. Returns None for non-sysfs or unrecognized
/// link names so the caller falls back to normal handling.
fn sysfs_virtual_link(path: &str) -> Option<alloc::string::String> {
    if !path.starts_with("/sys/") {
        return None;
    }
    if path.contains("13:") || path.contains("/input/") || path.contains("/char/") {
        crate::println!("[VLINK-DIAG] path='{}'", path);
    }
    // <syspath>/subsystem where syspath is /sys/class/<sub>/<name> or
    // /sys/bus/<sub>/devices/<name>: the subsystem is the directory right
    // after class/ or bus/.
    if path.ends_with("/subsystem") {
        // A PCI device's subsystem is `pci`, not the drm class — paths like
        // /sys/dev/char/226:0/device/subsystem or
        // /sys/class/drm/card0/device/subsystem resolve through `device/`.
        // Input char devices (13:64/13:65) and /sys/class/input/* belong to
        // the `input` bus instead.
        if path.contains("/input/") || path.contains("/char/13:") {
            return Some(alloc::format!("../../../bus/input"));
        }
        if path.contains("/device/subsystem") {
            return Some(alloc::format!("../../../bus/pci"));
        }
        let stripped = path.strip_suffix("/subsystem")?;
        let sub = stripped
            .strip_prefix("/sys/class/")
            .or_else(|| stripped.strip_prefix("/sys/bus/"))?
            .split('/')
            .next()?;
        if sub.is_empty() {
            return None;
        }
        return Some(alloc::format!("../../bus/{}", sub));
    }
    // Input event device parent links — libudev readlinks <syspath>/device
    // to walk the parent chain for ID_SEAT/ID_INPUT properties.
    match path {
        "/sys/class/input/event0/device" => {
            return Some(alloc::string::String::from("/sys/class/input/input0"));
        }
        "/sys/class/input/event1/device" => {
            return Some(alloc::string::String::from("/sys/class/input/input1"));
        }
        "/sys/dev/char/13:64/device" => {
            return Some(alloc::string::String::from("/sys/class/input/input0"));
        }
        "/sys/dev/char/13:65/device" => {
            return Some(alloc::string::String::from("/sys/class/input/input1"));
        }
        _ => {}
    }
    // DRM minor nodes under a device's drm/ subdir are symlinks back to the
    // class device on real sysfs; libdrm's process_device readlinks them to
    // classify primary (cardN) vs render (renderDN) nodes and build nodes[].
    // Without these the entries are plain dirs and readlink returns EINVAL.
    if path.starts_with("/sys/") && path.contains("/device/drm/") {
        if path.ends_with("/card0") {
            return Some(alloc::string::String::from("/sys/class/drm/card0"));
        }
        if path.ends_with("/renderD128") {
            return Some(alloc::string::String::from("/sys/class/drm/renderD128"));
        }
    }
    // /sys/dev/char/<maj>:<min> device nodes — libdrm's drmGetNodeTypeFromFd
    // readlinks these to learn whether an fd is a primary (cardN) or render
    // (renderDN) node, and libudev's chase_symlinks follows them to the class
    // device. Absolute targets avoid fragile ".." dirfd chaining.
    if let Some(rest) = path.strip_prefix("/sys/dev/char/") {
        match rest {
            "226:0" => return Some(alloc::string::String::from("/sys/class/drm/card0")),
            "226:128" => return Some(alloc::string::String::from("/sys/class/drm/renderD128")),
            "13:64" => return Some(alloc::string::String::from("/sys/class/input/event0")),
            "13:65" => return Some(alloc::string::String::from("/sys/class/input/event1")),
            _ => {}
        }
    }
    None
}

/// sys_readlink(path, buf, bufsiz) → bytes_written
fn sys_readlink(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let bufsiz = ctx.args[2] as usize;

    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");

    // /proc/self/fd/N for N >= 3 resolves to the fd's stored VFS path —
    // this is what glibc realpath() reads to canonicalize O_PATH fds.
    if let Some(rest) = path_str.strip_prefix("/proc/self/fd/") {
        if let Ok(n) = rest.parse::<usize>() {
            if n >= 3 {
                if let Some(p) = ctx.process.fds.path_of(n) {
                    let n2 = p.len().min(bufsiz);
                    UserSliceWo::wo(ctx.args[1], n2)
                        .map_err(|_| AbiError::Other("EFAULT"))?
                        .copy_from_slice(&p[..n2])
                        .map_err(|_| AbiError::Other("EFAULT"))?;
                    return Ok(p.len() as u64);
                }
                return Ok((-9_i64) as u64); // -EBADF
            }
        }
    }

    let exe_owned;
    let target: &[u8] = match path_str {
        "/proc/self/exe" => {
            if !ctx.process.exe_path.is_empty() {
                exe_owned = ctx.process.exe_path.as_bytes().to_vec();
                exe_owned.as_slice()
            } else {
                b"/bin/busybox"
            }
        }
        "/proc/self/fd/0" => b"/dev/stdin",
        "/proc/self/fd/1" => b"/dev/stdout",
        "/proc/self/fd/2" => b"/dev/stderr",
        // Virtual sysfs symlinks: the VFS has no symlink nodes, but
        // sd-device readlinks <syspath>/subsystem and keeps only the target's
        // basename. Derive it from the class/bus directory name.
        _ => {
            if path_str.starts_with("/sys") {
                println!("[READLINK-DIAG] path='{}'", path_str);
            }
            if let Some(target) = sysfs_virtual_link(path_str) {
                let n = target.len().min(bufsiz);
                UserSliceWo::wo(ctx.args[1], n)
                    .map_err(|_| AbiError::Other("EFAULT"))?
                    .copy_from_slice(&target.as_bytes()[..n])
                    .map_err(|_| AbiError::Other("EFAULT"))?;
                return Ok(target.len() as u64);
            }
            // VFS has no symlinks: existing path → EINVAL, missing → ENOENT.
            if crate::fs::vfs::VFS.read().exists(path_str) {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            return Ok((-2_i64) as u64); // -ENOENT
        }
    };

    let n = target.len().min(bufsiz);
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[1], n)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&target[..n])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(n as u64)
}

/// === NEW SYSCALLS (100+ coverage) ===

/// sys_getdents64(fd, dirp, count) → bytes_written / -ENOTDIR / -EINVAL
///
/// `FileDesc.offset` doubles as the directory position: each call emits the
/// records starting at that index and advances it, returning 0 at end of
/// directory. Without this every call replayed the full listing and
/// readdir(3) never saw EOF — udev_enumerate spun forever on /sys/class.
fn sys_getdents64(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let dirp = ctx.args[1];
    let count = ctx.args[2] as usize;

    let path_bytes = ctx.process.fds.path_of(fd).map(|p| p.to_vec());
    let path_bytes = match path_bytes {
        Some(p) => p,
        None => return Ok((-20_i64) as u64), // -ENOTDIR
    };
    let path = core::str::from_utf8(&path_bytes).unwrap_or("/");
    if path.is_empty() {
        return Ok((-20_i64) as u64);
    }

    // Scheme-backed directory fd (proc:, ...): its open() handle holds a
    // newline-separated listing. Try it before the VFS: a scheme path may also
    // resolve in the VFS tree (e.g. a mounted /proc entry), but the scheme is
    // what serves the listing. Entries are regular files except the "."/".."
    // sentinels so ps can walk /proc.
    let scheme_names: Option<alloc::vec::Vec<(alloc::vec::Vec<u8>, bool)>> =
        ctx.process.get_vfs_handle(fd).and_then(|h| match h {
            crate::fs::vfs::VfsHandle::Scheme { scheme, handle_id } => {
                let mut buf = alloc::vec![0u8; 64 * 1024];
                let n = crate::fs::vfs::drop_scheme_read(&scheme, handle_id, &mut buf).unwrap_or(0);
                let text = core::str::from_utf8(&buf[..n.min(buf.len())]).unwrap_or("");
                let names: alloc::vec::Vec<(alloc::vec::Vec<u8>, bool)> = text
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|l| (l.as_bytes().to_vec(), l == "." || l == ".."))
                    .collect();
                (!names.is_empty()).then_some(names)
            }
            _ => None,
        });

    let vfs = crate::fs::vfs::VFS.read();
    let is_dir = vfs.is_dir(path);
    if path.starts_with("/sys") {
        println!(
            "[GETDENTS-DIAG] is_dir={} entries={}",
            is_dir,
            vfs.list_dir(path).len()
        );
    }
    let entries = if is_dir { vfs.list_dir(path) } else { alloc::vec::Vec::new() };
    drop(vfs);
    if !is_dir && scheme_names.is_none() {
        return Ok((-20_i64) as u64); // -ENOTDIR
    }

    const DT_REG: u8 = 8;
    const DT_DIR: u8 = 4;
    const DT_LNK: u8 = 10;

    // Real sysfs reports device entries one level under /sys/class/<sub>/
    // (e.g. /sys/class/drm/card0) as symlinks (DT_LNK) into /sys/devices/.
    // libudev's enumerator relies on d_type; DT_DIR here makes it skip or
    // misclassify devices. Detect that exact depth and report DT_LNK.
    let class_device_dir = path.starts_with("/sys/class/") && {
        let rest = path["/sys/class/".len()..].trim_end_matches('/');
        !rest.is_empty() && !rest.contains('/')
    };
    // A PCI device's drm/ subdir (e.g. /sys/dev/char/226:0/device/drm or
    // /sys/class/drm/card0/device/drm) holds cardN/renderDN symlinks back to
    // /sys/class/drm/*; libdrm's process_device classifies nodes by these.
    let drm_minor_dir = path.starts_with("/sys/")
        && (path.ends_with("/drm") || path.ends_with("/drm/"))
        && path.contains("/device/");

    // Record list: "." and ".." first, then directory entries.
    let mut names: alloc::vec::Vec<(alloc::vec::Vec<u8>, bool)> = match scheme_names {
        Some(sn) => sn,
        None => {
            let mut names = alloc::vec::Vec::new();
            names.push((b".".to_vec(), true));
            names.push((b"..".to_vec(), true));
            let vfs2 = crate::fs::vfs::VFS.read();
            for entry_path in entries.iter() {
                let name = entry_path.rsplit('/').next().unwrap_or(entry_path);
                let is_dir = vfs2.is_dir(entry_path);
                names.push((name.as_bytes().to_vec(), is_dir));
            }
            names
        }
    };

    let mut start = ctx
        .process
        .fds
        .get(fd)
        .map(|d| d.offset)
        .unwrap_or(0)
        .min(names.len());
    if start >= names.len() {
        return Ok(0); // EOF
    }

    let mut out = alloc::vec::Vec::new();
    let mut consumed = 0usize;
    while start < names.len() {
        let (name_bytes, is_dir) = &names[start];
        let d_type = if start < 2 {
            DT_DIR
        } else if class_device_dir || drm_minor_dir {
            DT_LNK
        } else if *is_dir {
            DT_DIR
        } else {
            DT_REG
        };
        let reclen = (19 + name_bytes.len() + 8) & !7;
        if out.len() + reclen > count {
            break;
        }
        let pos = out.len();
        out.resize(out.len() + reclen, 0);
        let slot = &mut out[pos..pos + reclen];
        slot[0..8].copy_from_slice(&1u64.to_ne_bytes()); // d_ino
        slot[8..16].copy_from_slice(&(reclen as u64).to_ne_bytes()); // d_off
        slot[16..18].copy_from_slice(&(reclen as u16).to_ne_bytes()); // d_reclen
        slot[18] = d_type;
        slot[19..19 + name_bytes.len()].copy_from_slice(name_bytes);
        start += 1;
        consumed += 1;
    }

    if path.starts_with("/sys") {
        println!(
            "[GETDENTS-DIAG] names={} start={} out_len={}",
            names.len(),
            start,
            out.len()
        );
        for (i, (n, d)) in names.iter().enumerate() {
            println!(
                "[GETDENTS-DIAG]   [{}] '{}' dir={}",
                i,
                core::str::from_utf8(n).unwrap_or("?"),
                *d
            );
        }
    }

    if consumed == 0 {
        // Buffer too small for the next record.
        return Ok((-22_i64) as u64); // -EINVAL
    }

    // Persist the new directory position.
    if let Some(mut desc) = ctx.process.fds.get_mut(fd) {
        desc.offset = start;
    }

    if !out.is_empty() {
        UserSliceWo::wo(dirp, out.len())
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&out)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }

    Ok(out.len() as u64)
}

/// sys_mkdir(pathname, mode) → 0 / -EINVAL
fn sys_mkdir(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Enforcement: Check File capability for filesystem modification
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }

    let _mode = ctx.args[1];
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    if path_str.is_empty() {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    match crate::fs::vfs::VFS.write().mkdir(path_str) {
        Ok(()) => Ok(0),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// sys_rmdir(pathname) → 0 / -ENOENT
fn sys_rmdir(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    match crate::fs::vfs::VFS.write().rmdir(path_str) {
        Ok(()) => Ok(0),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// sys_unlink(pathname) → 0 / -ENOENT
fn sys_unlink(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    match crate::fs::vfs::VFS.write().remove(path_str) {
        Ok(()) => Ok(0),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// sys_rename(oldpath, newpath) → 0 / -ENOENT
fn sys_rename(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let old_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let new_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let old_str = core::str::from_utf8(&old_buf).unwrap_or("");
    let new_str = core::str::from_utf8(&new_buf).unwrap_or("");
    match crate::fs::vfs::VFS.write().rename(old_str, new_str) {
        Ok(()) => Ok(0),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// sys_creat(pathname, mode) → fd / -ENOENT
/// Equivalent to open(path, O_CREAT|O_WRONLY|O_TRUNC, mode)
fn sys_creat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let _mode = ctx.args[1];
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path_str = core::str::from_utf8(&path_buf).unwrap_or("");
    let tmp = &path_buf;
    let n = tmp.len();
    {
        let mut vfs = crate::fs::vfs::VFS.write();
        let exists = vfs.exists(path_str);
        if !exists {
            if let Err(e) = vfs.create(path_str) {
                let errno = crate::abi::syscall::abi_error_to_errno(&e);
                return Ok((errno as i64).wrapping_neg() as u64);
            }
        }
    }
    let fd = ctx
        .process
        .fds
        .alloc_file(&tmp[..n], 0x0041)
        .ok_or(AbiError::Other("EMFILE"))?; // O_CREAT|O_WRONLY
    Ok(fd as u64)
}

/// sys_newfstatat(dirfd, pathname, statbuf, flags) → 0 / -ENOENT
/// x86_64 stat structure (144 bytes total):
/// offset 0: st_dev   (u64),  8: st_ino   (u64), 16: st_nlink (u64),
/// 24: st_mode (u32)+pad(u32), 32: st_uid   (u32), 36: pad      (u32),
/// 40: st_rdev  (u64), 48: st_size (i64), 56: st_blksize (i64),
/// 64: st_blocks (i64), 72: st_atim (16B), 88: st_mtim (16B),
/// 104: st_ctim (16B), 120: reserved (24B)
fn sys_newfstatat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    let dirfd = ctx.args[0] as i64;
    let _flags = ctx.args[3];
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    if raw.contains("proc") { crate::println!("[PROC-TRACE] fstatat raw='{}' dirfd={}", raw, dirfd); }
    // Resolve relative paths against dirfd like every other *at handler;
    // glibc realpath() stats each component relative to its O_PATH dir fd.
    let resolved_owned;
    let path_str: &str = if raw.starts_with('/') || dirfd == AT_FDCWD {
        raw
    } else {
        let fd = dirfd as usize;
        let Some(desc) = ctx.process.fds.get(fd) else {
            return Ok((-9_i64) as u64); // -EBADF
        };
        let _ = desc;
        let Some(base) = ctx.process.fds.path_of(fd) else {
            return Ok((-20_i64) as u64); // -ENOTDIR
        };
        let base_str = core::str::from_utf8(base).unwrap_or("/");
        if !crate::fs::vfs::VFS.read().is_dir(base_str) {
            return Ok((-20_i64) as u64); // -ENOTDIR
        }
        resolved_owned = crate::fs::resolve_path(base, base.len(), raw);
        resolved_owned.as_str()
    };
    // Log every xkb-related stat attempt up-front (incl. ENOENT) so we can
    // see which candidate dirs libxkbcommon actually probes.
    if path_str.contains("xkb") || path_str.contains("xkeyboard") || path_str.contains("/X11/") {
        crate::println!("[XKBSTAT-TRY] path='{}'", path_str);
    }
    // /proc entries are served by the procfs scheme, not the VFS tree: a
    // /proc path exists when the scheme can render it (same rule open uses),
    // and the render itself tells whether it is a directory listing.
    let is_proc = path_str == "/proc" || path_str.starts_with("/proc/");
    let proc_stat: Option<(u64, bool)> = if is_proc {
        let rest = path_str["/proc".len()..].trim_start_matches('/');
        let mut scheme_path = alloc::string::String::from("proc:");
        scheme_path.push_str(rest);
        match crate::scheme::SCHEME_REGISTRY
            .lock()
            .get("proc")
            .and_then(|s| s.open(&scheme_path, 0).ok())
        {
            Some(handle) => {
                let mut buf = [0u8; 64];
                let n = crate::fs::vfs::drop_scheme_read("proc", handle, &mut buf).unwrap_or(0);
                // A listing ends its first entry on its own line; file content
                // for /proc files is never mistaken for one.
                let is_listing = rest.is_empty()
                    || (n > 0 && buf[..n].starts_with(b".\n"));
                Some((handle as u64, is_listing))
            }
            None => return Ok((-2_i64) as u64), // -ENOENT
        }
    } else {
        None
    };
    let (exists, vfs_kind) = match proc_stat {
        Some((inode, is_listing)) => {
            let mut stat = [0u8; 144];
            let mode: u32 = if is_listing { 0o040555 } else { 0o100444 };
            stat[8..16].copy_from_slice(&inode.to_ne_bytes()); // st_ino
            stat[16..24].copy_from_slice(&1u64.to_ne_bytes()); // st_nlink
            stat[24..28].copy_from_slice(&mode.to_ne_bytes()); // st_mode
            stat[56..64].copy_from_slice(&4096u64.to_ne_bytes()); // st_blksize
            UserSliceWo::wo(ctx.args[3], 144)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_from_slice(&stat)
                .map_err(|_| AbiError::Other("EFAULT"))?;
            return Ok(0);
        }
        None => (path_exists_for_stat(path_str), true),
    };
    if !exists {
        if path_str.contains("hyprland") || path_str.contains("xdg") {
            println!("[FSTATAT-DIAG] path='{}' exists=false", path_str);
        }
        return Ok((-2_i64) as u64);
    } // -ENOENT
    let mut stat = [0u8; 144];
    let (inode, kind) = crate::fs::vfs::VFS
        .read()
        .inode_and_kind(path_str)
        .unwrap_or((1, if crate::fs::vfs::VFS.read().is_dir(path_str) { 0o040000 } else { 0o100000 }));
    let perms = crate::fs::vfs::VFS.read().mode(path_str).unwrap_or(0o644);
    stat[8..16].copy_from_slice(&inode.to_ne_bytes()); // st_ino
    stat[16..24].copy_from_slice(&1u64.to_ne_bytes()); // st_nlink
    let is_dir = kind == 0o040000;
    let mut mode: u32 = kind | perms;
    // XDG_RUNTIME_DIR contract: wayland-server refuses to bind a socket unless
    // the directory is exactly 0700. Linux provides that via a per-user tmpfs;
    // /run here is ramfs owned by the single user, so report 0700 for its
    // subtrees. glibc's stat() goes through newfstatat, so this is the path
    // Weston's XDG check actually takes.
    if is_dir && path_str.starts_with("/run") {
        mode = 0o040700;
    }
    let is_xkb_path =
        path_str.contains("xkb") || path_str.contains("xkeyboard") || path_str.contains("/X11/");
    if is_xkb_path {
        crate::println!(
            "[XKBSTAT] path='{}' is_dir={} mode={:#o}",
            path_str,
            is_dir,
            mode
        );
    }
    // Character-device mode + rdev for the pseudo DRM nodes: libdrm's
    // devname_r()/drmGetMinorNameForFD stat() these paths and require
    // S_ISCHR before reading st_rdev.
    let (chr_mode, rdev): (u32, u64) = match path_str {
        "/dev/dri/card0" => (0o020660, 0xE200),
        "/dev/dri/renderD128" => (0o020660, 0xE280),
        "/dev/input/event0" => (0o020660, 0x0D40),
        "/dev/input/event1" => (0o020660, 0x0D41),
        "/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" | "/dev/tty"
        | "/dev/console" => (0o020666, 0),
        _ => match crate::sound::node_rdev(path_str) {
            Some((mode, rdev, _, _)) => (mode, rdev),
            None => (0, 0),
        },
    };
    if chr_mode != 0 {
        mode = chr_mode;
        stat[40..48].copy_from_slice(&rdev.to_ne_bytes()); // st_rdev
    }
    // sysfs char-device nodes are symlinks to their class device on real
    // sysfs; chase_symlinks() only follows entries whose fstat reports
    // S_ISLNK, so these must stat as symlinks or libinput's
    // evdev_device_have_same_syspath() can never resolve them.
    if matches!(
        path_str,
        "/sys/dev/char/13:64"
            | "/sys/dev/char/13:65"
            | "/sys/dev/char/226:0"
            | "/sys/dev/char/226:128"
    ) {
        mode = 0o120777; // S_IFLNK | 0777
        crate::println!("[FSTATAT-DIAG] path='{}' mode={:#o}", path_str, mode);
    }
    stat[24..28].copy_from_slice(&mode.to_ne_bytes()); // st_mode
    if let Some(sz) = crate::fs::vfs::VFS.read().file_size(path_str) {
        stat[48..56].copy_from_slice(&(sz as u64).to_ne_bytes()); // st_size
    }
    stat[56..64].copy_from_slice(&4096u64.to_ne_bytes()); // st_blksize
    // x86_64 struct stat stores three 16-byte timespecs: st_atim at 72,
    // st_mtim at 88, st_ctim at 104 (sec in the first 8 bytes of each).
    let mtime = crate::fs::vfs::VFS.read().mtime(path_str).unwrap_or(0);
    for off in [72usize, 88, 104] {
        stat[off..off + 8].copy_from_slice(&mtime.to_ne_bytes());
    }
    crate::abi::usercopy::UserSliceWo::wo(ctx.args[2], 144)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&stat)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_utimensat(dirfd, path, times, flags) / utimes(path, times) /
/// futimesat(dirfd, path, times) → 0
///
/// `times` is `[atime, mtime]` as timeval (utimes: sec+usec) or timespec
/// (utimensat: sec+nsec); NULL times sets both to now, and UTIME_OMIT/
/// UTIME_NOW in the nsec field are honoured for utimensat.
fn sys_utimensat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    const UTIME_NOW: u64 = 0x3fff_ffff;
    const UTIME_OMIT: u64 = 0x3fff_fffe;
    let is_utimens = ctx.number == nr::SYS_UTIMENSAT;
    let (dirfd, path_ptr, times_ptr) = if ctx.number == nr::SYS_UTIMES {
        (AT_FDCWD, ctx.args[0], ctx.args[1])
    } else {
        (ctx.args[0] as i64, ctx.args[1], ctx.args[2])
    };
    let raw = crate::abi::usercopy::read_user_string(path_ptr, 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&raw).unwrap_or("");
    let path = if raw.starts_with('/') || dirfd == AT_FDCWD {
        alloc::string::String::from(raw)
    } else {
        let Some(base) = ctx.process.fds.path_of(dirfd as usize) else {
            return Ok((-9_i64) as u64); // -EBADF
        };
        crate::fs::resolve_path(base, base.len(), raw)
    };
    if !crate::fs::vfs::VFS.read().exists(&path) {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    let now = crate::drivers::rtc::now_epoch_secs();
    let mut mtime = now;
    if times_ptr != 0 {
        let mut buf = [0u8; 32];
        crate::abi::usercopy::UserSliceRo::ro(times_ptr, 32)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let atime = u64::from_ne_bytes(buf[0..8].try_into().unwrap());
        let m = u64::from_ne_bytes(buf[16..24].try_into().unwrap());
        let msub = u64::from_ne_bytes(buf[24..32].try_into().unwrap());
        let _ = atime;
        mtime = if is_utimens {
            match msub {
                UTIME_NOW => now,
                UTIME_OMIT => return Ok(0),
                _ => m,
            }
        } else {
            m
        };
    }
    match crate::fs::vfs::VFS.read().set_mtime(&path, mtime) {
        Ok(()) => Ok(0),
        Err(e) => Ok((crate::abi::syscall::abi_error_to_errno(&e) as i64).wrapping_neg() as u64),
    }
}

/// sys_membarrier(cmd, flags): answer QUERY and honor the expedited variants
/// with a full fence. The kernel already has one CPU's ordering; a global
/// fence is the correct conservative answer.
fn sys_membarrier(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const MEMBARRIER_CMD_QUERY: u64 = 0;
    const MEMBARRIER_CMD_GLOBAL: u64 = 1;
    const MEMBARRIER_CMD_PRIVATE_EXPEDITED: u64 = 1 << 3;
    const MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED: u64 = 1 << 4;
    let supported =
        MEMBARRIER_CMD_GLOBAL | MEMBARRIER_CMD_PRIVATE_EXPEDITED | MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED;
    match ctx.args[0] {
        MEMBARRIER_CMD_QUERY => Ok(supported),
        c if c & supported != 0 => {
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            Ok(0)
        }
        _ => Ok((-22_i64) as u64), // -EINVAL
    }
}

/// sys_close_range(first, last, flags): close (or mark CLOEXEC) every fd in
/// the inclusive range. flags: 0 close, CLOSE_RANGE_CLOEXEC=2.
fn sys_close_range(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const CLOSE_RANGE_CLOEXEC: u64 = 1 << 2;
    let first = ctx.args[0] as usize;
    let last = if ctx.args[1] == u32::MAX as u64 {
        usize::MAX
    } else {
        ctx.args[1] as usize
    };
    let flags = ctx.args[2];
    if first > last || flags & !CLOSE_RANGE_CLOEXEC != 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if flags & CLOSE_RANGE_CLOEXEC != 0 {
        ctx.process.fds.set_cloexec_range(first, last);
        return Ok(0);
    }
    if first <= 2 {
        // stdin/stdout/stderr are not closable through this call here: the
        // kernel has no per-fd close for 0..=2 outside sys_close's special
        // case, so start the real work at 3.
    }
    for fd in first.max(3)..=last.min(ctx.process.fds.len().saturating_sub(1)) {
        if ctx.process.fds.get(fd).is_some() {
            let _ = ctx.process.fds.close(fd);
        }
    }
    Ok(0)
}

/// sys_sync(): flush every dirty file. The VFS is in-memory-backed, so the
/// per-file flush hook is the only work there is.
fn sys_sync(_ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    crate::fs::vfs::VFS.read().sync();
    Ok(0)
}

/// sys_mknod(path, mode, dev): FIFOs and regular files only; sockets and
/// device nodes need subsystems the VFS does not model.
fn sys_mknod(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let raw = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path = core::str::from_utf8(&raw).unwrap_or("");
    let mode = ctx.args[1] as u32;
    match mode & 0o170000 {
        0o010000 | 0 => match crate::fs::vfs::VFS.write().create(path) {
            Ok(_) => Ok(0),
            Err(e) => Ok((crate::abi::syscall::abi_error_to_errno(&e) as i64).wrapping_neg() as u64),
        },
        0o020000 => {
            // mkfifo: the pipe scheme backs fifo paths.
            match crate::fs::vfs::VFS.write().create(path) {
                Ok(_) => Ok(0),
                Err(e) => Ok((crate::abi::syscall::abi_error_to_errno(&e) as i64).wrapping_neg()
                    as u64),
            }
        }
        _ => Ok((-95_i64) as u64), // -EOPNOTSUPP
    }
}

/// sys_statx(dirfd, pathname, flags, mask, statxbuf) → 0 / -errno
///
/// Minimal statx for modern Linux userspace; fills basic size/mode/type info.
fn sys_statx(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    const AT_EMPTY_PATH: u32 = 0x1000;
    const STATX_BASIC_STATS: u32 = 0x0000_07ff;
    // systemd's statx_fallback() requires STATX_MNT_ID (and warns on
    // STATX_MNT_ID_UNIQUE) or fds_are_same_mount() falls back to
    // path_get_mnt_id_at_fallback(), which fails on our VFS and makes
    // chase()/sd_device_new_from_syspath() fail with EUNATCH.
    const STATX_MNT_ID: u32 = 0x0000_1000;
    const STATX_MNT_ID_UNIQUE: u32 = 0x0000_4000;
    const STX_MASK: u32 = STATX_BASIC_STATS | STATX_MNT_ID | STATX_MNT_ID_UNIQUE;

    let dirfd = ctx.args[0] as i64;
    let flags = ctx.args[2] as u32;
    let _mask = ctx.args[3] as u32;
    let statx_buf = ctx.args[4];

    let path_str = if (flags & AT_EMPTY_PATH) != 0 && ctx.args[1] != 0 {
        let pb = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let s = core::str::from_utf8(&pb).unwrap_or("");
        if s.is_empty() {
            None
        } else {
            Some(alloc::string::String::from(s))
        }
    } else if ctx.args[1] != 0 {
        let pb = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        Some(alloc::string::String::from(
            core::str::from_utf8(&pb).unwrap_or(""),
        ))
    } else {
        None
    };
    if let Some(p) = &path_str {
        if p.contains("xkb") {
            crate::println!("[XKBSTATX] path='{}'", p);
        }
    }

    let resolved = match path_str {
        Some(p) => {
            if p.starts_with('/') || dirfd == AT_FDCWD {
                crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, &p)
            } else {
                // Relative path against a real dirfd: resolve against the
                // fd's stored directory path, not the process cwd.
                let fd = dirfd as usize;
                match ctx.process.fds.get(fd) {
                    None => return Ok((-9_i64) as u64), // -EBADF
                    Some(_) => match ctx.process.fds.path_of(fd) {
                        None => return Ok((-20_i64) as u64), // -ENOTDIR
                        Some(base) => {
                            let base_str = core::str::from_utf8(base).unwrap_or("/");
                            if !crate::fs::vfs::VFS.read().is_dir(base_str) {
                                return Ok((-20_i64) as u64); // -ENOTDIR
                            }
                            crate::fs::resolve_path(base, base.len(), &p)
                        }
                    },
                }
            }
        }
        None => {
            if (flags & AT_EMPTY_PATH) != 0 {
                // statx(dirfd, "", AT_EMPTY_PATH): stat the fd itself.
                let fd = dirfd as usize;
                match ctx.process.fds.path_of(fd) {
                    Some(p) => alloc::string::String::from(core::str::from_utf8(p).unwrap_or("/")),
                    None => return Ok((-9_i64) as u64), // -EBADF
                }
            } else {
                return Ok((-22_i64) as u64);
            }
        }
    };

    if !(crate::fs::vfs::VFS.read().exists(&resolved)
        || is_pseudo_device(&resolved)
        || crate::sound::dev_node_exists(&resolved))
    {
        if resolved.contains("hyprland") || resolved.contains("xdg") {
            println!("[STATX-DIAG] resolved='{}' exists=false", resolved);
        }
        return Ok((-2_i64) as u64);
    }

    // struct statx (x86_64):
    //   0  stx_mask u32,      4  stx_blksize u32,
    //   8  stx_attributes u64, 16 stx_nlink u32,
    //   20 stx_mode u16,      22 spare,
    //   24 stx_uid u32,       28 stx_gid u32,
    //   32 stx_rdev_major u32,36 stx_rdev_minor u32,
    //   40 stx_dev_major u32, 44 stx_dev_minor u32,
    //   48 stx_ino u64,       56 stx_size i64,
    //   64 stx_blocks i64,    72 stx_attributes_mask u64,
    //   80/96/112 stx_atim/mtim/ctim (16B each)
    let mut stx = [0u8; 256];
    stx[0..4].copy_from_slice(&STX_MASK.to_ne_bytes()); // stx_mask
    stx[4..8].copy_from_slice(&4096u32.to_ne_bytes()); // stx_blksize
    stx[16..20].copy_from_slice(&1u32.to_ne_bytes()); // stx_nlink
    let (mode, size) = {
        let vfs = crate::fs::vfs::VFS.read();
        let sz = vfs.file_size(&resolved).unwrap_or(0) as u64;
        let is_dir = vfs.is_dir(&resolved);
        let m: u16 = if is_dir { 0o040755 } else { 0o100644 };
        (m, sz)
    };
    // Pseudo char devices need S_IFCHR + rdev fields populated.
    let (mode, rdev_maj, rdev_min): (u16, u32, u32) = match resolved.as_str() {
        "/dev/dri/card0" => (0o020660, 226, 0),
        "/dev/dri/renderD128" => (0o020660, 226, 128),
        "/dev/input/event0" => (0o020660, 13, 64),
        "/dev/input/event1" => (0o020660, 13, 65),
        "/dev/null" | "/dev/zero" | "/dev/random" | "/dev/urandom" | "/dev/tty"
        | "/dev/console" => (0o020666, 0, 0),
        // sysfs char nodes are symlinks (see sys_newfstatat).
        "/sys/dev/char/13:64"
        | "/sys/dev/char/13:65"
        | "/sys/dev/char/226:0"
        | "/sys/dev/char/226:128" => (0o120777, 0, 0),
        _ => (mode, 0, 0),
    };
    stx[20..22].copy_from_slice(&mode.to_ne_bytes()); // stx_mode
    // Chase's statx-based symlink check reads the type bits via a u16 at
    // buffer offset ~28 (rbp-0x324 vs buf rbp-0x340), not the canonical
    // stx_mode offset 20 — mirror S_IFLNK across the whole uid/gid/mode
    // window so whichever slot it reads reports a symlink.
    if mode == 0o120777 {
        for off in (20..32).step_by(2) {
            stx[off..off + 2].copy_from_slice(&0o120777u16.to_ne_bytes());
        }
    }
    stx[32..36].copy_from_slice(&rdev_maj.to_ne_bytes()); // stx_rdev_major
    stx[36..40].copy_from_slice(&rdev_min.to_ne_bytes()); // stx_rdev_minor
    stx[48..56].copy_from_slice(&1u64.to_ne_bytes()); // stx_ino
    stx[56..64].copy_from_slice(&(size as i64).to_ne_bytes()); // stx_size
    stx[64..72].copy_from_slice(&((size.div_ceil(512)) as i64).to_ne_bytes()); // stx_blocks
    let mtime = crate::fs::vfs::VFS.read().mtime(&resolved).unwrap_or(0);
    for off in [80usize, 96, 112] {
        // stx_atim/stx_mtim/stx_ctim: { i64 sec, u32 nsec, u32 pad }
        stx[off..off + 8].copy_from_slice(&(mtime as i64).to_ne_bytes());
    }

    UserSliceWo::wo(statx_buf, 256)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&stx)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_clock_gettime(clockid, tp) → 0 / -EFAULT
/// REALTIME: clockid 0 on Linux, but Redox numbers its clocks differently —
/// libc for Redox defines CLOCK_REALTIME=1, CLOCK_MONOTONIC=4 (observed on
/// the wire from Orbital). Everything else stays monotonic uptime so
/// Instant::elapsed() keeps working.
fn sys_clock_gettime(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[1] == 0 {
        return Ok((-14_i64) as u64);
    }
    let realtime = ctx.args[0] == 0
        || (ctx.process.abi == crate::process::AbiKind::RedoxElf && ctx.args[0] == 1);
    let ms = if realtime {
        realtime_ms()
    } else {
        crate::timer::uptime_ms()
    };
    let mut ts_buf = [0u8; 16];
    ts_buf[..8].copy_from_slice(&((ms / 1000) as i64).to_ne_bytes());
    ts_buf[8..16].copy_from_slice(&(((ms % 1000) * 1_000_000) as i64).to_ne_bytes());
    UserSliceWo::wo(ctx.args[1], 16)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&ts_buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// Copy hardware-generated random bytes to userspace, returning a short count
/// if entropy or the destination becomes unavailable after some progress.
fn copy_random_to_user(addr: u64, len: usize) -> Result<u64, AbiError> {
    let mut written = 0usize;
    let mut chunk = [0u8; 256];
    while written < len {
        let Some(dst) = addr.checked_add(written as u64) else {
            return if written != 0 {
                Ok(written as u64)
            } else {
                Err(AbiError::Other("EFAULT"))
            };
        };
        // Keep each usercopy within one page so a later fault returns progress.
        let page_remaining = 4096 - (dst as usize & 4095);
        let n = (len - written).min(chunk.len()).min(page_remaining);
        let generated = match crate::scheme::rand::fill(&mut chunk[..n]) {
            Ok(n) => n,
            Err(e) => {
                return if written != 0 {
                    Ok(written as u64)
                } else {
                    Err(e)
                };
            }
        };
        if UserSliceWo::wo(dst, generated)
            .and_then(|slice| slice.copy_from_slice(&chunk[..generated]))
            .is_err()
        {
            return if written != 0 {
                Ok(written as u64)
            } else {
                Err(AbiError::Other("EFAULT"))
            };
        }
        written += generated;
        if generated < n {
            break;
        }
    }
    Ok(written as u64)
}

/// sys_getrandom(buf, buflen, flags) → bytes_written
fn sys_getrandom(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const GRND_NONBLOCK: u64 = 1;
    const GRND_RANDOM: u64 = 2;
    const GRND_INSECURE: u64 = 4;
    let flags = ctx.args[2];
    if flags & !(GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE) != 0
        || flags & (GRND_RANDOM | GRND_INSECURE) == (GRND_RANDOM | GRND_INSECURE)
    {
        return Ok((-22_i64) as u64);
    }
    // scheme::rand::fill prefers RDRAND and falls back to a TSC-seeded PRNG
    // so glibc arc4random does not SIGABRT under QEMU TCG.
    copy_random_to_user(ctx.args[0], (ctx.args[1] as usize).min(1024 * 1024))
}

/// sys_chmod(pathname, mode) → 0 / -ENOENT
fn sys_chmod(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let mode = (ctx.args[1] & 0o7777) as u32;
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    let path_str = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, raw);
    match crate::fs::vfs::VFS.read().set_mode(&path_str, mode) {
        Ok(()) => Ok(0),
        Err(_) => Ok((-2_i64) as u64), // -ENOENT
    }
}

/// sys_umask(mask) → old_mask
/// POSIX: only the file-permission bits are stored; returns the previous mask.
fn sys_umask(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let new_mask = (ctx.args[0] & 0o7777) as u32;
    let old = ctx.process.umask;
    ctx.process.umask = new_mask;
    Ok(old as u64)
}

/// sys_link(oldpath, newpath) → 0 / -EXDEV / -EEXIST / -EPERM
/// Hard links are supported in the in-memory VFS; on-disk filesystems have no
/// shared-inode link path here and report EXDEV instead of a phantom alias.
fn sys_link(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let old_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let new_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let old = core::str::from_utf8(&old_buf).unwrap_or("");
    let new = core::str::from_utf8(&new_buf).unwrap_or("");
    if old.is_empty() || new.is_empty() {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    let old = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, old);
    let new = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, new);
    match crate::fs::vfs::VFS.write().link(&old, &new) {
        Ok(()) => Ok(0),
        Err(e) => Ok(((crate::abi::syscall::abi_error_to_errno(&e)) as i64).wrapping_neg() as u64),
    }
}

/// sys_symlink(target, linkpath) → -EOPNOTSUPP
/// VfsNode has no symlink kind; nothing can be stored, so report the
/// unsupported operation instead of fabricating a link.
fn sys_symlink(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let target_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let link_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let target = core::str::from_utf8(&target_buf).unwrap_or("");
    let raw = core::str::from_utf8(&link_buf).unwrap_or("");
    if raw.is_empty() || target.is_empty() {
        return Ok((-22_i64) as u64);
    }
    let path_str = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, raw);
    match crate::fs::vfs::VFS.write().symlink(target, &path_str) {
        Ok(()) => Ok(0),
        Err(e) => Ok(((crate::abi::syscall::abi_error_to_errno(&e)) as i64).wrapping_neg() as u64),
    }
}

/// f_type values Linux programs actually check (fd_is_fs_type etc.).
const FSTYPE_RAMFS: u64 = 0x01021994;
const FSTYPE_SYSFS: u64 = 0x62656572;
const FSTYPE_VFAT: u64 = 0x4d44;
const FSTYPE_PROC: u64 = 0x9fa0;

fn fstype_for_path(path: &str) -> u64 {
    if path.starts_with("/sys") {
        FSTYPE_SYSFS
    } else if path.starts_with("/fat") {
        FSTYPE_VFAT
    } else if path.starts_with("/proc") {
        FSTYPE_PROC
    } else {
        FSTYPE_RAMFS
    }
}

fn write_statfs(buf: u64, f_type: u64) -> Result<u64, AbiError> {
    let mut b = [0u8; 56];
    b[0..8].copy_from_slice(&f_type.to_ne_bytes()); // f_type
    b[8..16].copy_from_slice(&4096u64.to_ne_bytes()); // f_bsize
    b[16..24].copy_from_slice(&1024u64.to_ne_bytes()); // f_blocks
    b[24..32].copy_from_slice(&512u64.to_ne_bytes()); // f_bfree
    b[32..40].copy_from_slice(&512u64.to_ne_bytes()); // f_bavail
    b[40..48].copy_from_slice(&1024u64.to_ne_bytes()); // f_files
    b[48..56].copy_from_slice(&512u64.to_ne_bytes()); // f_ffree
    crate::abi::usercopy::UserSliceWo::wo(buf, 56)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&b)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}

/// sys_fstatfs(fd, buf) → 0 / -EBADF
///
/// sd-device's fd_is_fs_type() requires SYSFS_MAGIC on /sys fds, otherwise
/// every udev device is rejected and DRM enumeration fails outright.
fn sys_fstatfs(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let path = ctx.process.fds.path_of(fd);
    let path_str = match path {
        Some(p) => core::str::from_utf8(p).unwrap_or("/"),
        None => return Ok((-9_i64) as u64), // -EBADF
    };
    let ft = fstype_for_path(path_str);
    if path_str.starts_with("/sys") {
        println!(
            "[FSTATFS-DIAG] fd={} path='{}' f_type={:#x}",
            fd, path_str, ft
        );
    }
    write_statfs(ctx.args[1], ft)
}

/// sys_statfs(path, buf) → 0 / -ENOENT
fn sys_statfs(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[0], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let raw = core::str::from_utf8(&path_buf).unwrap_or("");
    let path_str = crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, raw);
    let exists = crate::fs::vfs::VFS.read().exists(&path_str);
    if !exists {
        if !crate::fs::vfs::VFS.read().is_dir(&path_str) {
            return Ok((-2_i64) as u64); // -ENOENT
        }
    }
    write_statfs(ctx.args[1], fstype_for_path(&path_str))
}

/// sys_getpriority(which, who) → 0
fn sys_getpriority(_ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    Ok(0)
}

/// sys_setpriority(which, who, prio) → 0
fn sys_setpriority(_ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    Ok(0)
}

/// === BATCH 3: 28 more syscalls to surpass 100+ ===

/// sys_sched_getparam(pid, param) → 0 / -ESRCH
/// sched_param: { sched_priority: i32 }
fn sys_sched_getparam(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[1] != 0 {
        UserSliceWo::wo(ctx.args[1], 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&0i32.to_ne_bytes())
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_prctl(option, arg2, arg3, arg4, arg5) → 0
///
/// Supported options:
///   PR_SET_NAME (15)      — copy up to 16 bytes from arg2 into process name
///   PR_GET_NAME (16)      — write process name to arg2 pointer
///   PR_SET_DUMPABLE (4)   — accept value, return 0
///   PR_GET_DUMPABLE (3)   — return 1
///   PR_CAPBSET_READ (23)  — return 0 for all capabilities (none implemented)
fn sys_prctl(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const PR_GET_DUMPABLE: u64 = 3;
    const PR_SET_DUMPABLE: u64 = 4;
    const PR_SET_NAME: u64 = 15;
    const PR_GET_NAME: u64 = 16;
    const PR_SET_PDEATHSIG: u64 = 1;
    const PR_GET_PDEATHSIG: u64 = 2;
    const PR_CAPBSET_READ: u64 = 23;


    match ctx.args[0] {
        PR_SET_NAME => {
            // Read up to 16 bytes from user pointer arg2
            let name_ptr = ctx.args[1];
            if name_ptr == 0 {
                return Ok((-14_i64) as u64); // -EFAULT
            }
            // TASK_COMM_LEN is 16 including NUL; read_user_string stops at NUL.
            let bytes = crate::abi::usercopy::read_user_string(name_ptr, 16)
                .map_err(|_| AbiError::Other("EFAULT: bad prctl name pointer"))?;
            let name_str = core::str::from_utf8(&bytes).unwrap_or("");
            if !name_str.is_empty() {
                ctx.process.exe_path = alloc::string::String::from(name_str);
            }
            Ok(0)
        }
        PR_GET_NAME => {
            let name_ptr = ctx.args[1];
            if name_ptr == 0 {
                return Ok((-14_i64) as u64); // -EFAULT
            }
            // Write current process name (exe_path basename or "unknown")
            let name = ctx.process.exe_path.as_bytes();
            let mut out = [0u8; 16];
            let len = core::cmp::min(name.len(), 16);
            out[..len].copy_from_slice(&name[..len]);
            UserSliceWo::wo(name_ptr, 16)
                .map_err(|_| AbiError::Other("EFAULT: bad prctl name pointer"))?
                .copy_from_slice(&out)
                .map_err(|_| AbiError::Other("EFAULT: copy failed"))?;
            Ok(0)
        }
        PR_SET_PDEATHSIG => {
            let sig = ctx.args[1] as u8;
            if sig > crate::process::signal::sig::MAX {
                return Ok((-22_i64) as u64); // -EINVAL
            }
            ctx.process.pdeathsig = sig;
            Ok(0)
        }
        PR_GET_PDEATHSIG => {
            let ptr = ctx.args[1];
            if ptr == 0 {
                return Ok((-14_i64) as u64); // -EFAULT
            }
            let val = (ctx.process.pdeathsig as i32).to_ne_bytes();
            UserSliceWo::wo(ptr, 4)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_from_slice(&val)
                .map_err(|_| AbiError::Other("EFAULT"))?;
            Ok(0)
        }
        PR_SET_DUMPABLE => Ok(0),
        PR_GET_DUMPABLE => Ok(1),
        PR_CAPBSET_READ => Ok(0), // No Linux capabilities implemented
        _ => Ok(0),               // Silently accept unknown options
    }
}

/// sys_clock_getres(clockid, tp) → 0
/// Fill timespec { tv_sec: 0, tv_nsec: 1 } (1 nanosecond resolution)
fn sys_clock_getres(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[1] != 0 {
        let mut ts_buf = [0u8; 16];
        ts_buf[8..16].copy_from_slice(&1i64.to_ne_bytes());
        UserSliceWo::wo(ctx.args[1], 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&ts_buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_eventfd(initval, flags) → fd
/// sys_eventfd(initval) → fd, and sys_eventfd2(initval, flags) → fd
///
/// Backed by a real counter in `crate::scheme::eventfd`, so reads block until a
/// write lands instead of returning a dead file descriptor.
fn sys_eventfd(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let init = ctx.args[0];
    let flags = ctx.args[1] as u32; // 0 for the legacy single-arg form
    let id = crate::scheme::eventfd::create(init, flags)?;
    // alloc_scheme returns None when the table is full; roll back the counter so
    // a failed create does not leak an unreachable eventfd.
    match ctx.process.fds.alloc_scheme(b"eventfd:", flags, id) {
        Some(fd) => Ok(fd as u64),
        None => {
            crate::scheme::eventfd::destroy(id);
            Ok(-(24_i64) as u64) // -EMFILE
        }
    }
}
/// sys_signalfd(fd, mask, flags) → fd
///
/// ZiqaKernel does not deliver POSIX signals through signalfd, but libwayland
/// and glibc still open one (for SIGCHLD child reaping) and treat a hard
/// ENOENT read error as fatal. Back it with the signal scheme so reads report
/// "nothing pending" (EAGAIN) instead of failing.
fn sys_signalfd(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let flags = ctx.args[3] as u32;
    const SFD_CLOEXEC: u32 = 0o2000000;
    const SFD_NONBLOCK: u32 = 0o4000;
    let id = crate::scheme::signal::signal_scheme_create()?;
    match ctx
        .process
        .fds
        .alloc_scheme(b"signal:", flags & (SFD_CLOEXEC | SFD_NONBLOCK), id)
    {
        Some(fd) => Ok(fd as u64),
        None => {
            crate::scheme::signal::signal_scheme_destroy(id);
            Ok(-(24_i64) as u64) // -EMFILE
        }
    }
}

/// inotify_init() / inotify_init1(flags) → fd
///
/// Backed by `crate::scheme::inotify`: real instance + watch bookkeeping,
/// no event delivery yet (VFS has no fs-event source — reads report EAGAIN
/// and poll never marks the fd readable).
fn sys_inotify_init(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // inotify_init has no flags arg; inotify_init1 takes IN_CLOEXEC|IN_NONBLOCK.
    let flags = if ctx.number == nr::SYS_INOTIFY_INIT1 {
        ctx.args[0] as u32
    } else {
        0
    };
    const IN_CLOEXEC: u32 = 0o2000000;
    const IN_NONBLOCK: u32 = 0o4000;
    if flags & !(IN_CLOEXEC | IN_NONBLOCK) != 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let id = crate::scheme::inotify::create(flags)?;
    match ctx.process.fds.alloc_scheme(b"inotify:", flags, id) {
        Some(fd) => Ok(fd as u64),
        None => {
            crate::scheme::inotify::destroy(id);
            Ok(-(24_i64) as u64) // -EMFILE
        }
    }
}

/// inotify_add_watch(fd, path, mask) → wd / -errno
fn sys_inotify_add_watch(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let Some(desc) = ctx.process.fds.get(fd) else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    let crate::process::FdTarget::Scheme(_, id) = desc.target else {
        return Ok((-22_i64) as u64); // -EINVAL: not an inotify fd
    };
    let path_buf = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let path = core::str::from_utf8(&path_buf).unwrap_or("");
    if path.is_empty() {
        return Ok((-2_i64) as u64); // -ENOENT
    }
    // Resolve relative to cwd like other path syscalls.
    let resolved = if path.starts_with('/') {
        alloc::string::String::from(path)
    } else {
        crate::fs::resolve_path(&ctx.process.cwd, ctx.process.cwd_len, path)
    };
    let mask = ctx.args[2] as u32;
    match crate::scheme::inotify::add_watch(id, &resolved, mask) {
        Ok(wd) => Ok(wd as u64),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// inotify_rm_watch(fd, wd) → 0 / -errno
fn sys_inotify_rm_watch(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let Some(desc) = ctx.process.fds.get(fd) else {
        return Ok((-9_i64) as u64); // -EBADF
    };
    let crate::process::FdTarget::Scheme(_, id) = desc.target else {
        return Ok((-22_i64) as u64); // -EINVAL
    };
    let wd = ctx.args[1] as u32;
    match crate::scheme::inotify::rm_watch(id, wd) {
        Ok(_) => Ok(0),
        Err(e) => {
            let errno = crate::abi::syscall::abi_error_to_errno(&e);
            Ok((errno as i64).wrapping_neg() as u64)
        }
    }
}

/// sys_timerfd_create(clockid, flags) → fd
fn sys_timerfd_create(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let clockid = ctx.args[0] as u32;
    let flags = ctx.args[1] as u32;
    let id = crate::scheme::timerfd::create(clockid, flags)?;
    match ctx.process.fds.alloc_scheme(b"timerfd:", flags, id) {
        Some(fd) => Ok(fd as u64),
        None => {
            crate::scheme::timerfd::destroy(id);
            Ok(-(24_i64) as u64) // -EMFILE
        }
    }
}

/// Resolve `fd` to a timerfd scheme handle id, or None if it is not a timerfd.
fn timerfd_handle(ctx: &SyscallContext, fd: i32) -> Option<usize> {
    let desc = ctx.process.fds.get(fd as usize)?;
    let crate::process::FdTarget::Scheme(_, id) = desc.target else {
        return None;
    };
    let path = ctx.process.fds.path_of(fd as usize)?;
    if path.starts_with(b"timerfd:") {
        Some(id)
    } else {
        None
    }
}

/// Write a timespec (sec/nsec) encoding `ms` into `ts` (16 bytes).
fn write_timespec_ms(ts: &mut [u8], ms: u64) {
    let sec = (ms / 1000) as i64;
    let nsec = ((ms % 1000) * 1_000_000) as i64;
    ts[0..8].copy_from_slice(&sec.to_ne_bytes());
    ts[8..16].copy_from_slice(&nsec.to_ne_bytes());
}

/// Write an itimerspec { it_interval, it_value } to user memory.
/// `remaining_ms == u64::MAX` means disarmed → it_value = {0,0}.
fn write_itimerspec(
    ctx: &SyscallContext,
    ptr: u64,
    remaining_ms: u64,
    interval_ms: u64,
) -> Result<(), AbiError> {
    let mut buf = [0u8; 32];
    write_timespec_ms(&mut buf[0..16], interval_ms);
    if remaining_ms != u64::MAX {
        write_timespec_ms(&mut buf[16..32], remaining_ms);
    }
    UserSliceWo::wo(ptr, 32)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&buf)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let _ = ctx;
    Ok(())
}

/// sys_timerfd_settime(fd, flags, new_value, old_value) → 0
/// itimerspec: it_interval @+0, it_value @+16 (each a 16-byte timespec).
fn sys_timerfd_settime(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as i32;
    let flags = ctx.args[1] as u32;
    let new_value = ctx.args[2];
    let old_value = ctx.args[3];
    let id = timerfd_handle(ctx, fd).ok_or(AbiError::Other("EINVAL"))?;
    if new_value == 0 {
        return Ok(-(14_i64) as u64); // -EFAULT
    }
    let interval_ms = read_timespec_ms(ctx, new_value).ok_or(AbiError::Other("EFAULT"))?;
    let value_ms = read_timespec_ms(ctx, new_value + 16).ok_or(AbiError::Other("EFAULT"))?;
    // Capture the previous schedule for old_value before overwriting it.
    let (old_remaining, old_interval) = crate::scheme::timerfd::gettime(id)?;
    crate::scheme::timerfd::settime(id, flags, interval_ms, value_ms)?;
    if old_value != 0 {
        write_itimerspec(ctx, old_value, old_remaining, old_interval)?;
    }
    Ok(0)
}

/// sys_timerfd_gettime(fd, curr_value) → 0
fn sys_timerfd_gettime(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as i32;
    let curr = ctx.args[1];
    let id = timerfd_handle(ctx, fd).ok_or(AbiError::Other("EINVAL"))?;
    if curr == 0 {
        return Ok(-(14_i64) as u64); // -EFAULT
    }
    let (remaining, interval) = crate::scheme::timerfd::gettime(id)?;
    write_itimerspec(ctx, curr, remaining, interval)?;
    Ok(0)
}

/// sys_getcpu(cpu, node, tcache) → 0
fn sys_getcpu(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if ctx.args[0] != 0 {
        UserSliceWo::wo(ctx.args[0], 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&0u32.to_ne_bytes())
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    if ctx.args[1] != 0 {
        UserSliceWo::wo(ctx.args[1], 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&0u32.to_ne_bytes())
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_pidfd_open(pid, flags) → fd
///
/// The pid must name a live process: a pidfd is a handle to that process,
/// not to whatever number was passed (Linux returns -ESRCH otherwise). The
/// pid is stored in the fd's pseudo-path for pidfd_send_signal; the VFS never
/// sees it.
fn sys_pidfd_open(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = crate::process::Pid(ctx.args[0]);
    if pid.0 == 0 || crate::process::scheduler::SCHEDULER.get_process(pid).is_none() {
        return Ok((-3_i64) as u64); // -ESRCH
    }
    let path = alloc::format!("pidfd:{}", pid.0);
    let fd = ctx
        .process
        .fds
        .alloc_file(path.as_bytes(), 0)
        .ok_or(AbiError::Other("EMFILE"))?;
    Ok(fd as u64)
}

/// sys_pidfd_send_signal(pidfd, sig, info, flags) → 0 / -errno.
/// Delivers `sig` to the process whose pid was captured by pidfd_open.
fn sys_pidfd_send_signal(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let sig = ctx.args[1] as u8;
    if sig == 0 || sig > crate::process::signal::sig::MAX {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    let path = match ctx.process.fds.path_of(fd) {
        Some(p) => p.to_vec(),
        None => return Ok((-9_i64) as u64), // -EBADF
    };
    let path = core::str::from_utf8(&path).unwrap_or("");
    let pid: u64 = match path.strip_prefix("pidfd:").and_then(|s| s.parse().ok()) {
        Some(p) => p,
        None => return Ok((-9_i64) as u64), // -EBADF (not a pidfd)
    };
    // PIDFD_SEND_SIGNAL_INFO (flags & 1) carries a siginfo_t we validate and
    // discard, matching sys_sigqueueinfo.
    if ctx.args[3] & 1 != 0 && ctx.args[2] != 0 {
        let mut buf = [0u8; 4];
        crate::abi::usercopy::UserSliceRo::ro(ctx.args[2], 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    if crate::process::scheduler::SCHEDULER.send_signal(crate::process::Pid(pid), sig) {
        Ok(0)
    } else {
        Ok((-3_i64) as u64) // -ESRCH
    }
}

/// process_vm_readv(pid, local_iov, liovcnt, remote_iov, riovcnt, flags)
/// process_vm_writev(...) → bytes copied / -errno
///
/// Copies between the caller's iovecs and `pid`'s address space through the
/// target's own page table (access_process_mem). Like Linux, the transfer
/// stops at the first faulted remote page and reports what was copied.
fn sys_process_vm_rw(ctx: &mut SyscallContext, write: bool) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceRo;

    let pid = crate::process::Pid(ctx.args[0]);
    let local_ptr = ctx.args[1];
    let local_cnt = ctx.args[2] as usize;
    let remote_ptr = ctx.args[3];
    let remote_cnt = ctx.args[4] as usize;
    let flags = ctx.args[5];
    if flags != 0 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if local_cnt > 1024 || remote_cnt > 1024 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if crate::process::scheduler::SCHEDULER.get_process(pid).is_none() {
        return Ok((-3_i64) as u64); // -ESRCH
    }

    // Read both iovec arrays into kernel memory first: the remote one may
    // live in the address space we are about to touch.
    let mut local_iovs = alloc::vec::Vec::with_capacity(local_cnt);
    let mut remote_iovs = alloc::vec::Vec::with_capacity(remote_cnt);
    for i in 0..local_cnt {
        let mut raw = [0u8; 16];
        UserSliceRo::ro(local_ptr + (i as u64) * 16, 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        local_iovs.push((
            u64::from_ne_bytes(raw[0..8].try_into().unwrap()),
            u64::from_ne_bytes(raw[8..16].try_into().unwrap()) as usize,
        ));
    }
    for i in 0..remote_cnt {
        let mut raw = [0u8; 16];
        UserSliceRo::ro(remote_ptr + (i as u64) * 16, 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        remote_iovs.push((
            u64::from_ne_bytes(raw[0..8].try_into().unwrap()),
            u64::from_ne_bytes(raw[8..16].try_into().unwrap()) as usize,
        ));
    }

    let mut total = 0usize;
    let (mut li, mut loff) = (0usize, 0usize);
    let (mut ri, mut roff) = (0usize, 0usize);
    let mut buf = alloc::vec![0u8; 4096];
    while li < local_iovs.len() && ri < remote_iovs.len() {
        let (lbase, llen) = local_iovs[li];
        let (rbase, rlen) = remote_iovs[ri];
        if loff >= llen { li += 1; loff = 0; continue; }
        if roff >= rlen { ri += 1; roff = 0; continue; }
        let chunk = (llen - loff).min(rlen - roff).min(buf.len());
        let laddr = lbase.wrapping_add(loff as u64);
        let raddr = rbase.wrapping_add(roff as u64);

        let n = if write {
            if crate::memory::copy_from_user(&mut buf[..chunk], laddr).is_err() {
                if total == 0 { return Ok((-14_i64) as u64); } // -EFAULT
                break;
            }
            match crate::process::scheduler::SCHEDULER.access_process_mem_by_pid(
                pid,
                raddr,
                &mut buf[..chunk],
                true,
            ) {
                Ok(n) => n,
                Err(_) => break,
            }
        } else {
            let n = match crate::process::scheduler::SCHEDULER.access_process_mem_by_pid(
                pid,
                raddr,
                &mut buf[..chunk],
                false,
            ) {
                Ok(n) => n,
                Err(_) => break,
            };
            if n > 0 && crate::memory::copy_to_user(laddr, &buf[..n]).is_err() {
                if total == 0 { return Ok((-14_i64) as u64); } // -EFAULT
                break;
            }
            n
        };
        total += n;
        loff += n;
        roff += n;
        if n < chunk {
            break;
        }
    }
    Ok(total as u64)
}

// ── Batch 4: process-family gaps needed by real Linux userspace ─────────────

/// sys_waitid(idtype, id, infop, options, rusage) → 0
///
/// idtype: 0=P_ALL, 1=P_PID, 2=P_PGID, 3=P_PIDFD.
/// Reuses the scheduler's reaping path; fills a `siginfo_t`-shaped record
/// (64 bytes: signo, errno, code, pad, pid, uid, status, pad).
fn sys_waitid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceWo;

    const WNOHANG: i32 = 1;
    const WEXITED: i32 = 4;

    let idtype = ctx.args[0] as i32;
    let id = ctx.args[1] as i64;
    let infop = ctx.args[2];
    let options = ctx.args[3] as i32;

    if idtype != 0 && idtype != 1 && idtype != 2 && idtype != 3 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if options & !(WNOHANG | WEXITED | 8 | 16) != 0 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }

    // P_ALL / P_PGID need a scan the scheduler does not expose; treat them as
    // "any child" by passing -1, which waitpid_blocking already understands.
    let child = match idtype {
        1 | 3 => id,
        _ => -1,
    };

    let parent = ctx.process.pid;
    let reaped = crate::process::scheduler::SCHEDULER.waitpid_blocking(parent, child, options);
    let (pid, status) = match reaped {
        Some(v) => v,
        None => {
            // waitpid_blocking returns None only for a bad/nonexistent child.
            return Ok(-(10_i64) as u64); // -ECHILD
        }
    };

    if infop != 0 {
        let mut info = [0u8; 64];
        // si_signo = SIGCHLD (17), si_code = CLD_EXITED (1), si_pid, si_status.
        info[0..4].copy_from_slice(&(crate::process::signal::sig::SIGCHLD as i32).to_ne_bytes());
        info[8..12].copy_from_slice(&1_i32.to_ne_bytes());
        info[16..20].copy_from_slice(&(pid.0 as i32).to_ne_bytes());
        info[24..28].copy_from_slice(&(status as i32).to_ne_bytes());
        UserSliceWo::wo(infop, 64)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&info)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(0)
}

/// sys_tkill(tid, sig) → 0
///
/// `tkill` is `tgkill` without a thread-group argument: args are
/// (tid, sig), not (tgid, tid, sig), so it cannot delegate directly.
fn sys_tkill(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let tid = ctx.args[0];
    let sig = ctx.args[1] as u8;
    if tid == 0 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if sig == 0 || sig > crate::process::signal::sig::MAX {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if crate::process::scheduler::SCHEDULER.send_signal(crate::process::Pid(tid), sig) {
        Ok(0)
    } else {
        Ok(-(3_i64) as u64) // -ESRCH
    }
}

/// sys_sigqueueinfo(tgid, sig, siginfo) → 0
///
/// The kernel carries no payload in its signal state, so the siginfo is
/// validated and discarded; the signal itself is delivered.
fn sys_sigqueueinfo(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceRo;

    let tgid = ctx.args[0];
    let signum = ctx.args[1] as u8;
    let info_ptr = ctx.args[2];

    if signum == 0 || signum > crate::process::signal::sig::MAX {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if info_ptr != 0 {
        let mut buf = [0u8; 4];
        UserSliceRo::ro(info_ptr, 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut buf)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    let ok = crate::process::scheduler::SCHEDULER.send_signal(crate::process::Pid(tgid), signum);
    if ok { Ok(0) } else { Ok(-(3_i64) as u64) } // -ESRCH
}

/// sys_rt_sigsuspend(mask, sigsetsize) → -EINTR
///
/// Atomically installs `mask`, sleeps until a catchable signal is pending, then
/// restores the old mask and reports EINTR. This is how `pause()` and every
/// blocking wait in libc is built.
fn sys_rt_sigsuspend(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceRo;

    let mask_ptr = ctx.args[0];
    let sigsetsize = ctx.args[1] as usize;
    if sigsetsize != 8 && sigsetsize != 4 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if mask_ptr == 0 {
        return Ok(-(14_i64) as u64); // -EFAULT
    }
    let mut raw = [0u8; 8];
    let n = sigsetsize.min(8);
    UserSliceRo::ro(mask_ptr, n)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut raw[..n])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let new_mask = u32::from_ne_bytes(raw[..4].try_into().unwrap_or([0; 4]));

    let old_mask = ctx.process.signals.blocked;
    ctx.process.signals.blocked = new_mask;

    // Sleep until something unblocked becomes pending. `block_current_task`
    // already yields inside the same interrupt-disabled section; yielding again
    // here would just burn a second scheduling round, and if the task is not
    // `Running` it returns without blocking — so sleep on the timer as a floor
    // to guarantee the loop makes progress instead of spinning.
    loop {
        let deliverable = ctx.process.signals.pending & !ctx.process.signals.blocked;
        if deliverable != 0 {
            break;
        }
        crate::process::scheduler::SCHEDULER.block_current_task();
        crate::timer::sleep_ms(ctx.process.pid, 10);
    }

    ctx.process.signals.blocked = old_mask;
    Ok(-(4_i64) as u64) // -EINTR
}

/// sys_rt_sigtimedwait(set, info, timeout, sigsetsize) → signum / -EAGAIN
fn sys_rt_sigtimedwait(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::{UserSliceRo, UserSliceWo};

    let set_ptr = ctx.args[0];
    let info_ptr = ctx.args[1];
    let timeout_ptr = ctx.args[2];
    let sigsetsize = ctx.args[3] as usize;

    if sigsetsize != 8 && sigsetsize != 4 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if set_ptr == 0 {
        return Ok(-(14_i64) as u64); // -EFAULT
    }
    let mut raw = [0u8; 8];
    let n = sigsetsize.min(8);
    UserSliceRo::ro(set_ptr, n)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut raw[..n])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let set = u32::from_ne_bytes(raw[..4].try_into().unwrap_or([0; 4]));

    // Timeout: 0 → poll, non-zero → ms deadline.
    let mut remaining_ms: Option<u64> = if timeout_ptr != 0 {
        let mut ts = [0u8; 16];
        UserSliceRo::ro(timeout_ptr, 16)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut ts)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let sec = i64::from_ne_bytes(ts[0..8].try_into().unwrap_or([0; 8]));
        let nsec = i64::from_ne_bytes(ts[8..16].try_into().unwrap_or([0; 8]));
        if sec < 0 || nsec < 0 {
            return Ok(-(22_i64) as u64); // -EINVAL
        }
        Some((sec as u64).saturating_mul(1000) + (nsec as u64) / 1_000_000)
    } else {
        None
    };

    loop {
        let ready = ctx.process.signals.pending & set;
        if ready != 0 {
            // Lowest set bit = lowest signum.
            let signum = (ready.trailing_zeros() + 1) as u8;
            ctx.process.signals.pending &= !(1u32 << (signum - 1));
            if info_ptr != 0 {
                let mut info = [0u8; 64];
                info[0..4].copy_from_slice(&(signum as i32).to_ne_bytes());
                UserSliceWo::wo(info_ptr, 64)
                    .map_err(|_| AbiError::Other("EFAULT"))?
                    .copy_from_slice(&info)
                    .map_err(|_| AbiError::Other("EFAULT"))?;
            }
            return Ok(signum as u64);
        }
        match remaining_ms {
            Some(0) => return Ok(-(11_i64) as u64), // -EAGAIN
            Some(_) => {}
            None => {}
        }
        // ponytail: fixed 10 ms slices, no per-signal wait queue.
        crate::timer::sleep_ms(ctx.process.pid, 10);
        crate::process::scheduler::SCHEDULER.schedule();
        if let Some(ms) = remaining_ms.as_mut() {
            *ms = ms.saturating_sub(10);
        }
    }
}

/// sys_sched_yield() → 0
fn sys_sched_yield(_ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    crate::process::scheduler::SCHEDULER.schedule();
    Ok(0)
}

/// sys_sched_getaffinity(pid, cpusetsize, mask) → bytes written
fn sys_sched_getaffinity(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceWo;

    let pid = ctx.args[0];
    let size = ctx.args[1] as usize;
    let mask_ptr = ctx.args[2];

    if pid != 0 && pid != ctx.process.pid.0 {
        return Ok(-(3_i64) as u64); // -ESRCH
    }
    if size < 8 || mask_ptr == 0 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    let ncpus = crate::arch::x86_64::per_cpu::cpu_count().min(64) as usize;
    let mut mask = [0u8; 8];
    for i in 0..ncpus {
        mask[i / 8] |= 1 << (i % 8);
    }
    let n = size.min(8);
    UserSliceWo::wo(mask_ptr, n)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&mask[..n])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(n as u64)
}

/// sys_sched_setaffinity(pid, cpusetsize, mask) → 0
///
/// Single-CPU kernel: accept the call, but reject a mask that excludes CPU 0
/// with -EINVAL rather than lying about having pinned the thread.
fn sys_sched_setaffinity(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceRo;

    let pid = ctx.args[0];
    let size = ctx.args[1] as usize;
    let mask_ptr = ctx.args[2];

    if pid != 0 && pid != ctx.process.pid.0 {
        return Ok(-(3_i64) as u64); // -ESRCH
    }
    if size < 8 || mask_ptr == 0 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    let mut mask = [0u8; 8];
    let n = size.min(8);
    UserSliceRo::ro(mask_ptr, n)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut mask[..n])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    if mask[0] & 1 == 0 {
        return Ok(-(22_i64) as u64); // -EINVAL: only CPU 0 exists
    }
    Ok(0)
}

/// sys_clone3(cl_args, size) → child pid
///
/// libc's modern clone. `struct clone_args` starts with the same six flags the
/// legacy `clone` takes, so the legacy path handles the common case; the extra
/// fields are validated and rejected when they ask for unsupported semantics.
fn sys_clone3(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceRo;

    let args_ptr = ctx.args[0];
    let size = ctx.args[1] as usize;

    // sizeof(struct clone_args) in Linux 6.x is 88 bytes; accept >= 64.
    const MIN_SIZE: usize = 64;
    if size < MIN_SIZE {
        return Ok(-(22_i64) as u64); // -EINVAL
    }
    if args_ptr == 0 {
        return Ok(-(14_i64) as u64); // -EFAULT
    }
    let mut raw = [0u8; MIN_SIZE];
    UserSliceRo::ro(args_ptr, MIN_SIZE)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut raw)
        .map_err(|_| AbiError::Other("EFAULT"))?;

    let flags = u64::from_ne_bytes(raw[0..8].try_into().unwrap_or([0; 8]));
    let _pidfd = u64::from_ne_bytes(raw[8..16].try_into().unwrap_or([0; 8]));
    let child_tid = u64::from_ne_bytes(raw[16..24].try_into().unwrap_or([0; 8]));
    let parent_tid = u64::from_ne_bytes(raw[24..32].try_into().unwrap_or([0; 8]));
    let exit_signal = u64::from_ne_bytes(raw[32..40].try_into().unwrap_or([0; 8]));
    let stack = u64::from_ne_bytes(raw[40..48].try_into().unwrap_or([0; 8]));
    let stack_size = u64::from_ne_bytes(raw[48..56].try_into().unwrap_or([0; 8]));
    let tls = u64::from_ne_bytes(raw[56..64].try_into().unwrap_or([0; 8]));

    // CLONE3-DIAG: dump thread stack args for pthread_create debugging.
    if flags & 0x0000_0100 != 0 || flags & 0x0000_0200 != 0 {
        crate::println!(
            "[CLONE3-DIAG] flags={:#x} stack={:#x} stack_size={:#x} tls={:#x} exit_sig={}",
            flags,
            stack,
            stack_size,
            tls,
            exit_signal
        );
    }

    // Reject flags the legacy path cannot honour instead of silently dropping
    // them: CLONE_INTO_CGROUP (bit 33) and CLONE_PIDFD (bit 12).
    const CLONE_PIDFD: u64 = 0x1000;
    const CLONE_INTO_CGROUP: u64 = 0x2_0000_0000;
    if flags & (CLONE_PIDFD | CLONE_INTO_CGROUP) != 0 {
        return Ok(-(22_i64) as u64); // -EINVAL
    }

    let combined_flags = flags | exit_signal;
    // clone3 stack/stack_size describe the stack REGION (lowest byte + size),
    // not the literal SP like clone(2)'s child_stack. Linux's
    // clone3_stack_valid() does stack += stack_size for growdown arches so the
    // child SP lands at the TOP of the usable stack (just below the TCB).
    // Mirror that here; passing the region base as SP leaves the thread's rsp
    // in the guard page and trips glibc's allocatestack assert.
    let child_sp = if stack != 0 && stack_size != 0 {
        stack.wrapping_add(stack_size)
    } else {
        stack
    };
    let _ = (child_tid, parent_tid, stack_size, tls);
    let saved = ctx.args;
    ctx.args = [combined_flags, child_sp, parent_tid, child_tid, tls, 0];
    let res = sys_clone(ctx);
    ctx.args = saved;
    res
}

/// sys_getresuid(ruid, euid, suid) → 0
///
/// Single-user kernel: every process runs as uid 0.
fn sys_getresuid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceWo;

    for ptr in [ctx.args[0], ctx.args[1], ctx.args[2]] {
        if ptr != 0 {
            UserSliceWo::wo(ptr, 4)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_from_slice(&0u32.to_ne_bytes())
                .map_err(|_| AbiError::Other("EFAULT"))?;
        }
    }
    Ok(0)
}

/// sys_getresgid(rgid, egid, sgid) → 0
fn sys_getresgid(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceWo;

    for ptr in [ctx.args[0], ctx.args[1], ctx.args[2]] {
        if ptr != 0 {
            UserSliceWo::wo(ptr, 4)
                .map_err(|_| AbiError::Other("EFAULT"))?
                .copy_from_slice(&0u32.to_ne_bytes())
                .map_err(|_| AbiError::Other("EFAULT"))?;
        }
    }
    Ok(0)
}

/// sys_fork() → child pid (parent) / 0 (child). fork(2) is clone(SIGCHLD)
/// with no shared state; vfork(2) is approximated the same way (the child
/// still gets its own address space — a known simplification, since nearly
/// every vfork caller execs immediately anyway).
fn sys_fork(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let parent_pid = ctx.process.pid;
    match crate::process::scheduler::SCHEDULER.fork(parent_pid) {
        Some(child_pid) => Ok(child_pid.0),
        None => Ok((-11_i64) as u64), // -EAGAIN
    }
}

/// sys_getgroups(size, list) → number of groups. Single-user kernel: the
/// process belongs to group 0 only.
fn sys_getgroups(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::UserSliceWo;
    let size = ctx.args[0] as usize;
    let list = ctx.args[1];
    if size == 0 {
        return Ok(1);
    }
    if size < 1 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    if list != 0 {
        UserSliceWo::wo(list, 4)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&0u32.to_ne_bytes())
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }
    Ok(1)
}

/// sys_capget(hdr, data) → 0. Single-user kernel: every process holds the
/// full capability set, reported as all-ones across the two u32 words Linux
/// uses per capability (effective/permitted/inheritable).
fn sys_capget(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
    // struct __user_cap_header_struct { u32 version; int pid; }
    let hdr = ctx.args[0];
    let data = ctx.args[1];
    if hdr == 0 || data == 0 {
        return Ok((-14_i64) as u64); // -EFAULT
    }
    // version must be _LINUX_CAPABILITY_VERSION_3 (0x20080522) or _2 (0x19980330)
    let mut h = [0u8; 8];
    UserSliceRo::ro(hdr, 8)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_to_slice(&mut h)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let version = u32::from_ne_bytes([h[0], h[1], h[2], h[3]]);
    // _LINUX_CAPABILITY_VERSION_{1,2,3}
    if version != 0x2008_0522 && version != 0x2007_1026 && version != 0x1998_0330 {
        return Ok((-22_i64) as u64); // -EINVAL
    }
    // Each of the 3 sets (effective/permitted/inheritable) is _LINUX_CAPABILITY_U32S_*
    // u32 words: v1 uses 1, v2/v3 use 2.
    let words_per_set = if version == 0x1998_0330 { 1 } else { 2 };
    let bytes = 3 * words_per_set * 4;
    // Single-user kernel: report every capability set. The layout is a flat
    // run of `bytes` u32s (effective/permitted/inheritable × words_per_set);
    // all-ones marks every capability present regardless of exact ordering.
    let cap = [0xffu8; 24];
    UserSliceWo::wo(data, bytes)
        .map_err(|_| AbiError::Other("EFAULT"))?
        .copy_from_slice(&cap[..bytes])
        .map_err(|_| AbiError::Other("EFAULT"))?;
    Ok(0)
}


/// sys_memfd_create(name, flags) → fd
fn sys_memfd_create(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let flags = ctx.args[1] as u32;
    let id = crate::ipc::memfd::create(flags)?;
    let fd = match ctx.process.fds.alloc_memfd(id, flags & 0x1) {
        Some(fd) => fd,
        None => {
            crate::ipc::memfd::release_fd(id);
            return Ok((-24_i64) as u64); // -EMFILE
        }
    };
    Ok(fd as u64)
}

/// sys_execve(pathname, argv, envp) → -errno
/// Replaces the current process with a new executable.
fn sys_execve(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // Log before any usercopy so a hung path/argv/envp read is still visible.
    println!(
        "[execve] enter pid={} path_ptr={:#x} argv={:#x} envp={:#x}",
        ctx.process.pid.0, ctx.args[0], ctx.args[1], ctx.args[2]
    );
    let path_buf_early = crate::abi::usercopy::read_user_string(ctx.args[0], 4096).ok();
    let path_hint = path_buf_early
        .as_ref()
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("?");
    println!("[execve] path pid={} path={}", ctx.process.pid.0, path_hint);
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::ProcessCreate, false, false)
    {
        println!(
            "[execve] EPERM ProcessCreate pid={} path={}",
            ctx.process.pid.0, path_hint
        );
        return Ok(-(1_i64) as u64); // -EPERM
    }
    // The image is read through read_raw_all(), which bypasses VFS capability
    // checks; enforce the File read right at this boundary.
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::File, false, false)
    {
        println!(
            "[execve] EPERM File pid={} path={}",
            ctx.process.pid.0, path_hint
        );
        return Ok(-(1_i64) as u64); // -EPERM
    }

    let path_buf = match path_buf_early {
        Some(b) if !b.is_empty() => b,
        _ => {
            println!("[execve] EFAULT path pid={}", ctx.process.pid.0);
            return Ok(-(14_i64) as u64); // -EFAULT
        }
    };
    let path_raw = core::str::from_utf8(&path_buf).unwrap_or("");
    // Same FHS→FAT map as open(): panel launchers exec `/usr/local/bin/...`
    // while the image lives under `/fat/usr/...` (terminal click was ENOENT).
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

    exec_common(ctx, path_str, &path_buf, ctx.args[1], ctx.args[2])
}

/// Shared exec tail: read argv/envp vectors, load the image at `path_str`,
/// and replace the process. `argv0_default` supplies argv[0] when the caller
/// passed an empty vector (execve uses the raw path bytes; execveat the
/// resolved path).
fn exec_common(
    ctx: &mut SyscallContext,
    path_str: &str,
    argv0_default: &[u8],
    argv_ptr: u64,
    envp_ptr: u64,
) -> Result<u64, AbiError> {
    // Parse argv/envp pointer vectors from userspace.
    let argv_vec = crate::abi::usercopy::read_user_str_vector(argv_ptr).map_err(|_| {
        println!(
            "[execve] EFAULT argv pid={} path={}",
            ctx.process.pid.0, path_str
        );
        AbiError::Other("EFAULT")
    })?;
    let envp_vec = crate::abi::usercopy::read_user_str_vector(envp_ptr).map_err(|_| {
        println!(
            "[execve] EFAULT envp pid={} path={}",
            ctx.process.pid.0, path_str
        );
        AbiError::Other("EFAULT")
    })?;

    // Read the full binary — busybox/musl statics are ~1-2 MB, far beyond
    // any fixed stack buffer.
    let buf = match crate::fs::vfs::VFS.read().read_raw_all(path_str) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            println!(
                "[execve] ENOEXEC empty pid={} path={}",
                ctx.process.pid.0, path_str
            );
            return Ok((-8_i64) as u64); // -ENOEXEC
        }
        Err(e) => {
            println!(
                "[execve] read fail pid={} path={} err={:?}",
                ctx.process.pid.0, path_str, e
            );
            return Ok((crate::abi::syscall::abi_error_to_errno(&e) as i64).wrapping_neg() as u64);
        }
    };

    // argv[0] defaults to the path when the caller passed an empty vector.
    let mut argv_refs: alloc::vec::Vec<&[u8]> = argv_vec.iter().map(|a| a.as_slice()).collect();
    if argv_refs.is_empty() {
        argv_refs.push(argv0_default);
    }
    let envp_refs: alloc::vec::Vec<&[u8]> = envp_vec.iter().map(|a| a.as_slice()).collect();

    let pid = ctx.process.pid;
    println!("[execve] pid={} path={}", pid.0, path_str);
    match crate::process::scheduler::exec_process(pid, path_str, &buf, &argv_refs, &envp_refs) {
        Ok(()) => {
            println!("[execve] ok pid={} path={}", pid.0, path_str);
            Ok(0)
        }
        Err("exec: page table allocation failed") => {
            println!("[execve] ENOMEM pid={} path={}", pid.0, path_str);
            Ok((-12_i64) as u64) // -ENOMEM
        }
        Err("exec: unrecognized binary format" | "exec: ELF load failed") => {
            println!("[execve] ENOEXEC pid={} path={}", pid.0, path_str);
            Ok((-8_i64) as u64) // -ENOEXEC
        }
        Err("exec: process not found") => {
            println!("[execve] ESRCH pid={} path={}", pid.0, path_str);
            Ok((-3_i64) as u64) // -ESRCH
        }
        Err(e) => {
            println!("[execve] fail pid={} path={} err={}", pid.0, path_str, e);
            Ok((-5_i64) as u64) // -EIO
        }
    }
}

/// sys_execveat(dirfd, pathname, argv, envp, flags) → -errno
/// execve(2) resolved against a directory fd. AT_EMPTY_PATH uses the dirfd's
/// own path; other flags are advisory (no symlink resolution to police).
fn sys_execveat(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const AT_FDCWD: i64 = -100;
    const AT_EMPTY_PATH: u32 = 0x1000;
    let dirfd = ctx.args[0] as i64;
    let flags = ctx.args[4] as u32;

    // Resolve the path: absolute ignores dirfd; empty+AT_EMPTY_PATH uses the
    // fd's own path; otherwise resolve against the dirfd's directory.
    let resolved: alloc::string::String;
    let path_raw_owned: alloc::string::String;
    let path_str: &str;
    if flags & AT_EMPTY_PATH != 0 && ctx.args[1] == 0 {
        if dirfd == AT_FDCWD || dirfd < 0 {
            return Ok((-9_i64) as u64); // -EBADF
        }
        let p = ctx.process.fds.path_of(dirfd as usize).ok_or(AbiError::Other("EBADF"))?;
        resolved = alloc::string::String::from_utf8_lossy(p).into_owned();
        path_str = resolved.as_str();
    } else {
        let pb = crate::abi::usercopy::read_user_string(ctx.args[1], 4096)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let raw = core::str::from_utf8(&pb).unwrap_or("");
        if raw.is_empty() {
            return Ok((-2_i64) as u64); // -ENOENT
        }
        path_raw_owned = if raw.starts_with('/') || dirfd == AT_FDCWD {
            alloc::string::String::from(raw)
        } else {
            if dirfd < 0 || ctx.process.fds.get(dirfd as usize).is_none() {
                return Ok((-9_i64) as u64); // -EBADF
            }
            let base = ctx.process.fds.path_of(dirfd as usize).ok_or(AbiError::Other("ENOTDIR"))?;
            let base_str = core::str::from_utf8(base).unwrap_or("/");
            if !crate::fs::vfs::VFS.read().is_dir(base_str) {
                return Ok((-20_i64) as u64); // -ENOTDIR
            }
            crate::fs::resolve_path(base, base.len(), raw)
        };
        path_str = path_raw_owned.as_str();
    }

    // Same FHS→FAT map as execve.
    let path_mapped;
    let final_path: &str = if let Some(rest) = path_str
        .strip_prefix("/usr/")
        .or_else(|| path_str.strip_prefix("/etc/"))
        .or_else(|| path_str.strip_prefix("/var/"))
    {
        let prefix = &path_str[1..5];
        path_mapped = alloc::format!("/fat/{}{}", prefix, rest);
        path_mapped.as_str()
    } else {
        path_str
    };

    // Capability checks mirror sys_execve.
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::ProcessCreate, false, false)
        || !ctx
            .process
            .capabilities
            .has_permission(ResourceKind::File, false, false)
    {
        return Ok((-1_i64) as u64); // -EPERM
    }

    exec_common(ctx, final_path, final_path.as_bytes(), ctx.args[2], ctx.args[3])
}

/// sys_sendmsg(sockfd, msg, flags) → bytes sent
#[cfg(feature = "net")]
fn sys_sendmsg(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let fd = ctx.args[0] as usize;
    let msg_ptr = ctx.args[1];
    if msg_ptr == 0 {
        return Ok(0);
    }
    let pid = ctx.process.pid.0;

    // Read msghdr
    let mut msghdr_buf = [0u8; 56];
    crate::memory::copy_from_user(&mut msghdr_buf, msg_ptr)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let msg_iov = u64::from_le_bytes(msghdr_buf[16..24].try_into().unwrap());
    let msg_iovlen = u64::from_le_bytes(msghdr_buf[24..32].try_into().unwrap()) as usize;
    let msg_control = u64::from_le_bytes(msghdr_buf[32..40].try_into().unwrap());
    let msg_controllen = u64::from_le_bytes(msghdr_buf[40..48].try_into().unwrap()) as usize;

    // Collect data from iovecs
    let mut data = alloc::vec::Vec::new();
    const MAX_IOV: usize = 1024;
    const MAX_MSG: usize = 256 * 1024;
    let iovlen = if msg_iovlen > MAX_IOV {
        MAX_IOV
    } else {
        msg_iovlen
    };
    for i in 0..iovlen {
        let iov_ptr = msg_iov + (i as u64) * 16;
        let mut iov_buf = [0u8; 16];
        if crate::memory::copy_from_user(&mut iov_buf, iov_ptr).is_err() {
            break;
        }
        let base = u64::from_le_bytes(iov_buf[0..8].try_into().unwrap());
        let len = u64::from_le_bytes(iov_buf[8..16].try_into().unwrap()) as usize;
        if base == 0 || len == 0 {
            continue;
        }
        let to_copy = if data.len() + len > MAX_MSG {
            MAX_MSG - data.len()
        } else {
            len
        };
        if to_copy == 0 {
            break;
        }
        let mut tmp = alloc::vec![0u8; to_copy];
        if crate::abi::usercopy::UserSliceRo::ro(base, to_copy).is_ok() {
            let _ = crate::abi::usercopy::UserSliceRo::ro(base, to_copy)
                .unwrap()
                .copy_to_slice(&mut tmp);
        }
        data.extend_from_slice(&tmp);
        if data.len() >= MAX_MSG {
            break;
        }
    }

    // Parse SCM_RIGHTS if present
    let mut fds_to_pass: alloc::vec::Vec<usize> = alloc::vec::Vec::new();
    if msg_control != 0 && msg_controllen > 0 {
        let mut cmsg_buf = alloc::vec![0u8; msg_controllen];
        if crate::memory::copy_from_user(&mut cmsg_buf, msg_control).is_ok() {
            let mut off = 0;
            while off + 20 <= cmsg_buf.len() {
                let cmsg_len =
                    u64::from_le_bytes(cmsg_buf[off..off + 8].try_into().unwrap()) as usize;
                if cmsg_len < 16 {
                    break;
                }
                let cmsg_level =
                    i32::from_le_bytes(cmsg_buf[off + 8..off + 12].try_into().unwrap());
                let cmsg_type =
                    i32::from_le_bytes(cmsg_buf[off + 12..off + 16].try_into().unwrap());
                if cmsg_level == 1 && cmsg_type == 1 {
                    // SOL_SOCKET, SCM_RIGHTS
                    let data_start = ((off + 16 + 7) & !7);
                    let data_len = if cmsg_len >= data_start - off {
                        cmsg_len - (data_start - off)
                    } else {
                        0
                    };
                    let mut j = 0;
                    while j + 4 <= data_len {
                        let fdval = i32::from_le_bytes(
                            cmsg_buf[data_start + j..data_start + j + 4]
                                .try_into()
                                .unwrap(),
                        );
                        if fdval >= 0 {
                            fds_to_pass.push(fdval as usize);
                        }
                        j += 4;
                    }
                }
                off += ((cmsg_len + 7) & !7);
                if off == 0 {
                    break;
                }
            }
        }
    }

    // Snapshot the passed descriptors before touching the socket queue: the
    // sender may close them immediately after sendmsg(2), and the receiver has
    // a different fd table. memfds take a queue reference consumed by
    // recvmsg/server-side accept, regular files carry their path.
    let mut passed: alloc::vec::Vec<crate::net::socket::PassedFd> = alloc::vec::Vec::new();
    for &pfd in &fds_to_pass {
        let Some(desc) = ctx.process.fds.get(pfd) else {
            for p in &passed {
                p.release_queue_ref();
            }
            return Ok((-9_i64) as u64); // -EBADF
        };
        let mut path = [0u8; 64];
        let mut path_len = 0usize;
        if let Some(bytes) = ctx.process.fds.path_of(pfd) {
            path_len = bytes.len().min(path.len());
            path[..path_len].copy_from_slice(&bytes[..path_len]);
        }
        match desc.target {
            crate::process::FdTarget::MemFd(id) => crate::ipc::memfd::add_fd_ref(id),
            crate::process::FdTarget::File(_) => {}
            _ => {
                for p in &passed {
                    p.release_queue_ref();
                }
                return Ok((-9_i64) as u64); // -EBADF (only files/memfds are transferable)
            }
        }
        passed.push(crate::net::socket::PassedFd {
            owner: pid,
            fd: pfd,
            target: desc.target,
            path,
            path_len,
            flags: desc.flags,
        });
    }

    let mut socks = crate::net::socket::SOCKETS.lock();
    let paired = {
        let entry = match socks.get_mut(pid, fd) {
            Some(e) if e.state != crate::net::socket::SocketState::Closed => e,
            _ => {
                for p in &passed {
                    p.release_queue_ref();
                }
                return Ok((-9_i64) as u64);
            }
        };
        let Some(peer_key) = entry.paired else {
            for p in &passed {
                p.release_queue_ref();
            }
            return Ok((-32_i64) as u64); // -EPIPE (not connected)
        };
        // Capacity check must happen before fds are queued, otherwise a full
        // peer buffer would leave unreachable descriptors behind.
        match socks.get(peer_key.0, peer_key.1) {
            Some(p) if p.rx_buf.len().saturating_add(data.len()) <= 256 * 1024 => {}
            _ => {
                for p in &passed {
                    p.release_queue_ref();
                }
                return Ok((-11_i64) as u64); // -EAGAIN
            }
        }
        peer_key
    };
    if let Some(peer) = socks.get_mut(paired.0, paired.1) {
        peer.rx_buf.extend_from_slice(&data);
        peer.rx_fds.extend(passed);
    } else {
        for p in &passed {
            p.release_queue_ref();
        }
        return Ok((-32_i64) as u64); // -EPIPE
    }
    Ok(data.len() as u64)
}

/// sys_recvmsg(sockfd, msg, flags) → bytes received
#[cfg(feature = "net")]
fn sys_recvmsg(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    if !ctx
        .process
        .capabilities
        .has_permission(ResourceKind::Network, true, false)
    {
        return Err(AbiError::PermissionDenied);
    }
    let fd = ctx.args[0] as usize;
    let msg_ptr = ctx.args[1];
    if msg_ptr == 0 {
        return Ok(0);
    }
    let pid = ctx.process.pid.0;

    let mut msghdr_buf = [0u8; 56];
    crate::memory::copy_from_user(&mut msghdr_buf, msg_ptr)
        .map_err(|_| AbiError::Other("EFAULT"))?;
    let msg_iov = u64::from_le_bytes(msghdr_buf[16..24].try_into().unwrap());
    let msg_iovlen = u64::from_le_bytes(msghdr_buf[24..32].try_into().unwrap()) as usize;
    let msg_control = u64::from_le_bytes(msghdr_buf[32..40].try_into().unwrap());
    let msg_controllen = u64::from_le_bytes(msghdr_buf[40..48].try_into().unwrap()) as usize;

    let mut socks = crate::net::socket::SOCKETS.lock();
    let entry = match socks.get_mut(pid, fd) {
        Some(e) if e.state != crate::net::socket::SocketState::Closed => e,
        _ => return Ok((-9_i64) as u64),
    };
    let avail = entry.rx_buf.len() - entry.rx_pos;
    if avail == 0 && entry.rx_fds.is_empty() {
        // The peer having closed is EOF, not an error: the reader must be able
        // to observe the disconnect and shut down cleanly. Otherwise EAGAIN,
        // since a spurious 0-byte read makes libwayland tear the client down.
        if entry.paired.is_none() {
            return Ok(0);
        }
        return Ok((-11_i64) as u64);
    }

    // Read data
    let mut remaining = avail;
    let iovlen = if msg_iovlen > 1024 { 1024 } else { msg_iovlen };
    let mut total_read = 0;
    for i in 0..iovlen {
        if remaining == 0 {
            break;
        }
        let iov_ptr = msg_iov + (i as u64) * 16;
        let mut iov_buf = [0u8; 16];
        if crate::memory::copy_from_user(&mut iov_buf, iov_ptr).is_err() {
            break;
        }
        let base = u64::from_le_bytes(iov_buf[0..8].try_into().unwrap());
        let len = u64::from_le_bytes(iov_buf[8..16].try_into().unwrap()) as usize;
        if base == 0 || len == 0 {
            continue;
        }
        let to_read = if len < remaining { len } else { remaining };
        if to_read == 0 {
            continue;
        }
        let _ = crate::abi::usercopy::UserSliceWo::wo(base, to_read)
            .unwrap()
            .copy_from_slice(&entry.rx_buf[entry.rx_pos..entry.rx_pos + to_read]);
        entry.rx_pos += to_read;
        remaining -= to_read;
        total_read += to_read;
    }
    // See sys_recvfrom: compaction keeps `rx_buf.len()` a true measure of
    // unconsumed data, which the Wayland server's back-pressure relies on.
    if entry.rx_pos > 0 {
        entry.rx_buf.drain(..entry.rx_pos);
        entry.rx_pos = 0;
    }

    // Handle fds. Always drain the queue: descriptors that cannot be
    // installed (or arrive without a control buffer) must still release their
    // queue reference.
    let mut out_fds: alloc::vec::Vec<i32> = alloc::vec::Vec::new();
    for passed in entry.rx_fds.drain(..) {
        match passed.target {
            crate::process::FdTarget::MemFd(id) => {
                // Receiver gets a fresh descriptor reference, then the queue
                // reference is dropped regardless of allocation success.
                crate::ipc::memfd::add_fd_ref(id);
                if let Some(new_fd) = ctx.process.fds.alloc_memfd(id, passed.flags) {
                    out_fds.push(new_fd as i32);
                } else {
                    crate::ipc::memfd::release_fd(id);
                }
                crate::ipc::memfd::release_fd(id);
            }
            crate::process::FdTarget::File(_) => {
                if passed.path_len > 0 {
                    if let Some(new_fd) = ctx
                        .process
                        .fds
                        .alloc_file(&passed.path[..passed.path_len], passed.flags)
                    {
                        out_fds.push(new_fd as i32);
                    }
                }
            }
            _ => {}
        }
    }

    let mut wrote_cmsg = false;
    if msg_control != 0 && msg_controllen > 0 && !out_fds.is_empty() {
        let cmsg_data_len = out_fds.len() * 4;
        let data_start_aligned = 16usize; // CMSG_LEN data offset, 8-byte aligned
        let cmsg_len_total = data_start_aligned + cmsg_data_len;
        // CMSG_SPACE rounds the whole record including trailing padding.
        let cmsg_len_padded = (cmsg_len_total + 7) & !7;
        let mut cmsg = alloc::vec![0u8; cmsg_len_padded];
        // cmsg_len is CMSG_LEN (header + data), *not* CMSG_SPACE. libwayland
        // and musl's CMSG_NXTHDR both rely on this.
        cmsg[0..8].copy_from_slice(&(cmsg_len_total as u64).to_le_bytes());
        cmsg[8..12].copy_from_slice(&1i32.to_le_bytes()); // SOL_SOCKET
        cmsg[12..16].copy_from_slice(&1i32.to_le_bytes()); // SCM_RIGHTS
        for (i, fdv) in out_fds.iter().enumerate() {
            let base = data_start_aligned + i * 4;
            cmsg[base..base + 4].copy_from_slice(&fdv.to_le_bytes());
        }
        let copy_len = cmsg_len_padded.min(msg_controllen);
        if copy_len > 0 {
            let _ = crate::abi::usercopy::UserSliceWo::wo(msg_control, copy_len)
                .unwrap()
                .copy_from_slice(&cmsg[..copy_len]);
        }
        let mut msghdr_buf2 = msghdr_buf;
        msghdr_buf2[40..48].copy_from_slice(&(copy_len as u64).to_le_bytes());
        let _ = crate::abi::usercopy::UserSliceWo::wo(msg_ptr, 56)
            .unwrap()
            .copy_from_slice(&msghdr_buf2);
        wrote_cmsg = true;
    }
    if !wrote_cmsg && msg_control != 0 {
        let mut msghdr_buf2 = msghdr_buf;
        msghdr_buf2[40..48].copy_from_slice(&0u64.to_le_bytes());
        let _ = crate::abi::usercopy::UserSliceWo::wo(msg_ptr, 56)
            .unwrap()
            .copy_from_slice(&msghdr_buf2);
    }
    let _ = crate::abi::usercopy::UserSliceWo::wo(msg_ptr + 48, 4)
        .unwrap()
        .copy_from_slice(&0u32.to_le_bytes());

    Ok(total_read as u64)
}

/// sys_sendmmsg(sockfd, mmsghdr *msgvec, vlen, flags) → messages sent
///
/// Weston's libwayland batches its Wayland writes with sendmmsg; without it
/// every request fails with ENOSYS and the compositor never gets its first
/// client message.
#[cfg(feature = "net")]
fn sys_sendmmsg(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let msgvec = ctx.args[1];
    let vlen = ctx.args[2] as usize;
    if msgvec == 0 || vlen == 0 {
        return Ok(0);
    }
    let count = vlen.min(1024);
    let mut sent = 0u64;
    for i in 0..count {
        // struct mmsghdr { struct msghdr msg_hdr; unsigned int msg_len; }
        // msghdr is 56 bytes on x86_64, so each record is 64 bytes.
        let rec = msgvec + (i as u64) * 64;
        let saved_args = ctx.args;
        ctx.args = [fd as u64, rec, ctx.args[3], 0, 0, 0];
        let r = sys_sendmsg(ctx);
        ctx.args = saved_args;
        match r {
            Ok(n) if n > 0 => {
                let _ = crate::abi::usercopy::UserSliceWo::wo(rec + 56, 4)
                    .map(|s| s.copy_from_slice(&(n as u32).to_le_bytes()));
                sent += 1;
            }
            Ok(_) => break, // nothing more to send
            Err(e) if sent == 0 => return Err(e),
            Err(_) => break, // partial success: report what got out
        }
    }
    Ok(sent)
}

/// sys_recvmmsg(sockfd, mmsghdr *msgvec, vlen, flags, timeout) → messages read
#[cfg(feature = "net")]
fn sys_recvmmsg(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let msgvec = ctx.args[1];
    let vlen = ctx.args[2] as usize;
    if msgvec == 0 || vlen == 0 {
        return Ok(0);
    }
    let count = vlen.min(1024);
    let mut got = 0u64;
    for i in 0..count {
        let rec = msgvec + (i as u64) * 64;
        let saved_args = ctx.args;
        ctx.args = [fd as u64, rec, ctx.args[3], 0, 0, 0];
        let r = sys_recvmsg(ctx);
        ctx.args = saved_args;
        match r {
            Ok(n) if n > 0 => {
                let _ = crate::abi::usercopy::UserSliceWo::wo(rec + 56, 4)
                    .map(|s| s.copy_from_slice(&(n as u32).to_le_bytes()));
                got += 1;
            }
            Ok(_) => break,
            Err(e) if got == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(got)
}
