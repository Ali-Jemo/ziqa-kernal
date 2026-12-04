use crate::abi::AbiError;
use crate::abi::usercopy::{UserSliceRo, UserSliceWo};
use crate::process::Pid;
use crate::scheme::{Scheme, SchemeResult};
use crate::sync::WaitCondition;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};
use spin::Mutex;

const PTY_BUF_CAP: usize = 4096;

pub struct RingBuf {
    buf: [u8; PTY_BUF_CAP],
    head: usize,
    tail: usize,
    count: usize,
}

impl RingBuf {
    const fn new() -> Self {
        Self {
            buf: [0; PTY_BUF_CAP],
            head: 0,
            tail: 0,
            count: 0,
        }
    }

    fn push(&mut self, byte: u8) -> bool {
        if self.count < PTY_BUF_CAP {
            self.buf[self.tail] = byte;
            self.tail = (self.tail + 1) % PTY_BUF_CAP;
            self.count += 1;
            true
        } else {
            false
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.count == 0 {
            None
        } else {
            let b = self.buf[self.head];
            self.head = (self.head + 1) % PTY_BUF_CAP;
            self.count -= 1;
            Some(b)
        }
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn contains(&self, byte: u8) -> bool {
        let mut i = self.head;
        for _ in 0..self.count {
            if self.buf[i] == byte {
                return true;
            }
            i = (i + 1) % PTY_BUF_CAP;
        }
        false
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Winsize {
    pub ws_row: u16,
    pub ws_col: u16,
    pub ws_xpixel: u16,
    pub ws_ypixel: u16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; 32],
    /// glibc/musl x86_64 termios is 60 bytes — keep trailing speeds so
    /// TCGETS/TCSETS do not clobber adjacent user memory / mis-size copies.
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

// POSIX terminal flags (simplified)
pub const ICANON: u32 = 0o0000002;
pub const ECHO: u32 = 0o0000010;
pub const ISIG: u32 = 0o0000001;
pub const OPOST: u32 = 0o0000001;
pub const ONLCR: u32 = 0o0000004;
pub const ICRNL: u32 = 0o0000400;

pub struct PtyPair {
    pub id: usize,
    pub master_to_slave: Mutex<RingBuf>,
    pub slave_to_master: Mutex<RingBuf>,
    pub termios: Mutex<Termios>,
    pub winsize: Mutex<Winsize>,
    pub fg_pgid: Mutex<Option<Pid>>,
    pub read_condition: WaitCondition,
    pub master_read_condition: WaitCondition,
}

impl PtyPair {
    pub fn new(id: usize) -> Self {
        let mut termios = Termios {
            c_iflag: ICRNL,
            c_oflag: OPOST | ONLCR,
            c_cflag: 0,
            c_lflag: ISIG | ICANON | ECHO,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        // VINTR = ^C
        termios.c_cc[0] = 3;

        Self {
            id,
            master_to_slave: Mutex::new(RingBuf::new()),
            slave_to_master: Mutex::new(RingBuf::new()),
            termios: Mutex::new(termios),
            winsize: Mutex::new(Winsize {
                ws_row: 25,
                ws_col: 80,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            fg_pgid: Mutex::new(None),
            read_condition: WaitCondition::new(),
            master_read_condition: WaitCondition::new(),
        }
    }
}

pub struct PtyScheme {
    pairs: Mutex<BTreeMap<usize, Arc<PtyPair>>>,
    next_id: AtomicUsize,
}

/// Handle-id → pair, mirrored from `PtyScheme::open` so poll/epoll can probe
/// readiness without downcasting the scheme registry entry.
static PTY_HANDLES: Mutex<BTreeMap<usize, Arc<PtyPair>>> = Mutex::new(BTreeMap::new());

impl PtyScheme {
    pub fn new() -> Self {
        Self {
            pairs: Mutex::new(BTreeMap::new()),
            next_id: AtomicUsize::new(1), // IDs start from 1
        }
    }

    /// The pair behind a master/slave handle id (`None` once the master closed).
    pub fn pair(&self, id: usize) -> Option<Arc<PtyPair>> {
        self.pairs.lock().get(&(id >> 1)).cloned()
    }
}

/// Non-consuming readability probe for a pty handle id (`pair_id << 1` master,
/// `| 1` slave). Used by epoll/poll so an empty master is not permanently
/// `EPOLLIN` — that made weston-terminal's `io_handler` block inside
/// `pty::read` and never dispatch Wayland keyboard events (wterm40).
pub fn poll_readable(handle_id: usize) -> Option<bool> {
    let pair = PTY_HANDLES.lock().get(&handle_id)?.clone();
    let is_slave = (handle_id & 1) == 1;
    let ready = if is_slave {
        !pair.master_to_slave.lock().is_empty()
    } else {
        !pair.slave_to_master.lock().is_empty()
    };
    Some(ready)
}

// IOCTL commands
const TIOCGWINSZ: usize = 0x5413;
const TIOCSWINSZ: usize = 0x5414;
const TCGETS: usize = 0x5401;
const TCSETS: usize = 0x5402;
const TCSETSW: usize = 0x5403;
const TCSETSF: usize = 0x5404;
const TIOCGPGRP: usize = 0x540F;
const TIOCSPGRP: usize = 0x5410;
const TIOCSCTTY: usize = 0x540E;

impl Scheme for PtyScheme {
    fn open(&self, path: &str, _flags: usize) -> SchemeResult<usize> {
        if path == "pty:ptmx" || path == "ptmx" {
            let pair_id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let pair = Arc::new(PtyPair::new(pair_id));
            self.pairs.lock().insert(pair_id, pair.clone());
            let handle = pair_id << 1; // Bit 0 = 0 means master
            PTY_HANDLES.lock().insert(handle, pair);
            Ok(handle)
        } else if let Some(stripped) = path.strip_prefix("pty:pts/") {
            let id = stripped
                .parse::<usize>()
                .map_err(|_| AbiError::Other("Invalid pts ID"))?;
            let pairs = self.pairs.lock();
            if let Some(pair) = pairs.get(&id) {
                let handle = (id << 1) | 1; // Bit 0 = 1 means slave
                PTY_HANDLES.lock().insert(handle, pair.clone());
                Ok(handle)
            } else {
                Err(AbiError::Other("PTS not found"))
            }
        } else {
            Err(AbiError::Other("File not found"))
        }
    }

    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize> {
        let is_slave = (id & 1) == 1;
        let pair_id = id >> 1;
        let pair = self
            .pairs
            .lock()
            .get(&pair_id)
            .cloned()
            .ok_or(AbiError::Other("Bad FD"))?;

        // Block until data is available using WaitCondition.
        // We keep `pair` (Arc reference) alive while waiting;
        // only the pairs-map lock is dropped when the block scope exits.
        //
        // Slave reads always aggregate to a line end (\n or \r). A missing
        // ICANON bit (bad TCSETS size / raw mode) previously returned on the
        // first byte and ZiqaShell printed "ok:" per keypress.
        let icanon = is_slave;
        if is_slave {
            loop {
                let ready = {
                    let q = pair.master_to_slave.lock();
                    q.contains(b'\n') || q.contains(b'\r')
                };
                if ready {
                    break;
                }
                pair.read_condition.wait("pty: slave read");
            }
        } else {
            loop {
                if !pair.slave_to_master.lock().is_empty() {
                    break;
                }
                pair.master_read_condition.wait("pty: master read");
            }
        }

        let mut count = 0;

        if is_slave {
            let mut master_to_slave = pair.master_to_slave.lock();
            for b in buf.iter_mut() {
                if let Some(byte) = master_to_slave.pop() {
                    *b = byte;
                    count += 1;
                    if icanon && (byte == b'\n' || byte == b'\r') {
                        break;
                    }
                } else {
                    break;
                }
            }
            // One-shot bring-up breadcrumb (serial) — proves line aggregation.
            {
                use core::sync::atomic::{AtomicU32, Ordering};
                static LOGS: AtomicU32 = AtomicU32::new(0);
                if LOGS.fetch_add(1, Ordering::Relaxed) < 4 {
                    crate::println!("[pty] slave line read n={}", count);
                }
            }
        } else {
            let mut slave_to_master = pair.slave_to_master.lock();
            for b in buf.iter_mut() {
                if let Some(byte) = slave_to_master.pop() {
                    *b = byte;
                    count += 1;
                } else {
                    break;
                }
            }
        }

        // A short read is reported as-is: claiming one byte when none was
        // consumed hands the caller an uninitialised buffer entry.
        Ok(count)
    }

    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize> {
        let is_slave = (id & 1) == 1;
        let pair_id = id >> 1;
        let pair = self
            .pairs
            .lock()
            .get(&pair_id)
            .cloned()
            .ok_or(AbiError::Other("Bad FD"))?;

        let mut count = 0;

        if is_slave {
            let termios = pair.termios.lock();
            let opost = (termios.c_oflag & OPOST) != 0;
            let onlcr = (termios.c_oflag & ONLCR) != 0;
            drop(termios);

            let mut slave_to_master = pair.slave_to_master.lock();
            for &b in buf {
                if opost && onlcr && b == b'\n' {
                    slave_to_master.push(b'\r');
                }
                if slave_to_master.push(b) {
                    count += 1;
                } else {
                    break;
                }
            }
            pair.master_read_condition.notify();
        } else {
            let termios = pair.termios.lock();
            let isig = (termios.c_lflag & ISIG) != 0;
            let echo = (termios.c_lflag & ECHO) != 0;
            let icrnl = (termios.c_iflag & ICRNL) != 0;
            // POSIX c_cc indices: VINTR=0, VQUIT=1, VERASE=2, VKILL=3, VEOF=4, VSUSP=10
            let intr_char = termios.c_cc[0];
            let quit_char = termios.c_cc[1];
            let susp_char = termios.c_cc[10];
            drop(termios);

            let mut master_to_slave = pair.master_to_slave.lock();
            let mut slave_to_master = pair.slave_to_master.lock();

            for mut b in buf.iter().copied() {
                if isig {
                    if b == intr_char {
                        if let Some(pgid) = *pair.fg_pgid.lock() {
                            crate::process::scheduler::SCHEDULER.send_signal_to_process_group(
                                pgid,
                                crate::process::signal::sig::SIGINT,
                            );
                        }
                        if echo {
                            slave_to_master.push(b'^');
                            slave_to_master.push(b'C');
                        }
                        count += 1;
                        continue;
                    }
                    if b == quit_char {
                        if let Some(pgid) = *pair.fg_pgid.lock() {
                            crate::process::scheduler::SCHEDULER.send_signal_to_process_group(
                                pgid,
                                crate::process::signal::sig::SIGQUIT,
                            );
                        }
                        if echo {
                            slave_to_master.push(b'^');
                            slave_to_master.push(b'\\');
                        }
                        count += 1;
                        continue;
                    }
                    if b == susp_char {
                        if let Some(pgid) = *pair.fg_pgid.lock() {
                            crate::process::scheduler::SCHEDULER.send_signal_to_process_group(
                                pgid,
                                crate::process::signal::sig::SIGTSTP,
                            );
                        }
                        if echo {
                            slave_to_master.push(b'^');
                            slave_to_master.push(b'Z');
                        }
                        count += 1;
                        continue;
                    }
                }

                if icrnl && b == b'\r' {
                    b = b'\n';
                }

                if echo {
                    // Echo path bypasses slave-write OPOST/ONLCR — without an
                    // explicit CR, weston-terminal stays on the same row and
                    // "hello" + "ok: hello" glue into "hellook: hello".
                    if b == b'\n' {
                        slave_to_master.push(b'\r');
                    }
                    slave_to_master.push(b);
                }

                if master_to_slave.push(b) {
                    count += 1;
                } else {
                    break;
                }
            }
            pair.read_condition.notify();
            pair.master_read_condition.notify(); // For echo
        }

        return Ok(count);
    }

    fn close(&self, id: usize) -> SchemeResult<()> {
        // Never destroy the pair on close. forkpty() opens master+slave in the
        // parent, then the child closes its inherited master while the parent
        // still holds one. Dropping the pair here made the parent's master
        // return errors / EPOLLHUP, and weston-terminal's io_handler destroyed
        // the window before the shell could exec. Track true master/slave
        // open counts across fork later; leaking pairs is fine for bring-up.
        let _ = id;
        Ok(())
    }

    fn ioctl(&self, id: usize, request: usize, arg: usize) -> SchemeResult<usize> {
        let is_slave = (id & 1) == 1;
        let pair_id = id >> 1;
        let pair = self
            .pairs
            .lock()
            .get(&pair_id)
            .cloned()
            .ok_or(AbiError::Other("Bad FD"))?;

        match request {
            TIOCGWINSZ => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let state = *pair.winsize.lock();
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        &state as *const Winsize as *const u8,
                        core::mem::size_of::<Winsize>(),
                    )
                };
                let user = UserSliceWo::wo(arg as u64, bytes.len())
                    .map_err(|_| AbiError::Other("EFAULT: TIOCGWINSZ"))?;
                user.copy_from_slice(bytes)
                    .map_err(|_| AbiError::Other("EFAULT: TIOCGWINSZ"))?;
                Ok(0)
            }
            TIOCSWINSZ => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let mut ws = Winsize {
                    ws_row: 0,
                    ws_col: 0,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                };
                let bytes = unsafe {
                    core::slice::from_raw_parts_mut(
                        &mut ws as *mut Winsize as *mut u8,
                        core::mem::size_of::<Winsize>(),
                    )
                };
                let user = UserSliceRo::ro(arg as u64, bytes.len())
                    .map_err(|_| AbiError::Other("EFAULT: TIOCSWINSZ"))?;
                user.copy_to_slice(bytes)
                    .map_err(|_| AbiError::Other("EFAULT: TIOCSWINSZ"))?;
                *pair.winsize.lock() = ws;
                Ok(0)
            }
            TCGETS => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let state = *pair.termios.lock();
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        &state as *const Termios as *const u8,
                        core::mem::size_of::<Termios>(),
                    )
                };
                let user = UserSliceWo::wo(arg as u64, bytes.len())
                    .map_err(|_| AbiError::Other("EFAULT: TCGETS"))?;
                user.copy_from_slice(bytes)
                    .map_err(|_| AbiError::Other("EFAULT: TCGETS"))?;
                Ok(0)
            }
            TCSETS | TCSETSW | TCSETSF => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let mut term = Termios {
                    c_iflag: 0,
                    c_oflag: 0,
                    c_cflag: 0,
                    c_lflag: 0,
                    c_line: 0,
                    c_cc: [0; 32],
                    c_ispeed: 0,
                    c_ospeed: 0,
                };
                let bytes = unsafe {
                    core::slice::from_raw_parts_mut(
                        &mut term as *mut Termios as *mut u8,
                        core::mem::size_of::<Termios>(),
                    )
                };
                let user = UserSliceRo::ro(arg as u64, bytes.len())
                    .map_err(|_| AbiError::Other("EFAULT: TCSETS"))?;
                user.copy_to_slice(bytes)
                    .map_err(|_| AbiError::Other("EFAULT: TCSETS"))?;
                // Keep line discipline on for the slave shell bring-up path —
                // weston-terminal never needs raw slave reads of the guest sh.
                term.c_lflag |= ICANON | ECHO | ISIG;
                term.c_iflag |= ICRNL;
                term.c_oflag |= OPOST | ONLCR;
                *pair.termios.lock() = term;
                Ok(0)
            }
            TIOCGPGRP => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let pgid = pair.fg_pgid.lock().unwrap_or(Pid(0)).0 as u32;
                let user = UserSliceWo::wo(arg as u64, 4)
                    .map_err(|_| AbiError::Other("EFAULT: TIOCGPGRP"))?;
                user.copy_from_slice(&pgid.to_ne_bytes())
                    .map_err(|_| AbiError::Other("EFAULT: TIOCGPGRP"))?;
                Ok(0)
            }
            TIOCSPGRP => {
                if arg == 0 {
                    return Err(AbiError::Other("EINVAL: Invalid argument"));
                }
                let mut pgid_bytes = [0u8; 4];
                let user = UserSliceRo::ro(arg as u64, 4)
                    .map_err(|_| AbiError::Other("EFAULT: TIOCSPGRP"))?;
                user.copy_to_slice(&mut pgid_bytes)
                    .map_err(|_| AbiError::Other("EFAULT: TIOCSPGRP"))?;
                let pgid = Pid(u32::from_ne_bytes(pgid_bytes) as u64);
                *pair.fg_pgid.lock() = Some(pgid);
                Ok(0)
            }
            TIOCSCTTY => {
                // glibc login_tty() returns immediately on ioctl failure and
                // never dup2s the slave onto stdio — the shell then keeps
                // writing to the serial console. Accept on any pty fd so
                // forkpty can wire 0/1/2; SIGHUP-on-hangup is not tracked yet.
                crate::println!("[pty] TIOCSCTTY pair={} slave={} → ok", pair_id, is_slave);
                Ok(0)
            }
            0x80045430 => {
                // TIOCGPTN
                if !is_slave {
                    if arg == 0 {
                        return Err(AbiError::Other("EINVAL: Invalid argument"));
                    }
                    let ptn = pair_id as u32;
                    let user = UserSliceWo::wo(arg as u64, 4)
                        .map_err(|_| AbiError::Other("EFAULT: TIOCGPTN"))?;
                    user.copy_from_slice(&ptn.to_ne_bytes())
                        .map_err(|_| AbiError::Other("EFAULT: TIOCGPTN"))?;
                    Ok(0)
                } else {
                    Err(AbiError::Other("Not a master PTY"))
                }
            }
            0x40045431 => {
                // TIOCSPTLCK
                // Just pretend we unlocked it
                Ok(0)
            }
            _ => Err(AbiError::Other("Unsupported ioctl")),
        }
    }
}
