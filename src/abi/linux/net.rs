use super::{AbiError, SyscallContext, nr};
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
use crate::net::socket::{SOCKETS, SockAddrInet, SockDomain, SockType, SocketState};
use alloc::vec::Vec;

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    Some(match ctx.number {
        nr::SYS_SOCKET => super::sys_socket(ctx),
        nr::SYS_SOCKETPAIR => super::sys_socketpair(ctx),
        nr::SYS_BIND => sys_bind(ctx),
        nr::SYS_LISTEN => sys_listen(ctx),
        nr::SYS_CONNECT => sys_connect(ctx),
        nr::SYS_ACCEPT => sys_accept(ctx),
        // accept4(sockfd, addr, addrlen, flags): same accept path; flags
        // (SOCK_CLOEXEC/SOCK_NONBLOCK) ignored for now — matches early
        // socket()/socketpair() flag handling elsewhere in this ABI.
        nr::SYS_ACCEPT4 => sys_accept(ctx),
        nr::SYS_SENDTO => super::sys_sendto(ctx),
        nr::SYS_RECVFROM => super::sys_recvfrom(ctx),
        nr::SYS_SENDMSG => super::sys_sendmsg(ctx),
        nr::SYS_RECVMSG => super::sys_recvmsg(ctx),
        nr::SYS_SENDMMSG => super::sys_sendmmsg(ctx),
        nr::SYS_RECVMMSG => super::sys_recvmmsg(ctx),
        nr::SYS_SETSOCKOPT => Ok(0),
        nr::SYS_GETSOCKOPT => sys_getsockopt(ctx),
        nr::SYS_GETSOCKNAME => sys_getsockname(ctx),
        nr::SYS_GETPEERNAME => sys_getpeername(ctx),
        _ => return None,
    })
}

/// Read a SockAddrInet from userspace via UserSliceRo into a safe local copy.
/// Only `addrlen` bytes are read (callers pass the user's length): a short
/// sockaddr_in leaves the rest zero, never reading past the user buffer.
pub(crate) fn read_sockaddr(addr_ptr: *const u8, addrlen: usize) -> Result<SockAddrInet, AbiError> {
    let len = addrlen.min(core::mem::size_of::<SockAddrInet>());
    let user = UserSliceRo::ro(addr_ptr as u64, len)
        .map_err(|_| AbiError::Other("EFAULT: read_sockaddr"))?;
    let mut raw_buf = [0u8; core::mem::size_of::<SockAddrInet>()];
    user.copy_to_slice(&mut raw_buf[..len])
        .map_err(|_| AbiError::Other("EFAULT: read_sockaddr"))?;
    Ok(SockAddrInet {
        family: u16::from_ne_bytes([raw_buf[0], raw_buf[1]]),
        // sockaddr_in carries the port in network order; keep it that way
        // (smoltcp IpEndpoints want network order, and getsockname writes
        // `to_be_bytes` back). Internal buffers compare ports consistently.
        port: u16::from_ne_bytes([raw_buf[2], raw_buf[3]]).to_be(),
        addr: [raw_buf[4], raw_buf[5], raw_buf[6], raw_buf[7]],
        zero: [0; 8],
    })
}

/// Write a SockAddrInet to userspace via UserSliceWo.
fn write_sockaddr(addr_ptr: *mut u8, sa: SockAddrInet) -> Result<(), AbiError> {
    let raw_buf = [
        sa.family.to_ne_bytes()[0],
        sa.family.to_ne_bytes()[1],
        sa.port.to_ne_bytes()[0],
        sa.port.to_ne_bytes()[1],
        sa.addr[0],
        sa.addr[1],
        sa.addr[2],
        sa.addr[3],
    ];
    let user = UserSliceWo::wo(addr_ptr as u64, raw_buf.len())
        .map_err(|_| AbiError::Other("EFAULT: write_sockaddr"))?;
    user.copy_from_slice(&raw_buf)
        .map_err(|_| AbiError::Other("EFAULT: write_sockaddr"))?;
    Ok(())
}

