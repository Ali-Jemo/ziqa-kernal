use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::{tcp, udp};
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};

/// Socket state machine for the Linux ABI socket syscalls.
///
/// Supports local (loopback) connections via socket pairs and real TCP/UDP
/// connections via smoltcp when the TCP/IP stack is available.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketState {
    Created,
    Bound,
    Listening,
    Connected,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SockDomain {
    Unix,
    Inet,
    Unknown(u32),
}

impl From<u32> for SockDomain {
    fn from(v: u32) -> Self {
        match v {
            1 => SockDomain::Unix,
            2 => SockDomain::Inet,
            _ => SockDomain::Unknown(v),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SockType {
    Stream,
    Dgram,
    Unknown(u32),
}

impl From<u32> for SockType {
    fn from(v: u32) -> Self {
        match v {
            1 => SockType::Stream,
            2 => SockType::Dgram,
            _ => SockType::Unknown(v),
        }
    }
}

/// Minimal socket address (AF_INET layout: family(2) + port(2) + addr(4) + zero(8))
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct SockAddrInet {
    pub family: u16,
    pub port: u16,
    pub addr: [u8; 4],
    pub zero: [u8; 8],
}

/// Default buffer sizes for smoltcp sockets created via the socket manager.
const SMOLTCP_TCP_BUF_SIZE: usize = 8192;
const SMOLTCP_UDP_BUF_SIZE: usize = 4096;

/// Timeout in milliseconds for TCP connect operations.
const TCP_CONNECT_TIMEOUT_MS: u64 = 5_000;

/// File descriptor to be passed over a Unix domain socket.
///
/// The sender's fd table cannot be consulted later (the fd may be closed and
/// reused, and the receiver has a different table), so the transferable state
/// is snapshotted at sendmsg(2) time. memfd objects additionally take a
/// queue reference that the receiver consumes or releases.
#[derive(Debug, Clone)]
pub struct PassedFd {
    pub owner: u64,
    pub fd: usize,
    pub target: crate::process::FdTarget,
    pub path: [u8; 64],
    pub path_len: usize,
    pub flags: u32,
}

impl PassedFd {
    /// Drop the queue reference held by an unconsumed SCM_RIGHTS entry.
    pub fn release_queue_ref(&self) {
        if let crate::process::FdTarget::MemFd(id) = self.target {
            crate::ipc::memfd::release_fd(id);
        }
    }
}

fn release_queued_fds(entry: &mut SocketEntry) {
    for passed in entry.rx_fds.drain(..) {
        passed.release_queue_ref();
    }
}

pub struct SocketEntry {
    pub domain: SockDomain,
    pub socktype: SockType,
    pub protocol: u32,
    pub state: SocketState,
    pub local_addr: Option<SockAddrInet>,
    pub remote_addr: Option<SockAddrInet>,
    pub pending: Vec<SocketKey>,
    pub paired: Option<SocketKey>,
    pub tx_buf: Vec<u8>,
    pub rx_buf: Vec<u8>,
    pub rx_pos: usize,
    /// smoltcp socket handle (for AF_INET sockets that are backed by the
    /// TCP/IP stack).  `None` for Unix-domain or loopback-only sockets.
    pub smoltcp_handle: Option<SocketHandle>,
    /// AF_UNIX filesystem path this socket is bound to (`sun_path`).
    pub unix_path: Option<Vec<u8>>,
    /// File descriptors passed via SCM_RIGHTS (queued for receiver)
    pub rx_fds: alloc::vec::Vec<PassedFd>,
    pub tx_fds: alloc::vec::Vec<PassedFd>,
}

impl SocketEntry {
    pub fn new(fd: usize, domain: u32, socktype: u32, protocol: u32) -> Self {
        let _ = fd;
        Self {
            domain: SockDomain::from(domain),
            socktype: SockType::from(socktype),
            protocol,
            state: SocketState::Created,
            local_addr: None,
            remote_addr: None,
            pending: Vec::new(),
            paired: None,
            tx_buf: Vec::new(),
            rx_buf: Vec::new(),
            rx_pos: 0,
            smoltcp_handle: None,
            unix_path: None,
            rx_fds: alloc::vec::Vec::new(),
            tx_fds: alloc::vec::Vec::new(),
        }
    }
}

pub type SocketKey = (u64, usize); // (pid, fd)

pub struct SocketManager {
    sockets: BTreeMap<SocketKey, SocketEntry>,
}

impl SocketManager {
    pub const fn new() -> Self {
        Self {
            sockets: BTreeMap::new(),
        }
    }

    pub fn create(&mut self, pid: u64, fd: usize, domain: u32, socktype: u32, protocol: u32) {
        self.sockets
            .insert((pid, fd), SocketEntry::new(fd, domain, socktype, protocol));
    }

    pub fn remove(&mut self, pid: u64, fd: usize) {
        let key = (pid, fd);
        let paired = if let Some(entry) = self.sockets.get_mut(&key) {
            release_queued_fds(entry);
            entry.paired
        } else {
            None
        };
        if let Some(paired_key) = paired {
            if let Some(p) = self.sockets.get_mut(&paired_key) {
                p.state = SocketState::Closed;
                p.paired = None;
                release_queued_fds(p);
            }
        }
        self.sockets.remove(&key);
    }

    pub fn get(&self, pid: u64, fd: usize) -> Option<&SocketEntry> {
        self.sockets.get(&(pid, fd))
    }

    pub fn get_mut(&mut self, pid: u64, fd: usize) -> Option<&mut SocketEntry> {
        self.sockets.get_mut(&(pid, fd))
    }

    pub fn exists(&self, pid: u64, fd: usize) -> bool {
        self.sockets.contains_key(&(pid, fd))
    }

    /// Find a listening socket matching the target address/port.
    pub fn find_listener(&self, port: u16, addr: [u8; 4]) -> Option<SocketKey> {
        let wildcard = [0u8; 4];
        for (key, entry) in &self.sockets {
            if entry.state == SocketState::Listening {
                if let Some(local) = &entry.local_addr {
                    if local.port == port && (local.addr == wildcard || local.addr == addr) {
                        return Some(*key);
                    }
                }
            }
        }
        None
    }

    /// Bytes waiting to be read on this socket, and whether the write side is
    /// still connected. Returns `None` when the fd is not a socket.
    pub fn socket_readiness(&self, pid: u64, fd: usize) -> Option<(usize, bool)> {
        let entry = self.sockets.get(&(pid, fd))?;
        let buffered = entry.rx_buf.len().saturating_sub(entry.rx_pos);
        let peer_open = match entry.paired {
            Some(key) => self
                .sockets
                .get(&key)
                .map(|p| p.state != SocketState::Closed)
                .unwrap_or(false),
            None => entry.state != SocketState::Closed,
        };
        Some((buffered, peer_open))
    }

    /// Find the AF_UNIX listener bound to `path`.
    pub fn find_unix_listener(&self, path: &[u8]) -> Option<SocketKey> {
        for (key, entry) in &self.sockets {
            if entry.state == SocketState::Listening && entry.unix_path.as_deref() == Some(path) {
                return Some(*key);
            }
        }
        None
    }

    /// Find any listening socket (fallback when no port match).
    pub fn find_any_listener(&self) -> Option<SocketKey> {
        for (key, entry) in &self.sockets {
            if entry.state == SocketState::Listening {
                return Some(*key);
            }
        }
        None
    }

    /// Register a filesystem-bound AF_UNIX listening socket without going
    /// through a process fd table. Used by the in-kernel Wayland server.
    pub fn create_unix_listener(
        &mut self,
        pid: u64,
        slot: usize,
        path: &[u8],
    ) -> Option<SocketKey> {
        if self
            .sockets
            .values()
            .any(|e| e.state == SocketState::Listening && e.unix_path.as_deref() == Some(path))
        {
            return None;
        }
        self.create(pid, slot, 1, 1, 0);
        let entry = self.get_mut(pid, slot)?;
        entry.unix_path = Some(path.to_vec());
        entry.state = SocketState::Listening;
        Some((pid, slot))
    }

    /// Accept a pending AF_UNIX client. Returns `(accepted_key, client_key)`.
    /// The accepted key is server-internal and does not need a process fd.
    pub fn accept_unix(
        &mut self,
        listener: SocketKey,
        server_pid: u64,
        slot: usize,
    ) -> Option<(SocketKey, SocketKey)> {
        loop {
            let client = self.get_mut(listener.0, listener.1)?.pending.pop()?;
            // Client may have exited/closed while queued.
            if self.sockets.get(&client).is_none() {
                continue;
            }
            let accepted = (server_pid, slot);
            self.create(server_pid, slot, 1, 1, 0);
            {
                let acc = self.get_mut(server_pid, slot)?;
                acc.state = SocketState::Connected;
                acc.paired = Some(client);
            }
            if let Some(c) = self.get_mut(client.0, client.1) {
                c.state = SocketState::Connected;
                c.paired = Some(accepted);
                // Drain bytes the client wrote between connect() and accept():
                // those were buffered on its tx_buf, and Linux delivers them to
                // the accepted socket. Dropping them loses the first Wayland
                // request.
                let early = core::mem::take(&mut c.tx_buf);
                if !early.is_empty() {
                    if let Some(acc) = self.get_mut(server_pid, slot) {
                        acc.rx_buf.extend_from_slice(&early);
                    }
                }
            }
            return Some((accepted, client));
        }
    }

    // -----------------------------------------------------------------------
    //  smoltcp-backed TCP operations
    // -----------------------------------------------------------------------

    /// Put an AF_INET TCP socket into the listening state.
    pub fn tcp_listen(&mut self, pid: u64, fd: usize, _backlog: i32) -> Result<(), &'static str> {
        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.domain != SockDomain::Inet {
            return Err("socket: not AF_INET");
        }
        if entry.socktype != SockType::Stream {
            return Err("socket: not SOCK_STREAM");
        }

        let port = entry
            .local_addr
            .as_ref()
            .map(|a| a.port)
            .ok_or("socket: not bound")?;

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        let handle = stack.add_tcp_socket(SMOLTCP_TCP_BUF_SIZE, SMOLTCP_TCP_BUF_SIZE);
        {
            let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
            socket
                .listen(port)
                .map_err(|_| "socket: smoltcp listen failed")?;
        }

        drop(stack_guard);

        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;
        entry.smoltcp_handle = Some(handle);
        entry.state = SocketState::Listening;

        crate::println!("[socket] fd {} listening on port {}", fd, port);
        Ok(())
    }

    /// Accept a new connection from a listening AF_INET TCP socket.
    ///
    /// If a connection is established, moves the connected smoltcp handle to
    /// the new FD and creates a fresh listening socket for the original FD.
    pub fn tcp_accept(
        &mut self,
        pid: u64,
        listen_fd: usize,
        new_fd: usize,
    ) -> Result<([u8; 4], u16), &'static str> {
        let (handle, port, local_addr) = {
            let entry = self
                .sockets
                .get(&(pid, listen_fd))
                .ok_or("socket: bad fd")?;
            if entry.state != SocketState::Listening {
                return Err("EAGAIN");
            }
            let handle = entry.smoltcp_handle.ok_or("socket: no handle")?;
            let local_addr = entry.local_addr.ok_or("socket: not bound")?;
            (handle, local_addr.port, local_addr)
        };

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        stack.poll();

        let (remote_addr, remote_port) = {
            let socket = stack.sockets.get::<tcp::Socket>(handle);
            if !socket.is_active() || socket.state() != tcp::State::Established {
                return Err("EAGAIN");
            }
            let remote = socket
                .remote_endpoint()
                .ok_or("socket: no remote endpoint")?;
            let addr = match remote.addr {
                IpAddress::Ipv4(ip) => ip.0,
            };
            (addr, remote.port)
        };

        // Found a connection!
        // 1. Create a NEW listening socket handle for the original FD
        let new_listen_handle = stack.add_tcp_socket(SMOLTCP_TCP_BUF_SIZE, SMOLTCP_TCP_BUF_SIZE);
        stack
            .sockets
            .get_mut::<tcp::Socket>(new_listen_handle)
            .listen(port)
            .map_err(|_| "socket: listen failed")?;

        drop(stack_guard);

        // 2. Update SocketEntries
        // Note: The new_fd was already created by the ABI layer calling create().
        // We just need to update it with the established handle and remote info.
        let new_entry = self
            .sockets
            .get_mut(&(pid, new_fd))
            .ok_or("socket: bad new_fd")?;
        new_entry.smoltcp_handle = Some(handle);
        new_entry.state = SocketState::Connected;
        new_entry.local_addr = Some(local_addr);
        new_entry.remote_addr = Some(SockAddrInet {
            family: 2,
            port: remote_port,
            addr: remote_addr,
            zero: [0; 8],
        });

        // Replace handle in listen_fd so it can accept the next connection
        let entry = self.sockets.get_mut(&(pid, listen_fd)).unwrap();
        entry.smoltcp_handle = Some(new_listen_handle);

        crate::println!(
            "[socket] fd {} accepted connection from {}.{}.{}.{}:{} -> fd {}",
            listen_fd,
            remote_addr[0],
            remote_addr[1],
            remote_addr[2],
            remote_addr[3],
            remote_port,
            new_fd
        );

        Ok((remote_addr, remote_port))
    }

    /// Connect an AF_INET TCP socket to a remote address via smoltcp.
    ///
    /// Creates a smoltcp TCP socket, adds it to the `TcpIpStack`'s `SocketSet`,
    /// initiates the three-way handshake, and busy-waits until the connection
    /// is established or the timeout elapses.
    pub fn tcp_connect(
        &mut self,
        pid: u64,
        fd: usize,
        addr: [u8; 4],
        port: u16,
    ) -> Result<(), &'static str> {
        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.domain != SockDomain::Inet {
            return Err("socket: not AF_INET");
        }
        if entry.socktype != SockType::Stream {
            return Err("socket: not SOCK_STREAM");
        }
        if entry.state == SocketState::Connected {
            return Err("socket: already connected");
        }

        let remote_ip = Ipv4Address::new(addr[0], addr[1], addr[2], addr[3]);
        let endpoint = IpEndpoint::new(IpAddress::Ipv4(remote_ip), port);

        // Generate an ephemeral local port from the uptime counter to avoid
        // collisions across successive connections.
        let local_port = 49152 + (crate::timer::uptime_ms() as u16 % 16384);

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        // Create the smoltcp TCP socket and initiate the connection.
        let handle = stack.add_tcp_socket(SMOLTCP_TCP_BUF_SIZE, SMOLTCP_TCP_BUF_SIZE);
        {
            let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
            socket
                .connect(stack.iface.context(), endpoint, local_port)
                .map_err(|_| "socket: smoltcp connect failed")?;
        }

        // Busy-wait for the handshake to complete.
        let deadline = crate::timer::uptime_ms() + TCP_CONNECT_TIMEOUT_MS;
        let mut connected = false;
        while crate::timer::uptime_ms() < deadline {
            stack.poll();
            if stack.sockets.get::<tcp::Socket>(handle).may_send() {
                connected = true;
                break;
            }
            x86_64::instructions::nop();
        }

        if !connected {
            stack.remove_socket(handle);
            return Err("socket: connect timeout");
        }

        // Release the stack lock before mutating the SocketEntry so we don't
        // hold two locks simultaneously (stack_guard is dropped here).
        drop(stack_guard);

        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;
        entry.smoltcp_handle = Some(handle);
        entry.state = SocketState::Connected;
        entry.remote_addr = Some(SockAddrInet {
            family: 2, // AF_INET
            port,
            addr,
            zero: [0; 8],
        });

        crate::println!(
            "[socket] fd {} connected to {}.{}.{}.{}:{}",
            fd,
            addr[0],
            addr[1],
            addr[2],
            addr[3],
            port
        );
        Ok(())
    }

