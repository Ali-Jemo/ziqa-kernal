//! `signal:` scheme — backs `signalfd`.
//!
//! ZiqaKernel does not queue POSIX signals into a file descriptor, but
//! libwayland and glibc still open a signalfd for SIGCHLD child reaping and
//! treat a hard read error as fatal. Reads therefore always report "nothing
//! pending" (EAGAIN) and never block, which is what an empty signalfd does.

use alloc::collections::BTreeMap;
use spin::Mutex;

use crate::abi::AbiError;
use crate::scheme::{Scheme, SchemeResult};

static SIGFDS: Mutex<BTreeMap<usize, ()>> = Mutex::new(BTreeMap::new());
static NEXT_ID: Mutex<usize> = Mutex::new(1);

/// `sigset_t` is 8 bytes (64 signals) on x86_64.
pub const SIGSET_SIZE: usize = 8;
/// `struct signalfd_siginfo` is 128 bytes.
pub const SINFO_SIZE: usize = 128;

/// Allocate a signalfd handle.
pub fn signal_scheme_create() -> Result<usize, AbiError> {
    let mut ids = NEXT_ID.lock();
    let id = *ids;
    *ids += 1;
    SIGFDS.lock().insert(id, ());
    Ok(id)
}

/// Release a signalfd handle.
pub fn signal_scheme_destroy(id: usize) {
    SIGFDS.lock().remove(&id);
}

pub struct SignalScheme;

impl SignalScheme {
    pub const NAME: &'static str = "signal";
}

impl Scheme for SignalScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        signal_scheme_create()
    }

    /// Always EAGAIN: no signal is ever queued, and blocking here would hang
    /// any runtime that waits for a wakeup that never comes.
    fn read(&self, _id: usize, _buf: &mut [u8]) -> SchemeResult<usize> {
        Err(AbiError::Other("EAGAIN"))
    }

    /// Writing a mask updates nothing; accept it so callers do not fail.
    fn write(&self, _id: usize, buf: &[u8]) -> SchemeResult<usize> {
        Ok(buf.len())
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        signal_scheme_destroy(id);
        Ok(())
    }
}
