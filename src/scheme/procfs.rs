//! Generated procfs — serves a real, live `/proc` for Linux-ABI user programs.
//!
//! Why this file exists: `sys_open` special-cases only the literal strings
//! `/proc/self/maps` and `/proc/self/exe`; everything else under `/proc` fell
//! through to the VFS and failed. `busybox ps`, `free`, bash, musl and
//! container runtimes all read `/proc/self/status`, `cmdline`, `stat`,
//! `fd/N`, `meminfo`, `cpuinfo`, `version` and `mounts`.
//!
//! Relationship to `src/scheme/proc.rs`: that scheme addresses entries as
//! `<pid>/status` and gates every access on `ProcessDebug`; this one addresses
//! the Linux layout (`self/status`, `<pid>/status`) and serves the files above.
//! It supersedes `proc.rs` for the Linux-ABI `/proc` namespace — the
//! orchestrator should unregister `proc.rs` when registering this one.
//!
//! Design: every open snapshots the rendering into an `Arc<Vec<u8>>` kept in a
//! per-handle table, so the file a process reads is self-consistent and
//! successive reads advance a per-handle cursor.
//!
//! Locking note: `Scheme` methods are called from the syscall dispatcher while
//! it holds the current task's lock. `scheduler::with_current_task` handles
//! that case (it borrows locklessly when the lock is already held), so calling
//! it here is safe and is the only way to reach the calling process from a
//! `&self` method.

use crate::abi::AbiError;
use crate::process::scheduler;
use crate::process::vma::Vma;
use crate::scheme::{Scheme, SchemeResult};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;
use spin::Mutex;

/// Upper bound on a single rendered proc file. Real Linux files are far
/// smaller; this only stops a pathological VMA/mount count from allocating
/// without limit. Truncation is silent because a short read is legal.
const MAX_RENDER: usize = 64 * 1024;

/// One open handle: the immutable snapshot plus the read cursor.
struct Handle {
    data: Arc<Vec<u8>>,
    pos: usize,
}

/// `/proc` scheme. Construct with `ProcFsScheme::new()`; register as `"proc"`.
pub struct ProcFsScheme {
    handles: Mutex<BTreeMap<usize, Handle>>,
    next_handle: Mutex<usize>,
}

impl ProcFsScheme {
    pub const fn new() -> Self {
        Self {
            handles: Mutex::new(BTreeMap::new()),
            next_handle: Mutex::new(1),
        }
    }

    fn alloc_handle(&self, data: Vec<u8>) -> usize {
        let id = {
            let mut next = self.next_handle.lock();
            let id = *next;
            // Handles are removed on close, so a monotonic counter suffices;
            // wrapping would take 2^64 opens.
            *next = next.wrapping_add(1);
            id
        };
        self.handles.lock().insert(
            id,
            Handle {
                data: Arc::new(data),
                pos: 0,
            },
        );
        id
    }
}

impl Scheme for ProcFsScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        Ok(self.alloc_handle(render(path)?))
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let mut handles = self.handles.lock();
        let handle = handles.get_mut(&id).ok_or(AbiError::Other("EBADF"))?;
        let start = handle.pos.min(handle.data.len());
        let n = (handle.data.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&handle.data[start..start + n]);
        handle.pos += n;
        Ok(n)
    }

    fn write(&self, _id: usize, _buf: &[u8]) -> SchemeResult<usize> {
        // Everything under /proc is read-only. Linux reports EACCES when a
        // non-writable proc file is opened for writing.
        Err(AbiError::Other("EACCES"))
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        match self.handles.lock().remove(&id) {
            Some(_) => Ok(()),
            None => Err(AbiError::Other("EBADF")),
        }
    }
}

// ── Path resolution ──────────────────────────────────────────────────────────

/// Which file was requested, after `/proc/[self|<pid>]/` has been resolved.
enum Entry<'a> {
    Status,
    Stat,
    Cmdline,
    Maps,
    Fd(&'a str),
    Meminfo,
    Cpuinfo,
    Version,
    Mounts,
    Net,
}

