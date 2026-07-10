//! Ziqa Native ABI Plugin for ZiqaKernel
//!
//! Handles syscalls from Ziqa-native ELF binaries (AbiKind::ZiqaNative).
//! All Ziqa-specific syscall numbers are handled directly in the core
//! `dispatch_syscall` function. This plugin handles Linux-compatible
//! syscall numbers (write, etc.) by delegating to the shared Linux ABI
//! handler modules.
//!
//! The plugin reuses the same ELF64 loader — the binary format is standard
//! x86_64 ELF.  Only the syscall dispatch differs from the Linux ABI plugin.

use crate::abi::{AbiError, AbiPlugin};
use crate::process::{AbiKind, Process};
use crate::abi::syscall::SyscallContext;

// ── Plugin struct ────────────────────────────────────────────────────────────

/// Ziqa Native ABI plugin.
pub struct ZiqaAbiPlugin;

/// Static instance for ABI registry registration.
pub static ZIQA_PLUGIN: ZiqaAbiPlugin = ZiqaAbiPlugin;

impl AbiPlugin for ZiqaAbiPlugin {
    fn name(&self) -> &'static str {
        "Ziqa Native ELF"
    }

    fn kind(&self) -> AbiKind {
        AbiKind::ZiqaNative
    }

    fn can_load(&self, binary: &[u8]) -> bool {
        // Standard ELF64 magic — same format as Linux/Redox ELF.
        // A Ziqa-native binary is distinguished by being spawned through
        // spawn_ziqa_elf_from_vec rather than by ELF header flags.
        binary.len() >= 4
            && binary[0] == 0x7F
            && binary[1] == b'E'
            && binary[2] == b'L'
            && binary[3] == b'F'
    }

    fn load(&self, binary: &[u8], process: &mut Process) -> Result<(), AbiError> {
        // Reuse the standard ELF64 loader — segments, BSS, stack, entry point.
        crate::abi::linux::elf_loader::load_elf(binary, process)
    }

    fn handle_syscall(
        &self,
        _handler: &dyn crate::abi::handler::SyscallHandler,
        ctx: &mut SyscallContext,
    ) -> Result<u64, AbiError> {
        // ── Diagnostic (one-shot per number) ──────────────────────────────
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static LOGGED: AtomicU64 = AtomicU64::new(0);
            let n = ctx.number;
            let bit = 1u64 << (n.min(63));
            if LOGGED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                crate::println!("[ZIQA_SYSCALL] PID {} number=0x{:x} args={:?}",
                    ctx.process.pid.0, n, &ctx.args[..3]);
            }
        }

        // ── Linux-compatible syscalls ─────────────────────────────────────
        // Delegate to the shared Linux handler modules for operations that
        // use the same syscall numbers on both ABIs (write, exit, etc.).
        //
        // Exit is handled in dispatch_syscall before reaching the plugin,
        // so it won't arrive here — but we keep it as a belt-and-suspenders
        // check in case the dispatch logic changes.

        if let Some(result) = crate::abi::linux::fs::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::memory::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::misc::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::process::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::time::handle(ctx) {
            return result;
        }
        if let Some(result) = crate::abi::linux::signal::handle(ctx) {
            return result;
        }
        #[cfg(feature = "net")]
        {
            if let Some(result) = crate::abi::linux::net::handle(ctx) {
                return result;
            }
        }
        #[cfg(feature = "ebpf")]
        {
            if let Some(result) = crate::abi::linux::ebpf::handle(ctx) {
                return result;
            }
        }

        // ── Unknown syscall ───────────────────────────────────────────────
        Err(AbiError::UnsupportedSyscall(ctx.number))
    }
}
