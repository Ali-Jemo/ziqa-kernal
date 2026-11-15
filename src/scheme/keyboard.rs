use crate::abi::AbiError;
use crate::capability::ResourceKind;
use crate::scheme::{Scheme, SchemeResult};

pub struct KeyboardScheme;

impl KeyboardScheme {
    pub const fn new() -> Self {
        Self
    }

    /// Keystroke injection is a device-level operation: it feeds raw bytes into
    /// the shared input stream and can forge input to any process reading it.
    /// Matches the `irq:` scheme, which gates the same class of access.
    fn check_device_io() -> SchemeResult<()> {
        let has_cap = crate::process::scheduler::with_current_task(|proc| {
            proc.capabilities
                .has_permission(ResourceKind::DeviceIo, false, false)
        })
        .unwrap_or(false);

        if has_cap {
            Ok(())
        } else {
            Err(AbiError::PermissionDenied)
        }
    }
}

impl Scheme for KeyboardScheme {
    fn open(&self, _path: &str, _flags: usize) -> SchemeResult<usize> {
        Self::check_device_io()?;
        Ok(0)
    }

    fn read(&self, _id: usize, _buf: &mut [u8]) -> SchemeResult<usize> {
        Err(AbiError::Other("Not implemented"))
    }

    fn write(&self, _id: usize, buf: &[u8]) -> SchemeResult<usize> {
        // Re-check: an open handle can be inherited across fork/exec, so the
        // open-time check alone does not bind the writer to the grantee.
        Self::check_device_io()?;
        for &b in buf {
            crate::drivers::keyboard::push_raw_byte(b);
        }
        Ok(buf.len())
    }

    fn close(&self, _id: usize) -> SchemeResult<()> {
        Ok(())
    }
}