/// Split `proc:/self/status` (or a bare `/self/status`) into its components.
///
/// Accepts `proc:`, `/proc/` and bare forms, tolerates trailing slashes, and
/// resolves both `self` and a digit string equal to the caller. `/proc/<other
/// pid>` returns `ENOENT` rather than serving another process: this scheme is
/// reached from the caller's own open(), which holds no capability over a
/// different pid.
fn render(path: &str) -> Result<Vec<u8>, AbiError> {
    // "." and ".." name the directory itself to ls/readdir consumers: resolve
    // them first so /proc/4/. and /proc/4/.. behave like /proc/4 and /proc.
    let normalized = normalize_proc_path(path);
    let path = normalized.as_str();
    let body = strip_proc_prefix(path);
    let mut parts = body.split('/').filter(|s| !s.is_empty());
    // Directory opens (ps does open("/proc", O_DIRECTORY)) list entries; a
    // file open renders content. Trailing slashes are already filtered.
    let bare = body.trim_end_matches('/');
    let is_self_dir = bare == "self"
        || (bare.bytes().all(|b| b.is_ascii_digit())
            && caller_pid().is_some_and(|p| alloc::format!("{}", p) == bare));
    if body.is_empty() || is_self_dir
    {
        return Ok(render_listing(body).into_bytes());
    }

    let first = parts.next().ok_or(AbiError::Other("ENOENT"))?;
    let rest: Vec<&str> = parts.collect();

    // Two shapes are valid: `<file>` for the global files, or
    // `<pid|self>/<file>` for the per-process ones.
    let (entry_name, tail): (&str, &[&str]) = if is_global_file(first) && rest.is_empty() {
        (first, &[])
    } else {
        resolve_owner(first)?;
        let file = rest.first().ok_or(AbiError::Other("ENOENT"))?;
        // /proc/<pid>/fd is a directory (ls /proc/<pid>/fd does this).
        if rest.len() == 1 && rest[0].trim_end_matches('/') == "fd" {
            let mut list = String::from(".\n..\n");
            with_current(|p| {
                for fd in 0..p.fds.path_lens.len() {
                    if p.fds.get(fd).is_some() {
                        let _ = writeln!(list, "{}", fd);
                    }
                }
            })?;
            return Ok(list.into_bytes());
        }
        (file, &rest[1..])
    };

    let entry = match entry_name {
        "status" => Entry::Status,
        "stat" => Entry::Stat,
        "cmdline" => Entry::Cmdline,
        "maps" => Entry::Maps,
        "meminfo" => Entry::Meminfo,
        "cpuinfo" => Entry::Cpuinfo,
        "version" => Entry::Version,
        "mounts" => Entry::Mounts,
        "net" => Entry::Net,
        "fd" => Entry::Fd(*tail.first().ok_or(AbiError::Other("ENOENT"))?),
        _ => return Err(AbiError::Other("ENOENT")),
    };

    // Any trailing component (`status/extra`, `fd/3/extra`) is not a file we
    // serve. `fd/<n>` consumes exactly one tail element.
    let expected_tail = if matches!(entry, Entry::Fd(_)) { 1 } else { 0 };
    if tail.len() != expected_tail {
        return Err(AbiError::Other("ENOENT"));
    }

    let mut out = String::new();
    match entry {
        Entry::Status => with_current(|p| render_status(p, &mut out))?,
        Entry::Stat => with_current(|p| render_stat(p, &mut out))?,
        Entry::Cmdline => with_current(|p| render_cmdline(p, &mut out))?,
        Entry::Maps => with_current(|p| render_maps(p, &mut out))?,
        Entry::Fd(fd) => with_current(|p| render_fd(p, fd, &mut out))??,
        Entry::Meminfo => render_meminfo(&mut out),
        Entry::Cpuinfo => render_cpuinfo(&mut out),
        Entry::Version => render_version(&mut out),
        Entry::Mounts => render_mounts(&mut out),
        Entry::Net => render_net(&mut out),
    }

    let mut bytes = out.into_bytes();
    // ponytail: hard 64 KiB cap; a larger file is truncated rather than
    // failing the open. Raise MAX_RENDER if a real workload needs more.
    if bytes.len() > MAX_RENDER {
        bytes.truncate(MAX_RENDER);
    }
    Ok(bytes)
}

