extern crate alloc;
use crate::abi::AbiPlugin;
use crate::arch::{init_kthread_stack, kthread_trampoline};
use crate::memory::VirtAddr;
use crate::process::vma::Vma;
use crate::process::{AbiKind, Pid, Process, ProcessState, ProcessTable as PidAllocator};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::{Mutex, RwLock};

pub static KERNEL_CR3: AtomicU64 = AtomicU64::new(0);

/// The global process table, allowing concurrent access to different processes.
pub struct GlobalProcessTable {
    pub tasks: BTreeMap<Pid, Arc<Mutex<Process>>>,
}

impl GlobalProcessTable {
    pub const fn new() -> Self {
        Self {
            tasks: BTreeMap::new(),
        }
    }

    pub fn get(&self, pid: Pid) -> Option<Arc<Mutex<Process>>> {
        self.tasks.get(&pid).cloned()
    }
}

/// Per-switch scheduler tracing is extremely noisy (100 Hz timer) and can
/// serial-bind the machine. Enable with `--features sched-debug`.
#[cfg(feature = "sched-debug")]
macro_rules! sdbg {
    ($($arg:tt)*) => { crate::println!($($arg)*) };
}
#[cfg(not(feature = "sched-debug"))]
macro_rules! sdbg {
    ($($arg:tt)*) => {{
        // Compile-time no-op that still type-checks the format arguments.
        let _ = format_args!($($arg)*);
    }};
}

use alloc::collections::BTreeSet;
// ...
/// CFS-style vruntime charge for `elapsed_us` of runtime.
/// Priority 2 (default) charges ×1 — unchanged behavior; each level below
/// halves the charge (more urgent, stays ahead in the ready set), each
/// level above doubles it. Lower priority number = more urgent (see the
/// FUTEX_LOCK_PI boost in `abi/linux/mod.rs`, which decrements).
/// ponytail: ×2 steps over the 5 internal levels (0..=4); a real
/// nice→weight table belongs with a wired `sys_setpriority` (still a
/// stub). The `tick()` +1 charge is deliberately unweighted: it is a
/// liveness tie-break, not runtime accounting.
fn vruntime_charge(priority: u8, elapsed_us: u64) -> u64 {
    match priority {
        0 => elapsed_us / 4,
        1 => elapsed_us / 2,
        2 => elapsed_us,
        3 => elapsed_us.saturating_mul(2),
        _ => elapsed_us.saturating_mul(4),
    }
}

/// Ready queue for DWRR scheduler (CFS-style vruntime).
pub struct ReadySet {
    queues: BTreeSet<(u64, Pid)>,
}

impl ReadySet {
    pub const fn new() -> Self {
        Self {
            queues: BTreeSet::new(),
        }
    }

    pub fn push(&mut self, pid: Pid, vruntime: u64) {
        if self.queues.iter().any(|&(_, p)| p == pid) {
            return;
        }
        self.queues.insert((vruntime, pid));
    }

    pub fn pop_lowest(&mut self) -> Option<Pid> {
        self.queues.pop_first().map(|(_, pid)| pid)
    }

    /// Pop the lowest-vruntime entry with its vruntime, so a caller that
    /// cannot use the task can re-insert it instead of losing it.
    pub fn pop_lowest_entry(&mut self) -> Option<(u64, Pid)> {
        self.queues.pop_first()
    }

    /// Is `pid` currently runnable?
    pub fn contains(&self, pid: Pid) -> bool {
        self.queues.iter().any(|&(_, p)| p == pid)
    }

    /// Drop `pid` from the runqueue (task reaped before it was ever scheduled).
    pub fn remove(&mut self, pid: Pid) -> bool {
        match self.queues.iter().find(|&&(_, p)| p == pid).copied() {
            Some(entry) => self.queues.remove(&entry),
            None => false,
        }
    }

    pub fn len(&self) -> usize {
        self.queues.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queues.is_empty()
    }
}

#[cfg(test)]
mod ready_set_host_tests {
    use super::{ReadySet, vruntime_charge};
    use crate::process::Pid;

    #[test]
    fn pops_lowest_vruntime_first() {
        let mut rs = ReadySet::new();
        rs.push(Pid(3), 300);
        rs.push(Pid(1), 100);
        rs.push(Pid(2), 200);
        assert_eq!(rs.pop_lowest(), Some(Pid(1)));
        assert_eq!(rs.pop_lowest(), Some(Pid(2)));
        assert_eq!(rs.pop_lowest(), Some(Pid(3)));
        assert!(rs.is_empty());
    }
    #[test]
    fn vruntime_charge_weights_by_priority() {
        // Default priority: unchanged accounting.
        assert_eq!(vruntime_charge(2, 1000), 1000);
        // More urgent (lower number) charges less, less urgent charges more.
        assert_eq!(vruntime_charge(0, 1000), 250);
        assert_eq!(vruntime_charge(1, 1000), 500);
        assert_eq!(vruntime_charge(3, 1000), 2000);
        assert_eq!(vruntime_charge(4, 1000), 4000);
        // Saturating: huge elapsed must not wrap.
        assert_eq!(vruntime_charge(4, u64::MAX / 2), u64::MAX);
    }
}

#[derive(Debug, Clone, Copy)]
struct UiBoostStats {
    ui_picks: u64,
    budget_expired: u64,
    sum_wake_to_run_us: u64,
    max_wake_to_run_us: u64,
    total_picks: u64,
    starvation_prevented: u64,
}

impl UiBoostStats {
    const fn new() -> Self {
        Self {
            ui_picks: 0,
            budget_expired: 0,
            sum_wake_to_run_us: 0,
            max_wake_to_run_us: 0,
            total_picks: 0,
            starvation_prevented: 0,
        }
    }
}

/// The Scalable Scheduler for ZiqaKernel.
pub struct Scheduler {
    pub process_table: RwLock<GlobalProcessTable>,
    pub ready_queues: Mutex<ReadySet>,
    ticks: AtomicU64,
    pid_allocator: Mutex<PidAllocator>,
    pub ui_boost_pid: AtomicU64,
    pub total_ui_boosts: AtomicU64,
    last_ui_boost_stats: Mutex<UiBoostStats>,
}

impl Scheduler {
    pub const fn new() -> Self {
        Scheduler {
            process_table: RwLock::new(GlobalProcessTable::new()),
            ready_queues: Mutex::new(ReadySet::new()),
            ticks: AtomicU64::new(0),
            pid_allocator: Mutex::new(PidAllocator::new()),
            ui_boost_pid: AtomicU64::new(0),
            total_ui_boosts: AtomicU64::new(0),
            last_ui_boost_stats: Mutex::new(UiBoostStats::new()),
        }
    }

    pub fn current_pid(&self) -> Option<Pid> {
        crate::arch::current_pid()
    }

    pub fn set_current_pid(&self, pid: Option<Pid>) {
        crate::arch::set_current_pid(pid);
    }