/// Read the `sun_path` of a `sockaddr_un`, or `None` when the address is not
/// AF_UNIX / has no path.
fn read_unix_path(addr_ptr: *const u8, addrlen: usize) -> Result<Option<Vec<u8>>, AbiError> {
    if addr_ptr.is_null() || addrlen < 3 {
        return Ok(None);
    }
    // sockaddr_un: u16 family, then sun_path bytes.
    let want = addrlen.min(110);
    let user = UserSliceRo::ro(addr_ptr as u64, want)
        .map_err(|_| AbiError::Other("EFAULT: read_unix_path"))?;
    let mut raw = alloc::vec![0u8; want];
    user.copy_to_slice(&mut raw)
        .map_err(|_| AbiError::Other("EFAULT: read_unix_path"))?;
    let family = u16::from_ne_bytes([raw[0], raw[1]]);
    if family != 1 {
        return Ok(None);
    }
    let path = &raw[2..];
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    if end == 0 {
        return Ok(None);
    }
    Ok(Some(path[..end].to_vec()))
}

/// sys_bind(sockfd, addr, addrlen) → 0 / -EINVAL
fn sys_bind(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let addr_ptr = ctx.args[1] as *const u8;
    let addrlen = ctx.args[2] as usize;

    let pid = ctx.process.pid.0;
    let unix_path = read_unix_path(addr_ptr, addrlen)?;
    let mut socks = SOCKETS.lock();
    if let Some(path) = unix_path.as_ref() {
        if socks.find_unix_listener(path).is_some() {
            return Ok((-98_i64) as u64); // -EADDRINUSE
        }
    }
    let entry = match socks.get_mut(pid, fd) {
        Some(e) => e,
        None => return Ok((-9_i64) as u64), // -EBADF
    };
    if entry.domain == SockDomain::Unknown(16) {
        crate::println!("[NETLINK-DIAG] bind fd={} addrlen={}", fd, addrlen);
    }
    if entry.state != SocketState::Created {
        return Ok((-22_i64) as u64); // -EINVAL (already bound)
    }
    if let Some(path) = unix_path {
        entry.unix_path = Some(path);
    } else if !addr_ptr.is_null() {
        let raw = read_sockaddr(addr_ptr, addrlen)?;
        entry.local_addr = Some(raw);
    }
    entry.state = SocketState::Bound;
    Ok(0)
}

/// sys_listen(sockfd, backlog) → 0
fn sys_listen(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = ctx.process.pid.0;
    let fd = ctx.args[0] as usize;
    let backlog = ctx.args[1] as i32;
    let mut socks = SOCKETS.lock();

    let domain = socks.get(pid, fd).map(|e| e.domain);
    match domain {
        Some(SockDomain::Inet) => {
            if let Err(e) = socks.tcp_listen(pid, fd, backlog) {
                crate::println!("[net] sys_listen failed: {}", e);
                return Ok((-22_i64) as u64); // -EINVAL
            }
            Ok(0)
        }
        Some(_) => {
            if let Some(entry) = socks.get_mut(pid, fd) {
                entry.state = SocketState::Listening;
            }
            Ok(0)
        }
        None => Ok((-9_i64) as u64), // -EBADF
    }
}