/// Resolve "." and ".." components in a proc path, preserving the prefix
/// form (`proc:` or `/proc...`).
fn normalize_proc_path(path: &str) -> String {
    let (prefix, rest) = if let Some(rest) = path.strip_prefix("proc:") {
        ("proc:", rest)
    } else if let Some(rest) = path.strip_prefix("/proc") {
        ("/proc", rest)
    } else {
        ("", path)
    };
    let mut comps: Vec<&str> = Vec::new();
    for c in rest.split('/').filter(|s| !s.is_empty()) {
        match c {
            "." => {}
            ".." => {
                comps.pop();
            }
            other => comps.push(other),
        }
    }
    let mut out = String::from(prefix);
    for c in comps {
        out.push('/');
        out.push_str(c);
    }
    out
}


/// Directory listing for /proc or /proc/<self|pid> opens.
fn render_listing(body: &str) -> String {
    let bare = body.trim_end_matches('/');
    let mut out = String::from(".\n..\n");
    if bare.is_empty() {
        for name in ["meminfo", "cpuinfo", "version", "mounts", "net"] {
            out.push_str(name);
            out.push('\n');
        }
        out.push_str("self\n");
        if let Some(pid) = caller_pid() {
            out.push_str(&alloc::format!("{}\n", pid));
        }
    } else {
        for name in ["status", "stat", "cmdline", "maps", "fd"] {
            out.push_str(name);
            out.push('\n');
        }
    }
    out
}
/// Accept `proc:`, `/proc/` and bare forms. Only a real `/proc/` boundary is
/// stripped, so `/procfs/x` is not mistaken for a proc entry.
fn strip_proc_prefix(path: &str) -> &str {
    let p = path.strip_prefix("proc:").unwrap_or(path);
    if p == "/proc" {
        return "";
    }
    if let Some(rest) = p.strip_prefix("/proc/") {
        return rest;
    }
    p.strip_prefix('/').unwrap_or(p)
}

/// Files that live at the root of `/proc`. `status`/`stat`/`cmdline`/`maps`
/// are deliberately absent: Linux only serves those under a pid, so
/// `/proc/status` correctly falls through to `ENOENT`.
fn is_global_file(name: &str) -> bool {
    matches!(name, "meminfo" | "cpuinfo" | "version" | "mounts" | "net")
}

fn caller_pid() -> Option<u64> {
    scheduler::SCHEDULER.current_pid().map(|p| p.0)
}

/// `self`, or a digit string equal to our own pid; anything else is `ENOENT`.
fn resolve_owner(component: &str) -> Result<(), AbiError> {
    if component == "self" {
        return Ok(());
    }
    if !component.bytes().all(|b| b.is_ascii_digit()) || component.is_empty() {
        return Err(AbiError::Other("ENOENT"));
    }
    let mut value: u64 = 0;
    for b in component.bytes() {
        value = value.saturating_mul(10).saturating_add((b - b'0') as u64);
    }
    if caller_pid() == Some(value) {
        Ok(())
    } else {
        Err(AbiError::Other("ENOENT"))
    }
}

/// Run `f` on the calling process. Returns `ENOENT` in kernel context, where
/// there is no current process to describe.
fn with_current<F, R>(f: F) -> Result<R, AbiError>
where
    F: FnOnce(&crate::process::Process) -> R,
{
    scheduler::with_current_task(f).ok_or(AbiError::Other("ENOENT"))
}

