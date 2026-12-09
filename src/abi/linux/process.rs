//! Linux process, identity, signal, and scheduler syscall dispatch family.

use super::{AbiError, SyscallContext, nr};

pub(crate) fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    Some(match ctx.number {
        nr::SYS_EXIT | nr::SYS_EXIT_GROUP => super::sys_exit(ctx),
        nr::SYS_EXECVE => super::sys_execve(ctx),
        nr::SYS_GETPID => super::sys_getpid(ctx),
        nr::SYS_KILL => super::sys_kill(ctx),
        nr::SYS_WAITPID | nr::SYS_WAIT4 => super::sys_waitpid(ctx),
        nr::SYS_ARCH_PRCTL => super::sys_arch_prctl(ctx),
        nr::SYS_SET_TID_ADDRESS => super::sys_set_tid_address(ctx),
        nr::SYS_GETUID | nr::SYS_GETGID | nr::SYS_GETEUID | nr::SYS_GETEGID => Ok(0),
        nr::SYS_FUTEX => super::sys_futex(ctx),
        nr::SYS_RT_SIGACTION => super::sys_rt_sigaction(ctx),
        nr::SYS_RT_SIGPROCMASK => super::sys_rt_sigprocmask(ctx),
        nr::SYS_CLONE => super::sys_clone(ctx),
        nr::SYS_GETPPID => Ok(ctx.process.parent),
        nr::SYS_GETTID => Ok(ctx.process.pid.0),
        nr::SYS_TGKILL => super::sys_tgkill(ctx),
        nr::SYS_SETSID => super::sys_setsid(ctx),
        nr::SYS_SETPGID => super::sys_setpgid(ctx),
        nr::SYS_GETPGID => super::sys_getpgid(ctx),
        nr::SYS_GETSID => super::sys_getsid(ctx),
        nr::SYS_GETPRIORITY => super::sys_getpriority(ctx),
        nr::SYS_SETPRIORITY => super::sys_setpriority(ctx),
        nr::SYS_NICE => Ok(0),
        nr::SYS_SCHED_GETPARAM => super::sys_sched_getparam(ctx),
        nr::SYS_SCHED_SETPARAM => Ok(0),
        nr::SYS_SCHED_GETSCHEDULER => Ok(0),
        nr::SYS_SCHED_SETSCHEDULER => Ok(0),
        nr::SYS_SCHED_GET_PRIORITY_MAX => Ok(0),
        nr::SYS_SCHED_GET_PRIORITY_MIN => Ok(0),
        nr::SYS_SCHED_RR_GET_INTERVAL => Ok(0),
        nr::SYS_PRCTL => super::sys_prctl(ctx),
        nr::SYS_PIDFD_OPEN => super::sys_pidfd_open(ctx),
        nr::SYS_WAITID => super::sys_waitid(ctx),
        nr::SYS_TKILL => super::sys_tkill(ctx),
        nr::SYS_SIGQUEUEINFO => super::sys_sigqueueinfo(ctx),
        nr::SYS_RT_SIGSUSPEND => super::sys_rt_sigsuspend(ctx),
        nr::SYS_RT_SIGTIMEDWAIT => super::sys_rt_sigtimedwait(ctx),
        nr::SYS_SCHED_YIELD => super::sys_sched_yield(ctx),
        nr::SYS_SCHED_GETAFFINITY => super::sys_sched_getaffinity(ctx),
        nr::SYS_SETAFFINITY => super::sys_sched_setaffinity(ctx),
        nr::SYS_CLONE3 => super::sys_clone3(ctx),
        nr::SYS_GETRESUID => super::sys_getresuid(ctx),
        nr::SYS_GETRESGID => super::sys_getresgid(ctx),
        nr::SYS_SETRESUID | nr::SYS_SETRESGID => Ok(0),
        // Single-user kernel: every credential/capability query reports uid/gid 0
        // with full capabilities; mutating calls are accepted no-ops.
        nr::SYS_GETUID | nr::SYS_GETGID | nr::SYS_GETEUID | nr::SYS_GETEGID
        | nr::SYS_GETPGRP => Ok(0),
        nr::SYS_SETUID | nr::SYS_SETGID | nr::SYS_SETREUID | nr::SYS_SETREGID
        | nr::SYS_SETFSUID | nr::SYS_SETFSGID | nr::SYS_CAPSET => Ok(0),
        nr::SYS_GETGROUPS => super::sys_getgroups(ctx),
        nr::SYS_SETGROUPS => Ok(0),
        nr::SYS_CAPGET => super::sys_capget(ctx),
        nr::SYS_FORK | nr::SYS_VFORK => super::sys_fork(ctx),
        nr::SYS_EXECVEAT => super::sys_execveat(ctx),
        nr::SYS_PIDFD_SEND_SIGNAL => super::sys_pidfd_send_signal(ctx),
        _ => return None,
    })
}
