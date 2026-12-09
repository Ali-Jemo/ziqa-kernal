//! x86 CMOS RTC (ports 0x70/0x71) — wall-clock time for REALTIME clocks.
//! Reads are on-demand; QEMU and real hardware both expose the RTC here.
//! Time is UTC; no timezone database exists in-kernel.

#[cfg(target_os = "none")]
use x86_64::instructions::port::Port;

#[cfg(target_os = "none")]
fn cmos_read(reg: u8) -> u8 {
    let mut addr: Port<u8> = Port::new(0x70);
    let mut data: Port<u8> = Port::new(0x71);
    unsafe {
        addr.write(reg | 0x80); // set NMI disable bit while selecting
        data.read()
    }
}

#[cfg(target_os = "none")]
fn bcd_to_bin(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 0x0F)
}

/// Seconds since Unix epoch, UTC. Returns 0 on implausible reads.
pub fn now_epoch_secs() -> u64 {
    #[cfg(not(target_os = "none"))]
    {
        // Host `cargo test` links this crate as a normal Linux process.
        // `in`/`out` to the CMOS ports are privileged and SIGSEGV there.
        return 0;
    }
    #[cfg(target_os = "none")]
    {
        now_epoch_secs_hw()
    }
}

#[cfg(target_os = "none")]
fn now_epoch_secs_hw() -> u64 {
    // Wait out the update-in-progress window (status A bit 7).
    for _ in 0..100_000 {
        if cmos_read(0x0A) & 0x80 == 0 {
            break;
        }
        core::hint::spin_loop();
    }

    let status_b = cmos_read(0x0B);
    let binary_mode = status_b & 0x04 != 0;
    let conv = |v: u8| if binary_mode { v } else { bcd_to_bin(v) };

    let sec = conv(cmos_read(0x00)) as u64;
    let min = conv(cmos_read(0x02)) as u64;
    let hour = conv(cmos_read(0x04)) as u64;
    let day = conv(cmos_read(0x07)) as u64;
    let month = conv(cmos_read(0x08)) as u64;
    let mut year = conv(cmos_read(0x09)) as u64;
    // Century register (0x32) exists on most PCs; absent reads as garbage,
    // so sanity-check before trusting it.
    let century = conv(cmos_read(0x32));
    year += if (1970..2100).contains(&(century as u64 * 100 + year)) {
        century as u64 * 100
    } else {
        2000
    };

    // 12-hour mode: status B bit 1 clear means 12hr; bit 5 of hour = PM.
    let hour = if status_b & 0x02 == 0 {
        let h = cmos_read(0x04);
        let h12 = conv(h & 0x7F) as u64 % 12;
        if h & 0x80 != 0 { h12 + 12 } else { h12 }
    } else {
        hour
    };

    if !(1..=12).contains(&month) || day == 0 || day > 31 || hour > 23 || min > 59 || sec > 59 {
        return 0;
    }

    // days_from_civil (Howard Hinnant)
    let y = if month <= 2 {
        year.saturating_sub(1)
    } else {
        year
    };
    let era = y / 400; // year is u64; pre-1970 RTC reads are implausible
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;

    days * 86_400 + hour * 3600 + min * 60 + sec
}