// ── /proc/self/status ────────────────────────────────────────────────────────

fn render_status(p: &crate::process::Process, out: &mut String) {
    let _ = writeln!(out, "Name:\t{}", process_name(p));
    let _ = writeln!(out, "State:\t{}", state_letter(p));
    let _ = writeln!(out, "Pid:\t{}", p.pid.0);
    let _ = writeln!(out, "PPid:\t{}", p.parent);
    // The kernel has no uid/gid model: every process runs as root. Reporting
    // 0 is the kernel's actual policy, not a placeholder.
    let _ = writeln!(out, "Uid:\t0\t0\t0\t0");
    let _ = writeln!(out, "Gid:\t0\t0\t0\t0");
    // ponytail: clone() is implemented as fork (no CLONE_THREAD yet), so every
    // process is single-threaded. Derive from the task table when threads land.
    let _ = writeln!(out, "Threads:\t1");

    let (vsize, committed) = address_space_bytes(p);
    let _ = writeln!(out, "VmSize:\t{:8} kB", vsize / 1024);
    // ponytail: VmRSS is the size of private writable anonymous mappings, which
    // upper-bounds true residency (untouched pages are not resident). A real
    // count needs the page fault path to tally resident frames per process.
    let _ = writeln!(out, "VmRSS:\t{:8} kB", committed / 1024);
}

/// Linux's `comm`: the basename of the executable, clipped to 15 characters.
/// Truncation counts characters, not bytes, so a non-ASCII path cannot panic
/// on a mid-codepoint boundary.
fn process_name(p: &crate::process::Process) -> String {
    let base = p
        .exe_path
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    base.chars().take(15).collect()
}

fn state_letter(p: &crate::process::Process) -> &'static str {
    use crate::process::ProcessState;
    match p.state {
        ProcessState::Created | ProcessState::Ready => "S",
        ProcessState::Running => "R",
        ProcessState::Blocked => "S",
        ProcessState::Canceled | ProcessState::Exited(_) => "Z",
    }
}

/// (virtual size, private writable anonymous bytes) from the VMA list.
fn address_space_bytes(p: &crate::process::Process) -> (u64, u64) {
    let mut vsize: u64 = 0;
    let mut committed: u64 = 0;
    for vma in p.vmas.iter() {
        let len = vma.end.as_u64().saturating_sub(vma.start.as_u64());
        vsize = vsize.saturating_add(len);
        if vma.flags.writable && !vma.is_file_backed {
            committed = committed.saturating_add(len);
        }
    }
    (vsize, committed)
}

// ── /proc/self/stat ──────────────────────────────────────────────────────────

