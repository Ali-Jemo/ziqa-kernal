//! Linux miscellaneous and compatibility syscall dispatch family.

use super::{AbiError, SyscallContext, nr};

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    match ctx.number {
        nr::SYS_UNAME => Some(super::sys_uname(ctx)),
        nr::SYS_IOCTL => Some(super::sys_ioctl(ctx)),
        nr::SYS_POLL | nr::SYS_SELECT => Some(super::sys_poll(ctx)),
        // ppoll/pselect6 take a `struct timespec *` where poll/select take an
        // int millisecond count. Reading that pointer as an integer made a
        // NULL (wait forever) look like a 0 ms timeout, so the call returned
        // "nothing ready" instantly and libwayland tripped
        // `wl_display_dispatch_queue: Assertion 'ret == -1 || ret > 0'`.
        nr::SYS_PPOLL => {
            let timeout_ms = super::sys_ppoll_timeout_ms(ctx.args[2]);
            Some(super::sys_poll_with_timeout(ctx, timeout_ms))
        }
        nr::SYS_GETRLIMIT => Some(super::sys_getrlimit(ctx)),
        nr::SYS_SETRLIMIT => Some(super::sys_setrlimit(ctx)),
        nr::SYS_SYSINFO => Some(super::sys_sysinfo(ctx)),
        nr::SYS_PRLIMIT64 => Some(super::sys_prlimit64(ctx)),
        nr::SYS_IOPL => Some(Ok(0)),
        nr::SYS_GETRANDOM => Some(super::sys_getrandom(ctx)),
        nr::SYS_PERSONALITY => Some(Ok(0)),
        // epoll is owned by src/abi/linux/epoll.rs; the old arms here returned
        // Ok(0) for ctl/wait, which reported success without ever telling
        // userspace anything was ready.
        nr::SYS_EVENTFD | nr::SYS_EVENTFD2 => Some(super::sys_eventfd(ctx)),
        nr::SYS_SIGNALFD => Some(super::sys_signalfd(ctx)),
        nr::SYS_GETCPU => Some(super::sys_getcpu(ctx)),
        nr::SYS_SET_ROBUST_LIST => Some(super::sys_set_robust_list(ctx)),
        nr::SYS_MEMBARRIER => Some(super::sys_membarrier(ctx)),
        nr::SYS_CLOSE_RANGE => Some(super::sys_close_range(ctx)),
        nr::SYS_GET_ROBUST_LIST => Some(super::sys_get_robust_list(ctx)),
        nr::SYS_RSEQ => Some(super::sys_rseq(ctx)),
        nr::SYS_UMOUNT2 => Some(super::sys_umount2(ctx)),
        nr::SYS_TIMES => Some(super::sys_times(ctx)),
        // Redox/Orbital specific syscalls (high numbers from relibc)
        536870967 => Some(Ok(0)), // ioprio_set variant
        536870918 => Some(Ok(0)), // fork variant
        537919529 => Some(Ok(0)), // relibc internal
        570425347 => Some(Ok(0)), // relibc internal
        _ => None,
    }
}
