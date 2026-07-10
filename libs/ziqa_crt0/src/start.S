// Ziqa userspace CRT0 — _start entry point.
//
// The kernel's ELF loader sets RIP to _start and RSP to stack_top.
// Our job: call Rust main(), then exit cleanly with its return code.
//
// Calling convention (x86_64 System V):
//   RSP points to the stack (already set by kernel)
//   main() is extern "C" fn main() -> i64
//   RAX from main -> RDI for exit()

.text
.globl _start
.type _start, @function
_start:
    // Call Rust main() — the linker resolves this symbol
    call main

    // exit(return_code) via SYS_exit (Linux-compatible number 60)
    mov %rax, %rdi          // first arg = main's return value
    mov $60, %eax           // SYS_exit
    syscall

    // Should never reach here
    hlt
