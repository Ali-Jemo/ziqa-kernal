//! Ziqa-native input reader for `ziqa-bga-direct` feature.
//! Reads packed `orbclient::Event` from the `input:` scheme or `/scheme/input/consumer`.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::FromRawFd;

use libredox::flag::{O_NONBLOCK, O_RDONLY};
use log::warn;
use syscall;

#[cfg(feature = "ziqa-bga-direct")]
pub struct ZiqaInput {
    file: Option<File>,
    blocking_file: Option<File>,
    tsc_file: Option<File>,
    warned: bool,
    last_queued_tsc: u64,
}

#[cfg(feature = "ziqa-bga-direct")]
impl ZiqaInput {
    pub fn open() -> Self {
        let file = Self::open_path("input:", true);
        let blocking_file = Self::open_path("input:", false);
        let tsc_file = Self::open_path("input:tsc", true);

        let warned = file.is_none() && blocking_file.is_none() && tsc_file.is_none();
        if warned {
            warn!("ziqa input disabled: input: and /scheme/input/consumer unavailable");
        } else {
            let mut parts = Vec::new();
            if file.is_some() {
                parts.push("non-blocking");
            }
            if blocking_file.is_some() {
                parts.push("blocking");
            }
            if tsc_file.is_some() {
                parts.push("tsc");
            }
            println!("ziqa input opened ({}) input:", parts.join(" + "));
        }

        Self {
            file,
            blocking_file,
            tsc_file,
            warned,
            last_queued_tsc: 0,
        }
    }

    fn open_path(path: &str, nonblock: bool) -> Option<File> {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        if nonblock {
            opts.custom_flags(O_NONBLOCK as i32);
        }
        if let Ok(file) = opts.open(path) {
            return Some(file);
        }

        let flags = if nonblock {
            (O_RDONLY | O_NONBLOCK) as usize
        } else {
            O_RDONLY as usize
        };
        if let Ok(fd) = unsafe { syscall::openat(usize::MAX, path, flags, 0) } {
            return Some(unsafe { File::from_raw_fd(fd as _) });
        }

        match libredox::call::open(path, flags as i32, 0) {
            Ok(fd) => Some(unsafe { File::from_raw_fd(fd as _) }),
            Err(_) => None,
        }
    }

    pub fn read_events(&mut self, events: &mut [orbclient::Event]) -> usize {
        let Some(file) = self.file.as_mut() else {
            self.warned = true;
            return 0;
        };

        let event_size = std::mem::size_of::<orbclient::Event>();
        let byte_len = events.len() * event_size;
        let buf = unsafe {
            std::slice::from_raw_parts_mut(events.as_mut_ptr() as *mut u8, byte_len)
        };

        match file.read(buf) {
            Ok(n) => n / event_size,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => 0,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => 0,
            Err(err) if err.raw_os_error() == Some(11) => 0,
            Err(err) => {
                warn!("ziqa input read failed: {}", err);
                self.file = None;
                self.warned = true;
                0
            }
        }
    }

    pub fn wait_for_input(&mut self) -> Option<()> {
        let blocking_file = self.blocking_file.as_mut()?;
        let mut buf = [0u8; std::mem::size_of::<orbclient::Event>()];
        match blocking_file.read(&mut buf) {
            Ok(n) if n > 0 => Some(()),
            _ => None,
        }
    }

    pub fn get_last_queued_tsc(&mut self) -> u64 {
        if let Some(tsc_file) = self.tsc_file.as_mut() {
            let mut buf = [0u8; 8];
            if let Ok(8) = tsc_file.read(&mut buf) {
                self.last_queued_tsc = u64::from_ne_bytes(buf);
            }
        }
        self.last_queued_tsc
    }
}