    pub fn total_ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }

    pub fn spawn(&self, abi: AbiKind, entry: VirtAddr, stack: VirtAddr) -> Option<Pid> {
        let pid = self.pid_allocator.lock().alloc_pid();
        let mut proc = Process::new(pid, abi, entry, stack);
        proc.set_priority(0);

        let stack_size = 256 * 1024;
        let stack_start = stack.as_u64().checked_sub(stack_size as u64)?;
        proc.page_table_frame = Some(crate::memory::paging::create_process_page_table()?);
        proc.add_region(Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(stack_start),
            size: stack_size as usize,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        }));

        init_process_stack(&mut proc);

        let mut table = self.process_table.write();
        let proc_arc = Arc::new(Mutex::new(proc));
        table.tasks.insert(pid, proc_arc.clone());

        proc_arc.lock().schedule_ready();
        Some(pid)
    }

    pub fn spawn_kthread(&self, entry: fn(*const ()), arg: *const ()) -> Option<Pid> {
        let pid = self.pid_allocator.lock().alloc_pid();
        let trampoline = kthread_trampoline as *const () as u64;
        let mut proc = Process::new(
            pid,
            AbiKind::ZiqaNative,
            VirtAddr::new(trampoline),
            VirtAddr::new(0),
        );
        proc.set_priority(0);
        // Kthreads are ring-0; give them the standard userland capability set
        // (File/Memory/IpcChannel/ProcessCreate/Network, no DeviceIo) so the
        // capability-gated SHM attach path works for the kernel compositor and
        // demo clients — they never run unprivileged anyway.
        grant_user_caps(&mut proc);

        let kstack = alloc::vec![0u8; 131072];
        let top = kstack.as_ptr() as u64 + 131072;
        proc.kernel_stack = Some(kstack);
        proc.kernel_stack_top = top;
        #[cfg(target_arch = "x86_64")]
        {
            proc.cpu_state.cs = 0x8;
            proc.cpu_state.ss = 0x10;
            proc.cpu_state.rflags = 0x202;
        }
        #[cfg(target_arch = "aarch64")]
        {
            proc.cpu_state.spsr_el1 = 0x05;
        }
        #[cfg(target_arch = "riscv64")]
        {
            proc.cpu_state.sstatus = 0x100;
        }

        proc.page_table_frame = None;
        init_kthread_stack(&mut proc, entry as u64, arg as u64);

        let mut table = self.process_table.write();
        let proc_arc = Arc::new(Mutex::new(proc));
        table.tasks.insert(pid, proc_arc.clone());

        proc_arc.lock().schedule_ready();
        Some(pid)
    }

    /// Spawn a generic ELF into a dedicated address space.
    ///
    /// Delegates to [`Self::spawn_elf_with_args`] so *every* ELF process gets
    /// its own L4 page table and capability set. The previous implementation
    /// left `page_table_frame = None`, which mapped user pages into the shared
    /// `KERNEL_MAPPER` and let any process reach the kernel's address space.
    pub fn spawn_elf(&self, binary: &[u8]) -> Option<Pid> {
        self.spawn_elf_with_args(binary.to_vec(), Vec::new(), Vec::new())
    }
    pub fn spawn_elf_from_vec(&self, binary: Vec<u8>) -> Option<Pid> {
        self.spawn_elf_with_args(binary, Vec::new(), Vec::new())
    }

    /// Spawn an ELF with explicit argv/envp (Linux initial-stack layout).
    /// Grants the standard userland capability set; argv[0] defaults to
    /// "elf" when empty so musl/busybox always see argc >= 1.
    /// Preempt the currently running process from the timer interrupt.
    ///
    /// The process is put back on the ready queue *before* switching away;
    /// otherwise it is popped from the queue and never scheduled again.
    /// If the interrupted context still owns the process lock, skip this
    /// tick instead of spinning with interrupts disabled.
    pub fn preempt_current(&self) {
        static PREEMPT_DBG: AtomicU64 = AtomicU64::new(0);
        let n = PREEMPT_DBG.fetch_add(1, Ordering::Relaxed);
        if n < 20 {
            sdbg!("[PRE-DBG] preempt #{}", n);
        }
        let Some(pid) = self.current_pid() else {
            if n < 20 {
                sdbg!("[PRE-DBG] no current_pid");
            }
            return;
        };
        let Some(arc) = self.get_process(pid) else {
            if n < 20 {
                sdbg!("[PRE-DBG] pid={} not in table", pid.0);
            }
            return;
        };
        // try_lock first; if a preempted context owns the lock, fall back to
        // the lockless borrow (same idiom as schedule/fork/notify_exit). The
        // alternative — returning here — makes the current task unpreemptible
        // forever: every timer tick hits the same contended lock and no other
        // process ever runs again.
        let now_tick = self.ticks.load(Ordering::Relaxed);
        let vruntime = {
            let mut proc_guard = arc.try_lock();
            let proc: &mut Process = match proc_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&arc) },
            };
            if proc.state != ProcessState::Running {
                return;
            }
            // Minimum timeslice: a process dispatched fewer than QUANTUM_TICKS
            // ago has not yet run past its iretq/sysretq-to-userspace entry
            // window. Preempting it there strands it at the resume RIP forever
            // (observed: fork child frozen after first syscall, zero further
            // syscalls). 3 ticks ≈ 30 ms at 10 ms/tick — small enough to stay
            // responsive, large enough to guarantee forward progress.
            if now_tick.saturating_sub(proc.sched_tick_at_dispatch) < 3 {
                return;
            }
            proc.state = ProcessState::Ready;
            proc.vruntime
        };
        self.push_ready(pid, vruntime);
        self.schedule();
    }

    pub fn spawn_elf_with_args(
        &self,
        binary: Vec<u8>,
        argv: Vec<Vec<u8>>,
        envp: Vec<Vec<u8>>,
    ) -> Option<Pid> {
        let registry = crate::init_abi_registry();
        let plugin = registry.detect(&binary)?;
        let _ = &plugin;
        let pid = self.pid_allocator.lock().alloc_pid();
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7FFF_FFFF_000);
        let mut proc = Process::new(pid, plugin.kind(), entry, stack);
        proc.binary_data = binary; // move, no copy
        proc.argv = argv;
        proc.envp = envp;
        if proc.argv.is_empty() {
            proc.argv.push(alloc::vec::Vec::from(&b"elf"[..]));
        }
        grant_user_caps(&mut proc);

        let kstack = alloc::vec![0u8; 131072];
        let top = kstack.as_ptr() as u64 + 131072;
        proc.kernel_stack = Some(kstack);
        proc.kernel_stack_top = top;

        proc.page_table_frame = Some(crate::memory::paging::create_process_page_table()?);

        // Match execve: RLIMIT_STACK-sized VMA so large frames (fd tables) and
        // libc probes do not grow past a 256 KiB window.
        const SPAWN_STACK_SIZE: u64 = 8 * 1024 * 1024;
        let stack_start = stack.as_u64().saturating_sub(SPAWN_STACK_SIZE);
        let mut stack_vma = Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(stack_start),
            size: SPAWN_STACK_SIZE as usize,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        });
        // The main stack grows down on fault (up to RLIMIT_STACK), like Linux.
        stack_vma.grows_down = true;
        proc.add_region(stack_vma);

        // Temporarily take binary_data to avoid borrow conflict with &mut proc
        let binary = core::mem::take(&mut proc.binary_data);
        match plugin.load(&binary, &mut proc) {
            Ok(()) => {
                // Put the binary data back (Vec::default() is empty)
                proc.binary_data = binary;
                init_process_stack(&mut proc);
                proc.set_state_ready();
                let mut table = self.process_table.write();
                table.tasks.insert(pid, Arc::new(Mutex::new(proc)));
                self.push_ready(pid, 0);
                Some(pid)
            }
            Err(_) => None,
        }
    }
    pub fn spawn_redox_elf(&self, binary: &[u8]) -> Option<Pid> {
        let plugin = &crate::abi::redox::REDOX_PLUGIN;
        let pid = self.pid_allocator.lock().alloc_pid();
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7FFF_FFFF_000);
        let mut proc = Process::new(pid, AbiKind::RedoxElf, entry, stack);
        proc.binary_data = binary.to_vec();

        let kstack = alloc::vec![0u8; 131072];
        let top = kstack.as_ptr() as u64 + 131072;
        proc.kernel_stack = Some(kstack);
        proc.kernel_stack_top = top;

        proc.page_table_frame = Some(crate::memory::paging::create_process_page_table()?);

        let stack_size = 256 * 1024;
        let stack_start = stack.as_u64().checked_sub(stack_size as u64).unwrap_or(0);
        proc.add_region(Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(stack_start),
            size: stack_size as usize,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        }));

        match plugin.load(binary, &mut proc) {
            Ok(()) => {
                init_process_stack(&mut proc);
                proc.set_state_ready();
                let mut table = self.process_table.write();
                table.tasks.insert(pid, Arc::new(Mutex::new(proc)));
                self.push_ready(pid, 0);
                Some(pid)
            }
            Err(_) => None,
        }
    }

    pub fn spawn_redox_elf_from_vec(&self, binary: Vec<u8>) -> Option<Pid> {
        let plugin = &crate::abi::redox::REDOX_PLUGIN;
        let pid = self.pid_allocator.lock().alloc_pid();
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7FFF_FFFF_000);
        let mut proc = Process::new(pid, AbiKind::RedoxElf, entry, stack);
        proc.binary_data = binary; // move, no copy
        proc.argv.push(alloc::vec::Vec::from(&b"orbital"[..]));
        proc.argv.push(alloc::vec::Vec::from(&b"/bin/launcher"[..]));
        proc.envp.push(alloc::vec::Vec::from(&b"VT=1"[..]));

        let kstack = alloc::vec![0u8; 131072];
        let top = kstack.as_ptr() as u64 + 131072;
        proc.kernel_stack = Some(kstack);
        proc.kernel_stack_top = top;

        if let Some(frame) = crate::memory::paging::create_process_page_table() {
            proc.page_table_frame = Some(frame);
            crate::println!(
                "[PTABLE] RedoxElf {} page_table_frame=Some({:#x})",
                proc.argv
                    .first()
                    .map(|a| core::str::from_utf8(a).unwrap_or("?"))
                    .unwrap_or("?"),
                frame.start_address().as_u64()
            );
        } else {
            // Never silently run a RedoxElf on the shared kernel page table:
            // its ELF would be mapped into kernel low-memory and collide.
            crate::println!(
                "[PTABLE] REFUSE RedoxElf spawn: page_table_frame=None process={}",
                proc.argv
                    .first()
                    .map(|a| core::str::from_utf8(a).unwrap_or("?"))
                    .unwrap_or("?")
            );
            return None;
        }

        let stack_size = 256 * 1024;
        let stack_start = stack.as_u64().checked_sub(stack_size as u64).unwrap_or(0);
        proc.add_region(Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(stack_start),
            size: stack_size as usize,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        }));
        // Temporarily take binary_data to avoid borrow conflict with &mut proc
        let binary = core::mem::take(&mut proc.binary_data);
        crate::println!("spawn_redox_elf: binary size={}", binary.len());
        match plugin.load(&binary, &mut proc) {
            Ok(()) => {
                proc.binary_data = binary;
                init_process_stack(&mut proc);
                proc.set_state_ready();
                let mut table = self.process_table.write();
                table.tasks.insert(pid, Arc::new(Mutex::new(proc)));
                self.push_ready(pid, 0);
                Some(pid)
            }
            Err(e) => {
                if binary.len() >= 4 {
                    crate::println!(
                        "spawn_redox_elf: load error: {:?}, binary[0..4]={:02x} {:02x} {:02x} {:02x}",
                        e,
                        binary[0],
                        binary[1],
                        binary[2],
                        binary[3]
                    );
                } else {
                    crate::println!(
                        "spawn_redox_elf: load error: {:?}, binary size={}",
                        e,
                        binary.len()
                    );
                }
                None
            }
        }
    }

    /// Spawn a Redox ELF binary with custom argv and envp.
    pub fn spawn_redox_elf_with_args(
        &self,
        binary: Vec<u8>,
        argv: Vec<Vec<u8>>,
        envp: Vec<Vec<u8>>,
    ) -> Option<Pid> {
        let plugin = &crate::abi::redox::REDOX_PLUGIN;
        let pid = self.pid_allocator.lock().alloc_pid();
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7FFF_FFFF_000);
        let mut proc = Process::new(pid, AbiKind::RedoxElf, entry, stack);
        proc.binary_data = binary;
        proc.argv = argv;
        proc.envp = envp;

        let kstack = alloc::vec![0u8; 131072];
        let top = kstack.as_ptr() as u64 + 131072;
        proc.kernel_stack = Some(kstack);
        proc.kernel_stack_top = top;

        proc.page_table_frame = Some(crate::memory::paging::create_process_page_table()?);

        let stack_size = 256 * 1024;
        let stack_start = stack.as_u64().checked_sub(stack_size as u64).unwrap_or(0);
        proc.add_region(Vma::from(crate::memory::MemoryRegion {
            start: VirtAddr::new(stack_start),
            size: stack_size as usize,
            flags: crate::memory::paging::MemoryRegionFlags::read_write(),
            is_file_backed: false,
            file_path: None,
            file_offset: 0,
            file_size: 0,
            bco_hook: None,
        }));

        let binary = core::mem::take(&mut proc.binary_data);
        match plugin.load(&binary, &mut proc) {
            Ok(()) => {
                proc.binary_data = binary;
                init_process_stack(&mut proc);
                proc.set_state_ready();
                let mut table = self.process_table.write();
                table.tasks.insert(pid, Arc::new(Mutex::new(proc)));
                self.push_ready(pid, 0);
                Some(pid)
            }
            Err(e) => {
                if binary.len() >= 4 {
                    crate::println!(
                        "spawn_redox_elf: load error: {:?}, binary[0..4]={:02x} {:02x} {:02x} {:02x}",
                        e,
                        binary[0],
                        binary[1],
                        binary[2],
                        binary[3]
                    );
                } else {
                    crate::println!(
                        "spawn_redox_elf: load error: {:?}, binary size={}",
                        e,
                        binary.len()
                    );
                }
                None
            }
        }
    }

    /// Copy `buf.len()` bytes out of process `pid`'s address space at `addr`.
    ///
    /// Walks the target's own page table (no CR3 switch), so it is safe while
    /// other CPUs run: the target lock is only held to read its L4 frame and
    /// VMA list. Pages are demand-faulted first when the VMA allows it.
    pub fn ptrace_read_mem(&self, pid: Pid, addr: u64, buf: &mut [u8]) -> bool {
        let proc_arc = match self.get_process(pid) {
            Some(p) => p,
            None => return false,
        };
        let mut proc = proc_arc.lock();
        self.access_process_mem(&mut proc, addr, buf, false).is_ok()
    }

    /// Copy `buf` into process `pid`'s address space at `addr` (see above).
    pub fn ptrace_write_mem(&self, pid: Pid, addr: u64, buf: &[u8]) -> bool {
        let proc_arc = match self.get_process(pid) {
            Some(p) => p,
            None => return false,
        };
        let mut proc = proc_arc.lock();
        self.access_process_mem(&mut proc, addr, &mut buf.to_vec(), true).is_ok()
    }

    /// `access_process_mem` addressed by pid: the process_vm_readv/writev and
    /// ptrace entry point. Resolves the target under the process table lock.
    pub fn access_process_mem_by_pid(
        &self,
        pid: Pid,
        addr: u64,
        buf: &mut [u8],
        write: bool,
    ) -> Result<usize, crate::abi::AbiError> {
        let proc_arc = self
            .get_process(pid)
            .ok_or(crate::abi::AbiError::Other("ESRCH"))?;
        let mut proc = proc_arc.lock();
        self.access_process_mem(&mut proc, addr, buf, write)
    }

    /// Shared engine for ptrace PEEK/POKE and process_vm_readv/writev.
    ///
    /// Validates the whole range against the target's VMAs (read: any mapped
    /// VMA, write: a writable one), then copies page by page through the
    /// target's page table. Returns the number of bytes copied.
    pub(crate) fn access_process_mem(
        &self,
        proc: &mut crate::process::Process,
        addr: u64,
        buf: &mut [u8],
        write: bool,
    ) -> Result<usize, crate::abi::AbiError> {
        use crate::abi::AbiError;
        use crate::memory::paging;

        let len = buf.len();
        let end = addr.checked_add(len as u64).ok_or(AbiError::OutOfBounds)?;
        if end > crate::memory::USER_ADDR_MAX {
            return Err(AbiError::OutOfBounds);
        }
        if len == 0 {
            return Ok(0);
        }
        // Whole range must live in one target VMA, like verify_user_region.
        let vma = proc
            .vmas
            .iter()
            .find(|v| addr >= v.start.as_u64() && end <= v.end.as_u64())
            .ok_or(AbiError::OutOfBounds)?;
        if write && !vma.flags.writable {
            return Err(AbiError::PermissionDenied);
        }
        let vma_flags = paging::region_flags_to_page_flags(&vma.flags);
        let root = proc.page_table_frame;

        let mut done = 0usize;
        while done < len {
            let cur = addr + done as u64;
            let page = cur & !0xFFF;
            let chunk = ((0x1000 - (cur & 0xFFF)) as usize).min(len - done);

            // Walk the target's own table only: without a per-process root the
            // mapping would be checked/created in the caller's space.
            let base = root.unwrap_or_else(|| x86_64::registers::control::Cr3::read().0);
            if paging::get_leaf_entry_mut_in(base, x86_64::VirtAddr::new(page)).is_none() {
                // Not yet faulted in: demand-page it using the VMA's flags.
                if !paging::demand_page_for_root(
                    Some(base),
                    x86_64::VirtAddr::new(page),
                    vma_flags,
                    None,
                ) {
                    break;
                }
                // Flush now, while the target's tables are ours to read:
                // demand_page_for_root only invalidates this CPU's TLB.
                x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(page));
            }

            let paddr = match paging::get_phys_frame(base, x86_64::VirtAddr::new(cur)) {
                Some(f) => f.start_address() + (cur & 0xFFF),
                None => break,
            };
            let dst = (paging::phys_offset() + paddr.as_u64()).as_mut_ptr::<u8>();
            // SAFETY: `dst` is a kernel-visible alias of a page the target VMA
            // owns; STAC lets the copy touch user pages under SMAP.
            unsafe {
                crate::arch::x86_64::cpu_features::with_user_access(|| {
                    if write {
                        core::ptr::copy_nonoverlapping(buf[done..].as_ptr(), dst, chunk);
                    } else {
                        core::ptr::copy_nonoverlapping(dst, buf[done..].as_mut_ptr(), chunk);
                    }
                })
            };
            done += chunk;
        }
        // New mappings in another address space: drop stale TLB entries on
        // every CPU, not just this one.
        paging::smp_tlb_flush_all();
        Ok(done)
    }


    /// Deliver SIGCHLD to parent and wake `join_waiters` for an exiting process.
    /// Safe to call after syscall dispatch has marked `proc.state = Exited`
    /// (process lock not held by caller). Idempotent-ish: drains waiters.
    pub fn notify_exit(&self, pid: Pid) {
        sdbg!("[NE-DBG] notify_exit pid={}", pid.0);
        let (parent_pid, waiters) = {
            let proc_arc = match self.get_process(pid) {
                Some(p) => p,
                None => return,
            };
            sdbg!("[NE-DBG] locking exited proc");
            // Same rule as schedule/fork: a preempted context can own this
            // process lock; spinning here deadlocks. Fall back to the
            // lockless borrow — the holder is not running, so the data is
            // stable for this read.
            let mut proc_guard = proc_arc.try_lock();
            let proc: &mut Process = match proc_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            let parent_pid = proc.parent;
            // Clear CLONE_CHILD_CLEARTID/set_tid_address futex word in the dying
            // task's address space (best-effort, current CR3 context).
            proc.clear_child_tid_on_exit();
            proc.release_robust_list_on_exit();
            crate::fs::locks::release_all(pid);
            // Drop memfd fd/mapping references now; the address space is torn
            // down later by waitpid/reap, but libwayland buffers must not pin
            // frames until the parent happens to wait.
            proc.release_memfd_resources();
            let waiters = core::mem::take(&mut proc.join_waiters);
            (parent_pid, waiters)
        };
        sdbg!("[NE-DBG] parent={} waiters={}", parent_pid, waiters.len());
        let released = crate::ipc::shm::SHM.lock().release_owned_by(pid);
        if released > 0 {
            sdbg!("[NE-DBG] released {} SHM region(s)", released);
        }
        if parent_pid != 0 {
            self.send_signal(Pid(parent_pid), crate::process::signal::sig::SIGCHLD);
        }
        // PR_SET_PDEATHSIG: every child of the dying process gets its
        // requested signal (Linux semantics: delivered on parent exit).
        let pdeath_targets: alloc::vec::Vec<(Pid, u8)> = {
            let table = self.process_table.read();
            table
                .tasks
                .iter()
                .filter_map(|(_pid, arc)| match arc.try_lock() {
                    Some(p) if p.parent == pid.0 && p.pdeathsig != 0 => {
                        Some((p.pid, p.pdeathsig))
                    }
                    _ => None,
                })
                .collect()
        };
        for (child, sig) in pdeath_targets {
            self.send_signal(child, sig);
        }
        sdbg!("[NE-DBG] signal sent");
        for waiter_pid in waiters {
            if let Some(proc_mutex) = self.get_process(Pid(waiter_pid)) {
                let mut proc = proc_mutex.lock();
                proc.set_state_ready();
                self.push_ready(proc.pid, proc.vruntime);
            }
        }
        sdbg!("[NE-DBG] done");

        // Thread-group lifecycle. A dead CLONE_THREAD member is reaped
        // immediately — threads are not waitable, so leaving them as
        // zombies would leak the kernel stack and pin the shared address
        // space forever. A dead group leader (or exit_group) takes the
        // whole group down, matching Linux exit semantics.
        let (is_thread, tgid, group_exit) = match self.get_process(pid) {
            Some(proc_arc) => {
                let mut g = proc_arc.try_lock();
                let proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&proc_arc) },
                };
                (proc.is_thread, proc.tgid, proc.group_exit)
            }
            None => return,
        };
        if is_thread && !group_exit {
            self.reap_dead_thread(pid);
        } else {
            // Leader exit (or exit_group from any member): kill every
            // remaining thread in the group, then reap this pid if it is
            // itself a thread.
            self.kill_thread_group(tgid);
            if is_thread {
                self.reap_dead_thread(pid);
            }
        }
    }

    /// Remove an Exited CLONE_THREAD member from the process table and free
    /// its kernel stack + one reference on the shared address space. No
    /// SIGCHLD, no waitpid visibility — pthread_join observes the
    /// clear_child_tid futex wake delivered by notify_exit instead.
    fn reap_dead_thread(&self, pid: Pid) {
        use core::sync::atomic::Ordering;

        let (frame, kstack) = {
            let proc_arc = match self.get_process(pid) {
                Some(p) => p,
                None => return,
            };
            let mut g = proc_arc.try_lock();
            let proc: &mut Process = match g.as_mut() {
                Some(p) => &mut **p,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            if !proc.is_thread || !matches!(proc.state, ProcessState::Exited(_)) {
                return;
            }
            (proc.page_table_frame, proc.kernel_stack.take())
        };
        let kernel_cr3 = KERNEL_CR3.load(Ordering::SeqCst);
        crate::arch::without_interrupts(|| {
            {
                let mut table = self.process_table.write();
                table.tasks.remove(&pid);
            }
            self.ready_queues.lock().remove(pid);
            drop(kstack);
            if let Some(f) = frame {
                if kernel_cr3 == 0 || f.start_address().as_u64() != kernel_cr3 {
                    crate::memory::paging::mm_release(f);
                }
            }
        });
    }

    /// Mark every live CLONE_THREAD member of `tgid` Exited and run the
    /// full notify_exit path for each (clear_child_tid, memfd/SHM release,
    /// immediate reap). Called when the group leader exits or a member
    /// invokes exit_group(2).
    fn kill_thread_group(&self, tgid: u64) {
        let members: alloc::vec::Vec<Pid> = {
            let table = self.process_table.read();
            let mut out = alloc::vec::Vec::new();
            for (&cpid, proc_arc) in table.tasks.iter() {
                let mut g = proc_arc.try_lock();
                let proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&proc_arc) },
                };
                if proc.is_thread
                    && proc.tgid == tgid
                    && !matches!(proc.state, ProcessState::Exited(_))
                {
                    out.push(cpid);
                }
            }
            out
        };
        for tpid in members {
            // Mark exited, then run the same notification path a normal
            // exit takes (futex clear, memfd release, reap_dead_thread).
            if let Some(proc_arc) = self.get_process(tpid) {
                let mut g = proc_arc.try_lock();
                let proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&proc_arc) },
                };
                proc.state = ProcessState::Exited(-1);
            }
            self.notify_exit(tpid);
        }
    }

    /// Reap zombie processes whose parent is dead (or is `exiting_pid`,
    /// which is mid-exit). Frees their page-table frames and kernel stacks —
    /// otherwise unreaped children accumulate forever. Only touches Exited
    /// processes; running/blocked children are reparented implicitly by the
    /// parent check and left alone.
    fn reap_dead_children(&self, exiting_pid: Pid) {
        use crate::memory::paging::mm_release;
        use core::sync::atomic::Ordering;
        use x86_64::structures::paging::PhysFrame;

        // Phase 1: collect zombie candidates under ONE read guard. Do NOT call
        // get_process() here — it re-acquires process_table.read(), and a
        // recursive read on spin::RwLock deadlocks once a writer (fork/spawn)
        // queues between the two reads. Parent liveness is checked in phase 2
        // with fresh, non-nested locks.
        let candidates: alloc::vec::Vec<(Pid, u64, Option<PhysFrame>)> = {
            let table = self.process_table.read();
            let mut out = alloc::vec::Vec::new();
            for (&cpid, proc_arc) in table.tasks.iter() {
                if cpid == exiting_pid {
                    continue;
                }
                let mut g = proc_arc.try_lock();
                let proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&proc_arc) },
                };
                if matches!(proc.state, ProcessState::Exited(_)) {
                    out.push((cpid, proc.parent, proc.page_table_frame));
                }
            }
            out
        };

        // Phase 2: keep only true orphans — parent already dead before this
        // exit. Children of `exiting_pid` are left for waitpid() to reap so
        // the parent still receives their exit status (wait4 must not see a
        // bogus success). parent == 0 means init/kernel-owned: never orphaned.
        let mut zombies: alloc::vec::Vec<(Pid, Option<PhysFrame>)> = alloc::vec::Vec::new();
        for (cpid, parent, frame) in candidates {
            if parent == exiting_pid.0 || parent == 0 {
                continue;
            }
            let parent_dead = match self.get_process(Pid(parent)) {
                None => true,
                Some(parc) => {
                    let mut pg = parc.try_lock();
                    let pproc: &mut Process = match pg.as_mut() {
                        Some(p) => &mut **p,
                        None => unsafe { get_process_lockless(&parc) },
                    };
                    matches!(pproc.state, ProcessState::Exited(_))
                }
            };
            if parent_dead {
                zombies.push((cpid, frame));
            }
        }

        let kernel_cr3 = KERNEL_CR3.load(Ordering::SeqCst);
        // IRQs off for the reap: release_user_address_space walks the whole
        // address space (PAGE_STORE + per-frame dealloc) — a timer preemption
        // mid-release lets an IRQ-off fault/compression path spin on those
        // locks forever. Same guard fork() uses around cow_fork_parent.
        crate::arch::without_interrupts(|| {
            for (zpid, frame) in zombies {
                // Remove from table + ready queue, then free the address space.
                // The Process (and its kernel_stack Vec) drops with the Arc.
                {
                    let mut table = self.process_table.write();
                    table.tasks.remove(&zpid);
                }
                self.ready_queues.lock().remove(zpid);
                if let Some(f) = frame {
                    if kernel_cr3 == 0 || f.start_address().as_u64() != kernel_cr3 {
                        mm_release(f);
                    }
                }
            }
        });
    }

    pub fn exit_process(&self, pid: Pid, code: i64) {
        // Mark exited and capture notification data under process lock.
        {
            let proc_arc = match self.get_process(pid) {
                Some(p) => p,
                None => return,
            };
            // Never spin on a process lock (see notify_exit): a preempted
            // context may own it.
            let mut proc_guard = proc_arc.try_lock();
            let proc: &mut Process = match proc_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            sdbg!("[PROC_EXIT] pid={} code={}", pid.0, code);
            proc.state = ProcessState::Exited(code);
        }
        self.notify_exit(pid);
        // Reap zombies orphaned by this exit (children whose parent just died,
        // plus any older orphans whose parent is already gone). Frees their
        // page tables and kernel stacks instead of leaking them forever.
        self.reap_dead_children(pid);

        if with_current_task(|p| p.pid) == Some(pid) {
            self.schedule();
        }
    }

    pub fn join_kthread(&self, pid: Pid) -> i64 {
        let current_pid = with_current_task(|p| p.pid).unwrap();

        {
            let proc_arc = self.get_process(pid).expect("Process not found");
            let mut proc = proc_arc.lock();
            if let ProcessState::Exited(code) = proc.state {
                return code;
            }
            proc.join_waiters.push(current_pid.0);
        }

        // Block current task
        self.block_current_task();
        0
    }

    pub fn cancel_kthread(&self, pid: Pid) -> bool {
        let proc_arc = match self.get_process(pid) {
            Some(p) => p,
            None => return false,
        };

        let mut proc = proc_arc.lock();
        if let ProcessState::Exited(_) = proc.state {
            return false; // Already exited
        }
        proc.state = ProcessState::Canceled;

        drop(proc);
        self.exit_process(pid, -1);
        true
    }

    /// Mark the currently running task as Blocked and yield the CPU.
    ///
    /// The caller is expected to have already registered itself on whatever
    /// wait-list it is blocking on (e.g. `proc.join_waiters` for `join_kthread`).
    /// We transition to Blocked, then call `schedule()` so the next ready
    /// task can take over. The caller will be re-marked Ready by whoever
    /// wakes it (e.g. `exit_process` pops waiters and pushes them back).
    pub fn block_current_task(&self) {
        // We MUST disable interrupts while flipping our state to Blocked;
        // otherwise a timer tick could observe the inconsistent state.
        x86_64::instructions::interrupts::without_interrupts(|| {
            let current_pid = match self.current_pid() {
                Some(p) => p,
                None => return,
            };
            if let Some(proc_arc) = self.get_process(current_pid) {
                let mut proc = proc_arc.lock();
                if matches!(proc.state, ProcessState::Running) {
                    proc.state = ProcessState::Blocked;
                }
            }
            self.schedule();
        });
    }

    /// Exit the currently running kthread with the given exit code.
    ///
    /// Kthreads call this when their entry function returns. Unlike user
    /// processes, kthreads share the kernel's address space, so we don't
    /// need a iretq back to ring 3 — the call to `exit_process` invokes
    /// `schedule()` which never returns to us.
    pub fn exit_current_kthread(&self, code: i64) -> ! {
        let current_pid = with_current_task(|p| p.pid);
        if let Some(pid) = current_pid {
            self.exit_process(pid, code);
        }
        // If we somehow got here without a current pid (defensive),
        // spin — the scheduler will pick us up on the next tick.
        loop {
            unsafe {
                core::arch::asm!("hlt");
            }
        }
    }

    pub fn fork(&self, parent_pid: Pid) -> Option<Pid> {
        self.fork_with(parent_pid, 0)
    }

    /// `clear_child_tid` is the user address stored when clone is passed
    /// CLONE_CHILD_CLEARTID (glibc fork). 0 keeps the old fork() behavior.
    pub fn fork_with(&self, parent_pid: Pid, clear_child_tid: u64) -> Option<Pid> {
        crate::arch::without_interrupts(|| {
            let parent_arc = self.get_process(parent_pid)?;
            let child_l4_frame = crate::memory::paging::cow_fork_parent()?;
            // Same rule as exec_process: never block on a process lock with
            // IRQs disabled; a preempted syscall may still own it.
            let mut parent_guard = parent_arc.try_lock();
            let parent: &mut Process = match parent_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&parent_arc) },
            };

            let child_pid = self.pid_allocator.lock().alloc_pid();
            let mut child =
                Process::new(child_pid, parent.abi, parent.entry_point, parent.stack_top);
            child.cpu_state = parent.cpu_state;
            child.priority = parent.priority;
            child.parent = parent_pid.0;
            // fork(2) keeps the child in the parent's process group and
            // session; only setsid(2)/setpgid(2) change them.
            child.pgid = parent.pgid;
            child.sid = parent.sid;
            child.umask = parent.umask;
            child.rlimits = parent.rlimits.clone();
            child.vmas = parent.vmas.clone();
            // Each cloned VMA is an independent mapping reference; without
            // this the child's munmap/exit would drop the parent's reference.
            for v in &child.vmas {
                if let Some(id) = v.memfd {
                    crate::ipc::memfd::add_map_ref(id);
                }
            }
            child.binary_data = parent.binary_data.clone();
            child.state = ProcessState::Ready;
            child.capabilities = parent.capabilities.clone();
            child.fds.clone_from(&parent.fds);
            // Socket state lives in a (pid, fd)-keyed table, not in FdTable,
            // so copying descriptors alone leaves every inherited socket
            // looking like a plain file: the first sendmsg/recvmsg on it
            // fails EBADF. Weston's launcher forks its clients, which then
            // use the inherited display fd.
            #[cfg(feature = "net")]
            crate::net::socket::inherit_sockets(parent_pid.0, child_pid.0, &child.fds);
            // Inherit everything Process::new resets: TLS bases (musl reads
            // %fs:0 for errno/stack guard the moment fork returns — fs_base=0
            // is an instant #PF at address 0), heap/mmap cursors, cwd, and
            // the FPU image so the child resumes with identical FP state.
            child.fs_base = parent.fs_base;
            child.gs_base = parent.gs_base;
            child.brk = parent.brk;
            child.mmap_bump = parent.mmap_bump;
            child.cwd = parent.cwd;
            child.cwd_len = parent.cwd_len;
            child.fpu_state = parent.fpu_state;
            child.robust_list_head = parent.robust_list_head;
            child.rlimits = parent.rlimits.clone();
            child.clear_child_tid = clear_child_tid;
            child.exe_path = parent.exe_path.clone();
            child.argv = parent.argv.clone();
            child.envp = parent.envp.clone();
            child.interpreter = parent.interpreter.clone();
            child.elf_phdr = parent.elf_phdr;
            child.elf_phent = parent.elf_phent;
            child.elf_phnum = parent.elf_phnum;
            child.elf_entry = parent.elf_entry;
            child.interp_base = parent.interp_base;
            child.tls_template = parent.tls_template;
            // fork() child resumes at the clone-return RIP in userspace — it
            // IS past the first-syscall entry window. Without this the timer
            // handler skips preemption forever (child never makes a syscall
            // if stuck in a userspace loop) → livelock with the parent.
            child.userspace_entered = parent.userspace_entered;

            child.page_table_frame = Some(child_l4_frame);

            // Dedicated kernel stack for the child plus the exact frame
            // `switch_context` expects: 6 callee-saved slots, then the return
            // address `jump_to_user_stub`, then the CpuState it restores.
            // Without this the first switch into a child used RSP=0/garbage.
            let kstack = alloc::vec![0u8; 131072];
            let kstack_top = kstack.as_ptr() as u64 + 131072;
            child.kernel_stack = Some(kstack);
            child.kernel_stack_top = kstack_top;
            child.cpu_state.rax = 0; // fork() returns 0 in the child

            unsafe {
                let cpu_state_size = core::mem::size_of::<crate::process::CpuState>() as u64;
                let cpu_state_ptr = (kstack_top - cpu_state_size) as *mut crate::process::CpuState;
                cpu_state_ptr.write(child.cpu_state);

                let ret_addr_ptr = (kstack_top - cpu_state_size - 8) as *mut u64;
                ret_addr_ptr.write(crate::arch::x86_64::jump_to_user_stub as *const () as u64);

                let context_ptr = (kstack_top - cpu_state_size - 8 - 48) as *mut u64;
                for i in 0..6 {
                    context_ptr.add(i).write(0);
                }
                child.kernel_stack_ptr = kstack_top - cpu_state_size - 8 - 48;
            }

            for vma in parent.vmas.iter_mut() {
                if vma.flags.writable {
                    vma.flags.copy_on_write = true;
                }
            }
            for vma in child.vmas.iter_mut() {
                if vma.flags.writable {
                    vma.flags.copy_on_write = true;
                }
            }

            let mut table = self.process_table.write();
            table.tasks.insert(child_pid, Arc::new(Mutex::new(child)));
            // ponytail: dropped broken [FK] println remnant that left `total);`
            self.push_ready(child_pid, 0);
            crate::println!("[fork] parent={} child={}", parent_pid.0, child_pid.0);
            Some(child_pid)
        })
    }

    /// CLONE_THREAD-style thread spawn: the child SHARES the parent's
    /// address space (same L4 page-table frame), fds are copied (CLONE_FILES
    /// approximation — a full shared FdTable is a larger refactor), cwd/fs
    /// state is copied, and the child resumes at the clone return point
    /// with rax=0.
    ///
    /// `stack` is the child's user RSP (glibc/musl pass the new stack top);
    /// `ptid`/`ctid`/`tls` implement CLONE_PARENT_SETTID /
    /// CLONE_CHILD_CLEARTID+CHILD_SETTID / CLONE_SETTLS.
    ///
    /// The shared page table is refcounted via `mm_retain`/`mm_release` so
    /// the address space survives until the last thread exits.
    pub fn clone_thread(
        &self,
        parent_pid: Pid,
        stack: u64,
        ptid: u64,
        ctid: u64,
        tls: u64,
        set_parent_tid: bool,
        set_child_tid: bool,
        clear_child_tid: bool,
        set_tls: bool,
    ) -> Option<Pid> {
        crate::arch::without_interrupts(|| {
            let parent_arc = self.get_process(parent_pid)?;
            let mut parent_guard = parent_arc.try_lock();
            let parent: &mut Process = match parent_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&parent_arc) },
            };

            let child_pid = self.pid_allocator.lock().alloc_pid();
            let mut child =
                Process::new(child_pid, parent.abi, parent.entry_point, parent.stack_top);
            child.cpu_state = parent.cpu_state;
            child.priority = parent.priority;
            // Threads are not waitable children: parent=0 suppresses the
            // SIGCHLD in notify_exit and keeps waitpid/reap away. tgid links
            // the thread to its group leader for getpid(2).
            child.parent = 0;
            child.tgid = parent.tgid;
            child.is_thread = true;
            child.pgid = parent.pgid;
            child.sid = parent.sid;
            child.umask = parent.umask;
            child.vmas = parent.vmas.clone();
            for v in &child.vmas {
                if let Some(id) = v.memfd {
                    crate::ipc::memfd::add_map_ref(id);
                }
            }
            child.binary_data = parent.binary_data.clone();
            child.state = ProcessState::Ready;
            child.capabilities = parent.capabilities.clone();
            // CLONE_FILES approximation: independent fd table copy. Shared
            // fds (e.g. a listening socket) still work because scheme/socket
            // state is global; per-fd offsets diverge, matching fork.
            child.fds.clone_from(&parent.fds);
            // Socket state lives in a (pid, fd)-keyed table, not in FdTable,
            // so copying descriptors alone leaves every inherited socket
            // looking like a plain file: the first sendmsg/recvmsg on it
            // fails EBADF. Weston's launcher forks its clients, which then
            // use the inherited display fd.
            #[cfg(feature = "net")]
            crate::net::socket::inherit_sockets(parent_pid.0, child_pid.0, &child.fds);
            child.fs_base = parent.fs_base;
            child.gs_base = parent.gs_base;
            child.brk = parent.brk;
            child.mmap_bump = parent.mmap_bump;
            child.cwd = parent.cwd;
            child.cwd_len = parent.cwd_len;
            child.fpu_state = parent.fpu_state;
            child.robust_list_head = parent.robust_list_head;
            child.exe_path = parent.exe_path.clone();
            child.argv = parent.argv.clone();
            child.envp = parent.envp.clone();
            child.interpreter = parent.interpreter.clone();
            child.elf_phdr = parent.elf_phdr;
            child.elf_phent = parent.elf_phent;
            child.elf_phnum = parent.elf_phnum;
            child.elf_entry = parent.elf_entry;
            child.interp_base = parent.interp_base;
            child.tls_template = parent.tls_template;
            child.userspace_entered = parent.userspace_entered;

            // CLONE_VM: share the parent's page table — no COW, no copy.
            child.page_table_frame = parent.page_table_frame;
            if let Some(frame) = child.page_table_frame {
                crate::memory::paging::mm_retain(frame);
            }

            // New kernel stack + the same initial frame fork() builds:
            // 6 callee-saved slots, return addr to jump_to_user_stub, CpuState.
            let kstack = alloc::vec![0u8; 131072];
            let kstack_top = kstack.as_ptr() as u64 + 131072;
            child.kernel_stack = Some(kstack);
            child.kernel_stack_top = kstack_top;
            child.cpu_state.rax = 0; // clone() returns 0 in the child
            if stack != 0 {
                child.cpu_state.rsp = stack;
                crate::println!(
                    "[CLONE-THREAD-DIAG] child={} stack={:#x} rsp%16={}",
                    child_pid.0,
                    stack,
                    stack & 15
                );
            }
            if set_tls {
                child.fs_base = tls;
            }
            if clear_child_tid {
                child.clear_child_tid = ctid;
            }

            unsafe {
                let cpu_state_size = core::mem::size_of::<crate::process::CpuState>() as u64;
                let cpu_state_ptr = (kstack_top - cpu_state_size) as *mut crate::process::CpuState;
                cpu_state_ptr.write(child.cpu_state);

                let ret_addr_ptr = (kstack_top - cpu_state_size - 8) as *mut u64;
                ret_addr_ptr.write(crate::arch::x86_64::jump_to_user_stub as *const () as u64);

                let context_ptr = (kstack_top - cpu_state_size - 8 - 48) as *mut u64;
                for i in 0..6 {
                    context_ptr.add(i).write(0);
                }
                child.kernel_stack_ptr = kstack_top - cpu_state_size - 8 - 48;
            }

            // CLONE_PARENT_SETTID / CLONE_CHILD_SETTID: write the child tid
            // (pid_t = i32) into the shared address space before the child is
            // scheduled. Both pointers live in the shared mm, so a direct
            // usercopy is correct regardless of which CR3 is active.
            let tid32 = (child_pid.0 as u32).to_ne_bytes();
            if set_parent_tid && ptid != 0 {
                let _ = crate::memory::copy_to_user(ptid, &tid32);
            }
            if set_child_tid && ctid != 0 {
                let _ = crate::memory::copy_to_user(ctid, &tid32);
            }

            let mut table = self.process_table.write();
            table.tasks.insert(child_pid, Arc::new(Mutex::new(child)));
            // ponytail: dropped broken [FK] println remnant that left `total);`
            self.push_ready(child_pid, 0);
            Some(child_pid)
        })
    }

    pub fn waitpid(&self, parent: Pid, child_pid: i64, _options: i32) -> Option<(Pid, i64)> {
        crate::arch::without_interrupts(|| {
            // Find the zombie while holding only the read lock, then drop it:
            // reaping needs `write()`, and `spin::RwLock` is not reentrant, so
            // taking `write()` under this guard self-deadlocks with IRQs off.
            let mut found: Option<(Pid, i64, Option<x86_64::structures::paging::PhysFrame>)> = None;
            let table = self.process_table.read();
            for (&_pid, proc_arc) in table.tasks.iter() {
                // try_lock, not lock: a preempted context can still own a
                // task's process lock. Spinning here with IRQs off deadlocks
                // the whole kernel; waitpid_blocking retries every 50 ms, so
                // skipping a contended task is safe — it cannot be Exited
                // while its lock is held by a live context.
                let proc = match proc_arc.try_lock() {
                    Some(p) => p,
                    None => continue,
                };
                let matches = if child_pid == -1 {
                    proc.parent == parent.0
                } else {
                    proc.pid.0 == child_pid as u64 && proc.parent == parent.0
                };

                if matches {
                    if let ProcessState::Exited(code) = proc.state {
                        found = Some((proc.pid, code, proc.page_table_frame));
                        drop(proc);
                        break;
                    }
                }
            }
            drop(table);

            let (pid, code, page_table_frame) = found?;
            let mut write_table = self.process_table.write();
            sdbg!("[Scheduler] REAPING process PID {}!", pid.0);
            write_table.tasks.remove(&pid);
            drop(write_table);
            // Also drop any stale ready-queue entry: a reaped
            // zombie left in the queue makes schedule() pop it,
            // see Exited, and churn forever.
            self.ready_queues.lock().remove(pid);
            if let Some(frame) = page_table_frame {
                let (kernel_cr3, _) = x86_64::registers::control::Cr3::read();
                if frame != kernel_cr3 {
                    crate::memory::paging::mm_release(frame);
                }
            }
            Some((pid, code))
        })
    }

    /// Block until a child exits and is reaped. `options & WNOHANG` (1)
    /// makes it single-shot. Returns None when no matching child exists.
    ///
    /// Uses 50 ms sleep slices instead of join_waiters: notify_exit's
    /// waiter wakeup can race the Blocked transition and lose the wake,
    /// while the timer path is race-free. Latency ≤ 50 ms.
    pub fn waitpid_blocking(
        &self,
        parent: Pid,
        child_pid: i64,
        options: i32,
    ) -> Option<(Pid, i64)> {
        const WNOHANG: i32 = 1;
        loop {
            sdbg!("[WB-DBG] waitpid_blocking iter parent={}", parent.0);
            if let Some(r) = self.waitpid(parent, child_pid, options) {
                return Some(r);
            }
            sdbg!("[WB-DBG] waitpid none; has_child check");
            if options & WNOHANG != 0 || !self.has_child(parent, child_pid) {
                return None;
            }
            sdbg!("[WB-DBG] sleeping 50ms then schedule");
            crate::timer::sleep_ms(parent, 50);
            self.schedule();
            sdbg!("[WB-DBG] schedule returned");
            // Clear the timer's timed_out flag so later futex waits on this
            // process don't observe a stale timeout. try_lock, not lock: a
            // preempted context may own the process lock; spinning here with
            // IRQs off deadlocks the whole kernel. A stale timed_out flag is
            // harmless (waitpid_blocking clears it every iteration).
            crate::arch::without_interrupts(|| {
                if let Some(proc_arc) = self.get_process(parent) {
                    if let Some(mut p) = proc_arc.try_lock() {
                        p.timed_out = false;
                    }
                }
            });
        }
    }

    pub fn has_child(&self, parent: Pid, child_pid: i64) -> bool {
        crate::arch::without_interrupts(|| {
            let table = self.process_table.read();
            // Never spin on a process lock with IRQs off (see waitpid): a
            // preempted context can own one. The map key is the pid, so a
            // specific child needs exactly one try_lock; the any-child scan
            // skips contended entries — waitpid_blocking retries every 50 ms.
            if child_pid >= 0 {
                return match table.tasks.get(&Pid(child_pid as u64)) {
                    Some(arc) => match arc.try_lock() {
                        Some(p) => p.parent == parent.0,
                        None => true, // contended = alive; keep waiting
                    },
                    None => false,
                };
            }
            table.tasks.values().any(|arc| match arc.try_lock() {
                Some(p) => p.parent == parent.0,
                None => false,
            })
        })
    }

    /// Dump the top of the user stack with VMA resolution for fatal signals.
    /// Diagnostic: identifies the library/function behind a stack-canary trip
    /// or fault, since the terminating RIP itself lands in libc's abort/raise.
    fn dump_signal_stack(proc: &Process, signum: u8) {
        let rsp = proc.cpu_state.rsp;
        let rip = proc.cpu_state.rip;
        let exe = if proc.exe_path.is_empty() {
            proc.argv
                .first()
                .map(|a| core::str::from_utf8(a).unwrap_or("?"))
                .unwrap_or("?")
        } else {
            proc.exe_path.as_str()
        };
        crate::println!(
            "[SIGSTK] sig={} exe={} rip=0x{:x} rsp=0x{:x}",
            signum,
            exe,
            rip,
            rsp
        );
        // Resolve RIP's own VMA first.
        for v in proc.vmas.iter() {
            let s = v.start.as_u64();
            let e = v.end.as_u64();
            if rip >= s && rip < e {
                if let Some(fp) = &v.file_path {
                    crate::println!(
                        "[SIGSTK]   rip -> {} +0x{:x} (f+0x{:x})",
                        fp,
                        rip - s,
                        v.file_offset + (rip - s)
                    );
                }
                break;
            }
        }
        // Walk the rbp frame-pointer chain for the real call stack. The
        // rsp scan below is noisy; rbp links give ordered caller frames when
        // the code keeps frame pointers (glibc abort/raise and most C++
        // builds do). Each frame: [rbp]=saved rbp, [rbp+8]=return address.
        let mut rbp = proc.cpu_state.rbp;
        for _ in 0..64 {
            if rbp < 0x1000 || rbp >= 0x0000_8000_0000_0000 {
                break;
            }
            let mut b = [0u8; 8];
            if crate::memory::copy_from_user(&mut b, rbp).is_err() {
                break;
            }
            let saved_rbp = u64::from_le_bytes(b);
            if crate::memory::copy_from_user(&mut b, rbp + 8).is_err() {
                break;
            }
            let ret = u64::from_le_bytes(b);
            for v in proc.vmas.iter() {
                let s = v.start.as_u64();
                let e = v.end.as_u64();
                if ret >= s && ret < e {
                    if let Some(fp) = &v.file_path {
                        crate::println!("[SIGSTK]   rbp 0x{:x} -> {} +0x{:x}", ret, fp, ret - s);
                    }
                    break;
                }
            }
            // saved rbp must be a higher user address (callers sit above).
            if saved_rbp <= rbp || saved_rbp >= 0x0000_8000_0000_0000 {
                break;
            }
            rbp = saved_rbp;
        }
        // ponytail: 2048 qwords = 16 KiB — C++ throw→terminate→abort→raise
        // chains run several KiB deep; 320 qwords missed the throw site.
        for i in 0..2048u64 {
            let addr = rsp + i * 8;
            let mut b = [0u8; 8];
            if crate::memory::copy_from_user(&mut b, addr).is_err() {
                break;
            }
            let val = u64::from_le_bytes(b);
            if val >= 0x0000_8000_0000_0000 {
                continue;
            }
            for v in proc.vmas.iter() {
                let s = v.start.as_u64();
                let e = v.end.as_u64();
                if val >= s && val < e {
                    let off = val - s;
                    if let Some(fp) = &v.file_path {
                        let fpos = v.file_offset + off;
                        crate::println!(
                            "[SIGSTK]   [{}] 0x{:x} -> {} +0x{:x} (f+0x{:x})",
                            i,
                            val,
                            fp,
                            off,
                            fpos
                        );
                    } else {
                        let fpos = v.file_offset + off;
                        crate::println!(
                            "[SIGSTK]   [{}] 0x{:x} -> exec/anon +0x{:x} (f+0x{:x})",
                            i,
                            val,
                            off,
                            fpos
                        );
                    }
                    break;
                }
            }
        }
    }

    pub fn send_signal(&self, target: Pid, signum: u8) -> bool {
        use crate::process::signal::{SignalDisposition, disposition_for, sig};

        let proc_arc = match self.get_process(target) {
            Some(p) => p,
            None => return false,
        };
        // Never spin on a process lock: a preempted context may own it.
        // Lockless fallback matches schedule/fork/notify_exit.
        let mut terminated = false;
        {
            let mut proc_guard = proc_arc.try_lock();
            let proc: &mut Process = match proc_guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            if !proc.signals.send(signum) {
                return false; // signum out of range
            }
            // DIAG: dump user stack for fatal signals regardless of
            // disposition — hyprland installs a SIGABRT crash handler, so
            // the Terminate arm below never runs and the abort caller is
            // hidden. Remove when done.
            if matches!(
                signum,
                sig::SIGABRT
                    | sig::SIGSEGV
                    | sig::SIGBUS
                    | sig::SIGFPE
                    | sig::SIGILL
                    | sig::SIGTRAP
            ) {
                Self::dump_signal_stack(proc, signum);
            }
            // Apply the kernel-side disposition now, so kill(2) and
            // terminal-generated signals take effect immediately instead of
            // sitting in the pending mask forever. Handlers stay queued.
            match disposition_for(&proc.signals, signum) {
                SignalDisposition::Ignore => {
                    proc.signals.pending &= !(1 << (signum - 1));
                }
                SignalDisposition::Defer | SignalDisposition::Handler(_) => {}
                SignalDisposition::Terminate(code) => {
                    // SIGKILL keeps its historical -1 marker for existing
                    // callers; every other terminating signal records
                    // 128 + signo so a parent sees a non-zero status.
                    if signum == sig::SIGKILL {
                        proc.exit_code = -1;
                        proc.state = ProcessState::Exited(-1);
                    } else {
                        proc.exit_code = code;
                        proc.state = ProcessState::Exited(code);
                    }
                    terminated = true;
                }
                SignalDisposition::Stop => {
                    proc.state = ProcessState::Blocked;
                }
            }
            if signum == sig::SIGCONT && proc.state == ProcessState::Blocked {
                proc.state = ProcessState::Ready;
                self.push_ready(target, proc.vruntime);
            }
        }
        // A deferred default-stop signal (SIGTSTP/SIGTTIN/SIGTTOU from a
        // terminal) must actually stop the process; without this it stayed
        // Ready and a stopped shell job never noticed its own stop.
        if matches!(
            signum,
            crate::process::signal::sig::SIGSTOP
                | crate::process::signal::sig::SIGTSTP
                | crate::process::signal::sig::SIGTTIN
                | crate::process::signal::sig::SIGTTOU
        ) {
            let mut guard = proc_arc.try_lock();
            let proc: &mut Process = match guard.as_mut() {
                Some(g) => &mut **g,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            if proc.state == ProcessState::Ready || proc.state == ProcessState::Running {
                proc.state = ProcessState::Blocked;
            }
        }
        // notify_exit re-locks the process, so it must run after the guard is
        // dropped. It wakes the parent (SIGCHLD) and any join waiters.
        if terminated {
            self.notify_exit(target);
        }
        true
    }

    /// Send `signum` to every process whose process group is `pgid`.
    ///
    /// Used by the terminal line discipline for Ctrl-C / Ctrl-\\ / Ctrl-Z, and
    /// by `kill(-pgid, sig)`. Returns how many processes the signal reached.
    pub fn send_signal_to_process_group(&self, pgid: Pid, signum: u8) -> usize {
        let targets: alloc::vec::Vec<Pid> = {
            let table = self.process_table.read();
            table
                .tasks
                .iter()
                .filter_map(|(&pid, proc_arc)| match proc_arc.try_lock() {
                    Some(p) if p.pgid == pgid => Some(pid),
                    _ => None,
                })
                .collect()
        };
        let mut sent = 0;
        for pid in targets {
            if self.send_signal(pid, signum) {
                sent += 1;
            }
        }
        sent
    }

    /// Try to pick a UI-boosted process. Returns Some(pid) if a boosted
    /// process is Ready and within the 8ms boost window. Also cleans up
    /// expired boosts and collects wake-to-run latency metrics.
    fn try_pick_boosted(&self) -> Option<Pid> {
        const BOOST_WINDOW: u64 = 18_400_000; // ~8ms at 2.3GHz
        let boost_pid = Pid(self
            .ui_boost_pid
            .swap(0, core::sync::atomic::Ordering::Acquire));
        if boost_pid.0 == 0 {
            return None;
        }
        let now = unsafe { core::arch::x86_64::_rdtsc() };
        if let Some(proc_arc) = self.get_process(boost_pid) {
            let mut proc_guard = proc_arc.try_lock();
            let proc = match &mut proc_guard {
                Some(p) => &mut **p,
                None => unsafe { get_process_lockless(&proc_arc) },
            };
            if proc.state == ProcessState::Ready {
                let elapsed = now.wrapping_sub(proc.ui_wake_tsc);
                if elapsed < BOOST_WINDOW {
                    // Valid boost — collect latency metric
                    let tsc_per_us =
                        crate::timer::TSC_PER_US.load(core::sync::atomic::Ordering::Relaxed);
                    let wake_us = if tsc_per_us > 0 {
                        elapsed / tsc_per_us
                    } else {
                        0
                    };
                    let mut stats = self.last_ui_boost_stats.lock();
                    stats.ui_picks += 1;
                    stats.sum_wake_to_run_us += wake_us;
                    if wake_us > stats.max_wake_to_run_us {
                        stats.max_wake_to_run_us = wake_us;
                    }
                    return Some(boost_pid);
                } else {
                    // Boost window expired — demote to normal queue (already in ready_queues from unblock)
                    self.last_ui_boost_stats.lock().budget_expired += 1;
                }
            }
        }
        None
    }

    /// Called from the APIC/PIT timer ISR (interrupt context).
    /// MUST NOT block on a process lock — the kernel often holds a process
    /// lock with interrupts enabled, and an ISR that spins on it is a
    /// classic hard deadlock (the holder can never run to release the lock
    /// because this ISR is hogging the CPU). Use `try_lock` and skip work
    /// we can't grab right now — the next tick will retry.
    pub fn tick(&self) {
        let _t = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(pid) = self.current_pid() {
            // ISR context: try_read so a writer preempted with IRQs on
            // cannot wedge this handler. Skip the vruntime charge this tick
            // on contention — next tick retries.
            let proc_arc = self.process_table.try_read().and_then(|t| t.get(pid));
            if let Some(proc_arc) = proc_arc {
                // try_lock first; a syscall context often holds the process
                // lock for the whole syscall, so try_lock alone freezes
                // vruntime at 0 and the ready-queue pid tie-break starves
                // children forever (fork wait4 hang). Lockless fallback
                // matches schedule()/fork()/notify_exit().
                if let Some(mut proc) = proc_arc.try_lock() {
                    proc.vruntime += 1;
                } else {
                    let p = unsafe { get_process_lockless(&proc_arc) };
                    p.vruntime = p.vruntime.wrapping_add(1);
                }
            }
        }
        #[cfg(feature = "sched-debug")]
        {
            // Diagnostic output once per second (100 ticks @ 10ms/tick)
            static LAST_LOG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
            let ticks = self.ticks.load(Ordering::Relaxed);
            if ticks.saturating_sub(LAST_LOG.load(Ordering::Relaxed)) >= 100 {
                LAST_LOG.store(ticks, Ordering::Relaxed);
                // Direct port write (bypasses SERIAL1 lock) to verify timer is firing
                unsafe {
                    use x86_64::instructions::port::Port;
                    let mut port: Port<u8> = Port::new(0x3F8);
                    // Wait for transmitter to be ready (bit 5 of line status register)
                    let mut lsr: Port<u8> = Port::new(0x3FD);
                    while (lsr.read() & 0x20) == 0 {
                        core::hint::spin_loop()
                    }
                    port.write(b'T');
                }
                crate::println!("[Diag Ticks] ticks={}", ticks);

                // [SCHED_ZIQA_UI] metrics once per second
                let total_boosts = self.total_ui_boosts.swap(0, Ordering::Relaxed);
                let stats = {
                    let mut s = self.last_ui_boost_stats.lock();
                    let r = *s;
                    *s = UiBoostStats::new();
                    r
                };
                let avg_wake = if stats.ui_picks > 0 {
                    stats.sum_wake_to_run_us / stats.ui_picks
                } else {
                    0
                };
                let normal_picks = stats.total_picks.saturating_sub(stats.ui_picks);
                crate::println!(
                    "[SCHED_ZIQA_UI] boosts={} ui_picks={} budget_expired={} avg_wake_to_run_us={} max_wake_to_run_us={} normal_picks={} starvation_prevented={} preempt={} current={:?}",
                    total_boosts,
                    stats.ui_picks,
                    stats.budget_expired,
                    avg_wake,
                    stats.max_wake_to_run_us,
                    normal_picks,
                    stats.starvation_prevented,
                    preemption_enabled(),
                    self.current_pid().map(|p| p.0),
                );

                if let Some(table) = self.process_table.try_read() {
                    crate::println!("[Diag] Scheduler state at {} ms:", ticks * 10);
                    for (&pid, proc_arc) in table.tasks.iter() {
                        if let Some(proc) = proc_arc.try_lock() {
                            crate::println!(
                                "  PID {}: State={:?}, ABI={:?}",
                                pid.0,
                                proc.state,
                                proc.abi
                            );
                        }
                    }
                }
            } // sched-debug diagnostics
        }
    }

    pub fn schedule(&self) {
        #[cfg(feature = "sched-debug")]
        {
            // Never print while holding ready_queues: this is called with
            // interrupts enabled, and the timer ISR's wake path takes the
            // same lock. Format under the lock, drop it, then print.
            let (len, entries) = crate::arch::without_interrupts(|| {
                let rq = self.ready_queues.lock();
                let mut s = alloc::string::String::new();
                for &(v, p) in rq.queues.iter() {
                    s.push_str(&alloc::format!("({},{} ", p.0, v));
                }
                (rq.queues.len(), s)
            });
            sdbg!(
                "[RQ-DBG] len={} entries=[{}] cur={:?}",
                len,
                entries,
                self.current_pid().map(|p| p.0)
            );
        }
        let interrupts_enabled = crate::arch::interrupts_enabled();
        if interrupts_enabled {
            crate::arch::disable_interrupts();
        }

        // Prefer UI-boosted process if within boost window
        let mut boost_next = self.try_pick_boosted();

        loop {
            // Keep the queue entry so a contended process lock can be handled
            // by re-inserting the task instead of dropping it forever.
            let mut dequeued: Option<(u64, Pid)> = None;
            let next_pid = match boost_next.take() {
                Some(pid) => Some(pid),
                None => self.pop_ready_entry().map(|(vruntime, pid)| {
                    dequeued = Some((vruntime, pid));
                    pid
                }),
            };
            let new_pid = match next_pid {
                Some(pid) => pid,
                None => {
                    sdbg!("[SCHED-DBG] schedule: ready queue empty");
                    if interrupts_enabled {
                        crate::arch::enable_interrupts();
                    }
                    return;
                }
            };
            sdbg!("[SCHED-DBG] schedule popped pid={}", new_pid.0);

            let old_pid = self.current_pid();
            sdbg!("[SCHED-DBG] pid={} got arc", new_pid.0);

            let new_proc_arc = match self.get_process(new_pid) {
                Some(p) => p,
                None => {
                    crate::println!(
                        "[Scheduler WARNING] Ready task PID {} missing from table, skipping!",
                        new_pid.0
                    );
                    continue;
                }
            };
            let new_state = match new_proc_arc.try_lock() {
                Some(p) => p.state,
                None => unsafe { get_process_lockless(&new_proc_arc) }.state,
            };
            sdbg!("[SCHED-DBG] pid={} state={:?}", new_pid.0, new_state);
            // A Blocked/Exited process must never be re-selected, even when
            // it is the current process: sleep_ms() marks the current task
            // Blocked but leaves it in the ready queue, and the vruntime tie
            // (all zero) makes old_pid == new_pid win every pop. Without this
            // guard schedule() returns to the blocked parent forever and the
            // child never runs (fork wait4 hang).
            if new_state != ProcessState::Ready {
                continue;
            }
            if old_pid == Some(new_pid) {
                // Same process selected again (likely after yield). Charge its run time and update last_run_tsc.
                if let Some(mut p) = new_proc_arc.try_lock() {
                    let now = unsafe { core::arch::x86_64::_rdtsc() };
                    let elapsed = if p.last_run_tsc == 0 {
                        0
                    } else {
                        now.wrapping_sub(p.last_run_tsc)
                    };
                    let cycles_per_us = crate::timer::TSC_PER_US
                        .load(core::sync::atomic::Ordering::Relaxed)
                        .max(1);
                    let elapsed_us =
                        (elapsed / cycles_per_us).min(crate::timer::MAX_VRUNTIME_CHARGE_US);
                    p.vruntime += vruntime_charge(p.priority, elapsed_us);
                    p.last_run_tsc = now;
                    p.state = ProcessState::Running;
                } else {
                    let p = unsafe { get_process_lockless(&new_proc_arc) };
                    let now = unsafe { core::arch::x86_64::_rdtsc() };
                    let elapsed = if p.last_run_tsc == 0 {
                        0
                    } else {
                        now.wrapping_sub(p.last_run_tsc)
                    };
                    let cycles_per_us = crate::timer::TSC_PER_US
                        .load(core::sync::atomic::Ordering::Relaxed)
                        .max(1);
                    let elapsed_us =
                        (elapsed / cycles_per_us).min(crate::timer::MAX_VRUNTIME_CHARGE_US);
                    p.vruntime += vruntime_charge(p.priority, elapsed_us);
                    p.last_run_tsc = now;
                    p.state = ProcessState::Running;
                }
                if interrupts_enabled {
                    crate::arch::enable_interrupts();
                }
                return;
            }

            self.set_current_pid(Some(new_pid));
            let old_proc_arc = old_pid.and_then(|id| self.get_process(id));
            let old_proc_raw: *mut Process = {
                #[cfg(target_arch = "x86_64")]
                {
                    let raw = crate::arch::x86_64::per_cpu::current_cpu()
                        .current_process_raw
                        .load(Ordering::Relaxed) as *mut Process;
                    if !raw.is_null() && old_pid == Some(unsafe { (*raw).pid }) {
                        raw
                    } else {
                        core::ptr::null_mut()
                    }
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    core::ptr::null_mut()
                }
            };

            // Save FS/GS base of the old process without blocking on its lock.
            #[cfg(target_arch = "x86_64")]
            {
                use x86_64::registers::model_specific::Msr;
                let fs_msr = Msr::new(0xC0000100);
                let kgs_msr = Msr::new(0xC0000102);
                let fs = unsafe { fs_msr.read() };
                let gs = unsafe { kgs_msr.read() };
                if !old_proc_raw.is_null() {
                    unsafe {
                        (*old_proc_raw).fs_base = fs;
                        (*old_proc_raw).gs_base = gs;
                    }
                } else if let Some(old_arc) = old_proc_arc.clone() {
                    // Never spin on a process lock (see preempt_current):
                    // a preempted context may own it.
                    let mut g = old_arc.try_lock();
                    let old_proc: &mut Process = match g.as_mut() {
                        Some(p) => &mut **p,
                        None => unsafe { get_process_lockless(&old_arc) },
                    };
                    old_proc.fs_base = fs;
                    old_proc.gs_base = gs;
                }
            }
            let (new_cr3, new_sp, new_kstack_top, new_proc_ptr) = {
                let mut new_proc_guard = new_proc_arc.try_lock();
                let new_proc: &mut Process = match new_proc_guard.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&new_proc_arc) },
                };
                self.last_ui_boost_stats.lock().total_picks += 1;
                new_proc.state = ProcessState::Running;
                new_proc.dispatch_count = new_proc.dispatch_count.saturating_add(1);
                new_proc.last_run_tsc = unsafe { core::arch::x86_64::_rdtsc() };
                new_proc.sched_tick_at_dispatch = self.ticks.load(Ordering::Relaxed);
                let new_proc_ptr = &mut *new_proc as *mut Process as u64;

                let cr3 =
                    if new_proc.abi == AbiKind::ZiqaNative && new_proc.page_table_frame.is_none() {
                        let phys_addr = KERNEL_CR3.load(Ordering::SeqCst);
                        if phys_addr != 0 {
                            Some(x86_64::structures::paging::PhysFrame::containing_address(
                                x86_64::PhysAddr::new(phys_addr),
                            ))
                        } else {
                            None
                        }
                    } else {
                        new_proc.page_table_frame
                    };

                (
                    cr3,
                    new_proc.kernel_stack_ptr,
                    new_proc.kernel_stack_top,
                    new_proc_ptr,
                )
            };
            #[cfg(target_arch = "x86_64")]
            crate::arch::x86_64::per_cpu::current_cpu()
                .current_process_raw
                .store(new_proc_ptr, Ordering::Relaxed);

            // Load FS/GS base of the new process. Never early-return here:
            // current_pid/current_process_raw were already committed above, so
            // bailing out desyncs the scheduler from the CPU and a later
            // switch_context writes a foreign RSP into another process's
            // kernel_stack_ptr. Fall back to the lockless borrow on contention.
            #[cfg(target_arch = "x86_64")]
            {
                use x86_64::registers::model_specific::Msr;
                let mut fs_msr = Msr::new(0xC0000100);
                let mut kgs_msr = Msr::new(0xC0000102);
                let mut g = new_proc_arc.try_lock();
                let new_proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&new_proc_arc) },
                };
                unsafe {
                    fs_msr.write(new_proc.fs_base);
                    kgs_msr.write(new_proc.gs_base);
                }
            }
            // Boot-only breadcrumb: prove the switch into a userspace PID
            // (Orbital = PID 2) is actually attempted and that its CR3 loads.
            static FIRST_USER_SWITCH: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !FIRST_USER_SWITCH.swap(true, core::sync::atomic::Ordering::Relaxed) {
                crate::println!(
                    "[SCHED_FIRST_SWITCH] -> pid={} cr3={:?} sp={:#x} kstack_top={:#x}",
                    new_pid.0,
                    new_cr3.map(|f| f.start_address().as_u64()),
                    new_sp,
                    new_kstack_top
                );
            }
            if let Some(frame) = new_cr3 {
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    x86_64::registers::control::Cr3::write(
                        frame,
                        x86_64::registers::control::Cr3Flags::empty(),
                    );
                }
            }
            crate::arch::update_trap_stacks(new_kstack_top);
            #[cfg(feature = "sched-debug")]
            {
                if new_pid.0 == 3 || new_pid.0 == 4 {
                    let ret_addr = unsafe { *(new_sp as *const u64).add(6) };
                    sdbg!(
                        "[SCHED-DBG] switch -> pid={} state={:?} sp={:#x} ret_addr={:#x} cr3={:?}",
                        new_pid.0,
                        new_state,
                        new_sp,
                        ret_addr,
                        new_cr3.map(|f| f.start_address().as_u64())
                    );
                } else {
                    sdbg!(
                        "[SCHED-DBG] switch -> pid={} state={:?} sp={:#x} cr3={:?}",
                        new_pid.0,
                        new_state,
                        new_sp,
                        new_cr3.map(|f| f.start_address().as_u64())
                    );
                }
            }
            let old_fpu_ptr: *mut crate::arch::x86_64::FpuState = if !old_proc_raw.is_null() {
                unsafe { &mut (*old_proc_raw).fpu_state as *mut crate::arch::x86_64::FpuState }
            } else if let Some(old_arc) = old_proc_arc.clone() {
                // Never spin on a process lock (see preempt_current).
                let mut g = old_arc.try_lock();
                let old_proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&old_arc) },
                };
                &mut old_proc.fpu_state as *mut crate::arch::x86_64::FpuState
            } else {
                core::ptr::null_mut()
            };
            // try_lock + lockless fallback, never a blocking lock: a blocked
            // lock here (with current_pid already committed) desyncs the
            // scheduler from the CPU before switch_context runs.
            let new_fpu_ptr = {
                let mut g = new_proc_arc.try_lock();
                let proc: &mut Process = match g.as_mut() {
                    Some(p) => &mut **p,
                    None => unsafe { get_process_lockless(&new_proc_arc) },
                };
                &proc.fpu_state as *const _
            };

            // Save old FPU (live regs = old context) BEFORE restoring new.
            if !old_fpu_ptr.is_null() {
                unsafe {
                    crate::arch::save_fpu(old_fpu_ptr);
                }
            }
            unsafe {
                crate::arch::restore_fpu(new_fpu_ptr);
            }

            if old_proc_arc.is_some() || !old_proc_raw.is_null() {
                let old_sp_ptr = if !old_proc_raw.is_null() {
                    let old_proc = unsafe { &mut *old_proc_raw };
                    let now = unsafe { core::arch::x86_64::_rdtsc() };
                    let elapsed = if old_proc.last_run_tsc == 0 {
                        0
                    } else {
                        now.wrapping_sub(old_proc.last_run_tsc)
                    };
                    let cycles_per_us = crate::timer::TSC_PER_US
                        .load(core::sync::atomic::Ordering::Relaxed)
                        .max(1);
                    let elapsed_us =
                        (elapsed / cycles_per_us).min(crate::timer::MAX_VRUNTIME_CHARGE_US);
                    old_proc.vruntime += vruntime_charge(old_proc.priority, elapsed_us);

                    // A task marked Ready by a caller that did not enqueue it
                    // (e.g. SCHED_YIELD) must be put back, or switching away
                    // strands it with no queue entry forever.
                    if old_proc.state == ProcessState::Running {
                        old_proc.state = ProcessState::Ready;
                    }
                    if old_proc.state == ProcessState::Ready {
                        self.push_ready(old_proc.pid, old_proc.vruntime);
                    }
                    &mut old_proc.kernel_stack_ptr as *mut u64
                } else {
                    let old_arc = old_proc_arc.clone().unwrap();
                    // Never spin on a process lock (see preempt_current).
                    let mut g = old_arc.try_lock();
                    let old_proc: &mut Process = match g.as_mut() {
                        Some(p) => &mut **p,
                        None => unsafe { get_process_lockless(&old_arc) },
                    };
                    let now = unsafe { core::arch::x86_64::_rdtsc() };
                    let elapsed = if old_proc.last_run_tsc == 0 {
                        0
                    } else {
                        now.wrapping_sub(old_proc.last_run_tsc)
                    };
                    let cycles_per_us = crate::timer::TSC_PER_US
                        .load(core::sync::atomic::Ordering::Relaxed)
                        .max(1);
                    let elapsed_us =
                        (elapsed / cycles_per_us).min(crate::timer::MAX_VRUNTIME_CHARGE_US);
                    old_proc.vruntime += vruntime_charge(old_proc.priority, elapsed_us);

                    // A task marked Ready by a caller that did not enqueue it
                    // (e.g. SCHED_YIELD) must be put back, or switching away
                    // strands it with no queue entry forever.
                    if old_proc.state == ProcessState::Running {
                        old_proc.state = ProcessState::Ready;
                    }
                    if old_proc.state == ProcessState::Ready {
                        self.push_ready(old_proc.pid, old_proc.vruntime);
                    }
                    &mut old_proc.kernel_stack_ptr as *mut u64
                };
                unsafe {
                    // FPU state was already saved above (before restore_fpu).
                    // Saving again here would capture the NEW process's FPU
                    // state (loaded by restore_fpu) into the OLD process's
                    // buffer, corrupting it — non-deterministic ld.so flake.
                    crate::arch::switch_context(old_sp_ptr, new_sp);
                }
            } else {
                let mut dummy: u64 = 0;
                unsafe {
                    crate::arch::switch_context(&mut dummy as *mut u64, new_sp);
                }
            }
            break;
        }

        if interrupts_enabled {
            crate::arch::enable_interrupts();
        }
    }

    pub fn push_ready(&self, pid: Pid, vruntime: u64) {
        crate::arch::without_interrupts(|| {
            self.ready_queues.lock().push(pid, vruntime);
        });
    }

    pub fn pop_ready(&self) -> Option<Pid> {
        crate::arch::without_interrupts(|| self.ready_queues.lock().pop_lowest())
    }

    /// Like `pop_ready`, but keeps the vruntime so the caller can re-queue
    /// the task if it cannot be switched to right now.
    pub fn pop_ready_entry(&self) -> Option<(u64, Pid)> {
        crate::arch::without_interrupts(|| self.ready_queues.lock().pop_lowest_entry())
    }

    pub fn get_process(&self, pid: Pid) -> Option<Arc<Mutex<Process>>> {
        self.process_table.read().get(pid)
    }

    pub fn wake_sleeping_mask(&self, woken_mask: u64) {
        let table = self.process_table.read();
        for p in table.tasks.values() {
            let mut proc = p.lock();
            if proc.state == ProcessState::Blocked {
                let bit = proc.pid.0;
                if bit < 64 && (woken_mask & (1 << bit)) != 0 {
                    proc.state = ProcessState::Ready;
                    self.push_ready(proc.pid, proc.vruntime);
                }
            }
        }
    }

    pub fn set_current(&self, pid: Pid) -> bool {
        if self.get_process(pid).is_some() {
            self.set_current_pid(Some(pid));
            true
        } else {
            false
        }
    }

    pub fn list_pids(&self) -> Vec<Pid> {
        let table = self.process_table.read();
        table.tasks.keys().cloned().collect()
    }

    pub fn init_boot_process(&self) {
        crate::arch::without_interrupts(|| {
            let pid = self.pid_allocator.lock().alloc_pid();
            let mut proc =
                Process::new(pid, AbiKind::ZiqaNative, VirtAddr::new(0), VirtAddr::new(0));
            let kstack = alloc::vec![0u8; 131072];
            let top = kstack.as_ptr() as u64 + 131072;
            proc.kernel_stack = Some(kstack);
            proc.kernel_stack_top = top;
            proc.state = ProcessState::Running;

            let proc_arc = Arc::new(Mutex::new(proc));

            #[cfg(target_arch = "x86_64")]
            {
                let mut p = proc_arc.lock();
                let new_proc_ptr = &mut *p as *mut Process as u64;
                crate::arch::x86_64::per_cpu::current_cpu()
                    .current_process_raw
                    .store(new_proc_ptr, core::sync::atomic::Ordering::Relaxed);
            }

            let mut table = self.process_table.write();
            table.tasks.insert(pid, proc_arc);
            self.set_current_pid(Some(pid));
        });
    }
}

