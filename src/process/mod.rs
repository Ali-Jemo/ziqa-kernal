/// Process management for ZiqaKernel
pub mod scheduler;
pub mod signal;
pub mod snapshot;
pub mod vma;

use crate::arch::x86_64::switch::TrapFrame;
use crate::capability::CapabilitySpace;
use crate::memory::VirtAddr;
use crate::process::vma::Vma;
use signal::SignalState;
use x86_64::structures::paging::PhysFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pid(pub u64);

impl Pid {
    pub fn as_usize(&self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiKind {
    LinuxElf,
    Wasm,
    ZiqaNative,
    RedoxElf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Created,
    Ready,
    Running,
    Blocked,
    Canceled,
    Exited(i64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CpuState {
    // Pushed by assembly stub (pop order)
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,

    // Pushed automatically by CPU on interrupt
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl CpuState {
    pub const fn zero() -> Self {
        Self {
            rax: 0,
            rcx: 0,
            rdx: 0,
            rbx: 0,
            rbp: 0,
            rsi: 0,
            rdi: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rip: 0,
            rflags: 0x202,
            cs: 8,
            ss: 0,
            rsp: 0,
        }
    }
}

// ── File Descriptor Table ─────────────────────────────────────────────────────

/// What a file descriptor points to
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdTarget {
    Stdin,
    Stdout,
    Stderr,
    /// Pipe read end — backed by IPC channel id
    PipeRead(u32),
    /// Pipe write end — backed by IPC channel id
    PipeWrite(u32),
    /// Regular file — index into FdTable::paths
    File(u8),
    /// Scheme-backed file — index into FdTable::paths, and scheme handle ID
    Scheme(u8, usize),
    /// Anonymous shared-memory object from `memfd_create(2)`.
    MemFd(u32),
}

/// One entry of an open file description: offset, status flags and the
/// target behind it. Shared by every fd (and every process, across fork)
/// that refers to the same open file, like Linux's struct file.
#[derive(Debug, Clone)]
pub struct FileDesc {
    pub target: FdTarget,
    pub flags: u32,
    pub offset: usize,
}

/// A reference-counted open file description. `dup(2)`, `fcntl(F_DUPFD)` and
/// `fork(2)` share the `Arc`, so a read in one fd advances the others' offset
/// and an `O_APPEND`/`O_NONBLOCK` change through one fd is seen through all.
pub type SharedFileDesc = alloc::sync::Arc<spin::Mutex<FileDesc>>;

const MAX_FDS: usize = 256;

pub struct FdTable {
    entries: [Option<SharedFileDesc>; MAX_FDS],
    /// Highest fd number + 1 this table may allocate (RLIMIT_NOFILE).
    pub nofile_limit: u64,
    /// Paths for File fds — indexed by FdTarget::File(idx)
    pub paths: [[u8; 64]; MAX_FDS],
    pub path_lens: [usize; MAX_FDS],
}

/// Box one open file description so fds can share it.
fn shared_desc(desc: FileDesc) -> SharedFileDesc {
    alloc::sync::Arc::new(spin::Mutex::new(desc))
}

impl FdTable {
    pub fn new() -> Self {
        const NONE: Option<SharedFileDesc> = None;
        let mut t = Self {
            entries: [NONE; MAX_FDS],
            nofile_limit: MAX_FDS as u64,
            paths: [[0u8; 64]; MAX_FDS],
            path_lens: [0usize; MAX_FDS],
        };
        t.entries[0] = Some(shared_desc(FileDesc {
            target: FdTarget::Stdin,
            flags: 0,
            offset: 0,
        }));
        t.entries[1] = Some(shared_desc(FileDesc {
            target: FdTarget::Stdout,
            flags: 0,
            offset: 0,
        }));
        t.entries[2] = Some(shared_desc(FileDesc {
            target: FdTarget::Stderr,
            flags: 0,
            offset: 0,
        }));
        t
    }

    /// Allocate the lowest free fd >= 3 with a VFS path; returns the fd number.
    pub fn alloc_file(&mut self, path: &[u8], flags: u32) -> Option<usize> {
        for (i, slot) in self.entries.iter_mut().enumerate().skip(3) {
            if i as u64 >= self.nofile_limit {
                break;
            }
            if slot.is_none() {
                let n = path.len().min(63);
                self.paths[i][..n].copy_from_slice(&path[..n]);
                self.paths[i][n] = 0;
                self.path_lens[i] = n;
                *slot = Some(shared_desc(FileDesc {
                    target: FdTarget::File(i as u8),
                    flags,
                    offset: 0,
                }));
                return Some(i);
            }
        }
        None
    }

    /// Allocate a scheme-backed fd.
    /// Scheme handle id for `fd` when its path starts with `prefix`.
    /// Used by poll() to give scheme-backed fds real readiness instead of
    /// treating them as always-ready regular files.
    pub fn scheme_id_of(&self, fd: usize, prefix: &[u8]) -> Option<usize> {
        let desc = self.entries.get(fd)?.as_ref()?;
        if let FdTarget::Scheme(_slot, handle) = desc.lock().target {
            let len = *self.path_lens.get(fd)? as usize;
            let path = &self.paths.get(fd)?[..len.min(63)];
            if path.starts_with(prefix) {
                return Some(handle);
            }
        }
        None
    }

    pub fn alloc_scheme(&mut self, path: &[u8], flags: u32, handle_id: usize) -> Option<usize> {
        for (i, slot) in self.entries.iter_mut().enumerate().skip(3) {
            if i as u64 >= self.nofile_limit {
                break;
            }
            if slot.is_none() {
                let n = path.len().min(63);
                self.paths[i][..n].copy_from_slice(&path[..n]);
                self.paths[i][n] = 0;
                self.path_lens[i] = n;
                *slot = Some(shared_desc(FileDesc {
                    target: FdTarget::Scheme(i as u8, handle_id),
                    flags,
                    offset: 0,
                }));
                return Some(i);
            }
        }
        None
    }

    /// Allocate a memfd-backed fd. The memfd must already own a reference for
    /// this descriptor.
    pub fn alloc_memfd(&mut self, memfd: u32, flags: u32) -> Option<usize> {
        for (i, slot) in self.entries.iter_mut().enumerate().skip(3) {
            if i as u64 >= self.nofile_limit {
                break;
            }
            if slot.is_none() {
                *slot = Some(shared_desc(FileDesc {
                    target: FdTarget::MemFd(memfd),
                    flags,
                    offset: 0,
                }));
                return Some(i);
            }
        }
        None
    }

    /// Allocate a file fd at an exact fd number (openat_into_posix).
    pub fn alloc_file_at(&mut self, fd: usize, path: &[u8], flags: u32) -> Option<usize> {
        if fd < 3 || fd >= MAX_FDS || (fd as u64) >= self.nofile_limit || self.entries[fd].is_some() {
            return None;
        }
        let n = path.len().min(63);
        self.paths[fd][..n].copy_from_slice(&path[..n]);
        self.paths[fd][n] = 0;
        self.path_lens[fd] = n;
        self.entries[fd] = Some(shared_desc(FileDesc {
            target: FdTarget::File(fd as u8),
            flags,
            offset: 0,
        }));
        Some(fd)
    }

    /// Allocate a scheme fd at an exact fd number (openat_into_posix).
    pub fn alloc_scheme_at(
        &mut self,
        fd: usize,
        path: &[u8],
        flags: u32,
        handle_id: usize,
    ) -> Option<usize> {
        if fd < 3 || fd >= MAX_FDS || (fd as u64) >= self.nofile_limit || self.entries[fd].is_some() {
            return None;
        }
        let n = path.len().min(63);
        self.paths[fd][..n].copy_from_slice(&path[..n]);
        self.paths[fd][n] = 0;
        self.path_lens[fd] = n;
        self.entries[fd] = Some(shared_desc(FileDesc {
            target: FdTarget::Scheme(fd as u8, handle_id),
            flags,
            offset: 0,
        }));
        Some(fd)
    }

    /// Allocate a generic fd (pipe, etc.)
    pub fn alloc(&mut self, desc: FileDesc) -> Option<usize> {
        for (i, slot) in self.entries.iter_mut().enumerate().skip(3) {
            if i as u64 >= self.nofile_limit {
                break;
            }
            if slot.is_none() {
                *slot = Some(shared_desc(desc));
                return Some(i);
            }
        }
        None
    }

    /// Borrow fd's open file description. Callers that only read fields use
    /// this; it locks the shared description for the guard's lifetime.
    pub fn get(&self, fd: usize) -> Option<spin::MutexGuard<'_, FileDesc>> {
        self.entries.get(fd)?.as_ref().map(|d| d.lock())
    }

    /// Same as `get`: the description is shared, so there is no per-table
    /// mutable access. Changes go through the guard.
    pub fn get_mut(&mut self, fd: usize) -> Option<spin::MutexGuard<'_, FileDesc>> {
        self.get(fd)
    }

    /// Get the VFS path for a File or Scheme fd.
    pub fn path_of(&self, fd: usize) -> Option<&[u8]> {
        let desc = self.entries.get(fd)?.as_ref()?.lock();
        match desc.target {
            FdTarget::File(_) | FdTarget::Scheme(_, _) => {
                Some(&self.paths[fd][..self.path_lens[fd]])
            }
            _ => None,
        }
    }

    /// Close fd >= 3; returns true if it was open.
    pub fn close(&mut self, fd: usize) -> bool {
        if fd < 3 {
            return false;
        }
        if let Some(slot) = self.entries.get_mut(fd) {
            if let Some(desc) = slot.take() {
                // One descriptor reference dies with the descriptor, on every
                // close path (Linux ABI, native close, internal cleanup).
                if let FdTarget::MemFd(id) = desc.lock().target {
                    crate::ipc::memfd::release_fd(id);
                }
                self.path_lens[fd] = 0;
                return true;
            }
        }
        false
    }

    /// Number of fd slots (bounded by the compile-time table size).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Set O_CLOEXEC on every open fd in `first..=last` (close_range flags).
    pub fn set_cloexec_range(&mut self, first: usize, last: usize) {
        for fd in first..=last.min(self.entries.len().saturating_sub(1)) {
            if let Some(desc) = self.entries[fd].as_ref() {
                desc.lock().flags |= 0x20_0000; // O_CLOEXEC
            }
        }
    }

    /// Duplicate src_fd into dst_fd (or lowest free if dst_fd is None).
    pub fn dup(&mut self, src_fd: usize, dst_fd: Option<usize>) -> Option<usize> {
        // dup(2) shares the open file description: same offset, same flags.
        let desc = self.entries.get(src_fd)?.as_ref()?.clone();
        let target = desc.lock().target;
        // POSIX dup2(oldfd, oldfd) is a no-op and must not disturb the offset.
        if dst_fd == Some(src_fd) {
            return Some(src_fd);
        }
        let new_fd = match dst_fd {
            Some(d) => {
                if d >= MAX_FDS || (d as u64) >= self.nofile_limit {
                    return None;
                }
                if let Some(FdTarget::MemFd(old_id)) = self
                    .entries
                    .get(d)
                    .and_then(|e| e.as_ref())
                    .map(|e| e.lock().target)
                {
                    crate::ipc::memfd::release_fd(old_id);
                }
                self.entries[d] = Some(desc);
                self.paths[d] = self.paths[src_fd];
                self.path_lens[d] = self.path_lens[src_fd];
                Some(d)
            }
            None => {
                let mut slot_found = None;
                for (i, slot) in self.entries.iter_mut().enumerate().skip(3) {
                    if i as u64 >= self.nofile_limit {
                        break;
                    }
                    if slot.is_none() {
                        *slot = Some(desc);
                        self.paths[i] = self.paths[src_fd];
                        self.path_lens[i] = self.path_lens[src_fd];
                        slot_found = Some(i);
                        break;
                    }
                }
                slot_found
            }
        };
        if let Some(_nf) = new_fd {
            if let FdTarget::MemFd(id) = target {
                crate::ipc::memfd::add_fd_ref(id);
            }
            // Sockets live in a (pid, fd)-keyed table, so a copied FileDesc is
            // not enough: without this the duplicate is a plain file and
            // connect()/read() on it fail EBADF. libwayland dups its socket.
        }
        new_fd
    }

    /// Install an already-shared description at an exact fd (snapshot restore,
    /// which must not dup and thereby share offsets between restored fds).
    pub fn install(&mut self, fd: usize, desc: SharedFileDesc) {
        if fd < MAX_FDS {
            self.entries[fd] = Some(desc);
        }
    }

    pub fn open_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_some()).count()
    }

    pub fn clone_from(&mut self, other: &Self) {
        for i in 0..MAX_FDS {
            self.entries[i] = other.entries[i].clone();
            self.paths[i] = other.paths[i];
            self.path_lens[i] = other.path_lens[i];
        }
        self.nofile_limit = other.nofile_limit;
        // fork(2) duplicates every fd; memfd objects need one reference per
        // descriptor so close ordering in either process is independent.
        for slot in self.entries.iter() {
            if let Some(desc) = slot {
                match desc.lock().target {
                    FdTarget::MemFd(id) => crate::ipc::memfd::add_fd_ref(id),
                    FdTarget::PipeRead(id) => crate::ipc::pipe_add_reader(id),
                    FdTarget::PipeWrite(id) => crate::ipc::pipe_add_writer(id),
                    _ => {}
                }
            }
        }
    }

    /// Drop every memfd descriptor reference held by this table.
    /// The caller must guarantee this runs at most once per process lifetime.
    pub fn release_memfd_fds(&mut self) {
        for slot in self.entries.iter() {
            if let Some(desc) = slot {
                if let FdTarget::MemFd(id) = desc.lock().target {
                    crate::ipc::memfd::release_fd(id);
                }
            }
        }
    }
}


// ── Process ───────────────────────────────────────────────────────────────────

pub struct Process {
    pub pid: Pid,
    pub state: ProcessState,
    pub abi: AbiKind,
    pub priority: u8,
    pub capabilities: CapabilitySpace,
    pub cpu_state: CpuState,
    pub fpu_state: crate::arch::x86_64::FpuState,
    pub vmas: alloc::vec::Vec<Vma>,
    pub entry_point: VirtAddr,
    pub stack_top: VirtAddr,
    pub signals: SignalState,
    pub parent: u64,
    /// Thread-group id: the leader's pid. Equals `pid` for non-thread
    /// processes; CLONE_THREAD children share the leader's tgid so
    /// getpid(2) (tgid) differs from gettid(2) (pid) like Linux.
    pub tgid: u64,
    /// True for CLONE_THREAD children: shares the leader's address space,
    /// is not waitable via waitpid, and is cleaned up on exit without a
    /// zombie/SIGCHLD cycle.
    pub is_thread: bool,
    /// Process group id (job control). A new process is its own group leader.
    pub pgid: Pid,
    /// Session id (job control). A new process starts its own session.
    pub sid: Pid,
    /// File-creation mode mask from umask(2); inherited across fork/clone.
    pub umask: u32,
    /// Per-resource rlimit overrides (see `crate::rlimit`); empty = defaults.
    pub rlimits: alloc::vec::Vec<crate::rlimit::RlimitPair>,
    /// Parent-death signal requested by prctl(PR_SET_PDEATHSIG); 0 = none.
    pub pdeathsig: u8,
    pub exit_code: i64,
    pub join_waiters: alloc::vec::Vec<u64>,
    pub fds: FdTable,
    /// Program break (heap top) for sys_brk
    pub brk: u64,
    /// Current working directory (null-terminated, max 128 bytes)
    pub cwd: [u8; 128],
    pub cwd_len: usize,
    /// Next available virtual address for mmap (bump allocator)
    pub mmap_bump: u64,
    /// Raw ELF binary data for page-fault-on-demand copying
    pub binary_data: alloc::vec::Vec<u8>,
    /// Physical frame of this process's root (L4) page table.
    /// `None` means it shares the bootloader's / kernel's page table.
    pub page_table_frame: Option<PhysFrame>,
    /// Saved kernel stack pointer for context switching
    pub kernel_stack_ptr: u64,
    /// Dedicated kernel stack memory
    pub kernel_stack: Option<alloc::vec::Vec<u8>>,
    /// Top of the dedicated kernel stack
    pub kernel_stack_top: u64,
    /// Total CPU ticks consumed by this process
    pub total_ticks: u64,
    /// Virtual runtime for CFS-style scheduling
    pub vruntime: u64,
    /// TSC at the last scheduler dispatch.
    pub last_run_tsc: u64,
    /// TSC when this process was last made ready after blocking.
    pub ui_wake_tsc: u64,
    /// FS base for thread-local storage (TLS)
    pub fs_base: u64,
    /// GS base for thread-local storage (TLS)
    pub gs_base: u64,
    /// Whether the last block operation timed out
    pub timed_out: bool,
    /// Path to the ELF interpreter (PT_INTERP)
    pub interpreter: Option<alloc::string::String>,
    /// ELF program header table virtual address for initial auxv.
    pub elf_phdr: u64,
    pub elf_phent: u64,
    pub elf_phnum: u64,
    /// Main executable entry point (AT_ENTRY), before any interpreter override.
    pub elf_entry: u64,
    /// Interpreter load base (AT_BASE); `None` when no PT_INTERP was loaded.
    pub interp_base: Option<u64>,
    /// PT_TLS template (vaddr, filesz, memsz, align) for main executable; optional.
    pub tls_template: Option<(u64, u64, u64, u64)>,
    /// Robust futex list head (set_robust_list); owner-death handling pending.
    pub robust_list_head: u64,
    /// clear_child_tid address for set_tid_address/CLONE_CHILD_CLEARTID.
    pub clear_child_tid: u64,
    /// Userspace argv strings copied to the initial stack.
    pub argv: alloc::vec::Vec<alloc::vec::Vec<u8>>,
    /// Userspace envp strings copied to the initial stack as `KEY=VALUE`.
    pub envp: alloc::vec::Vec<alloc::vec::Vec<u8>>,
    /// Resolved executable path for /proc/self/exe and AT_EXECFN.
    pub exe_path: alloc::string::String,
    /// False until this process has executed past its first iretq-to-userspace
    /// and made its first syscall. The timer handler uses this to skip
    /// preemption in the entry window (which otherwise strands a not-yet-run
    /// process at its resume RIP forever) without starving syscall-heavy
    /// processes the way a cpu_state.rip check would.
    pub userspace_entered: bool,
    /// Scheduler tick count at the last dispatch to this process. preempt_current
    /// uses it to enforce a minimum timeslice so a just-resumed process is not
    /// preempted in the iretq/sysretq-to-userspace entry window before it runs.
    pub sched_tick_at_dispatch: u64,
    /// Times `schedule()` selected this process. Used by fairness/starvation tests.
    pub dispatch_count: u64,
    /// Set once the memfd fd/mapping references have been dropped at exit.
    pub memfd_resources_released: bool,
    /// Set by sys_exit when the syscall was exit_group(2): the whole thread
    /// group dies, even when the caller is a CLONE_THREAD member.
    pub group_exit: bool,
}
impl Process {
    pub fn new(pid: Pid, abi: AbiKind, entry: VirtAddr, stack: VirtAddr) -> Self {
        let mut cpu = CpuState::zero();
        cpu.rip = entry.as_u64();
        cpu.rsp = stack.as_u64();
        cpu.cs = crate::arch::x86_64::gdt::user_code_selector().0 as u64;
        cpu.ss = crate::arch::x86_64::gdt::user_data_selector().0 as u64;

        // Allocate a dedicated kernel stack (64KB) for user mode execution
        // Boot process (indicated by stack == 0) shares kernel context/stack
        let (kstack, kstack_top) = if stack.as_u64() != 0 {
            let mut kstack = alloc::vec![0u8; 131072];
            let top = kstack.as_mut_ptr() as u64 + 131072;
            (Some(kstack), top)
        } else {
            (None, 0)
        };

        Self {
            pid,
            state: ProcessState::Created,
            abi,
            priority: 2,
            capabilities: CapabilitySpace::new(),
            cpu_state: cpu,
            fpu_state: crate::arch::x86_64::FpuState::new(),
            vmas: alloc::vec::Vec::new(),
            entry_point: entry,
            stack_top: stack,
            signals: SignalState::new(),
            parent: 0,
            tgid: pid.0,
            is_thread: false,
            pgid: pid,
            sid: pid,
            umask: 0o022,
            rlimits: alloc::vec::Vec::new(),
            pdeathsig: 0,
            exit_code: 0,
            join_waiters: alloc::vec::Vec::new(),
            fds: FdTable::new(),
            brk: 0x2000_0000,
            cwd: {
                let mut b = [0u8; 128];
                b[0] = b'/';
                b
            },
            cwd_len: 1,
            mmap_bump: 0x7000_0000,
            binary_data: alloc::vec::Vec::new(),
            page_table_frame: None,
            kernel_stack_ptr: kstack_top,
            kernel_stack: kstack,
            kernel_stack_top: kstack_top,
            total_ticks: 0,
            vruntime: 0,
            last_run_tsc: 0,
            ui_wake_tsc: 0,
            fs_base: 0,
            gs_base: 0,
            timed_out: false,
            interpreter: None,
            elf_phdr: 0,
            elf_phent: 0,
            elf_phnum: 0,
            elf_entry: entry.as_u64(),
            interp_base: None,
            tls_template: None,
            robust_list_head: 0,
            clear_child_tid: 0,
            argv: alloc::vec::Vec::new(),
            envp: alloc::vec::Vec::new(),
            exe_path: alloc::string::String::new(),
            userspace_entered: false,
            sched_tick_at_dispatch: 0,
            dispatch_count: 0,
            memfd_resources_released: false,
            group_exit: false,
        }
    }

