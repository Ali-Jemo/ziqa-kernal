/// POSIX-style signal subsystem for ZiqaKernel
///
/// Supports 32 standard signals (SIGKILL, SIGTERM, SIGCHLD, etc.)
/// Each process has a pending bitmask and a per-signal handler table.

/// Standard signal numbers (POSIX subset)
pub mod sig {
    pub const SIGHUP: u8 = 1;
    pub const SIGINT: u8 = 2;
    pub const SIGQUIT: u8 = 3;
    pub const SIGILL: u8 = 4;
    pub const SIGTRAP: u8 = 5;
    pub const SIGABRT: u8 = 6;
    pub const SIGBUS: u8 = 7;
    pub const SIGFPE: u8 = 8;
    pub const SIGKILL: u8 = 9;
    pub const SIGUSR1: u8 = 10;
    pub const SIGSEGV: u8 = 11;
    pub const SIGUSR2: u8 = 12;
    pub const SIGPIPE: u8 = 13;
    pub const SIGALRM: u8 = 14;
    pub const SIGTERM: u8 = 15;
    pub const SIGCHLD: u8 = 17;
    pub const SIGCONT: u8 = 18;
    pub const SIGSTOP: u8 = 19;
    pub const SIGTSTP: u8 = 20;
    pub const SIGTTIN: u8 = 21;
    pub const SIGTTOU: u8 = 22;
    pub const SIGWINCH: u8 = 28;
    pub const MAX: u8 = 32;
}

/// What to do when a signal is delivered
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SignalAction {
    /// Default kernel action (terminate, ignore, stop, etc.)
    Default,
    /// Ignore the signal
    Ignore,
    /// User-space handler at this virtual address
    Handler(u64),
}

/// Per-process signal state
pub struct SignalState {
    /// Bitmask of pending signals (bit N = signal N+1 is pending)
    pub pending: u32,
    /// Bitmask of blocked signals (signal mask)
    pub blocked: u32,
    /// Mask installed while a handler runs (POSIX `sa_mask`), restored by
    /// `rt_sigreturn`. 4 bytes hold the 32 signal bits this kernel supports.
    pub saved_mask: u32,
    /// Per-signal action table
    pub actions: [SignalAction; sig::MAX as usize],
    /// Pending signal number to deliver (when scheduled)
    pub pending_signal: u8,
    /// Signal handler address
    pub handler_addr: u64,
    /// `sa_restorer` per signal, indexed like `actions`. x86_64 Linux requires
    /// an explicit restorer because it has no kernel-authored signal
    /// trampoline (`SA_RESTORER`); without one the handler's `ret` would jump
    /// to whatever was on the stack.
    pub restorers: [u64; sig::MAX as usize],
    /// Per-signal `sa_mask`, applied for the duration of the handler.
    pub handler_masks: [u32; sig::MAX as usize],
    /// SA_ONSTACK per signal: run the handler on sigaltstack.
    pub onstack: [bool; sig::MAX as usize],
    pub altstack_ss_sp: u64,
    pub altstack_ss_size: u64,
    pub altstack_ss_flags: i32,
    /// True while a handler is running on the alternate stack (prevents
    /// unbounded re-entry onto it, as POSIX requires).
    pub on_altstack: bool,
}

impl SignalState {
    pub const fn new() -> Self {
        Self {
            pending: 0,
            blocked: 0,
            actions: [SignalAction::Default; sig::MAX as usize],
            pending_signal: 0,
            handler_addr: 0,
            saved_mask: 0,
            restorers: [0; sig::MAX as usize],
            handler_masks: [0; sig::MAX as usize],
            onstack: [false; sig::MAX as usize],
            altstack_ss_sp: 0,
            altstack_ss_size: 0,
            altstack_ss_flags: 2, // SS_DISABLE
            on_altstack: false,
        }
    }

    /// Send signal `signum` to this process (sets pending bit)
    pub fn send(&mut self, signum: u8) -> bool {
        if signum == 0 || signum > sig::MAX {
            return false;
        }
        self.pending |= 1 << (signum - 1);
        true
    }

    /// Returns true if there are unblocked pending signals
    pub fn has_pending(&self) -> bool {
        (self.pending & !self.blocked) != 0
    }

    /// Dequeue the highest-priority unblocked pending signal.
    /// Returns the signal number (1-based) or 0 if none.
    pub fn dequeue(&mut self) -> u8 {
        let deliverable = self.pending & !self.blocked;
        if deliverable == 0 {
            return 0;
        }
        // Find lowest set bit (lowest signal number first)
        let bit = deliverable.trailing_zeros() as u8;
        self.pending &= !(1 << bit);
        bit + 1
    }