pub static SCHEDULER: Scheduler = Scheduler::new();

/// Gate for timer-driven preemption. Set to `true` once boot/init is complete
/// and the shell is about to start. Until then, the timer handler will NOT
/// call `schedule()`, preventing the boot process from being preempted
/// mid-startup into a freshly-spawned user process.
static PREEMPTION_ENABLED: AtomicBool = AtomicBool::new(false);

/// Signal that preemptive scheduling may begin.
pub fn enable_preemption() {
    PREEMPTION_ENABLED.store(true, Ordering::Release);
}

/// Stop timer-driven preemption while the foreground kernel shell owns input.
pub fn disable_preemption() {
    PREEMPTION_ENABLED.store(false, Ordering::Release);
}

/// Check whether timer-driven preemption is allowed.
pub fn preemption_enabled() -> bool {
    PREEMPTION_ENABLED.load(Ordering::Acquire)
}

pub fn preempt_current() {
    SCHEDULER.preempt_current();
}
pub fn tick() {
    SCHEDULER.tick();
}
pub fn spawn(abi: AbiKind, entry: VirtAddr, stack: VirtAddr) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn(abi, entry, stack))
}
pub fn spawn_kthread(entry: fn(*const ()), arg: *const ()) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_kthread(entry, arg))
}
/// Standard capability set for spawned userland processes.
/// Excludes DeviceIo (raw port/MMIO access stays kernel-only).
fn grant_user_caps(proc: &mut Process) {
    use crate::capability::{Permissions, ResourceKind};
    let full = Permissions::full();
    for kind in [
        ResourceKind::File,
        ResourceKind::Memory,
        ResourceKind::IpcChannel,
        ResourceKind::ProcessCreate,
        ResourceKind::Network,
    ] {
        proc.capabilities.grant(kind, full, 0, None);
    }
}

