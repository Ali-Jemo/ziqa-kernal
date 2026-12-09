use core::sync::atomic::{AtomicU64, Ordering};

use spin::Mutex;

use crate::scheme::{Scheme, SchemeResult};

pub struct RandScheme;

impl RandScheme {
    pub const fn new() -> Self {
        Self
    }
}

/// Entropy pool for the software fallback when RDRAND is missing (QEMU TCG).
///
/// The pool mixes every available non-ideal source (TSC, timer ticks, call
/// counter, RDRAND words when present) and a ChaCha20 block generator
/// whitens it. The entropy sources are still weak/observable, so this is not
/// a cryptographic RNG against an attacker who can read the TSC history;
/// it only guarantees that outputs cannot be inverted back to the state
/// (SplitMix64 is trivially invertible) and that repeated calls never repeat.
struct Pool {
    key: [u32; 8],
    nonce: [u32; 2],
    counter: AtomicU64,
    calls: AtomicU64,
}

impl Pool {
    const fn new() -> Self {
        Self {
            key: [0; 8],
            nonce: [0; 2],
            counter: AtomicU64::new(0),
            calls: AtomicU64::new(0),
        }
    }

    /// Fold `v` into the key. Runs once per call; cheap mix, not a hash.
    fn stir(&mut self, v: u64) {
        for (i, word) in v.to_le_bytes().chunks(4).enumerate() {
            let w = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            let idx = (i + (v & 7) as usize) & 7;
            self.key[idx] = self.key[idx].rotate_left(13) ^ w;
        }
    }

    fn seed(&mut self) {
        let mut v = 0x9E37_79B9_7F4A_7C15u64;
        #[cfg(target_arch = "x86_64")]
        {
            v ^= unsafe { core::arch::x86_64::_rdtsc() };
        }
        v ^= crate::timer::uptime_ticks().rotate_left(32);
        v ^= self.calls.fetch_add(1, Ordering::Relaxed).wrapping_mul(0xA24B_AED4_963E_E407);
        #[cfg(target_arch = "x86_64")]
        if let Some(hw) = crate::arch::x86_64::cpu_features::hardware_random() {
            v ^= hw;
        }
        self.stir(v);
        self.stir(v.rotate_left(17) ^ 0xD1B5_4A32_D192_ED03);
        self.nonce[0] = self.nonce[0].wrapping_add(v as u32);
        self.nonce[1] ^= (v >> 32) as u32;
    }

    /// One 64-byte ChaCha20 block of output.
    fn block(&mut self) -> [u8; 64] {
        const SIGMA: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];
        let ctr = self.counter.fetch_add(1, Ordering::Relaxed) as u32;
        let mut s = [0u32; 16];
        s[..4].copy_from_slice(&SIGMA);
        s[4..12].copy_from_slice(&self.key);
        s[12] = ctr;
        s[13] = self.nonce[0];
        s[14] = self.nonce[1];
        s[15] = 0;
        let mut x = s;
        for _ in 0..10 {
            // column rounds
            quarter(&mut x, 0, 4, 8, 12);
            quarter(&mut x, 1, 5, 9, 13);
            quarter(&mut x, 2, 6, 10, 14);
            quarter(&mut x, 3, 7, 11, 15);
            // diagonal rounds
            quarter(&mut x, 0, 5, 10, 15);
            quarter(&mut x, 1, 6, 11, 12);
            quarter(&mut x, 2, 7, 8, 13);
            quarter(&mut x, 3, 4, 9, 14);
        }
        let mut out = [0u8; 64];
        for i in 0..16 {
            out[i * 4..i * 4 + 4].copy_from_slice(&x[i].wrapping_add(s[i]).to_le_bytes());
        }
        out
    }
}

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

static POOL: Mutex<Pool> = Mutex::new(Pool::new());

fn soft_bytes(buf: &mut [u8]) {
    let mut pool = POOL.lock();
    pool.seed();
    for chunk in buf.chunks_mut(64) {
        let block = pool.block();
        chunk.copy_from_slice(&block[..chunk.len()]);
    }
}

/// Fill `buf` with random bytes: RDRAND words when the CPU has it, otherwise
/// the ChaCha20-whitened entropy pool (QEMU TCG has no RDRAND).
pub(crate) fn fill(buf: &mut [u8]) -> SchemeResult<usize> {
    let mut written = 0;
    while written < buf.len() {
        #[cfg(target_arch = "x86_64")]
        let word = match crate::arch::x86_64::cpu_features::hardware_random() {
            Some(w) => w,
            None => {
                let mut tmp = [0u8; 8];
                soft_bytes(&mut tmp);
                u64::from_ne_bytes(tmp)
            }
        };
        #[cfg(not(target_arch = "x86_64"))]
        let word = {
            let mut tmp = [0u8; 8];
            soft_bytes(&mut tmp);
            u64::from_ne_bytes(tmp)
        };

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

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn chacha20_matches_rfc8439_block_vector() {
        // RFC 8439 §2.3.2: key 00..1f, nonce 00 00 00 09 00 00 00 4a 00 00 00 00,
        // counter 1 → keystream starts 10 f1 e7 e4 d1 3b 59 15 50 0f dd 1f ….
        let mut pool = Pool::new();
        pool.key = [
            0x0302_0100, 0x0706_0504, 0x0b0a_0908, 0x0f0e_0d0c,
            0x1312_1110, 0x1716_1514, 0x1b1a_1918, 0x1f1e_1d1c,
        ];
        pool.nonce = [0x0900_0000, 0x4a00_0000];
        pool.counter.store(1, Ordering::Relaxed);
        let block = pool.block();
        let expected = [0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15, 0x50, 0x0f, 0xdd, 0x1f];
        assert_eq!(&block[..expected.len()], &expected);
    }

    #[test]
    fn stir_changes_output() {
        let mut a = Pool::new();
        a.key = [1, 2, 3, 4, 5, 6, 7, 8];
        let base = a.block();
        let mut b = Pool::new();
        b.key = [1, 2, 3, 4, 5, 6, 7, 8];
        b.stir(0xDEAD_BEEF);
        assert_ne!(base, b.block());
    }
}
