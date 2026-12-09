//! `inotify:` scheme — minimal Linux inotify instance.
//!
//! Provides the fd/instance/watch bookkeeping real userspace needs:
//!
//! * `inotify_init`/`inotify_init1` → a scheme handle id (fd via `alloc_scheme`).
//! * `inotify_add_watch(fd, path, mask)` → a watch descriptor (wd ≥ 1).
//!   The path must exist in the VFS; the mask is stored verbatim.
//! * `inotify_rm_watch(fd, wd)` → removes the watch.
//!
//! Events are delivered for VFS mutations (create/remove/rename/mkdir/rmdir):
//! the VFS calls `notify` after a successful change, `read` drains the queue
//! as Linux `struct inotify_event` records, and `poll` reports the fd readable
//! while events are queued.

use alloc::collections::BTreeMap;
use alloc::string::String;
use spin::Mutex;

use crate::scheme::{Scheme, SchemeResult};

struct Watch {
    path: String,
    mask: u32,
}

/// One queued inotify_event: (wd, mask, optional name).
struct Event {
    wd: u32,
    mask: u32,
    name: alloc::string::String,
}

struct InotifyInstance {
    /// wd → watch. wd 0 is never used (Linux reserves it).
    watches: BTreeMap<u32, Watch>,
    next_wd: u32,
    /// Pending events, oldest first (read drains from the front).
    events: alloc::collections::VecDeque<Event>,
}

static INSTANCES: Mutex<BTreeMap<usize, InotifyInstance>> = Mutex::new(BTreeMap::new());
static NEXT_ID: Mutex<usize> = Mutex::new(1);

fn err(name: &'static str) -> crate::abi::AbiError {
    crate::abi::AbiError::Other(name)
}

/// Create an inotify instance, returning the scheme handle id.
pub fn create(_flags: u32) -> Result<usize, crate::abi::AbiError> {
    let id = {
        let mut next = NEXT_ID.lock();
        let id = *next;
        *next = next.wrapping_add(1);
        id
    };
    INSTANCES.lock().insert(
        id,
        InotifyInstance {
            watches: BTreeMap::new(),
            next_wd: 1,
            events: alloc::collections::VecDeque::new(),
        },
    );
    Ok(id)
}

/// Drop an instance that was created but never reached the fd table.
pub fn destroy(id: usize) {
    INSTANCES.lock().remove(&id);
}

/// `inotify_add_watch`: validate the path exists, register the mask, return wd.
/// Errors mirror Linux: EBADF (bad instance), EINVAL (empty mask), ENOENT.
pub fn add_watch(id: usize, path: &str, mask: u32) -> Result<u32, crate::abi::AbiError> {
    if mask == 0 {
        return Err(err("EINVAL"));
    }
    // Instance check first: the VFS lock must never be taken while holding
    // INSTANCES, because notify() runs with the VFS lock held.
    if !INSTANCES.lock().contains_key(&id) {
        return Err(err("EBADF"));
    }
    if !crate::fs::vfs::VFS.read().exists(path) {
        return Err(err("ENOENT"));
    }
    {
        let mut map = INSTANCES.lock();
        let inst = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
        // Same watch on the same path returns the existing wd (Linux semantics).
        for (wd, w) in inst.watches.iter() {
            if w.path == path {
                return Ok(*wd);
            }
        }
        let wd = inst.next_wd;
        inst.next_wd = inst.next_wd.wrapping_add(1).max(1);
        inst.watches.insert(
            wd,
            Watch {
                path: String::from(path),
                mask,
            },
        );
        Ok(wd)
    }
}

/// `inotify_rm_watch`: remove by wd; unknown wd → EINVAL like Linux.
pub fn rm_watch(id: usize, wd: u32) -> Result<u32, crate::abi::AbiError> {
    let mut map = INSTANCES.lock();
    let inst = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
    if inst.watches.remove(&wd).is_some() {
        Ok(0)
    } else {
        Err(err("EINVAL"))
    }
}

/// Deliver `mask` for `path` to every matching watch. Called by the VFS
/// after a successful mutation; the caller holds the VFS lock, so this only
/// touches INSTANCES (never the VFS).
pub fn notify(path: &str, mask: u32) {
    let path = path.trim_end_matches('/');
    let mut map = INSTANCES.lock();
    for inst in map.values_mut() {
        for (wd, w) in inst.watches.iter() {
            // A watch fires for its own path and anything below it. The root
            // watch's path is "/" (trimmed to ""), which must match everything.
            let base = w.path.trim_end_matches('/');
            let under = base.is_empty()
                || path == base
                || path.starts_with(&alloc::format!("{}/", base));
            if w.mask & mask != 0 && under {
                // Linux names the child entry for directory watches; the
                // watch on the entry itself gets an empty name.
                let name = path
                    .strip_prefix(&alloc::format!("{}/", base))
                    .map(|rest| rest.split('/').next().unwrap_or(""))
                    .unwrap_or("");
                inst.events.push_back(Event {
                    wd: *wd,
                    mask,
                    name: alloc::string::String::from(name),
                });
            }
        }
    }
}

/// Whether `id` has queued events (poll readiness).
pub fn has_events(id: usize) -> bool {
    INSTANCES
        .lock()
        .get(&id)
        .map(|i| !i.events.is_empty())
        .unwrap_or(false)
}

/// Drain events into Linux `struct inotify_event` records:
/// `{ wd: i32, mask: u32, cookie: u32, len: u32, name[len] }`, name NUL-padded
/// to `len` (rounded up to 4). Stops at a record boundary when the buffer fills.
pub fn read_events(id: usize, buf: &mut [u8]) -> Result<usize, crate::abi::AbiError> {
    let mut map = INSTANCES.lock();
    let inst = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
    let mut written = 0usize;
    while let Some(ev) = inst.events.front() {
        let name_len = ev.name.len();
        let padded = (name_len + 1 + 3) & !3;
        let total = 16 + padded;
        if written + total > buf.len() {
            break;
        }
        let ev = inst.events.pop_front().unwrap();
        let rec = &mut buf[written..written + total];
        rec[0..4].copy_from_slice(&(ev.wd as i32).to_ne_bytes());
        rec[4..8].copy_from_slice(&ev.mask.to_ne_bytes());
        rec[8..12].copy_from_slice(&0u32.to_ne_bytes()); // cookie
        rec[12..16].copy_from_slice(&(padded as u32).to_ne_bytes());
        rec[16..16 + name_len].copy_from_slice(ev.name.as_bytes());
        written += total;
    }
    if written == 0 {
        return Err(err("EAGAIN"));
    }
    Ok(written)
}

/// The `Scheme` surface. `open` is not how inotify fds are created.
pub struct InotifyScheme;

impl Scheme for InotifyScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        read_events(id, buf)
    }

    fn write(&self, _id: usize, _buf: &[u8]) -> SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        INSTANCES.lock().remove(&id);
        Ok(())
    }
}
