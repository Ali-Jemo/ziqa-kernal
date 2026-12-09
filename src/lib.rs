#![no_std]
#![feature(abi_x86_interrupt)]

extern crate alloc;
pub mod abi;
pub mod arch;
pub mod boot_screen;
pub mod capability;
pub mod common;
pub mod drivers;
pub mod event;
pub mod fs;
pub mod scheme;
pub mod sound;

pub mod bench_fork;
pub mod bench_tlb;
#[cfg(feature = "shell")]
pub mod edit;
pub mod init;
pub mod io;
pub mod ipc;
pub mod klog;
pub mod memory;
pub mod process;
pub mod sync;
pub mod timer;
pub mod tracepoints;
pub mod worker_pool;
pub mod rlimit;

#[cfg(feature = "games")]
pub mod doom;
#[cfg(feature = "ebpf")]
pub mod ebpf;
#[cfg(feature = "net")]
pub mod net;
#[cfg(feature = "shell")]
pub mod shell;
#[cfg(feature = "games")]
pub mod tetris;
pub mod userspace;
#[cfg(feature = "wayland")]
pub mod wayland;
#[cfg(feature = "you-shell-checkpoint")]
pub mod you_shell_checkpoint;
#[cfg(feature = "zig-hotpaths")]
pub mod zig_ffi;
#[cfg(feature = "zig-hotpaths")]
pub mod zig_kernel_ops;

// tests always available but some test bodies may be cfg-gated
pub mod tests;
pub mod tests_fix;
pub mod tests_fixed;
pub mod tests_mem;
#[cfg(feature = "net")]
pub mod tests_net;
pub mod tests_sched;
pub mod tests_security;
pub mod tests_devices;

#[cfg(feature = "fault-injection")]
pub mod fault_injection;
#[cfg(feature = "soak")]
pub mod soak;

pub use init::{init, init_abi_registry};

// Store boot info for later use
pub static BOOT_INFO: spin::Mutex<Option<&'static bootloader::BootInfo>> = spin::Mutex::new(None);
