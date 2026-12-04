//! `tcp://host:port` scheme backed by the smoltcp TCP/IP stack.
//!
//! Handles are scheme-local; they are deliberately NOT process fds. The
//! kernel fd is allocated only after `open()` returns, and `sys_close` also
//! cleans up AF_INET sockets by fd, so mixing the two namespaces would
//! double-close. Each handle records its owning process and is rechecked on
//! every operation.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::{IpAddress, IpEndpoint};
use spin::Mutex;

use crate::abi::AbiError;
use crate::scheme::{Scheme, SchemeResult};

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
const CONNECT_TIMEOUT_MS: u64 = 5_000;
const BUF_SIZE: usize = 8192;

struct TcpConn {
    owner: crate::process::Pid,
    handle: SocketHandle,
}

pub struct TcpScheme {
    conns: Mutex<BTreeMap<usize, Arc<Mutex<TcpConn>>>>,
}

impl TcpScheme {
    pub fn new() -> Self {
        Self {
            conns: Mutex::new(BTreeMap::new()),
        }
    }

    fn current_pid() -> crate::process::Pid {
        crate::process::scheduler::SCHEDULER
            .current_pid()
            .unwrap_or(crate::process::Pid(0))
    }

    fn owned(&self, id: usize) -> SchemeResult<Arc<Mutex<TcpConn>>> {
        let cur = Self::current_pid();
        let conns = self.conns.lock();
        let conn = conns.get(&id).ok_or(AbiError::Other("Invalid TCP handle"))?;
        if conn.lock().owner != cur && cur.0 != 0 {
            return Err(AbiError::PermissionDenied);
        }
        Ok(conn.clone())
    }

    pub fn parse_endpoint(path: &str) -> SchemeResult<IpEndpoint> {
        // Accept both `tcp:host:port` (VFS form) and `tcp://host:port`.
        let target = path
            .strip_prefix("tcp:")
            .unwrap_or(path)
            .trim_start_matches("//");
        let (host, port) = target
            .rfind(':')
            .and_then(|i| {
                let port = target[i + 1..].parse::<u16>().ok()?;
                Some((&target[..i], port))
            })
            .ok_or(AbiError::Other("tcp: expected host:port"))?;
        if host.is_empty() {
            return Err(AbiError::Other("tcp: empty host"));
        }
        let ip = crate::net::dns::resolve(host)
            .ok_or(AbiError::Other("tcp: host resolution failed"))?;
        Ok(IpEndpoint::new(IpAddress::Ipv4(ip), port))
    }
}

impl Scheme for TcpScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        // The syscall layer only checks File for scheme opens. Network access
        // is a separate right and must be enforced here.
        let allowed = crate::process::scheduler::with_current_task(|proc| {
            proc.capabilities.has_permission(
                crate::capability::ResourceKind::Network,
                true,
                false,
            )
        })
        .unwrap_or(false);
        if !allowed {
            return Err(AbiError::PermissionDenied);
        }

        let endpoint = Self::parse_endpoint(path)?;
        let mut stack_guard = crate::net::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or(AbiError::Other("tcp: network stack not initialized"))?;

        let handle = stack.add_tcp_socket(BUF_SIZE, BUF_SIZE);
        let local_port = 49152 + (crate::timer::uptime_ms() as u16 % 16384);
        {
            let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
            if socket.connect(stack.iface.context(), endpoint, local_port).is_err() {
                stack.remove_socket(handle);
                return Err(AbiError::Other("tcp: connect failed"));
            }
        }

        let deadline = crate::timer::uptime_ms() + CONNECT_TIMEOUT_MS;
        let mut connected = false;
        while crate::timer::uptime_ms() < deadline {
            stack.poll();
            if stack.sockets.get::<tcp::Socket>(handle).may_send() {
                connected = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !connected {
            stack.remove_socket(handle);
            return Err(AbiError::Other("tcp: connect timeout"));
        }

        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        self.conns.lock().insert(
            id,
            Arc::new(Mutex::new(TcpConn {
                owner: Self::current_pid(),
                handle,
            })),
        );
        Ok(id)
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let conn = self.owned(id)?;
        let handle = conn.lock().handle;
        let mut stack_guard = crate::net::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or(AbiError::Other("tcp: network stack not initialized"))?;
        stack.poll();
        let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
        if !socket.is_active() || !socket.can_recv() {
            return Ok(0);
        }
        socket
            .recv_slice(buf)
            .map_err(|_| AbiError::Other("tcp: receive failed"))
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        let conn = self.owned(id)?;
        let handle = conn.lock().handle;
        let mut stack_guard = crate::net::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or(AbiError::Other("tcp: network stack not initialized"))?;
        let sent = stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(buf)
            .map_err(|_| AbiError::Other("tcp: send failed"))?;
        stack.poll();
        Ok(sent)
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        let conn = self.owned(id)?;
        let handle = conn.lock().handle;
        self.conns.lock().remove(&id);

        let mut stack_guard = crate::net::stack::TCPIP.lock();
        if let Some(stack) = stack_guard.as_mut() {
            let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
            socket.close();
            stack.poll();
            stack.remove_socket(handle);
        }
        Ok(())
    }
}
