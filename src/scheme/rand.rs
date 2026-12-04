use core::sync::atomic::{AtomicU64, Ordering};

use crate::scheme::{Scheme, SchemeResult};

pub struct RandScheme;

impl RandScheme {
    pub const fn new() -> Self {
        Self
    }
}

/// Bring-up PRNG when RDRAND is missing (QEMU TCG). Not for cryptography —
/// only so glibc `arc4random` / fontconfig hashing do not SIGABRT on EAGAIN.
static SOFT_STATE: AtomicU64 = AtomicU64::new(0);

fn soft_word() -> u64 {
    // SplitMix64 over a TSC-seeded state. First call mixes rdtsc; later calls
    // advance the atomic. ponytail: replace with a real entropy pool if/when
    // we need cryptographic getrandom.
    let mut s = SOFT_STATE.load(Ordering::Relaxed);
    if s == 0 {
        #[cfg(target_arch = "x86_64")]
        {
            s = unsafe { core::arch::x86_64::_rdtsc() } ^ 0x9E37_79B9_7F4A_7C15;
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            s = 0xA5A5_5A5A_C3C3_3C3C;
        }
        if s == 0 {
            s = 1;
        }
    }
    s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    SOFT_STATE.store(s, Ordering::Relaxed);
    let mut z = s;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Fill `buf` with random bytes. Prefer RDRAND; fall back to a TSC-seeded
/// SplitMix64 when hardware CSPRNG is unavailable (common under QEMU TCG).
pub(crate) fn fill(buf: &mut [u8]) -> SchemeResult<usize> {
    let mut written = 0;
    while written < buf.len() {
        #[cfg(target_arch = "x86_64")]
        let word = crate::arch::x86_64::cpu_features::hardware_random().unwrap_or_else(soft_word);
        #[cfg(not(target_arch = "x86_64"))]
        let word = soft_word();

        let bytes = word.to_ne_bytes();
        let n = (buf.len() - written).min(bytes.len());
        buf[written..written + n].copy_from_slice(&bytes[..n]);
        written += n;
    }
    Ok(written)
}

impl Scheme for RandScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        Ok(0)
    }

    fn read(&self, _id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        fill(buf)
    }

    fn write(&self, _id: usize, buf: &[u8]) -> SchemeResult<usize> {
        // Like Linux random devices, accepting writes does not credit entropy.
        Ok(buf.len())
    }

    fn close(&self, _id: usize) -> SchemeResult<()> {
        Ok(())
    }
}
