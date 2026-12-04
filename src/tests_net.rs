use crate::net::socket::{SOCKETS, SocketState};
use crate::println;

pub fn run_socket_tests() {
    println!("[TEST] Running socket stack tests...");

    test_tcp_listen_accept();
    test_socket_alias_shares_buffer();
    test_close_keeps_duplicate_alive();
    test_close_peer_reads_eof();
    test_rehome_retargets_peer();
    test_cross_pid_rehome_bidirectional();
}

fn test_tcp_listen_accept() {
    println!("[TEST]   socket: tcp listen/accept...");

    let pid = 0u64;
    let mut socks = SOCKETS.lock();

    let listen_fd = 100;
    socks.create(pid, listen_fd, 2, 1, 0); // AF_INET, SOCK_STREAM

    let addr = [127, 0, 0, 1];
    let port = 8080;

    if socks.tcp_bind(pid, listen_fd, addr, port).is_err() {
        println!("[TEST]   FAIL: tcp_bind failed");
        return;
    }

    if socks.tcp_listen(pid, listen_fd, 1).is_err() {
        println!("[TEST]   FAIL: tcp_listen failed");
        return;
    }

    if socks.get(pid, listen_fd).unwrap().state != SocketState::Listening {
        println!("[TEST]   FAIL: listen_fd not in Listening state");
        return;
    }

    println!("[TEST]   PASS: tcp listen/accept (state transition)");
}

/// dup()/fork() must alias one socket, not copy it. A copy gives each fd its
/// own receive buffer, so data written to one name is invisible on the other
/// and every Wayland client stalls.
fn test_socket_alias_shares_buffer() {
    println!("[TEST]   socket: dup aliases one receive buffer...");

    let pid = 9001u64;
    let (a, b) = (40usize, 41usize);
    let mut socks = SOCKETS.lock();
    socks.create(pid, a, 1, 1, 0); // AF_UNIX
    socks.create(pid, b, 1, 1, 0);

    // Pair a<->b, then dup b onto c.
    {
        let ea = socks.get_mut(pid, a).unwrap();
        ea.state = SocketState::Connected;
        ea.paired = Some((pid, b));
    }
    {
        let eb = socks.get_mut(pid, b).unwrap();
        eb.state = SocketState::Connected;
        eb.paired = Some((pid, a));
    }
    let c = 42usize;
    drop(socks);
    crate::net::socket::clone_socket_for(pid, b, c);
    let mut socks = SOCKETS.lock();

    // Writing to a must land in the buffer that both b and c observe.
    if let Some(pa) = socks.get(pid, a) {
        let peer = pa.paired.unwrap();
        if let Some(pb) = socks.get_mut(peer.0, peer.1) {
            pb.rx_buf.extend_from_slice(b"hello");
        }
    }

    let seen_b = socks.get(pid, b).map(|e| e.rx_buf.len()).unwrap_or(0);
    let seen_c = socks.get(pid, c).map(|e| e.rx_buf.len()).unwrap_or(0);
    socks.remove(pid, a);
    socks.remove(pid, b);
    if seen_b == 5 && seen_c == 5 {
        println!("[TEST]   PASS: dup aliases one receive buffer");
    } else {
        println!(
            "[TEST]   FAIL: alias diverged b={} c={} (expected 5/5)",
            seen_b, seen_c
        );
    }
}

/// `dup2(sock, fd); close(sock)` is what libwayland does. Closing the original
/// name must leave the duplicate fully usable, not EBADF.
fn test_close_keeps_duplicate_alive() {
    println!("[TEST]   socket: close(original) keeps duplicate alive...");

    let pid = 9002u64;
    let (orig, dup_fd) = (50usize, 51usize);
    let mut socks = SOCKETS.lock();
    socks.create(pid, orig, 1, 1, 0);
    drop(socks);
    crate::net::socket::clone_socket_for(pid, orig, dup_fd);
    let mut socks = SOCKETS.lock();

    let _ = socks.close(pid, orig);
    let alive = socks.get(pid, dup_fd).is_some();
    let readable = socks.socket_readiness(pid, dup_fd).is_some();
    let _ = socks.close(pid, dup_fd);

    if alive && readable {
        println!("[TEST]   PASS: close(original) keeps duplicate alive");
    } else {
        println!(
            "[TEST]   FAIL: duplicate died with original (alive={} readable={})",
            alive, readable
        );
    }
}

/// When one end closes, the survivor reads EOF (0), never EBADF. Weston's
/// server treats EBADF as fatal and drops live clients.
fn test_close_peer_reads_eof() {
    println!("[TEST]   socket: closed peer yields EOF, not EBADF...");

    let pid = 9003u64;
    let (a, b) = (60usize, 61usize);
    let mut socks = SOCKETS.lock();
    socks.create(pid, a, 1, 1, 0);
    socks.create(pid, b, 1, 1, 0);
    {
        let ea = socks.get_mut(pid, a).unwrap();
        ea.state = SocketState::Connected;
        ea.paired = Some((pid, b));
    }
    {
        let eb = socks.get_mut(pid, b).unwrap();
        eb.state = SocketState::Connected;
        eb.paired = Some((pid, a));
    }

    let _ = socks.close(pid, a);

    // The survivor stays open and reports its peer as gone.
    let survivor_ok = socks.get(pid, b).is_some();
    let unpaired = socks
        .get(pid, b)
        .map(|e| e.paired.is_none())
        .unwrap_or(false);
    let peer_open = socks
        .socket_readiness(pid, b)
        .map(|(_, open)| open)
        .unwrap_or(false);
    let _ = socks.close(pid, b);

    if survivor_ok && unpaired && !peer_open {
        println!("[TEST]   PASS: closed peer yields EOF, not EBADF");
    } else {
        println!(
            "[TEST]   FAIL: survivor={} unpaired={} peer_open={} (expected true/true/false)",
            survivor_ok, unpaired, peer_open
        );
    }
}

