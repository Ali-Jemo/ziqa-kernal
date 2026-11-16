//! Wayland wire framing.
//!
//! A message is an 8-byte header followed by a 4-byte-aligned payload:
//!
//! ```text
//! u32 object_id
//! u32 (size << 16) | opcode      // size includes the 8-byte header
//! payload...
//! ```
//!
//! File descriptors are not part of the payload; SCM_RIGHTS ancillary data
//! carries them in the same order as the messages that reference them.

use alloc::vec::Vec;

pub const HEADER_SIZE: usize = 8;

/// Parse one complete message. Returns `None` for an incomplete buffer so the
/// caller can wait for more bytes. Malformed headers are reported as
/// `Err(())` to let the server drop the connection instead of spinning.
pub fn parse(buf: &[u8]) -> Result<Option<(u32, u16, &[u8], usize)>, ()> {
    if buf.len() < HEADER_SIZE {
        return Ok(None);
    }
    let object = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    let word = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    let opcode = (word & 0xFFFF) as u16;
    let size = (word >> 16) as usize;
    if size < HEADER_SIZE || size & 3 != 0 {
        return Err(());
    }
    if buf.len() < size {
        return Ok(None);
    }
    Ok(Some((object, opcode, &buf[HEADER_SIZE..size], size)))
}

/// Payload reader. Every accessor returns `None` on truncation; callers treat
/// that as a malformed request rather than panicking on client input.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().ok()?);
        self.pos += 4;
        Some(v)
    }

    pub fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }

    pub fn fixed(&mut self) -> Option<i32> {
        self.i32()
    }

    /// String: u32 length including the trailing NUL, bytes, padding.
    pub fn string(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        if len == 0 {
            return Some(&[]);
        }
        let padded = (len + 3) & !3;
        if self.pos + padded > self.buf.len() {
            return None;
        }
        let end = self.pos + len - 1; // drop NUL
        let s = &self.buf[self.pos..end];
        self.pos += padded;
        Some(s)
    }

    /// Array: u32 byte length, bytes, padding.
    pub fn array(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let padded = (len + 3) & !3;
        if self.pos + padded > self.buf.len() {
            return None;
        }
        let a = &self.buf[self.pos..self.pos + len];
        self.pos += padded;
        Some(a)
    }

    pub fn skip(&mut self, n: usize) -> Option<()> {
        if self.pos + n > self.buf.len() {
            return None;
        }
        self.pos += n;
        Some(())
    }
}

/// Event writer.
pub struct Writer {
    buf: Vec<u8>,
    object: u32,
    opcode: u16,
}

impl Writer {
    pub fn new(object: u32, opcode: u16) -> Self {
        Self {
            buf: alloc::vec![0u8; HEADER_SIZE],
            object,
            opcode,
        }
    }

    pub fn u32(mut self, v: u32) -> Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(mut self, v: i32) -> Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn fixed(self, v: i32) -> Self {
        self.i32(v)
    }

    pub fn string(mut self, s: &[u8]) -> Self {
        let len = s.len() + 1;
        self.buf.extend_from_slice(&(len as u32).to_le_bytes());
        self.buf.extend_from_slice(s);
        self.buf.push(0);
        while self.buf.len() & 3 != 0 {
            self.buf.push(0);
        }
        self
    }

    pub fn array(mut self, a: &[u8]) -> Self {
        self.buf.extend_from_slice(&(a.len() as u32).to_le_bytes());
        self.buf.extend_from_slice(a);
        while self.buf.len() & 3 != 0 {
            self.buf.push(0);
        }
        self
    }

    pub fn finish(mut self) -> Vec<u8> {
        let size = self.buf.len();
        self.buf[0..4].copy_from_slice(&self.object.to_le_bytes());
        let word = ((size as u32) << 16) | self.opcode as u32;
        self.buf[4..8].copy_from_slice(&word.to_le_bytes());
        self.buf
    }
}
