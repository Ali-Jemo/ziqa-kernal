//! Time shim for the ported sound core.
//!
//! Ferrite's `time::now()` is nanoseconds since boot on a TSC-derived clock;
//! `time::realtime()` adds the boot epoch. Ziqa's `timer::uptime_ms()` is
//! 100 Hz tick-granular (10 ms), too coarse for PCM `wait_ns` deadlines, so
//! `now()` derives nanoseconds from the calibrated TSC:
//! `(rdtsc - TSC0) / TSC_PER_US * 1000`.
//!
//! `TSC0` is anchored lazily on first call — sound init runs after PCI/timer
//! calibration, so "first sound use" ≈ boot closely enough for ALSA
//! timestamps (informational, not scheduling-critical).

use core::sync::atomic::{AtomicU64, Ordering};

static TSC0: AtomicU64 = AtomicU64::new(u64::MAX);

/// Nanoseconds since boot (monotonic), TSC-derived.
pub fn now() -> u64 {
    let tsc = unsafe { core::arch::x86_64::_rdtsc() };
    let mut base = TSC0.load(Ordering::Acquire);
    if base == u64::MAX {
        // Anchor on first use. Compare-exchange so racing callers agree.
        match TSC0.compare_exchange(u64::MAX, tsc, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => base = tsc,
            Err(v) => base = v,
        }
    }
    let per_us = crate::timer::TSC_PER_US.load(Ordering::Relaxed).max(1);
    tsc.saturating_sub(base) / per_us * 1000
}

/// Wall-clock nanoseconds (RTC epoch + monotonic), for TSTAMP_GETTIMEOFDAY.
pub fn realtime() -> u64 {
    let epoch_ns = crate::drivers::rtc::now_epoch_secs().saturating_mul(1_000_000_000);
    epoch_ns.saturating_add(now())
}