/// After fork, the parent closes the child's socketpair end. That close must
/// rehome the entry onto the child's alias and retarget the surviving peer —
/// not mark the peer unpaired (Weston: "error in client communication").
fn test_rehome_retargets_peer() {
    println!("[TEST]   socket: rehome retargets peer pairing...");

    let pid = 9004u64;
    let (a, b, b_alias) = (80usize, 81usize, 82usize);
    let mut socks = SOCKETS.lock();
    socks.create(pid, a, 1, 1, 0);
    socks.create(pid, b, 1, 1, 0);
    {
        let ea = socks.get_mut(pid, a).unwrap();
        ea.state = SocketState::Connected;
        ea.paired = Some((pid, b));
    }
    {
        let eb = socks.get_mut(pid, b).unwrap();
        eb.state = SocketState::Connected;
        eb.paired = Some((pid, a));
    }
    drop(socks);
    crate::net::socket::clone_socket_for(pid, b, b_alias);
    let mut socks = SOCKETS.lock();

    // Parent closes the canonical child-end name; alias must inherit it.
    socks.remove(pid, b);

    let paired = socks.get(pid, a).and_then(|e| e.paired);
    let alias_alive = socks.get(pid, b_alias).is_some();
    let can_deliver = if let Some(pk) = paired {
        if let Some(peer) = socks.get_mut(pk.0, pk.1) {
            peer.rx_buf.extend_from_slice(b"wl");
            true
        } else {
            false
        }
    } else {
        false
    };
    let delivered = socks
        .get(pid, b_alias)
        .map(|e| e.rx_buf == b"wl")
        .unwrap_or(false);
    socks.remove(pid, a);
    socks.remove(pid, b_alias);

    if paired == Some((pid, b_alias)) && alias_alive && can_deliver && delivered {
        println!("[TEST]   PASS: rehome retargets peer pairing");
    } else {
        println!(
            "[TEST]   FAIL: paired={:?} alias={} deliver={} got_buf={} (expected Some(({}, {}))/true/true/true)",
            paired, alias_alive, can_deliver, delivered, pid, b_alias
        );
    }
}

/// Weston forks the client then closes the child end in the parent. That is a
/// cross-pid rehome: (parent, b) must move onto (child, b) and parent.a must
/// keep delivering into the child's buffer in BOTH directions.
fn test_cross_pid_rehome_bidirectional() {
    println!("[TEST]   socket: cross-pid rehome is bidirectional...");

    let parent = 9100u64;
    let child = 9101u64;
    // FdTable only has slots 0..MAX_FDS (64); keep test fds inside that range.
    let (a, b) = (40usize, 41usize);
    {
        let mut socks = SOCKETS.lock();
        socks.create(parent, a, 1, 1, 0);
        socks.create(parent, b, 1, 1, 0);
        {
            let ea = socks.get_mut(parent, a).unwrap();
            ea.state = SocketState::Connected;
            ea.paired = Some((parent, b));
        }
        {
            let eb = socks.get_mut(parent, b).unwrap();
            eb.state = SocketState::Connected;
            eb.paired = Some((parent, a));
        }
    }
    // Simulate fork: child fd table already has a and b open.
    let mut child_fds = crate::process::FdTable::new();
    let _ = child_fds.alloc_file_at(a, b"socket:", 2);
    let _ = child_fds.alloc_file_at(b, b"socket:", 2);
    crate::net::socket::inherit_sockets(parent, child, &child_fds);

    // Parent closes the child-end name → rehome onto (child, b).
    SOCKETS.lock().remove(parent, b);
    // Child closes the parent-end alias.
    SOCKETS.lock().remove(child, a);

    let mut socks = SOCKETS.lock();
    let parent_paired = socks.get(parent, a).and_then(|e| e.paired);
    let child_alive = socks.get(child, b).is_some();
    let child_paired = socks.get(child, b).and_then(|e| e.paired);

    // child → parent
    if let Some(pk) = child_paired {
        if let Some(pa) = socks.get_mut(pk.0, pk.1) {
            pa.rx_buf.extend_from_slice(b"c2p");
        }
    }
    let c2p = socks
        .get(parent, a)
        .map(|e| e.rx_buf == b"c2p")
        .unwrap_or(false);

    // parent → child (the direction the live probe was losing)
    if let Some(pk) = parent_paired {
        if let Some(pb) = socks.get_mut(pk.0, pk.1) {
            pb.rx_buf.extend_from_slice(b"p2c");
        }
    }
    let p2c = socks
        .get(child, b)
        .map(|e| e.rx_buf == b"p2c")
        .unwrap_or(false);

    socks.remove(parent, a);
    socks.remove(child, b);

    if parent_paired == Some((child, b)) && child_alive && c2p && p2c {
        println!("[TEST]   PASS: cross-pid rehome is bidirectional");
    } else {
        println!(
            "[TEST]   FAIL: paired={:?} child={} c2p={} p2c={} (expected Some(({}, {}))/true/true/true)",
            parent_paired, child_alive, c2p, p2c, child, b
        );
    }
}
