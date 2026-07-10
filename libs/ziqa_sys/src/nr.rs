//! Current ZiqaKernel syscall numbers.
//!
//! These mirror the ABI implemented today.  The 0x0200/0x0400 ranges discussed
//! in planning are intentionally not used here until the kernel migrates.

pub mod linux {
    pub const READ: usize = 0;
    pub const WRITE: usize = 1;
    pub const OPEN: usize = 2;
    pub const CLOSE: usize = 3;
    pub const POLL: usize = 7;
    pub const MMAP: usize = 9;
    pub const MUNMAP: usize = 11;
    pub const NANOSLEEP: usize = 35;
    pub const GETPID: usize = 39;
    pub const EXIT: usize = 60;
    pub const KILL: usize = 62;
    pub const GETPPID: usize = 110;
    pub const SCHED_YIELD: usize = 24;
    pub const CLOCK_NANOSLEEP: usize = 230;
}

pub mod legacy_redox {
    pub const FMAP: usize = 0x2100_0384;
    pub const FPATH: usize = 0x2200_03a0;
    pub const CLOSE: usize = 0x2000_0006;
    pub const READ: usize = 0x2200_0003;
    pub const WRITE: usize = 0x2100_0004;
    pub const OPENAT: usize = 0x1010_0007;
    pub const OPEN: usize = 0x1000_0002;
    pub const DUP: usize = 0x2010_0029;
    pub const FCNTL: usize = 0x2000_0037;
    pub const FUNMAP: usize = 0x2000_005c;
    pub const CALL: usize = 0x2300_ca11;
    pub const ZIQA_DISPLAY_INFO: usize = 0x2200_00D1;

    pub const MAP_FIXED: usize = 0x0004;
    pub const MAP_SHARED: usize = 0x0001;
    pub const MAP_PROT_EXEC: usize = 0x0001_0000;
    pub const MAP_PROT_WRITE: usize = 0x0002_0000;
    pub const MAP_PROT_READ: usize = 0x0004_0000;
}

pub mod ziqa {
    pub const CAP_REQUEST: usize = 1000;
    pub const CAP_READ: usize = 1001;
    pub const CAP_WRITE: usize = 1002;
    pub const CAP_CLOSE: usize = 1003;
    pub const CAP_SEEK: usize = 1004;
    pub const CAP_REVOKE: usize = 1005;

    pub const CAP_CLOSE_BY_FD: usize = 0;
    pub const CAP_CLOSE_BY_CAPABILITY: usize = 1;

    // ── Memory/SHM ABI (0x0200–0x02FF) ─────────────────────────────
    pub const SHM_CREATE: usize = 0x0200;
    pub const SHM_MAP: usize = 0x0201;
    pub const SHM_UNMAP: usize = 0x0202;
    // ── IPC ABI (1020+) ────────────────────────────────────────────
    pub const IPC_CREATE: usize = 1020;

    pub const IPC_SEND: usize = 1021;
    pub const IPC_RECV: usize = 1022;

    pub const DEV_PORT_IN: usize = 1031;
    pub const DEV_PORT_OUT: usize = 1032;
    pub const DEV_MAP: usize = 1033;
    pub const DEV_IRQ_WAIT: usize = 1034;
    pub const DEV_PCI_FIND: usize = 1035;
    pub const DEV_PCI_BAR: usize = 1036;
    pub const DEV_PCI_IRQ: usize = 1037;
    pub const DEV_VIRT_TO_PHYS: usize = 1038;
    pub const DEV_GET_GPU_CHAN: usize = 1040;

    pub const SIG_SETACTION: usize = 2000;
    pub const SIG_GETMASK: usize = 2001;
    pub const SIG_SETMASK: usize = 2002;
    pub const SIG_KILL: usize = 2003;
    pub const SIG_PAUSE: usize = 2004;

    // ── Display/input ABI (0x0400–0x04FF) ────────────────────────────
    pub const DISPLAY_INFO: usize = 0x0400;
    pub const DISPLAY_MAP_FB: usize = 0x0401;
    pub const INPUT_READ: usize = 0x0411;
    pub const INPUT_WAIT_SEQ: usize = 0x0412;
    // ── GUI/compositor ABI (0x0500–0x05FF) ────────────────────────────
    pub const GUI_CALL: usize = 0x0500;
    // ── Compositor event ring ABI (0x0510–0x051F) ────────────────────────────
    pub const COMPOSITOR_RING_CREATE: usize = 0x0510;
    pub const COMPOSITOR_RING_WAIT: usize = 0x0511;
}
pub mod axiq_legacy {
    pub const SHM_GET: usize = 200;
    pub const SHM_AT: usize = 201;
    pub const IO_URING_SETUP: usize = 202;
    pub const IO_URING_SUBMIT: usize = 203;
    pub const FB_BLIT: usize = 204;
    pub const GET_TICKS: usize = 205;
    pub const GET_KEY: usize = 206;
}
