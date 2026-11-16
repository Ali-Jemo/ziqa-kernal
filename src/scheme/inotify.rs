//! `inotify:` scheme — minimal Linux inotify instance.
//!
//! Provides the fd/instance/watch bookkeeping real userspace needs:
//!
//! * `inotify_init`/`inotify_init1` → a scheme handle id (fd via `alloc_scheme`).
//! * `inotify_add_watch(fd, path, mask)` → a watch descriptor (wd ≥ 1).
//!   The path must exist in the VFS; the mask is stored verbatim.
//! * `inotify_rm_watch(fd, wd)` → removes the watch.
//!
//! Event delivery is NOT implemented: the VFS has no filesystem-event source,
//! so the event queue is always empty and `read` reports `EAGAIN`. That is a
//! deliberate degradation — watchers (e.g. Hyprland's CConfigWatcher) register
//! successfully and simply never fire, which is honest: nothing pretends an
//! event happened. `sys_poll` also never reports inotify fds readable, so a
//! poll-based dispatcher cannot spin on the empty queue.

use alloc::collections::BTreeMap;
use alloc::string::String;
use spin::Mutex;

use crate::scheme::{Scheme, SchemeResult};

struct Watch {
    path: String,
    mask: u32,
}

struct InotifyInstance {
    /// wd → watch. wd 0 is never used (Linux reserves it).
    watches: BTreeMap<u32, Watch>,
    next_wd: u32,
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
    {
        let mut map = INSTANCES.lock();
        let inst = map.get_mut(&id).ok_or_else(|| err("EBADF"))?;
        // Same watch on the same path returns the existing wd (Linux semantics).
        for (wd, w) in inst.watches.iter() {
            if w.path == path {
                return Ok(*wd);
            }
        }
        if !crate::fs::vfs::VFS.read().exists(path) {
            return Err(err("ENOENT"));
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

/// The `Scheme` surface. `open` is not how inotify fds are created.
pub struct InotifyScheme;

impl Scheme for InotifyScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn read(&self, id: usize, _buf: &mut [u8]) -> SchemeResult<usize> {
        // No event source exists yet; report "try again" rather than blocking
        // the caller forever or fabricating events.
        if INSTANCES.lock().contains_key(&id) {
            Err(err("EAGAIN"))
        } else {
            Err(err("EBADF"))
        }
    }

    fn write(&self, _id: usize, _buf: &[u8]) -> SchemeResult<usize> {
        Err(err("EINVAL"))
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        INSTANCES.lock().remove(&id);
        Ok(())
    }
}
