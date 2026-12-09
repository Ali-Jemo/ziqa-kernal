//! Advisory file locks (flock(2) and fcntl F_SETLK/F_SETLKW/F_GETLK).
//!
//! Locks are per inode and per process. `flock` records a whole-file lock
//! kind per process; POSIX record locks keep byte ranges so two processes
//! can hold disjoint byte ranges of one file. A lock owned by the same
//! process is upgraded/replaced rather than refused (POSIX semantics), and
//! closing any descriptor drops that process's locks on the inode.

use alloc::vec::Vec;
use spin::Mutex;

use crate::process::Pid;

/// flock(2) kinds.
pub const LOCK_SH: u64 = 1;
pub const LOCK_EX: u64 = 2;
pub const LOCK_NB: u64 = 4;
pub const LOCK_UN: u64 = 8;

/// fcntl lock types (struct flock.l_type).
pub const F_RDLCK: u16 = 0;
pub const F_WRLCK: u16 = 1;
pub const F_UNLCK: u16 = 2;

struct FlockEntry {
    inode: u64,
    pid: Pid,
    exclusive: bool,
}

struct PosixLock {
    inode: u64,
    pid: Pid,
    /// F_RDLCK or F_WRLCK.
    kind: u16,
    start: u64,
    /// Exclusive end offset; u64::MAX for "to EOF".
    end: u64,
}

struct LockTable {
    flocks: Vec<FlockEntry>,
    posix: Vec<PosixLock>,
}

static LOCKS: Mutex<LockTable> = Mutex::new(LockTable {
    flocks: Vec::new(),
    posix: Vec::new(),
});

/// flock(2). Returns Ok(()) when granted, Err(EAGAIN) when a conflicting lock
/// exists and LOCK_NB was requested. Blocking callers retry with a short
/// sleep from the syscall layer (no wait queue here).
pub fn flock(inode: u64, pid: Pid, op: u64) -> Result<(), u64> {
    let mut table = LOCKS.lock();
    if op & LOCK_UN != 0 {
        table
            .flocks
            .retain(|e| !(e.inode == inode && e.pid == pid));
        return Ok(());
    }
    let exclusive = op & LOCK_EX != 0;
    let conflict = table.flocks.iter().any(|e| {
        e.inode == inode
            && e.pid != pid
            && (exclusive || e.exclusive)
    });
    if conflict {
        return Err(11); // EAGAIN
    }
    // Same process may convert its lock (shared→exclusive etc.).
    if let Some(e) = table
        .flocks
        .iter_mut()
        .find(|e| e.inode == inode && e.pid == pid)
    {
        e.exclusive = exclusive;
    } else {
        table.flocks.push(FlockEntry { inode, pid, exclusive });
    }
    Ok(())
}

/// POSIX record lock (fcntl F_SETLK/F_SETLKW). `wait` allows a blocking
/// caller to be retried by the syscall layer. Returns Ok(()) or Err(EAGAIN).
pub fn posix_lock(
    inode: u64,
    pid: Pid,
    kind: u16,
    start: u64,
    len: u64,
) -> Result<(), u64> {
    let end = if len == 0 { u64::MAX } else { start.saturating_add(len) };
    let mut table = LOCKS.lock();
    // Any lock operation first removes this process's overlapping locks.
    table.posix.retain(|l| {
        !(l.inode == inode && l.pid == pid && l.start < end && start < l.end)
    });
    if kind == F_UNLCK {
        return Ok(());
    }
    let write = kind == F_WRLCK;
    let conflict = table.posix.iter().any(|l| {
        l.inode == inode
            && l.pid != pid
            && l.start < end
            && start < l.end
            && (write || l.kind == F_WRLCK)
    });
    if conflict {
        return Err(11); // EAGAIN
    }
    table.posix.push(PosixLock {
        inode,
        pid,
        kind,
        start,
        end,
    });
    Ok(())
}

/// F_GETLK: describe the first conflicting lock, or F_UNLCK when none.
/// Returns (kind, start, len, pid).
pub fn query_lock(inode: u64, pid: Pid, kind: u16, start: u64, len: u64) -> (u16, u64, u64, u32) {
    let end = if len == 0 { u64::MAX } else { start.saturating_add(len) };
    let write = kind == F_WRLCK;
    let table = LOCKS.lock();
    for l in &table.posix {
        if l.inode == inode
            && l.pid != pid
            && l.start < end
            && start < l.end
            && (write || l.kind == F_WRLCK)
        {
            let len = if l.end == u64::MAX { 0 } else { l.end - l.start };
            return (l.kind, l.start, len, l.pid.0 as u32);
        }
    }
    (F_UNLCK, start, len, 0)
}

/// Drop every lock `pid` holds on `inode` (close(2) semantics).
pub fn release(inode: u64, pid: Pid) {
    let mut table = LOCKS.lock();
    table.flocks.retain(|e| !(e.inode == inode && e.pid == pid));
    table.posix.retain(|l| !(l.inode == inode && l.pid == pid));
}

/// Drop every lock a process holds (exit).
pub fn release_all(pid: Pid) {
    let mut table = LOCKS.lock();
    table.flocks.retain(|e| e.pid != pid);
    table.posix.retain(|l| l.pid != pid);
}