/// sys_connect(sockfd, addr, addrlen) → 0 / -ECONNREFUSED / -EINPROGRESS
fn sys_connect(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = ctx.process.pid.0;
    let fd = ctx.args[0] as usize;
    let addr_ptr = ctx.args[1] as *const u8;
    let addrlen = ctx.args[2] as usize;

    if addr_ptr.is_null() {
        return Ok((-14_i64) as u64); // -EFAULT
    }

    // AF_UNIX pathname connect: queue on the listener and block until the
    // server accepts. Returning before pairing would let the client send while
    // no peer exists, which drops stream data (Wayland's first roundtrip).
    if let Some(path) = read_unix_path(addr_ptr, addrlen)? {
        {
            let mut socks = SOCKETS.lock();
            let listener = match socks.find_unix_listener(&path) {
                Some(l) => l,
                None => return Ok((-111_i64) as u64), // -ECONNREFUSED
            };
            if let Some(le) = socks.get_mut(listener.0, listener.1) {
                le.pending.push((pid, fd));
            }
            // Mark connecting; accept_unix will promote to Connected+paired.
            if let Some(e) = socks.get_mut(pid, fd) {
                e.state = SocketState::Created;
            }
        }
        // Spin/yield until accepted or the socket is closed/timed out.
        // Weston can spend a long guest-time stretch loading desktop-shell
        // (dlopen) before returning to epoll; 20s was too short under TCG.
        // epoll readiness is sampled (no per-fd wakeup), so we must wait.
        for _ in 0..120_000 {
            let paired = {
                let socks = SOCKETS.lock();
                match socks.get(pid, fd) {
                    Some(e) if e.state == SocketState::Closed => return Ok((-111_i64) as u64),
                    Some(e) => e.paired.is_some(),
                    None => return Ok((-9_i64) as u64),
                }
            };
            if paired {
                return Ok(0);
            }
            crate::timer::sleep_ms(ctx.process.pid, 1);
            crate::process::scheduler::SCHEDULER.schedule();
            ctx.process.state = crate::process::ProcessState::Running;
            ctx.process.timed_out = false;
        }
        // Give up rather than hanging forever if no server accepts.
        return Ok((-110_i64) as u64); // -ETIMEDOUT
    }

    let raw = read_sockaddr(addr_ptr, addrlen)?;

    let mut socks = SOCKETS.lock();

    let (domain, socktype) = match socks.get(pid, fd) {
        Some(e) if e.state == SocketState::Closed => return Ok((-9_i64) as u64),
        Some(e) => (e.domain, e.socktype),
        None => return Ok((-9_i64) as u64),
    };

    if let Some(e) = socks.get_mut(pid, fd) {
        e.remote_addr = Some(raw);
    }

    let is_local =
        raw.family == 1 || (raw.family == 2 && raw.addr == [127, 0, 0, 1]) || raw.addr == [0u8; 4];

    if is_local {
        let listener = match socks.find_listener(raw.port, raw.addr) {
            Some(l) => l,
            None => match socks.find_any_listener() {
                Some(l) => l,
                None => return Ok((-111_i64) as u64),
            },
        };
        if let Some(le) = socks.get_mut(listener.0, listener.1) {
            le.pending.push((pid, fd));
        }
        if let Some(e) = socks.get_mut(pid, fd) {
            e.state = SocketState::Connected;
        }
        return Ok(0);
    }

    if domain == SockDomain::Inet && socktype == SockType::Stream {
        let addr = raw.addr;
        let port = raw.port;
        drop(socks);
        match SOCKETS.lock().tcp_connect(pid, fd, addr, port) {
            Ok(_) => Ok(0),
            Err(e) => {
                crate::println!("[net] sys_connect failed: {}", e);
                Ok((-111_i64) as u64)
            }
        }
    } else {
        if let Some(e) = socks.get_mut(pid, fd) {
            e.state = SocketState::Connected;
        }
        Ok(0)
    }
}

