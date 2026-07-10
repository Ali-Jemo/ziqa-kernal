#![no_std]
#![no_main]
//! hello_ziqa — first Ziqa-native userspace program.
//!
//! Proves:
//!   - Ziqa ELF loader (spawn_ziqa_elf_from_vec) works
//!   - ZiqaAbiPlugin dispatches Linux-compatible syscalls
//!   - User stack and entry point are set up correctly
//!   - Exit and cleanup work

use ziqa_sys::uapi;
extern crate ziqa_crt0;

/// Called by ziqa_crt0's `_start` entry point.
/// Returns the program exit code (0 = success).
#[unsafe(no_mangle)]
pub extern "C" fn main() -> i64 {
    // Write "hello from ziqa elf\n" to stderr via SYS_write.
    let msg = b"hello from ziqa elf\n";
    let ret: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") uapi::linux_compat::WRITE,
            in("rdi") 2u64,          // fd = stderr
            in("rsi") msg.as_ptr(),
            in("rdx") msg.len(),
            lateout("rax") ret,
            out("rcx") _,
            out("r11") _,
        );
    }
    match ret as i64 {
        n if (-4096..0).contains(&n) => n,  // negative = errno -> return as error code
        _ => 0,                              // success
    }
}