pub fn spawn_elf(binary: &[u8]) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_elf(binary))
}
pub fn spawn_redox_elf(binary: &[u8]) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_redox_elf(binary))
}
pub fn spawn_elf_from_vec(binary: Vec<u8>) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_elf_from_vec(binary))
}
pub fn spawn_elf_with_args(binary: Vec<u8>, argv: Vec<Vec<u8>>, envp: Vec<Vec<u8>>) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_elf_with_args(binary, argv, envp))
}
pub fn spawn_redox_elf_from_vec(binary: Vec<u8>) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_redox_elf_from_vec(binary))
}

/// Spawn a Redox ELF with explicit argv/envp (snapshot restore of Redox processes).
pub fn spawn_redox_elf_with_args(
    binary: Vec<u8>,
    argv: Vec<Vec<u8>>,
    envp: Vec<Vec<u8>>,
) -> Option<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.spawn_redox_elf_with_args(binary, argv, envp))
}
/// Safely obtain a mutable reference to a process locklessly, even if the lock is held,
/// by exploiting the known layout of spin::Mutex. This is safe because when a process
/// is Blocked or sleeping, it is not running on any CPU, so no other thread is modifying it.
/// True when `pid` is the process currently running on *this* CPU. Only then
/// is the lockless borrow sound: the dispatcher holding the lock is this same
/// CPU, so no other CPU can be mutating the process.
fn is_current_cpu_process(pid: Pid) -> bool {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let raw = crate::arch::x86_64::per_cpu::current_cpu()
            .current_process_raw
            .load(core::sync::atomic::Ordering::Relaxed);
        raw != 0 && (*(raw as *const Process)).pid == pid
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        SCHEDULER.current_pid() == Some(pid)
    }
}