/// sys_accept(sockfd, addr, addrlen) → new_fd / -EAGAIN
fn sys_accept(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    let pid = ctx.process.pid.0;
    let fd = ctx.args[0] as usize;
    let addr_ptr = ctx.args[1] as *mut u8;
    let addrlen_ptr = ctx.args[2] as *mut u32;

    let mut socks = SOCKETS.lock();
    let (is_listening, domain, socktype) = match socks.get(pid, fd) {
        Some(e) => (e.state == SocketState::Listening, e.domain, e.socktype),
        None => return Ok((-9_i64) as u64), // -EBADF
    };
    if !is_listening {
        return Ok((-22_i64) as u64); // -EINVAL
    }

    // 1. Local pending connections (loopback/unix)
    let pending_client = socks.get_mut(pid, fd).and_then(|e| e.pending.pop());
    if let Some(client_key) = pending_client {
        let accept_fd = match ctx.process.fds.alloc_file(b"socket:", 1) {
            Some(f) => f,
            None => return Ok((-24_i64) as u64), // -EMFILE
        };
        socks.create(
            pid,
            accept_fd,
            if domain == SockDomain::Unix { 1 } else { 2 },
            1,
            0,
        );
        let server_local = socks.get(pid, fd).and_then(|s| s.local_addr);
        let client_local = socks
            .get(client_key.0, client_key.1)
            .and_then(|s| s.local_addr);
        let accept_key = (pid, accept_fd);
        if let Some(acc) = socks.get_mut(pid, accept_fd) {
            acc.state = SocketState::Connected;
            acc.paired = Some(client_key);
            acc.local_addr = server_local;
            acc.remote_addr = client_local;
        }
        if let Some(c) = socks.get_mut(client_key.0, client_key.1) {
            c.paired = Some(accept_key);
        }
        return Ok(accept_fd as u64);
    }

    // 2. smoltcp connections
    if domain == SockDomain::Inet && socktype == SockType::Stream {
        drop(socks);
        let accept_fd = match ctx.process.fds.alloc_file(b"socket:", 1) {
            Some(f) => f,
            None => return Ok((-24_i64) as u64),
        };
        let mut socks = SOCKETS.lock();
        socks.create(pid, accept_fd, 2, 1, 0);
        match socks.tcp_accept(pid, fd, accept_fd) {
            Ok((addr, port)) => {
                if !addr_ptr.is_null() {
                    let sa = SockAddrInet {
                        family: 2,
                        port,
                        addr,
                        zero: [0; 8],
                    };
                    write_sockaddr(addr_ptr, sa)?;
                }
                if !addrlen_ptr.is_null() {
                    write_u32_to_user(addrlen_ptr, core::mem::size_of::<SockAddrInet>() as u32)?;
                }
                Ok(accept_fd as u64)
            }
            Err(e) => {
                socks.remove(pid, accept_fd);
                if e == "EAGAIN" {
                    Ok((-11_i64) as u64)
                } else {
                    Ok((-22_i64) as u64)
                }
            }
        }
    } else {
        Ok((-11_i64) as u64)
    }
}

/// sys_getsockname(fd, addr, addrlen) / sys_getpeername — report the bound
/// or peer address. AF_NETLINK sockets get a sockaddr_nl (family=16,
/// pid=caller, groups=0); AF_INET sockets report their stored addresses;
/// anything else returns a zeroed family-only sockaddr.
fn sys_getsockname_impl(ctx: &mut SyscallContext, peer: bool) -> Result<u64, AbiError> {
    let fd = ctx.args[0] as usize;
    let addr_ptr = ctx.args[1] as *mut u8;
    let addrlen_ptr = ctx.args[2] as *mut u32;
    if addr_ptr.is_null() {
        return Ok((-14_i64) as u64); // -EFAULT
    }
    let pid = ctx.process.pid.0;
    let socks = SOCKETS.lock();
    let entry = match socks.get(pid, fd) {
        Some(e) => e,
        None => return Ok((-9_i64) as u64), // -EBADF
    };

    // sockaddr_nl: family u16, pad u16, pid u32, groups u32 (12 bytes)
    if entry.domain == SockDomain::Unknown(16) {
        let mut sa = [0u8; 12];
        sa[0..2].copy_from_slice(&16u16.to_ne_bytes());
        sa[4..8].copy_from_slice(&(pid as u32).to_ne_bytes());
        if !addrlen_ptr.is_null() {
            write_u32_to_user(addrlen_ptr, 12)?;
        }
        let user = UserSliceWo::wo(addr_ptr as u64, 12)
            .map_err(|_| AbiError::Other("EFAULT: getsockname"))?;
        user.copy_from_slice(&sa)
            .map_err(|_| AbiError::Other("EFAULT: getsockname"))?;
        return Ok(0);
    }

    // AF_INET: 16-byte sockaddr_in stored on the entry.
    let sa_inet = if peer {
        entry.remote_addr
    } else {
        entry.local_addr
    };
    let mut sa = [0u8; 16];
    if let Some(a) = sa_inet {
        sa[0..2].copy_from_slice(&a.family.to_ne_bytes());
        sa[2..4].copy_from_slice(&a.port.to_be_bytes());
        sa[4..8].copy_from_slice(&a.addr);
    }
    if !addrlen_ptr.is_null() {
        write_u32_to_user(addrlen_ptr, 16)?;
    }
    let user =
        UserSliceWo::wo(addr_ptr as u64, 16).map_err(|_| AbiError::Other("EFAULT: getsockname"))?;
    user.copy_from_slice(&sa)
        .map_err(|_| AbiError::Other("EFAULT: getsockname"))?;
    Ok(0)
}