    /// Bind an AF_INET socket to a local address/port.
    pub fn tcp_bind(
        &mut self,
        pid: u64,
        fd: usize,
        addr: [u8; 4],
        port: u16,
    ) -> Result<(), &'static str> {
        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.domain != SockDomain::Inet {
            return Err("socket: not AF_INET");
        }
        if entry.state != SocketState::Created {
            return Err("socket: already bound");
        }

        entry.local_addr = Some(SockAddrInet {
            family: 2,
            port,
            addr,
            zero: [0; 8],
        });
        entry.state = SocketState::Bound;

        // For UDP sockets, eagerly create the smoltcp socket and bind it now
        // so that datagrams can be received immediately.
        if entry.socktype == SockType::Dgram {
            let mut stack_guard = super::stack::TCPIP.lock();
            let stack = stack_guard
                .as_mut()
                .ok_or("socket: TCP/IP stack not initialized")?;

            let handle = stack.add_udp_socket(SMOLTCP_UDP_BUF_SIZE, SMOLTCP_UDP_BUF_SIZE);
            {
                let socket = stack.sockets.get_mut::<udp::Socket>(handle);
                socket.bind(port).map_err(|_| "socket: UDP bind failed")?;
            }

            drop(stack_guard);

            let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;
            entry.smoltcp_handle = Some(handle);
        }