pub unsafe fn get_process_lockless(proc_arc: &Arc<Mutex<Process>>) -> &mut Process {
    unsafe {
        let spin_mutex = &*(Arc::as_ptr(proc_arc) as *const spin::mutex::SpinMutex<Process>);
        let proc_raw = spin_mutex.as_mut_ptr();
        &mut *proc_raw
    }
}

pub fn with_process<F, R>(pid: Pid, f: F) -> Option<R>
where
    F: FnOnce(&Process) -> R,
{
    crate::arch::without_interrupts(|| {
        let proc_arc = SCHEDULER.get_process(pid)?;
        if let Some(proc) = proc_arc.try_lock() {
            Some(f(&proc))
        } else if is_current_cpu_process(pid) {
            // Same-CPU current task: the syscall dispatcher already owns this
            // lock. Never forge a reference to a process owned by another CPU.
            let proc = unsafe { get_process_lockless(&proc_arc) };
            Some(f(proc))
        } else {
            None
        }
    })
}

pub fn with_process_mut<F, R>(pid: Pid, f: F) -> Option<R>
where
    F: FnOnce(&mut Process) -> R,
{
    crate::arch::without_interrupts(|| {
        let proc_arc = SCHEDULER.get_process(pid)?;
        if let Some(mut proc) = proc_arc.try_lock() {
            Some(f(&mut proc))
        } else if is_current_cpu_process(pid) {
            // Same-CPU current task: the syscall dispatcher already owns this
            // lock. Never forge a reference to a process owned by another CPU.
            let proc = unsafe { get_process_lockless(&proc_arc) };
            Some(f(proc))
        } else {
            None
        }
    })
}
/// Wake one process by PID. Works for any PID, unlike the 64-bit mask API.
pub fn wake_pid(pid: Pid) {
    if let Some(proc_arc) = SCHEDULER.get_process(pid) {
        crate::arch::without_interrupts(|| {
            if let Some(mut proc) = proc_arc.try_lock() {
                if proc.state == ProcessState::Blocked {
                    proc.unblock();
                }
            }
        });
    }
}