    /// Set the action for a signal
    pub fn set_action(&mut self, signum: u8, action: SignalAction) -> bool {
        if signum == 0 || signum > sig::MAX {
            return false;
        }
        // SIGKILL and SIGSTOP cannot be caught or ignored
        if signum == sig::SIGKILL || signum == sig::SIGSTOP {
            return false;
        }
        self.actions[(signum - 1) as usize] = action;
        true
    }

    /// Get the action for a signal
    pub fn get_action(&self, signum: u8) -> SignalAction {
        if signum == 0 || signum > sig::MAX {
            return SignalAction::Default;
        }
        self.actions[(signum - 1) as usize]
    }
}

/// Determine the default action for a signal (for kernel-side delivery)
pub fn default_action(signum: u8) -> DefaultDisposition {
    match signum {
        sig::SIGCHLD | sig::SIGCONT | sig::SIGWINCH => DefaultDisposition::Ignore,
        sig::SIGSTOP | sig::SIGTSTP | sig::SIGTTIN | sig::SIGTTOU => DefaultDisposition::Stop,
        sig::SIGKILL
        | sig::SIGTERM
        | sig::SIGHUP
        | sig::SIGINT
        | sig::SIGQUIT
        | sig::SIGPIPE
        | sig::SIGALRM
        | sig::SIGUSR1
        | sig::SIGUSR2 => DefaultDisposition::Terminate,
        sig::SIGSEGV | sig::SIGBUS | sig::SIGFPE | sig::SIGILL | sig::SIGTRAP | sig::SIGABRT => {
            DefaultDisposition::CoreDump
        }
        _ => DefaultDisposition::Terminate,
    }
}

/// Default disposition for signals
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultDisposition {
    Terminate,
    CoreDump,
    Ignore,
    Stop,
}

/// What the kernel should do with a signal that has just been queued.
///
/// This is the kernel-side half of signal handling: it is applied as soon as the
/// signal is sent, so `kill(2)` and terminal-generated signals (Ctrl-C) have an
/// immediate, observable effect. User-space handlers are still queued for
/// delivery rather than run, because frame delivery is not implemented yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalDisposition {
    /// Signal is blocked: keep it pending until the mask is changed.
    Defer,
    /// Discard it (SIG_IGN, or a default that ignores).
    Ignore,
    /// Terminate the process; the payload is the exit status to record.
    Terminate(i64),
    /// Stop the process (modeled as Blocked; there is no Stopped state yet).
    Stop,
    /// A user handler is installed: keep it pending for frame delivery.
    Handler(u64),
}

/// Decide what `signum` should do for `state`, without mutating anything.
///
/// The exit status for a terminating signal follows the shell convention of
/// `128 + signo`, so a parent sees a non-zero status for a signal death.
pub fn disposition_for(state: &SignalState, signum: u8) -> SignalDisposition {
    if signum == 0 || signum > sig::MAX {
        return SignalDisposition::Ignore;
    }
    if state.blocked & (1 << (signum - 1)) != 0 {
        return SignalDisposition::Defer;
    }
    match state.get_action(signum) {
        SignalAction::Ignore => SignalDisposition::Ignore,
        SignalAction::Handler(addr) => SignalDisposition::Handler(addr),
        SignalAction::Default => match default_action(signum) {
            DefaultDisposition::Ignore => SignalDisposition::Ignore,
            DefaultDisposition::Stop => SignalDisposition::Stop,
            DefaultDisposition::Terminate | DefaultDisposition::CoreDump => {
                SignalDisposition::Terminate(128 + signum as i64)
            }
        },
    }
}

/// x86_64 Signal frame layout (Linux-compatible)
///
/// When a signal is delivered, the kernel:
/// 1. Pushes a sigframe onto the user stack
/// 2. Modifies the process CPU state to jump to the handler
/// 3. Sets sigreturn as the return address
#[repr(C, packed)]
pub struct SignalFrame {
    /// Return address (points to sigreturn code)
    pub return_ip: u64,
    /// Signal number
    pub signal: u64,
    /// CPU state (restored by sigreturn)
    pub cpu_state: super::CpuState,
}

