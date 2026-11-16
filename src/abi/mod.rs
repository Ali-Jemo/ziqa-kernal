pub mod handler;
/// ABI Plugin Architecture for ZiqaKernel
///
/// This is the key innovation: instead of hardcoding one ABI (Linux/Windows/etc),
/// the kernel defines a generic `AbiPlugin` trait. Each supported binary format
/// registers a plugin that knows how to:
///   1. Detect if a binary belongs to it (magic bytes)
///   2. Load the binary into memory
///   3. Handle syscalls from that binary
///
/// This lets ZiqaKernel run Linux ELF binaries, WASM modules, and future
/// native formats — all through the same unified interface.
pub mod linux;
pub mod redox;
pub mod syscall;
pub mod usercopy;
pub mod wasm;
pub mod ziqa;

use crate::process::Process;

/// Encode a child's recorded exit `code` into a `wait(2)` status word.
///
/// Linux's wait status is not a plain exit code: bits 8..15 hold the argument
/// passed to `exit(n)`, and children that die from a signal report
/// `(signo & 0x7f) | 0x80` in bits 0..7 instead, which is what `WIFSIGNALED`
/// and `WTERMSIG` decode. ZiqaKernel records a signal death in `code` as
/// `128 + signo` for signals sent via `kill(2)`, and as `-signo` when an
/// exception handler kills the faulting process; ordinary exits are `0..=255`.
///
/// Without this split every signal death looked like a normal exit, so a parent
/// could never observe `WIFSIGNALED` — `fork()`+`#DE`+`wait()` reported a plain
/// status instead of SIGFPE.
pub fn encode_wait_status(code: i64) -> i32 {
    use crate::process::signal::sig;
    // SIGKILL's historical `-1` marker (scheduler.rs) predates the negative
    // convention and does not mean SIGHUP: it means signal 9.
    if code == -1 {
        return sig::SIGKILL as i32 | 0x80;
    }
    // Exception-handler convention: negative payload means "killed by -code"
    // (SIGILL = -4, SIGFPE = -8, SIGSEGV = -11, in interrupts.rs).
    if code < 0 {
        let signo = ((-code) & 0x7f) as i32;
        return signo | 0x80;
    }
    // `128 + signo` is what kill(2) records (signal.rs `disposition_for`), so a
    // value in 128+1 ..= 128+MAX is a signal death, not an exit code. This does
    // make `exit(n)` for n in that window indistinguishable from a signal death;
    // bare exit codes there are vanishingly rare, whereas signal deaths must be
    // observable. Record negative payloads instead if that trade ever flips.
    if code > 128 && code <= 128 + sig::MAX as i64 {
        return (code - 128) as i32 | 0x80;
    }
    (code as i32 & 0xFF) << 8
}

/// Decode a status produced by [`encode_wait_status`]: `(exited, code, term_signal)`.
///
/// Mirrors `WIFEXITED`/`WEXITSTATUS`/`WIFSIGNALED`/`WTERMSIG` so the kernel's own
/// self-tests can assert the contract without duplicating the bit twiddling.
pub fn decode_wait_status(status: i32) -> (bool, i32, i32) {
    let low = status & 0x7f;
    if low == 0x7f {
        // Stopped: (signo << 8) | 0x7f. There is no Stopped state yet.
        (false, 0, (status >> 8) & 0xFF)
    } else if low != 0 {
        // Terminated by signal: low 7 bits are the signal number.
        (false, 0, low)
    } else {
        (true, (status >> 8) & 0xFF, 0)
    }
}

/// Result type for ABI operations
#[derive(Debug)]
pub enum AbiError {
    /// Binary format not recognized
    UnknownFormat,
    /// ELF/WASM parsing failed
    ParseError,
    /// Memory allocation failed during load
    OutOfMemory,
    /// Syscall number not implemented
    UnsupportedSyscall(u64),
    /// Permission denied by capability check
    PermissionDenied,
    /// Out of bounds access (e.g. block device or array bounds)
    OutOfBounds,
    /// Generic error with a static message
    Other(&'static str),
}

/// The core ABI Plugin trait
///
/// Any ABI implementation (Linux, WASM, etc) must implement this trait.
/// The kernel dispatches to the appropriate plugin based on the binary format.
pub trait AbiPlugin {
    /// Human-readable name of this ABI (e.g., "Linux x86_64 ELF")
    fn name(&self) -> &'static str;

    /// Which ABI kind this plugin handles
    fn kind(&self) -> crate::process::AbiKind;

    /// Check if this plugin can handle the given binary data
    /// by examining magic bytes (ELF: 0x7F 'E' 'L' 'F', WASM: 0x00 'a' 's' 'm')
    fn can_load(&self, binary: &[u8]) -> bool;

    /// Load a binary into a process, returning the configured Process
    fn load(&self, binary: &[u8], process: &mut Process) -> Result<(), AbiError>;

    /// Handle a syscall from a process running under this ABI
    ///
    /// # Arguments
    /// * `ctx` - The syscall context (number, arguments, process reference)
    ///
    /// # Returns
    /// The syscall return value (placed in RAX)
    fn handle_syscall(
        &self,
        handler: &dyn handler::SyscallHandler,
        ctx: &mut syscall::SyscallContext,
    ) -> Result<u64, AbiError>;
}

/// Maximum number of registered ABI plugins
const MAX_PLUGINS: usize = 8;

/// Registry that holds all loaded ABI plugins
pub struct AbiRegistry {
    /// Plugin slots: (kind, plugin reference)
    /// We use function pointers to static plugin instances since we're in no_std
    plugins: [Option<&'static dyn AbiPlugin>; MAX_PLUGINS],
    count: usize,
}

impl AbiRegistry {
    pub const fn new() -> Self {
        const NONE: Option<&'static dyn AbiPlugin> = None;
        Self {
            plugins: [NONE; MAX_PLUGINS],
            count: 0,
        }
    }

    /// Register a new ABI plugin
    pub fn register(&mut self, plugin: &'static dyn AbiPlugin) -> Result<(), AbiError> {
        if self.count >= MAX_PLUGINS {
            return Err(AbiError::Other("ABI registry full"));
        }
        for slot in self.plugins.iter_mut() {
            if slot.is_none() {
                *slot = Some(plugin);
                self.count += 1;
                return Ok(());
            }
        }
        Err(AbiError::Other("ABI registry full"))
    }

    /// Detect which ABI plugin can handle a binary blob
    pub fn detect(&self, binary: &[u8]) -> Option<&'static dyn AbiPlugin> {
        for slot in self.plugins.iter() {
            if let Some(plugin) = slot {
                if plugin.can_load(binary) {
                    return Some(*plugin);
                }
            }
        }
        None
    }

    /// Look up the plugin for a specific ABI kind
    pub fn get(&self, kind: crate::process::AbiKind) -> Option<&'static dyn AbiPlugin> {
        for slot in self.plugins.iter() {
            if let Some(plugin) = slot {
                if plugin.kind() == kind {
                    return Some(*plugin);
                }
            }
        }
        None
    }

    /// How many plugins are registered
    pub fn count(&self) -> usize {
        self.count
    }
}