        crate::println!(
            "[socket] fd {} bound to {}.{}.{}.{}:{}",
            fd,
            addr[0],
            addr[1],
            addr[2],
            addr[3],
            port
        );
        Ok(())
    }

    /// Send data through a connected AF_INET TCP socket.
    ///
    /// Returns the number of bytes accepted by the smoltcp send buffer.
    pub fn tcp_send(&mut self, pid: u64, fd: usize, data: &[u8]) -> Result<usize, &'static str> {
        let entry = self.sockets.get(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.state != SocketState::Connected {
            return Err("socket: not connected");
        }
        let handle = entry.smoltcp_handle.ok_or("socket: no smoltcp handle")?;

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        let sent = stack
            .sockets
            .get_mut::<tcp::Socket>(handle)
            .send_slice(data)
            .map_err(|_| "socket: TCP send failed")?;

        // Drive the interface so the data is actually transmitted.
        stack.poll();

        Ok(sent)
    }

    /// Receive data from a connected AF_INET TCP socket.
    ///
    /// Returns the number of bytes read into `buf`.  Returns 0 when the
    /// remote end has closed the connection gracefully.
    pub fn tcp_recv(&mut self, pid: u64, fd: usize, buf: &mut [u8]) -> Result<usize, &'static str> {
        let entry = self.sockets.get(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.state != SocketState::Connected {
            return Err("socket: not connected");
        }
        let handle = entry.smoltcp_handle.ok_or("socket: no smoltcp handle")?;

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        // Poll first so any pending incoming data is processed.
        stack.poll();

        let socket = stack.sockets.get_mut::<tcp::Socket>(handle);

        if !socket.is_active() && !socket.may_recv() {
            // Connection has been closed by the remote side.
            return Ok(0);
        }

        if !socket.can_recv() {
            // Nothing available right now but the connection is still open.
            return Ok(0);
        }

        let n = socket
            .recv_slice(buf)
            .map_err(|_| "socket: TCP recv failed")?;

        Ok(n)
    }

    // -----------------------------------------------------------------------
    //  smoltcp-backed UDP operations
    // -----------------------------------------------------------------------

    /// Send a UDP datagram to the specified remote address.
    ///
    /// If the socket does not yet have a smoltcp handle (i.e. it was not
    /// previously bound), an ephemeral UDP socket is created and bound
    /// automatically.
    pub fn udp_send(
        &mut self,
        pid: u64,
        fd: usize,
        addr: [u8; 4],
        port: u16,
        data: &[u8],
    ) -> Result<usize, &'static str> {
        let entry = self.sockets.get(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.domain != SockDomain::Inet {
            return Err("socket: not AF_INET");
        }
        if entry.socktype != SockType::Dgram {
            return Err("socket: not SOCK_DGRAM");
        }

        let remote_ip = Ipv4Address::new(addr[0], addr[1], addr[2], addr[3]);
        let endpoint = IpEndpoint::new(IpAddress::Ipv4(remote_ip), port);

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        // Lazily create and bind the smoltcp UDP socket if we don't have one
        // yet (the caller never called bind()).
        let handle = if let Some(h) = entry.smoltcp_handle {
            h
        } else {
            let h = stack.add_udp_socket(SMOLTCP_UDP_BUF_SIZE, SMOLTCP_UDP_BUF_SIZE);
            let ephemeral = 49152 + (crate::timer::uptime_ms() as u16 % 16384);
            stack
                .sockets
                .get_mut::<udp::Socket>(h)
                .bind(ephemeral)
                .map_err(|_| "socket: UDP auto-bind failed")?;

            // We need to store the handle back on the entry, but we're
            // borrowing `self` via `entry` already.  Drop the immutable
            // borrow and re-borrow mutably after we finish with the stack.
            drop(stack_guard);
            let entry_mut = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;
            entry_mut.smoltcp_handle = Some(h);
            entry_mut.state = SocketState::Bound;

            // Re-acquire the stack for the actual send.
            let mut sg = super::stack::TCPIP.lock();
            let st = sg.as_mut().ok_or("socket: TCP/IP stack not initialized")?;

            st.sockets
                .get_mut::<udp::Socket>(h)
                .send_slice(data, endpoint)
                .map_err(|_| "socket: UDP send failed")?;
            st.poll();
            return Ok(data.len());
        };

        stack
            .sockets
            .get_mut::<udp::Socket>(handle)
            .send_slice(data, endpoint)
            .map_err(|_| "socket: UDP send failed")?;

        stack.poll();
        Ok(data.len())
    }

    /// Receive a UDP datagram.
    ///
    /// Returns `(bytes_read, sender_ip, sender_port)`.  Returns an error if
    /// no datagram is available.
    pub fn udp_recv(
        &mut self,
        pid: u64,
        fd: usize,
        buf: &mut [u8],
    ) -> Result<(usize, [u8; 4], u16), &'static str> {
        let entry = self.sockets.get(&(pid, fd)).ok_or("socket: bad fd")?;

        if entry.domain != SockDomain::Inet {
            return Err("socket: not AF_INET");
        }
        if entry.socktype != SockType::Dgram {
            return Err("socket: not SOCK_DGRAM");
        }
        let handle = entry.smoltcp_handle.ok_or("socket: UDP socket not bound")?;

        let mut stack_guard = super::stack::TCPIP.lock();
        let stack = stack_guard
            .as_mut()
            .ok_or("socket: TCP/IP stack not initialized")?;

        // Poll to pick up any waiting datagrams.
        stack.poll();

        let socket = stack.sockets.get_mut::<udp::Socket>(handle);

        if !socket.can_recv() {
            return Err("socket: no datagram available");
        }

        let (n, meta) = socket
            .recv_slice(buf)
            .map_err(|_| "socket: UDP recv failed")?;

        let sender_addr = match meta.endpoint.addr {
            IpAddress::Ipv4(ip) => ip.0,
        };
        let sender_port = meta.endpoint.port;

        Ok((n, sender_addr, sender_port))
    }

    // -----------------------------------------------------------------------
    //  Socket lifecycle
    // -----------------------------------------------------------------------

    /// Close a socket, removing its smoltcp handle from the TCP/IP stack if
    /// one is present, and cleaning up paired loopback sockets.
    ///
    /// After this call the fd is no longer valid.
    pub fn close(&mut self, pid: u64, fd: usize) -> Result<(), &'static str> {
        let entry = self.sockets.get_mut(&(pid, fd)).ok_or("socket: bad fd")?;

        // If there is a smoltcp socket backing this entry, clean it up.
        if let Some(handle) = entry.smoltcp_handle.take() {
            // For TCP sockets, initiate a graceful close before removing.
            if entry.socktype == SockType::Stream {
                if let Some(mut stack_guard) = super::stack::TCPIP.try_lock() {
                    if let Some(stack) = stack_guard.as_mut() {
                        let socket = stack.sockets.get_mut::<tcp::Socket>(handle);
                        socket.close();
                        // Give the FIN a chance to be transmitted.
                        stack.poll();
                        stack.remove_socket(handle);
                    }
                }
            } else {
                // UDP – just remove.
                if let Some(mut stack_guard) = super::stack::TCPIP.try_lock() {
                    if let Some(stack) = stack_guard.as_mut() {
                        stack.sockets.get_mut::<udp::Socket>(handle).close();
                        stack.remove_socket(handle);
                    }
                }
            }
        }

        // Handle loopback socket pair clean-up (existing behaviour).
        let paired = {
            release_queued_fds(entry);
            entry.paired
        };
        if let Some(paired) = paired {
            if let Some(p) = self.sockets.get_mut(&paired) {
                p.state = SocketState::Closed;
                p.paired = None;
                release_queued_fds(p);
            }
        }

        self.sockets.remove(&(pid, fd));
        Ok(())
    }
}

/// Global socket manager
pub static SOCKETS: spin::Mutex<SocketManager> = spin::Mutex::new(SocketManager::new());