pub fn wake_sleeping(woken_mask: u64) {
    crate::arch::without_interrupts(|| SCHEDULER.wake_sleeping_mask(woken_mask));
}
// ── Kernel-thread public API ──────────────────────────────────────────────────
//
// Free-function shims around the scheduler's kthread methods. These exist
// so the rest of the kernel (drivers, IP stack, worker pool) can spawn,
// join, and cancel kthreads without having to lock `SCHEDULER` directly.
// All of them wrap the underlying call in `without_interrupts` so the
// process state and ready queues are updated atomically.

/// Block the current task until `pid` exits (or is canceled) and return
/// its exit code. Returns `-1` if the pid is unknown.
pub fn join_kthread(pid: Pid) -> i64 {
    crate::arch::without_interrupts(|| SCHEDULER.join_kthread(pid))
}

/// Force a kthread (or any task) into `Canceled` state and unblock its
/// joiners. Returns `false` if the pid is unknown or already exited.
pub fn cancel_kthread(pid: Pid) -> bool {
    crate::arch::without_interrupts(|| SCHEDULER.cancel_kthread(pid))
}

/// Voluntarily terminate the current kthread. Never returns.
pub fn exit_current_kthread(code: i64) -> ! {
    // No IRQ-off wrapper needed — `exit_current_kthread` itself disables
    // interrupts before flipping state and calling `schedule`.
    SCHEDULER.exit_current_kthread(code)
}