    /// Release one memfd reference for every VMA mapping (exec/exit).
    pub fn release_memfd_maps(&mut self) {
        for vma in &self.vmas {
            if let Some(id) = vma.memfd {
                crate::sound::pcm::forget_map(id);
                crate::ipc::memfd::release_map(id);
            }
        }
    }

    /// Release every memfd fd and mapping reference held by this process.
    /// Idempotent, so zombie reaping cannot double-free.
    pub fn release_memfd_resources(&mut self) {
        if self.memfd_resources_released {
            return;
        }
        self.memfd_resources_released = true;
        self.release_memfd_maps();
        self.fds.release_memfd_fds();
    }

    /// Perform CLONE_CHILD_CLEARTID / set_tid_address clear-on-exit:
    /// store 0 at `clear_child_tid` and futex-wake one waiter. Best-effort;
    /// invalid/unmapped user pointers are ignored.
    pub fn clear_child_tid_on_exit(&mut self) {
        let addr = self.clear_child_tid;
        if addr == 0 || addr % 4 != 0 || addr >= crate::memory::USER_ADDR_MAX {
            self.clear_child_tid = 0;
            return;
        }
        let vaddr = x86_64::VirtAddr::new(addr);
        let entry_opt = if let Some(frame) = self.page_table_frame {
            crate::memory::paging::get_leaf_entry_mut_in(frame, vaddr)
        } else {
            crate::memory::paging::get_leaf_entry_mut(vaddr)
        };
        let Some(entry) = entry_opt else {
            self.clear_child_tid = 0;
            return;
        };
        let flags = entry.flags();
        if !flags.contains(x86_64::structures::paging::PageTableFlags::PRESENT)
            || !flags.contains(x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
            || !flags.contains(x86_64::structures::paging::PageTableFlags::WRITABLE)
        {
            self.clear_child_tid = 0;
            return;
        }
        let phys = entry.addr().as_u64() + (addr & 0xFFF);
        let ptr = (crate::memory::paging::phys_offset().as_u64() + phys) as *mut u32;
        unsafe { core::ptr::write_volatile(ptr, 0) };
        let _ = crate::sync::futex::FUTEX_MANAGER
            .lock()
            .wake(phys, 1, 0xFFFF_FFFF);
        self.clear_child_tid = 0;
    }

    /// Owner-death handling for the robust futex list (set_robust_list).
    ///
    /// Each entry is `{ next: *mut robust_list, futex_word: *mut u32 }`; the
    /// kernel walks it from `robust_list_head.next` until it returns to the
    /// head, and for every entry whose futex word holds the dying task's TID
    /// with FUTEX_OWNER_DIED set, stores FUTEX_OWNER_DIED | waiter bit and
    /// wakes one waiter. Best-effort: unmapped or malformed entries stop the
    /// walk, exactly like Linux's fault-tolerant copy.
    pub fn release_robust_list_on_exit(&mut self) {
        const FUTEX_OWNER_DIED: u32 = 0x4000_0000;
        const FUTEX_WAITERS: u32 = 0x8000_0000;
        const ROBUST_LIST_LIMIT: usize = 2048;
        const TID_MASK: u32 = 0x3fff_ffff;

        let head = self.robust_list_head;
        self.robust_list_head = 0;
        if head == 0 || head % 8 != 0 || head >= crate::memory::USER_ADDR_MAX {
            return;
        }
        let tid = (self.pid.0 as u32) & TID_MASK;
        // Linux starts at head.next: the head is only the terminator, never
        // an entry (its second field is futex_offset, not a futex word).
        let mut head_next = [0u8; 8];
        if crate::memory::copy_from_user(&mut head_next, head).is_err() {
            return;
        }
        let mut next_entry = u64::from_le_bytes(head_next);
        for _ in 0..ROBUST_LIST_LIMIT {
            let mut entry = [0u8; 16];
            if crate::memory::copy_from_user(&mut entry, next_entry).is_err() {
                return;
            }
            let next = u64::from_le_bytes(entry[0..8].try_into().unwrap());
            let futex_word = u64::from_le_bytes(entry[8..16].try_into().unwrap());
            if futex_word != 0 && futex_word % 4 == 0 && futex_word < crate::memory::USER_ADDR_MAX
            {
                let mut raw = [0u8; 4];
                if crate::memory::copy_from_user(&mut raw, futex_word).is_ok() {
                    let val = u32::from_le_bytes(raw);
                    if val & TID_MASK == tid {
                        let new = (val | FUTEX_OWNER_DIED) & !TID_MASK | FUTEX_WAITERS;
                        let _ = crate::memory::copy_to_user(futex_word, &new.to_le_bytes());
                        let vaddr = x86_64::VirtAddr::new(futex_word);
                        if let Some(entry) =
                            self.page_table_frame.and_then(|f| {
                                crate::memory::paging::get_leaf_entry_mut_in(f, vaddr)
                            })
                        {
                            let phys = entry.addr().as_u64() + (futex_word & 0xFFF);
                            let _ = crate::sync::futex::FUTEX_MANAGER
                                .lock()
                                .wake(phys, 1, 0xFFFF_FFFF);
                        }
                    }
                }
            }
            // End of the list: stop AFTER this entry has been handled.
            if next == head || next == 0 {
                return;
            }
            next_entry = next;
        }
    }

    /// Grow the main stack downward to cover `fault_addr`, bounded by
    /// RLIMIT_STACK below the stack's fixed top. Returns the grown page flags,
    /// or None when the fault is not a legitimate stack growth.
    pub fn grow_stack_to(
        &mut self,
        fault_addr: x86_64::VirtAddr,
    ) -> Option<crate::memory::paging::MemoryRegionFlags> {
        let rlimit = crate::rlimit::pair_for(&self.rlimits, crate::rlimit::RLIMIT_STACK).cur;
        let idx = self.vmas.iter().position(|v| v.grows_down)?;
        let top = self.vmas[idx].end.as_u64();
        let page = fault_addr.as_u64() & !0xFFF;
        let stack_max = if rlimit == crate::rlimit::RLIM_INFINITY {
            u64::MAX
        } else {
            rlimit
        };
        let lowest = top.saturating_sub(stack_max);
        // Linux tolerates a guard gap of up to one page below the fault.
        if page >= self.vmas[idx].start.as_u64() || page.saturating_add(4096) < lowest || page >= top
        {
            return None;
        }
        // Do not grow into a lower neighbouring mapping.
        let old_start = self.vmas[idx].start.as_u64();
        if self
            .vmas
            .iter()
            .enumerate()
            .any(|(i, v)| i != idx && v.end.as_u64() > page && v.start.as_u64() < old_start)
        {
            return None;
        }
        self.vmas[idx].start = x86_64::VirtAddr::new(page);
        Some(self.vmas[idx].flags.clone())
    }

    pub fn add_region(&mut self, vma: Vma) {
        let pos = self
            .vmas
            .binary_search_by_key(&vma.start, |v| v.start)
            .unwrap_or_else(|e| e);
        self.vmas.insert(pos, vma);
    }

    pub fn get_vfs_handle(&self, fd: usize) -> Option<crate::fs::vfs::VfsHandle> {
        use crate::process::FdTarget;
        // Copy the target out and drop the guard: path_of below locks the same
        // (non-reentrant) description again.
        let target = self.fds.get(fd)?.target;
        match target {
            FdTarget::File(_) => {
                let path_bytes = self.fds.path_of(fd)?;
                let path = core::str::from_utf8(path_bytes).ok()?;
                // Scoped: `ok()?` below returns early and would leak the read
                // guard, permanently starving VFS writers.
                let node = {
                    let vfs = crate::fs::vfs::VFS.read();
                    vfs.resolve_node(path).ok()?
                };
                let guard = node.read();
                match &*guard {
                    crate::fs::vfs::VfsNode::File { handle, .. } => {
                        Some(crate::fs::vfs::VfsHandle::File(handle.clone()))
                    }
                    _ => None,
                }
            }
            FdTarget::Scheme(_, handle_id) => {
                let path_bytes = self.fds.path_of(fd)?;
                let path = core::str::from_utf8(path_bytes).ok()?;
                let pos = path.find(':')?;
                let scheme_name = &path[..pos];
                Some(crate::fs::vfs::VfsHandle::Scheme {
                    scheme: alloc::string::String::from(scheme_name),
                    handle_id,
                })
            }
            _ => None,
        }
    }

    pub fn set_state_ready(&mut self) {
        self.state = ProcessState::Ready;
    }

    pub fn schedule_ready(&mut self) {
        self.ui_wake_tsc = unsafe { core::arch::x86_64::_rdtsc() };
        self.set_state_ready();
        // The wake path calls this from the timer ISR; callers in normal
        // context (spawn, yield, kthread entry) run with IRQs enabled. A
        // timer ISR racing a bare lock anywhere in this chain deadlocks the
        // whole CPU. Always take the queue with interrupts disabled.
        crate::arch::without_interrupts(|| {
            crate::process::scheduler::SCHEDULER
                .ready_queues
                .lock()
                .push(self.pid, self.vruntime);
        });
    }
    pub fn exit(&mut self, code: i64) {
        self.state = ProcessState::Exited(code);
    }
    pub fn set_priority(&mut self, priority: u8) {
        self.priority = priority.min(4);
    }

    pub fn block(&mut self) {
        self.state = ProcessState::Blocked;
    }

    pub fn unblock(&mut self) {
        // Must go through schedule_ready: setting Ready without pushing into
        // SCHEDULER.ready_queues leaves the task unschedulable forever, so
        // every futex/waitqueue/signal wake silently hung the waiter.
        self.schedule_ready();
    }

    pub fn prepare_trap_frame(&self) -> TrapFrame {
        TrapFrame {
            rip: self.cpu_state.rip,
            cs: self.cpu_state.cs,
            rflags: self.cpu_state.rflags,
            rsp: self.cpu_state.rsp,
            ss: self.cpu_state.ss,
        }
    }
}

pub struct ProcessTable {
    next_pid: u64,
}

impl ProcessTable {
    pub const fn new() -> Self {
        Self { next_pid: 1 }
    }
    pub fn alloc_pid(&mut self) -> Pid {
        let pid = Pid(self.next_pid);
        self.next_pid += 1;
        pid
    }
}
