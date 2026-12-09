//! `snd:` scheme — ALSA control and PCM devices.
//!
//! Paths are `snd:controlC<n>` and `snd:pcmC<n>D<d>{p|c}`. `open` of
//! `/dev/snd/...` is translated to those paths before it reaches here.
//! PCM sample data moves by ioctl and by mmap of the ring's memfd; `read`
//! and `write` on a PCM node return `EINVAL` / `ENOSYS`, matching a device
//! that userspace drives through `SNDRV_PCM_IOCTL_*`.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use spin::Mutex;

use crate::abi::AbiError;
use crate::scheme::{Scheme, SchemeResult};
use crate::sound::ctl::CtlFile;
use crate::sound::errno::Errno;
use crate::sound::pcm::Substream;

/// Linux `O_NONBLOCK` is `04000`, which is the same bit Ziqa already stores.
const O_NONBLOCK: u32 = 0x800;

enum Node {
    Pcm { sub: Arc<Substream>, nonblock: bool },
    Ctl { ctl: Arc<CtlFile>, nonblock: bool },
}

static HANDLES: Mutex<BTreeMap<usize, Node>> = Mutex::new(BTreeMap::new());
static NEXT: Mutex<usize> = Mutex::new(1);

fn abi_err(e: Errno) -> AbiError {
    AbiError::Other(match e.0 {
        1 => "EPERM",
        2 => "ENOENT",
        5 => "EIO",
        6 => "ENXIO",
        9 => "EBADF",
        11 => "EAGAIN",
        12 => "ENOMEM",
        14 => "EFAULT",
        16 => "EBUSY",
        19 => "ENODEV",
        22 => "EINVAL",
        25 => "ENOTTY",
        32 => "EPIPE",
        38 => "ENOSYS",
        75 => "EOVERFLOW",
        77 => "EBADFD",
        86 => "ESTRPIPE",
        92 => "ENOPROTOOPT",
        95 => "EOPNOTSUPP",
        105 => "ENOBUFS",
        110 => "ETIMEDOUT",
        _ => "EIO",
    })
}

fn alloc_id() -> usize {
    let mut n = NEXT.lock();
    let id = *n;
    *n = id.wrapping_add(1).max(1);
    id
}

pub struct SndScheme;

impl SndScheme {
    pub const fn new() -> Self {
        Self
    }
}

impl Scheme for SndScheme {
    fn open(&self, path: &str, flags: usize) -> SchemeResult<usize> {
        let nonblock = (flags as u32) & O_NONBLOCK != 0;
        let (_card, minor) = crate::sound::parse_path(path).ok_or(AbiError::Other("ENODEV"))?;
        if minor < 16 {
            let card_n = _card;
            let card = crate::sound::card(card_n).ok_or(AbiError::Other("ENODEV"))?;
            let id = alloc_id();
            HANDLES.lock().insert(
                id,
                Node::Ctl {
                    ctl: CtlFile::new(card),
                    nonblock,
                },
            );
            return Ok(id);
        }
        let sub = crate::sound::substream_for(path).ok_or(AbiError::Other("ENODEV"))?;
        // `open` may sleep until the substream is free. Do it before the
        // handle is published so a close cannot race the insert.
        sub.open(flags as u32).map_err(abi_err)?;
        let id = alloc_id();
        HANDLES.lock().insert(id, Node::Pcm { sub, nonblock });
        Ok(id)
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let (ctl, nonblock) = {
            let g = HANDLES.lock();
            match g.get(&id) {
                Some(Node::Ctl { ctl, nonblock }) => (ctl.clone(), *nonblock),
                Some(Node::Pcm { .. }) => return Err(AbiError::Other("EINVAL")),
                None => return Err(AbiError::Other("EBADF")),
            }
        };
        ctl.read(nonblock, buf).map_err(abi_err)
    }

    fn write(&self, id: usize, _buf: &[u8]) -> SchemeResult<usize> {
        let g = HANDLES.lock();
        match g.get(&id) {
            Some(_) => Err(AbiError::Other("ENOSYS")),
            None => Err(AbiError::Other("EBADF")),
        }
    }

    fn ioctl(&self, id: usize, request: usize, arg: usize) -> SchemeResult<usize> {
        let pcm = {
            let g = HANDLES.lock();
            match g.get(&id) {
                Some(Node::Pcm { sub, nonblock }) => Some((sub.clone(), *nonblock)),
                Some(Node::Ctl { ctl, .. }) => {
                    let ctl = ctl.clone();
                    drop(g);
                    return ioctl_result(ctl.ioctl(request as u32, arg as u64));
                }
                None => return Err(AbiError::Other("EBADF")),
            }
        };
        let Some((sub, nonblock)) = pcm else {
            return Err(AbiError::Other("EBADF"));
        };
        ioctl_result(sub.ioctl(nonblock, request as u32, arg as u64))
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        match HANDLES.lock().remove(&id) {
            Some(Node::Pcm { sub, .. }) => {
                sub.release();
                Ok(())
            }
            Some(Node::Ctl { .. }) => Ok(()),
            None => Err(AbiError::Other("EBADF")),
        }
    }
}

fn ioctl_result(r: Result<i64, Errno>) -> SchemeResult<usize> {
    // Sound ioctls report failure as a negative errno in the return value.
    // Routing that through `AbiError` collapses the codes this mapper does
    // not know (EBADFD, ESTRPIPE, …) into EPERM.
    match r {
        Ok(v) => Ok(v as usize),
        Err(e) => Ok((-(e.0 as i64)) as usize),
    }
}

/// `poll` / `epoll` readiness for one open `snd:` handle.
/// Bits are Linux `poll` values: `POLLIN=1`, `POLLOUT=4`, `POLLERR=8`.
pub fn poll_mask(id: usize) -> Option<u32> {
    let sub = {
        let g = HANDLES.lock();
        match g.get(&id) {
            Some(Node::Pcm { sub, .. }) => sub.clone(),
            Some(Node::Ctl { .. }) => return Some(0),
            None => return None,
        }
    };
    Some(sub.poll())
}

/// Map an `mmap` of a PCM fd onto the ring's memfd. `off`/`len`/`prot` are
/// the raw syscall arguments. Status and control offsets come back `ENXIO`
/// so alsa-lib falls back to `SYNC_PTR`.
pub fn mmap_lookup(id: usize, off: u64, len: u64, prot: u32) -> Result<(u32, u64), Errno> {
    let sub = {
        let g = HANDLES.lock();
        match g.get(&id) {
            Some(Node::Pcm { sub, .. }) => sub.clone(),
            Some(Node::Ctl { .. }) => return Err(crate::sound::errno::ENOTTY),
            None => return Err(crate::sound::errno::EBADF),
        }
    };
    sub.mmap_ring(off, len, prot)
}