/// One-shot scheduler bootstrap. Initializes the PID allocator and installs
/// PID 0 (the boot/idle process) into the process table.
pub fn init() {
    SCHEDULER.init_boot_process();
}

// ── Safe current-task accessors ───────────────────────────────────────────────
//
// `current_task()` / `current_task_mut()` return an `Arc<Mutex<Process>>` whose
// lock is then held by the caller **with interrupts enabled**. If the APIC
// timer ISR fires before the caller drops the lock, `scheduler::tick()` would
// try to re-lock the same process and spin forever, deadlocking the kernel.
//
// Use the `with_current_task` / `with_current_task_mut` helpers below instead:
// they run the closure with interrupts disabled AND the process lock held, so
// the lock is never observable to the ISR in an inconsistent state.
//
// The raw `current_task` accessors are kept for now (with a `try_lock` flavor
// for ISR context) but new code should prefer the closure-based helpers.

/// Run `f` with a shared borrow of the current process. Interrupts are
/// disabled for the duration of the call so the timer ISR can't observe
/// (or deadlock on) the process lock.
pub fn with_current_task<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&Process) -> R,
{
    crate::arch::without_interrupts(|| {
        let pid = SCHEDULER.current_pid()?;
        let proc_arc = SCHEDULER.get_process(pid)?;
        if let Some(proc) = proc_arc.try_lock() {
            return Some(f(&proc));
        }
        // The dispatcher on this CPU already holds the current task's lock;
        // borrow it locklessly instead of self-deadlocking on lock().
        let proc = unsafe { get_process_lockless(&proc_arc) };
        Some(f(proc))
    })
}

