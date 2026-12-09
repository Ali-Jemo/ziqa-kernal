//! Per-process resource limits (`getrlimit`/`setrlimit`/`prlimit64`).
//!
//! Kernel-side defaults live in [`default_pair`]; a process overrides them via
//! `Process::rlimits`, inherited across fork/clone and persisted in snapshots.
//! Enforcement points: `RLIMIT_NOFILE` in `FdTable::alloc*`, `RLIMIT_AS` and
//! `RLIMIT_DATA` in the mmap/brk handlers.

pub const RLIM_INFINITY: u64 = u64::MAX;

pub const RLIMIT_CPU: u64 = 0;
pub const RLIMIT_FSIZE: u64 = 1;
pub const RLIMIT_DATA: u64 = 2;
pub const RLIMIT_STACK: u64 = 3;
pub const RLIMIT_CORE: u64 = 4;
pub const RLIMIT_NOFILE: u64 = 7;
pub const RLIMIT_AS: u64 = 9;
pub const RLIMIT_NLIMITS: u64 = 16;

/// Max fd number the FdTable can hold.
pub const FD_TABLE_CAP: u64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RlimitPair {
    pub cur: u64,
    pub max: u64,
}

impl RlimitPair {
    pub const fn new(cur: u64, max: u64) -> Self {
        Self { cur, max }
    }
}

/// Kernel defaults for a fresh process.
pub fn default_pair(resource: u64) -> RlimitPair {
    match resource {
        // 8 MiB cur is the standard Linux default stack rlimit.
        RLIMIT_STACK => RlimitPair::new(0x80_0000, RLIM_INFINITY),
        // Real ceiling: the FdTable holds 256 slots.
        RLIMIT_NOFILE => RlimitPair::new(FD_TABLE_CAP, FD_TABLE_CAP),
        _ => RlimitPair::new(RLIM_INFINITY, RLIM_INFINITY),
    }
}

/// Current (cur, max) for `resource`, honoring a per-process override.
pub fn pair_for(overrides: &[RlimitPair], resource: u64) -> RlimitPair {
    match overrides.get(resource as usize) {
        Some(p) => *p,
        None => default_pair(resource),
    }
}