/// The standard 52-field line. Fields with no kernel source are `0`; this is
/// exactly which ones, so a zero is never mistaken for a measurement:
///
///   7 tty_nr      8 tpgid      9 flags     10 minflt    11 cminflt
///   12 majflt     13 cmajflt   14 utime     15 stime     16 cutime
///   17 cstime     18 priority  19 nice      21 itrealvalue
///   22 starttime  25 rsslim    29 kstkesp   30 kstkeip   31 signal
///   32 blocked    33 sigignore 34 sigcatch  35 wchan     36 nswap
///   37 cnswap     39 processor 40 rt_priority            41 policy
///   42 delayacct_blkio_ticks  43 guest_time              44 cguest_time
///   45 start_data 46 end_data  47 start_brk 48 arg_start  49 arg_end
///   50 env_start  51 env_end
///
/// Sourced: pid, ppid, pgrp, session, num_threads, vsize, rss, startcode,
/// endcode, startstack, exit_signal and exit_code. The brk/arg/env/mmap
/// fields are `0` because `Process` retains only `brk` (the current top) and
/// not the start of the heap or the stack-resident argv/envptrs, so the
/// Linux base/end pairs cannot be recovered without inventing one endpoint.
fn render_stat(p: &crate::process::Process, out: &mut String) {
    let (vsize, committed) = address_space_bytes(p);
    let entry = p.entry_point.as_u64();

    // Indices 0 and 2 are the comm and state slots, formatted as text below.
    let fields: [u64; 52] = [
        p.pid.0,              // 1  pid
        0,                    // 2  comm (text form below)
        0,                    // 3  state (text form below)
        p.parent,             // 4  ppid
        p.pgid.0,             // 5  pgrp
        p.sid.0,              // 6  session
        0,                    // 7  tty_nr
        0,                    // 8  tpgid
        0,                    // 9  flags
        0,                    // 10 minflt
        0,                    // 11 cminflt
        0,                    // 12 majflt
        0,                    // 13 cmajflt
        0,                    // 14 utime
        0,                    // 15 stime
        0,                    // 16 cutime
        0,                    // 17 cstime
        0,                    // 18 priority
        0,                    // 19 nice
        1,                    // 20 num_threads
        0,                    // 21 itrealvalue
        0,                    // 22 starttime
        vsize,                // 23 vsize
        committed / 4096,     // 24 rss (pages)
        0,                    // 25 rsslim
        entry,                // 26 startcode
        entry,                // 27 endcode
        p.stack_top.as_u64(), // 28 startstack
        0,                    // 29 kstkesp
        0,                    // 30 kstkeip
        0,                    // 31 signal
        0,                    // 32 blocked
        0,                    // 33 sigignore
        0,                    // 34 sigcatch
        0,                    // 35 wchan
        0,                    // 36 nswap
        0,                    // 37 cnswap
        17,                   // 38 exit_signal (SIGCHLD)
        0,                    // 39 processor
        0,                    // 40 rt_priority
        0,                    // 41 policy
        0,                    // 42 delayacct_blkio_ticks
        0,                    // 43 guest_time
        0,                    // 44 cguest_time
        0,                    // 45 start_data
        0,                    // 46 end_data
        0,                    // 47 start_brk
        0,                    // 48 arg_start
        0,                    // 49 arg_end
        0,                    // 50 env_start
        0,                    // 51 env_end
        p.exit_code as u64,   // 52 exit_code
    ];

    let _ = write!(
        out,
        "{} ({}) {}",
        fields[0],
        process_name(p),
        state_letter(p)
    );
    // Skip indices 0-2: pid, comm and state have already been printed.
    for f in fields.iter().skip(3) {
        let _ = write!(out, " {}", f);
    }
    out.push('\n');
}

// ── /proc/self/cmdline ───────────────────────────────────────────────────────

/// NUL-separated argv. `Process::argv` holds the strings the loader copied to
/// the initial stack, so this is the real command line rather than a
/// reconstruction. An empty argv (a kernel-created process) falls back to
/// `exe_path` as argv[0], with the trailing NUL Linux guarantees.
fn render_cmdline(p: &crate::process::Process, out: &mut String) {
    let mut any = false;
    for arg in p.argv.iter() {
        // Entries are already NUL-terminated; strip that so the separator
        // below does not emit a double NUL.
        let bytes: &[u8] = if arg.last() == Some(&0) {
            &arg[..arg.len() - 1]
        } else {
            &arg[..]
        };
        match core::str::from_utf8(bytes) {
            Ok(s) => out.push_str(s),
            // Non-UTF-8 argv is legal; render lossily rather than dropping the
            // argument, which would shift every later argv index.
            Err(_) => out.push_str(&String::from_utf8_lossy(bytes)),
        }
        out.push('\0');
        any = true;
    }
    if !any {
        out.push_str(&p.exe_path);
        out.push('\0');
    }
}

// ── /proc/self/maps ──────────────────────────────────────────────────────────

