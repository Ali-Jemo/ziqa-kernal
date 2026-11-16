use crate::scheme::{Scheme, SchemeResult};

pub struct RandScheme;

impl RandScheme {
    pub const fn new() -> Self {
        Self
    }
}

/// Fill as much as possible using the hardware CSPRNG. No software fallback is
/// safe without a securely seeded kernel random pool.
pub(crate) fn fill(buf: &mut [u8]) -> SchemeResult<usize> {
    let mut written = 0;
    while written < buf.len() {
        #[cfg(target_arch = "x86_64")]
        let word = crate::arch::x86_64::cpu_features::hardware_random();
        #[cfg(not(target_arch = "x86_64"))]
        let word: Option<u64> = None;

        let Some(word) = word else {
            return if written == 0 {
                Err(crate::abi::AbiError::Other(
                    "EAGAIN: hardware random unavailable",
                ))
            } else {
                Ok(written)
            };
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