/// sys_getsockname(fd, addr, addrlen) → 0
pub fn sys_getsockname(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    sys_getsockname_impl(ctx, false)
}

/// sys_getsockopt(sockfd, level, optname, optval, optlen).
///
/// Only the options a Wayland compositor actually inspects are answered.
/// `SO_PEERCRED` must be filled in: libwayland calls it to learn which process
/// owns a client connection, and leaving the caller's buffer untouched gave it
/// uninitialised heap (we saw pid 0x0A0A0A00 in its logs).
fn sys_getsockopt(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    const SOL_SOCKET: u32 = 1;
    const SO_PEERCRED: u32 = 17;
    const SO_ERROR: u32 = 4;

    let pid = ctx.process.pid.0;
    let fd = ctx.args[0] as usize;
    let level = ctx.args[1] as u32;
    let optname = ctx.args[2] as u32;
    let optval = ctx.args[3];
    let optlen_ptr = ctx.args[4];

    if optlen_ptr == 0 || optval == 0 {
        return Ok((-14_i64) as u64); // EFAULT
    }
    let mut len_raw = [0u8; 4];
    if UserSliceRo::ro(optlen_ptr, 4)
        .and_then(|s| s.copy_to_slice(&mut len_raw))
        .is_err()
    {
        return Ok((-14_i64) as u64);
    }
    let cap = u32::from_le_bytes(len_raw) as usize;

    if level != SOL_SOCKET {
        return Ok(0);
    }

    let value: alloc::vec::Vec<u8> = match optname {
        SO_ERROR => 0u32.to_le_bytes().to_vec(),
        SO_PEERCRED => {
            // struct ucred { pid_t pid; uid_t uid; gid_t gid; }
            let (peer_pid, uid, gid) =
                crate::net::socket::peer_cred(pid, fd).unwrap_or((pid as u32, 0, 0));
            let mut v = alloc::vec::Vec::with_capacity(12);
            v.extend_from_slice(&peer_pid.to_le_bytes());
            v.extend_from_slice(&uid.to_le_bytes());
            v.extend_from_slice(&gid.to_le_bytes());
            v
        }
        _ => return Ok(0),
    };

    let n = cap.min(value.len());
    if UserSliceWo::wo(optval, n)
        .and_then(|s| s.copy_from_slice(&value[..n]))
        .is_err()
    {
        return Ok((-14_i64) as u64);
    }
    if UserSliceWo::wo(optlen_ptr, 4)
        .and_then(|s| s.copy_from_slice(&(value.len() as u32).to_le_bytes()))
        .is_err()
    {
        return Ok((-14_i64) as u64);
    }
    Ok(0)
}

/// sys_getpeername(fd, addr, addrlen) → 0
pub fn sys_getpeername(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    sys_getsockname_impl(ctx, true)
}

/// Write a single u32 to a userspace pointer via UserSliceWo.
fn write_u32_to_user(dst_ptr: *mut u32, val: u32) -> Result<(), AbiError> {
    let bytes = val.to_ne_bytes();
    let user =
        UserSliceWo::wo(dst_ptr as u64, 4).map_err(|_| AbiError::Other("EFAULT: write_u32"))?;
    user.copy_from_slice(&bytes)
        .map_err(|_| AbiError::Other("EFAULT: write_u32"))?;
    Ok(())
}