/// Run `f` with an exclusive borrow of the current process. See
/// `with_current_task` for the rationale.
pub fn with_current_task_mut<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut Process) -> R,
{
    crate::arch::without_interrupts(|| {
        let pid = SCHEDULER.current_pid()?;
        let proc_arc = SCHEDULER.get_process(pid)?;
        if let Some(mut proc) = proc_arc.try_lock() {
            return Some(f(&mut proc));
        }
        // The dispatcher on this CPU already holds the current task's lock;
        // borrow it locklessly instead of self-deadlocking on lock().
        let proc = unsafe { get_process_lockless(&proc_arc) };
        Some(f(proc))
    })
}

/// Try to lock the current process without blocking. Returns `None` if the
/// lock is contended — safe to call from interrupt context.
pub fn try_current_task<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut Process) -> R,
{
    let pid = SCHEDULER.current_pid()?;
    let proc_arc = SCHEDULER.get_process(pid)?;
    if let Some(mut proc) = proc_arc.try_lock() {
        Some(f(&mut proc))
    } else {
        #[cfg(target_arch = "x86_64")]
        {
            let raw = crate::arch::x86_64::per_cpu::current_cpu()
                .current_process_raw
                .load(core::sync::atomic::Ordering::Relaxed);
            if raw != 0 {
                let proc = unsafe { &mut *(raw as *mut Process) };
                if proc.pid == pid {
                    return Some(f(proc));
                }
            }
        }
        None
    }
}

/// Read-only access to a non-current process. Safe in any context.
pub fn current_task() -> Option<Arc<Mutex<Process>>> {
    crate::arch::without_interrupts(|| {
        SCHEDULER
            .current_pid()
            .and_then(|pid| SCHEDULER.get_process(pid))
    })
}

/// **Unsafe** raw accessor for the current process — kept only for legacy
/// callers. The returned `Arc<Mutex<Process>>` lock is held with interrupts
/// ENABLED, which can deadlock against the APIC timer ISR if held for any
/// non-trivial work. Prefer `with_current_task` / `with_current_task_mut`.
#[deprecated(
    note = "process lock is held with IRQs on; can deadlock against timer ISR. Use with_current_task(_mut) instead."
)]
pub fn current_task_mut() -> Option<Arc<Mutex<Process>>> {
    current_task()
}
pub fn list_pids() -> Vec<Pid> {
    crate::arch::without_interrupts(|| SCHEDULER.list_pids())
}
pub fn yield_now() {
    SCHEDULER.schedule();
}

/// Replace a process with a new ELF binary (execve).
/// This clears old mappings, loads the new binary, and resets CPU state.
pub fn exec_process(
    pid: Pid,
    path: &str,
    binary: &[u8],
    args: &[&[u8]],
    env: &[&[u8]],
) -> Result<(), &'static str> {
    crate::arch::without_interrupts(|| {
        let registry = crate::init_abi_registry();
        let plugin = registry
            .detect(binary)
            .ok_or("exec: unrecognized binary format")?;

        let proc_arc = SCHEDULER
            .get_process(pid)
            .ok_or("exec: process not found")?;
        // A preempted kernel context may still own this lock (syscall path or
        // timer preemption). Blocking here deadlocks with IRQs disabled, so
        // fall back to the lockless borrow used by `with_process_mut`.
        let mut guard = proc_arc.try_lock();
        let proc: &mut crate::process::Process = match guard.as_mut() {
            Some(g) => &mut **g,
            None => unsafe { get_process_lockless(&proc_arc) },
        };

        // Save old page table frame if using per-process tables
        let old_frame = proc.page_table_frame;

        // Do not destroy the existing address space if allocation fails.
        let frame = crate::memory::paging::create_process_page_table()
            .ok_or("exec: page table allocation failed")?;
        proc.page_table_frame = Some(frame);

        // Clear old VMAs. Release memfd mapping references first; execve keeps
        // file descriptors but the address space is replaced.
        proc.release_memfd_maps();
        proc.vmas.clear();

        // Reset binary data for demand paging
        proc.binary_data = binary.to_vec();
        proc.cpu_state = crate::process::CpuState::zero();

        // Set up initial process state
        proc.stack_top = VirtAddr::new(0x7FFF_FFFF_000);
        proc.brk = 0x2000_0000;
        proc.mmap_bump = 0x7000_0000;
        proc.interpreter = None;
        proc.interp_base = None;
        proc.elf_phdr = 0;
        proc.elf_phent = 0;
        proc.elf_phnum = 0;
        proc.elf_entry = 0;
        proc.tls_template = None;

        // Populate argv/envp so init_process_stack writes them onto the
        // new user stack (argc/argv/envp/auxv layout).
        proc.argv = args.iter().map(|a| a.to_vec()).collect();
        proc.envp = env.iter().map(|a| a.to_vec()).collect();
        proc.exe_path = alloc::string::String::from(path);

        // Load the new ELF
        plugin
            .load(binary, proc)
            .map_err(|_| "exec: ELF load failed")?;

        // Reinit process stack
        init_process_stack(proc);

        // Register the main-thread stack as a VMA. execve cleared all VMAs and
        // the ELF loader only maps segments, so without this /proc/self/maps
        // has no [stack] entry — glibc's allocatestack/advise_stack_range then
        // computes freesize < size and SIGSEGVs, and stack growth below the
        // single mapped top page has no containing VMA to demand-page into.
        // Sized to RLIMIT_STACK (8 MiB); pages fault in on demand.
        const EXEC_STACK_SIZE: u64 = 8 * 1024 * 1024;
        let stack_end = proc.stack_top.as_u64();
        if stack_end > EXEC_STACK_SIZE {
            proc.add_region(Vma::from(crate::memory::MemoryRegion {
                start: VirtAddr::new(stack_end - EXEC_STACK_SIZE),
                size: EXEC_STACK_SIZE as usize,
                flags: crate::memory::paging::MemoryRegionFlags::read_write(),
                is_file_backed: false,
                file_path: None,
                file_offset: 0,
                file_size: 0,
                bco_hook: None,
            }));
        }

        // Set the entry point in CPU state. rsp was already set by
        // init_process_stack to the initial-stack layout (argc/argv/envp/auxv);
        // do not overwrite it with stack_top, which is the VMA anchor.
        proc.cpu_state.rip = proc.entry_point.as_u64();
        proc.cpu_state.cs = crate::arch::x86_64::gdt::user_code_selector().0 as u64;
        proc.cpu_state.ss = crate::arch::x86_64::gdt::user_data_selector().0 as u64;
        proc.cpu_state.rflags = 0x202;

        proc.state = ProcessState::Ready;

        // execve on the running process: activate the new address space now.
        // The syscall return path only restores RIP/RSP, not CR3.
        if crate::process::scheduler::SCHEDULER.current_pid() == Some(pid) {
            if let Some(frame) = proc.page_table_frame {
                unsafe {
                    x86_64::registers::control::Cr3::write(
                        frame,
                        x86_64::registers::control::Cr3Flags::empty(),
                    );
                }
            }
        }

        // Free old page table frames (best-effort). Never free the shared kernel table.
        if let Some(frame) = old_frame {
            let kernel_cr3 = KERNEL_CR3.load(core::sync::atomic::Ordering::SeqCst);
            if kernel_cr3 == 0 || frame.start_address().as_u64() != kernel_cr3 {
                crate::memory::paging::release_user_address_space(frame);
            }
        }

        Ok(())
    })
}

/// asm-friendly alias used by the trampoline to terminate the kthread.
/// Implemented in Rust so it can call into the scheduler without needing a
/// Rust→asm→Rust shim.
#[unsafe(no_mangle)]
pub extern "C" fn kthread_exit_trampoline() -> ! {
    SCHEDULER.exit_current_kthread(0)
}

/// `kthread_exit` — voluntarily terminate the current kthread.
///
/// Equivalent to `exit(0)` for a user process, but skips the user-stack
/// unwinding (kthreads don't have one). Use this from a kthread entry
/// function as an alternative to returning.
pub fn kthread_exit(code: i64) -> ! {
    SCHEDULER.exit_current_kthread(code)
}

fn init_process_stack(proc: &mut Process) {
    crate::arch::init_process_stack(proc);
}