/// One line per VMA: `start-end perms offset dev inode pathname`.
///
/// `dev` is `00:00` and `inode` is `0`: the VMA records a path and an offset
/// but the VFS exposes no device/inode pair, so inventing one would be worse
/// than the value Linux itself uses for anonymous mappings.
fn render_maps(p: &crate::process::Process, out: &mut String) {
    for vma in p.vmas.iter() {
        write_map_line(out, vma);
    }
}

fn write_map_line(out: &mut String, vma: &Vma) {
    let mut perms = [b'-'; 4];
    if vma.flags.readable {
        perms[0] = b'r';
    }
    if vma.flags.writable {
        perms[1] = b'w';
    }
    if vma.flags.executable {
        perms[2] = b'x';
    }
    // Linux shows 'p' for private and 's' for shared. There is no share bit in
    // the VMA flags, and the kernel copies on write, so private is correct for
    // every mapping that is not shm-backed.
    if vma.flags.user_accessible {
        perms[3] = b'p';
    }
    let perms = core::str::from_utf8(&perms).unwrap_or("----");

    let pathname = if vma.is_file_backed {
        vma.file_path.as_deref().unwrap_or("")
    } else {
        // The kernel's conventional label for an anonymous mapping.
        "[anon]"
    };

    let _ = writeln!(
        out,
        "{:08x}-{:08x} {} {:08x} 00:00 0 {}",
        vma.start.as_u64(),
        vma.end.as_u64(),
        perms,
        vma.file_offset,
        pathname
    );
}

// ── /proc/self/fd/N ──────────────────────────────────────────────────────────

/// The `Scheme` trait has no readlink, so the target text is served from a
/// normal `read`. A real readlink(2) on this path therefore sees a zero-length
/// "link"; callers that open and read get the target. Noted so the limitation
/// is not mistaken for a bug.
fn render_fd(p: &crate::process::Process, fd: &str, out: &mut String) -> Result<(), AbiError> {
    let index = parse_usize(fd).ok_or(AbiError::Other("EBADF"))?;
    let desc = p.fds.get(index).ok_or(AbiError::Other("EBADF"))?;

    // Prefer the recorded path: it is what the process actually opened.
    if let Some(path) = p.fds.path_of(index) {
        if !path.is_empty() {
            if let Ok(s) = core::str::from_utf8(path) {
                out.push_str(s);
                return Ok(());
            }
        }
    }

    // Standard descriptors have no path; Linux renders them as the backing
    // device. Report the kernel's own name so a reader can still identify the
    // fd when the path table is empty.
    use crate::process::FdTarget;
    let label = match desc.target {
        FdTarget::Stdin => "/dev/stdin",
        FdTarget::Stdout => "/dev/stdout",
        FdTarget::Stderr => "/dev/stderr",
        // ponytail: pipe inode numbers are not tracked, so every pipe renders
        // as pipe:[0]. Give IPC channels a durable id if tools group by it.
        FdTarget::PipeRead(_) | FdTarget::PipeWrite(_) => "pipe:[0]",
        FdTarget::File(_) => "/dev/unknown",
        FdTarget::Scheme(_, _) => "/scheme/unknown",
        // memfd has no filesystem path; name the object rather than lying
        // about a backing file.
        FdTarget::MemFd(_) => "/memfd",
    };
    out.push_str(label);
    Ok(())
}

fn parse_usize(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let mut v: usize = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(v)
}

// ── /proc/meminfo ────────────────────────────────────────────────────────────

