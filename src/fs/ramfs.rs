/// RamFS implementation for ZiqaKernel
///
/// Stores files in-memory using dynamic buffers.
extern crate alloc;
use crate::abi::AbiError;
use crate::fs::{File, FileType};
use alloc::vec::Vec;

pub struct RamFile {
    pub data: Vec<u8>,
}

impl RamFile {
    pub fn new() -> Self {
        Self { data: Vec::new() }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            data: bytes.to_vec(),
        }
    }
}

impl File for RamFile {
    fn read(&self, buf: &mut [u8], offset: usize) -> Result<usize, AbiError> {
        let size = self.data.len();
        if offset >= size {
            return Ok(0);
        }
        let available = size - offset;
        let to_copy = available.min(buf.len());
        buf[..to_copy].copy_from_slice(&self.data[offset..offset + to_copy]);
        Ok(to_copy)
    }

    fn write(&mut self, buf: &[u8], offset: usize) -> Result<usize, AbiError> {
        let end = offset.checked_add(buf.len()).ok_or(AbiError::OutOfBounds)?;
        if end > self.data.len() {
            // Bound growth to avoid OOM/panic on absurd offsets.
            if end > 64 * 1024 * 1024 {
                return Err(AbiError::OutOfBounds);
            }
            self.data.resize(end, 0);
        }
        self.data[offset..end].copy_from_slice(buf);
        Ok(buf.len())
    }

    fn file_type(&self) -> FileType {
        FileType::Regular
    }

    fn size(&self) -> usize {
        self.data.len()
    }

    fn truncate(&mut self, new_size: usize) -> Result<(), AbiError> {
        // Bound growth like write(): an absurd ftruncate must not OOM the
        // kernel heap. 64 MiB matches the write() ceiling.
        if new_size > 64 * 1024 * 1024 {
            return Err(AbiError::OutOfBounds);
        }
        self.data.resize(new_size, 0);
        Ok(())
    }
}
