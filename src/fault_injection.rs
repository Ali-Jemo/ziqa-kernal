//! Simple fault-injection helper (`--features fault-injection`).
//!
//! Boot arg style: call [`configure`] from early init with `(site_id, rate_per_million)`.
//! Sites call [`should_fail`] and take the error path when it returns true.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static SITE: AtomicU32 = AtomicU32::new(0);
static RATE: AtomicU32 = AtomicU32::new(0); // per million
static COUNTER: AtomicU64 = AtomicU64::new(0);

pub const SITE_ALLOC: u32 = 1;
pub const SITE_BLOCK_IO: u32 = 2;

pub fn configure(site_id: u32, rate_per_million: u32) {
    SITE.store(site_id, Ordering::Relaxed);
    RATE.store(rate_per_million.min(1_000_000), Ordering::Relaxed);
}

pub fn should_fail(site_id: u32) -> bool {
    if SITE.load(Ordering::Relaxed) != site_id {
        return false;
    }
    let rate = RATE.load(Ordering::Relaxed);
    if rate == 0 {
        return false;
    }
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    (n % 1_000_000) < rate as u64
}