/// `MemFree`/`MemAvailable` come from the buddy allocator's free-frame count
/// (`frame_allocator::memory_bytes`); all other values the kernel actually
/// counts are printed. Heap and swap figures are real kernel accounting.
fn render_meminfo(out: &mut String) {
    let total = total_usable_bytes();
    if total > 0 {
        let _ = writeln!(out, "MemTotal:       {:8} kB", total / 1024);
    }

    // Free frames come straight from the buddy allocator — real, not derived
    // from page_info (which only tracks CoW/shared frames).
    let (_alloc_total, free_bytes) = crate::memory::frame_allocator::memory_bytes();
    let free_kb = free_bytes / 1024;
    let _ = writeln!(out, "MemFree:        {:8} kB", free_kb);
    // No separate page-cache accounting; free frames are the available figure
    // consumers like Mesa's os_get_available_system_memory read.
    let _ = writeln!(out, "MemAvailable:   {:8} kB", free_kb);

    // Heap accounting is real: bytes currently allocated out of the region the
    // kernel reserved for itself.
    let heap = crate::memory::heapstats::get_stats();
    let heap_total = crate::memory::heap::HEAP_SIZE as u64;
    let _ = writeln!(out, "KernelHeap:     {:8} kB", heap_total / 1024);
    let _ = writeln!(
        out,
        "KernelHeapUsed: {:8} kB",
        heap.current_usage_bytes() / 1024
    );

    // Swap, when the kernel has swap areas configured.
    let swap_pages = crate::memory::swap::capacity_pages() as u64;
    if swap_pages > 0 {
        let total_kb = swap_pages * 4;
        let used_kb = crate::memory::swap::used_page_count() as u64 * 4;
        let _ = writeln!(out, "SwapTotal:      {:8} kB", total_kb);
        let _ = writeln!(
            out,
            "SwapFree:       {:8} kB",
            total_kb.saturating_sub(used_kb)
        );
    }
}

/// Sum of the usable regions in the boot memory map, in bytes.
fn total_usable_bytes() -> u64 {
    use bootloader::bootinfo::MemoryRegionType;
    let guard = crate::BOOT_INFO.lock();
    let boot_info = match guard.as_ref() {
        Some(b) => b,
        None => return 0,
    };
    let mut total: u64 = 0;
    for region in boot_info.memory_map.iter() {
        if region.region_type == MemoryRegionType::Usable {
            total = total.saturating_add(region.range.end_addr() - region.range.start_addr());
        }
    }
    total
}

// ── /proc/cpuinfo ────────────────────────────────────────────────────────────

/// Vendor and model strings straight from CPUID (leaf 0 and the extended brand
/// leaves), matching how the kernel's own feature detection issues CPUID.
///
/// Only x86_64 has CPUID; on other architectures the cpuinfo block reports
/// just the processor index so no string is invented.
fn render_cpuinfo(out: &mut String) {
    // One processor block. SMP bring-up exists but which CPUs are online is
    // not tracked in a table this can read, so report the boot processor.
    let _ = writeln!(out, "processor\t: 0");

    #[cfg(target_arch = "x86_64")]
    {
        let (max_basic, vendor) = cpuid_vendor();
        let _ = writeln!(out, "vendor_id\t: {}", vendor);
        if let Some(brand) = cpuid_brand() {
            let _ = writeln!(out, "model name\t: {}", brand);
        }
        // Leaf 0x16 reports MHz directly. Older CPUs lack it, and TSC
        // calibration is not measured here, so the line is omitted rather
        // than guessed.
        if max_basic >= 0x16 {
            let mhz = cpuid(0x16, 0).eax & 0xffff;
            if mhz > 0 {
                let _ = writeln!(out, "cpu MHz\t\t: {}", mhz);
            }
        }
        let flags = cpu_flags();
        if !flags.is_empty() {
            let _ = writeln!(out, "flags\t\t: {}", flags);
        }
    }
}

/// Issue CPUID via core's intrinsic, which handles the callee-saved `rbx`
/// correctly (a hand-written `asm!` block cannot name `rbx` as an operand).
#[cfg(target_arch = "x86_64")]
fn cpuid(leaf: u32, sub: u32) -> core::arch::x86_64::CpuidResult {
    unsafe { core::arch::x86_64::__cpuid_count(leaf, sub) }
}

