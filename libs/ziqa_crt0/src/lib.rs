#![no_std]
//! Ziqa-native CRT0 — userspace program startup.
//!
//! This crate provides `_start` (in assembly), which calls the user's
//! `main()` function and then exits cleanly.  Every Ziqa userspace
//! binary links against this crate.
//!
//! The user program must provide:
//! ```ignore
//! #[no_mangle]
//! pub extern "C" fn main() -> i64 { ... }
//! ```

/// Pull in the assembly `_start` entry point.
core::arch::global_asm!(include_str!("start.S"), options(att_syntax));

/// Default panic handler for Ziqa userspace programs.
/// Writes "PANIC: message\n" to stderr and exits with code -1.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let msg = b"PANIC: ";
    let _ = write_str(msg);
    if let Some(s) = info.message().as_str() {
        let _ = write_str(s.as_bytes());
    }
    let _ = write_str(b"\n");
    exit(-1);
}

/// Write bytes to stderr via SYS_write (Linux-compatible number 1).
fn write_str(buf: &[u8]) -> Result<(), i32> {
    let ret: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") 1u64,     // SYS_write
            in("rdi") 2u64,     // fd = stderr
            in("rsi") buf.as_ptr(),
            in("rdx") buf.len(),
            lateout("rax") ret,
            out("rcx") _,
            out("r11") _,
        );
    }
    let signed = ret as i64;
    if (-4096..0).contains(&signed) {
        Err((-signed) as i32)
    } else {
        Ok(())
    }
}

/// Exit the process with a status code via SYS_exit (Linux-compatible number 60).
fn exit(code: i32) -> ! {
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") 60u64,    // SYS_exit
            in("rdi") code as u64,
            options(noreturn)
        );
    }
}

// Ensure the crate provides the expected symbols for ELF loading.
// The kernel ELF loader needs _start as the entry point.
// (global_asm! above already provides _start.)