impl SignalFrame {
    /// `restorer` becomes the handler's return address: x86_64 Linux has no
    /// kernel-authored signal trampoline, so userspace supplies one via
    /// `sa_restorer` + `SA_RESTORER`. Leaving this 0 made every handler `ret`
    /// to address 0.
    pub const fn new(signal: u8, cpu: &super::CpuState, restorer: u64) -> Self {
        Self {
            return_ip: restorer,
            signal: signal as u64,
            cpu_state: *cpu,
        }
    }
}

/// Push a `SignalFrame` below the current user RSP and redirect the process
/// into `handler` (a userspace trampoline that ends in `rt_sigreturn`).
///
/// The interrupted state is preserved inside the frame, so `sigreturn`
/// restores registers *and* RSP exactly. Returns false if the frame cannot be
/// written (bad stack VMA); the caller then drops the signal rather than
/// redirecting into a corridor with no valid frame.
fn install_signal_frame(p: &mut super::Process, sig: u8, handler: u64) -> bool {
    let size = core::mem::size_of::<SignalFrame>() as u64;
    // SA_ONSTACK: switch to sigaltstack when one is installed and we are not
    // already running on it. The frame and handler then live on the alt stack,
    // so a handler can still run after a stack overflow clobbered the main one.
    let use_alt = p.signals.onstack[(sig - 1) as usize]
        && !p.signals.on_altstack
        && p.signals.altstack_ss_flags == 0
        && p.signals.altstack_ss_sp != 0
        && p.signals.altstack_ss_size >= size + 32;
    let rsp = if use_alt {
        p.signals.on_altstack = true;
        p.signals.altstack_ss_sp + p.signals.altstack_ss_size
    } else {
        p.cpu_state.rsp
    };
    // Only require the frame itself to fit above the mapped stack base; RSP
    // normally starts exactly at the top of the stack, so a fixed page of
    // headroom would reject the very first delivery.
    if !use_alt {
        let stack_base = p
            .vmas
            .iter()
            .filter(|v| v.flags.writable && rsp >= v.start.as_u64() && rsp <= v.end.as_u64())
            .map(|v| v.start.as_u64())
            .max();
        let floor = match stack_base {
            Some(base) => base.max(4096),
            None => 4096,
        };
        if rsp < floor + size + 32 {
            return false;
        }
    }

    let restorer = p.signals.restorers[(sig - 1) as usize];
    let frame = SignalFrame::new(sig, &p.cpu_state, restorer);
    let bytes = unsafe {
        core::slice::from_raw_parts(&frame as *const SignalFrame as *const u8, size as usize)
    };
    // The handler is entered as if `call`ed: [rsp]=restorer is its return
    // address, so RSP must be 8 mod 16 at entry (SysV post-call state). A
    // 16-aligned RSP makes every `push rbp` leave RBP 8-off and the first
    // `movaps [rbp-X]` spill #GPs (observed in Hyprland's CrashReporter).
    let new_rsp = ((rsp - size) & !0xF) - 8;
    if crate::memory::copy_to_user(new_rsp, bytes).is_err() {
        return false;
    }

    // RSP→frame for sigreturn, RDI=signum for the trampoline/dispatch.
    p.cpu_state.rsp = new_rsp;
    p.cpu_state.rdi = sig as u64;
    // POSIX: the handler runs with `sa_mask` plus its own signal blocked, so a
    // signal raised inside the handler cannot re-enter it. `rt_sigreturn`
    // restores the previous mask from `saved_mask`.
    p.signals.saved_mask = p.signals.blocked;
    let own = 1u32 << (sig - 1);
    p.signals.blocked |= own | p.signals.handler_masks[(sig - 1) as usize];
    p.cpu_state.rip = handler;
    p.signals.pending_signal = sig;
    p.signals.handler_addr = handler;
    true
}

/// Deliver at most one pending catchable signal to `p`.
///
/// Must be called with the process lock held (it rewrites `cpu_state`), on the
/// path back to Ring 3. Default/ignore dispositions are left to
/// [`crate::process::scheduler::GlobalProcessTable::send_signal`], which applies
/// them at send time.
pub fn deliver_pending(p: &mut super::Process) -> bool {
    let sig = p.signals.dequeue();
    if sig == 0 {
        return false;
    }
    match p.signals.get_action(sig) {
        SignalAction::Handler(handler) => install_signal_frame(p, sig, handler),
        SignalAction::Default | SignalAction::Ignore => false,
    }
}

/// Returns true if the signal was delivered (context modified)
pub fn deliver_signal_to_user(pid: super::Pid) -> bool {
    let result = crate::process::scheduler::with_process_mut(pid, |p| deliver_pending(p));
    result.unwrap_or(false)
}