#[cfg(target_arch = "x86_64")]
fn cpuid_vendor() -> (u32, String) {
    let r = cpuid(0, 0);
    let mut vendor = String::with_capacity(12);
    for word in [r.ebx, r.edx, r.ecx] {
        for shift in [0, 8, 16, 24] {
            let b = (word >> shift) as u8;
            if b.is_ascii_graphic() || b == b' ' {
                vendor.push(b as char);
            }
        }
    }
    (r.eax, vendor)
}

#[cfg(target_arch = "x86_64")]
fn cpuid_brand() -> Option<String> {
    if cpuid(0x8000_0000, 0).eax < 0x8000_0004 {
        return None;
    }
    let mut brand = String::with_capacity(48);
    for leaf in [0x8000_0002u32, 0x8000_0003, 0x8000_0004] {
        let r = cpuid(leaf, 0);
        for word in [r.eax, r.ebx, r.ecx, r.edx] {
            for shift in [0, 8, 16, 24] {
                let b = (word >> shift) as u8;
                if b.is_ascii_graphic() || b == b' ' {
                    brand.push(b as char);
                }
            }
        }
    }
    let trimmed = brand.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(String::from(trimmed))
    }
}

#[cfg(target_arch = "x86_64")]
fn cpu_flags() -> String {
    let mut flags = String::new();
    if cpuid(0, 0).eax >= 1 {
        let r = cpuid(1, 0);
        // EDX and ECX carry different bits, so each entry names its register.
        for (word, bit, name) in [
            (r.edx, 25u32, "sse"),
            (r.edx, 26, "sse2"),
            (r.ecx, 0, "sse3"),
            (r.ecx, 5, "vmx"),
            (r.ecx, 19, "sse4_1"),
            (r.ecx, 20, "sse4_2"),
            (r.ecx, 31, "hypervisor"),
        ] {
            if word & (1 << bit) != 0 {
                flags.push_str(name);
                flags.push(' ');
            }
        }
    }
    if cpuid(0x8000_0000, 0).eax >= 0x8000_0001 {
        let r = cpuid(0x8000_0001, 0);
        for (bit, name) in [(11u32, "syscall"), (20, "nx"), (26, "pdpe1gb"), (29, "lm")] {
            if r.edx & (1 << bit) != 0 {
                flags.push_str(name);
                flags.push(' ');
            }
        }
    }
    while flags.ends_with(' ') {
        flags.pop();
    }
    flags
}

// ── /proc/version ────────────────────────────────────────────────────────────

/// The kernel's own identity. Deliberately not a Linux version string: a
/// program that parses this to choose a kernel path is told the truth about
/// what is running.
fn render_version(out: &mut String) {
    let _ = writeln!(
        out,
        "ZiqaKernel version {} (rustc {}) x86_64",
        env!("CARGO_PKG_VERSION"),
        option_env!("CARGO_PKG_RUST_VERSION").unwrap_or("nightly")
    );
    let _ = writeln!(out, "not Linux; Redox-style scheme ABI");
}

// ── /proc/net ────────────────────────────────────────────────────────────────

/// Link state and MAC of the active NIC, `key: value` lines so
/// a shell one-liner can read it without parsing tables. Absent NIC → the
/// file still opens and reports `operstate: down` (honest, not an error).
fn render_net(out: &mut String) {
    #[cfg(feature = "net")]
    if let Some((mac, up)) = crate::net::nic::info() {
        let _ = writeln!(out, "operstate: {}", if up { "up" } else { "down" });
        let _ = writeln!(
            out,
            "address: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
        );
        return;
    }
    let _ = writeln!(out, "operstate: down");
}

// ── /proc/mounts ─────────────────────────────────────────────────────────────

/// One line per registered mount in `mounts` format:
/// `source target fstype options dump pass`.
fn render_mounts(out: &mut String) {
    let mounts = crate::fs::vfs::MOUNT_REGISTRY.lock();
    for m in mounts.iter() {
        let _ = writeln!(out, "{} {} {} rw 0 0", m.source, m.target, m.fstype);
    }
}
