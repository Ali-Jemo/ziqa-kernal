use crate::abi::AbiError;
use crate::abi::syscall::SyscallContext;
use crate::process::signal::SignalFrame;

pub fn handle(ctx: &mut SyscallContext) -> Option<Result<u64, AbiError>> {
    match ctx.number {
        super::nr::SYS_RT_SIGRETURN => Some(sys_rt_sigreturn(ctx)),
        super::nr::SYS_SIGALTSTACK => Some(sys_sigaltstack(ctx)),
        _ => None,
    }
}

fn sys_sigaltstack(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    use crate::abi::usercopy::{UserSliceRo, UserSliceWo};

    // struct sigaltstack { void *ss_sp; int ss_flags; size_t ss_size; } — 24
    // bytes with the 4-byte int followed by 4 bytes of padding.
    const SS_DISABLE: i32 = 2;
    const SS_ONSTACK: i32 = 1;
    const MINSIGSTKSZ: u64 = 2048;

    let ss_ptr = ctx.args[0];
    let old_ptr = ctx.args[1];

    if ctx.process.signals.on_altstack && ss_ptr != 0 {
        // POSIX: you cannot change the alt stack while running on it.
        return Ok(-(22_i64) as u64); // -EINVAL
    }

    if old_ptr != 0 {
        let st = &ctx.process.signals;
        let mut out = [0u8; 24];
        out[0..8].copy_from_slice(&st.altstack_ss_sp.to_ne_bytes());
        let flags = if st.altstack_ss_flags == SS_DISABLE {
            SS_DISABLE
        } else if st.on_altstack {
            SS_ONSTACK
        } else {
            0
        };
        out[8..12].copy_from_slice(&flags.to_ne_bytes());
        out[16..24].copy_from_slice(&st.altstack_ss_size.to_ne_bytes());
        UserSliceWo::wo(old_ptr, 24)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_from_slice(&out)
            .map_err(|_| AbiError::Other("EFAULT"))?;
    }

    if ss_ptr != 0 {
        let mut raw = [0u8; 24];
        UserSliceRo::ro(ss_ptr, 24)
            .map_err(|_| AbiError::Other("EFAULT"))?
            .copy_to_slice(&mut raw)
            .map_err(|_| AbiError::Other("EFAULT"))?;
        let ss_sp = u64::from_ne_bytes(raw[0..8].try_into().unwrap_or([0; 8]));
        let ss_flags = i32::from_ne_bytes(raw[8..12].try_into().unwrap_or([0; 4]));
        let ss_size = u64::from_ne_bytes(raw[16..24].try_into().unwrap_or([0; 8]));

        if ss_flags == SS_DISABLE {
            ctx.process.signals.altstack_ss_sp = 0;
            ctx.process.signals.altstack_ss_size = 0;
            ctx.process.signals.altstack_ss_flags = SS_DISABLE;
        } else {
            if ss_flags != 0 {
                return Ok(-(22_i64) as u64); // -EINVAL
            }
            if ss_size < MINSIGSTKSZ || ss_sp == 0 {
                return Ok(-(12_i64) as u64); // -ENOMEM
            }
            ctx.process.signals.altstack_ss_sp = ss_sp;
            ctx.process.signals.altstack_ss_size = ss_size;
            ctx.process.signals.altstack_ss_flags = 0;
        }
    }

    Ok(0)
}

/// sys_rt_sigreturn() → never returns to handler
fn sys_rt_sigreturn(ctx: &mut SyscallContext) -> Result<u64, AbiError> {
    // 1. Locate the SignalFrame on the user stack.
    // The handler reaches the restorer via `ret`, which pops the frame's
    // return_ip — so RSP is frame+8 here, not frame.
    let rsp = ctx.process.cpu_state.rsp;
    let frame_ptr = (rsp - 8) as *const SignalFrame;

    // 2. Read the SignalFrame
    let mut frame = SignalFrame::new(0, &crate::process::CpuState::zero(), 0);
    if crate::memory::copy_from_user(
        unsafe {
            core::slice::from_raw_parts_mut(
                &mut frame as *mut _ as *mut u8,
                core::mem::size_of::<SignalFrame>(),
            )
        },
        frame_ptr as u64,
    )
    .is_err()
    {
        return Ok(-(14_i64) as u64); // -EFAULT
    }

    // 3. Restore process CPU state
    ctx.process.cpu_state = frame.cpu_state;

    // 4. Restore the signal mask that was in force before the handler ran.
    //    `install_signal_frame` stashed it in `saved_mask` and added `sa_mask`
    //    plus the delivered signal; leaving it in place would permanently
    //    block that signal after its first delivery.
    ctx.process.signals.blocked = ctx.process.signals.saved_mask;

    crate::println!(
        "[Linux ABI] sigreturn: restoring context for PID {}",
        ctx.process.pid.0
    );

    // The int80 epilogue writes the syscall return value into RAX. Returning
    // the frame's restored RAX keeps it intact; returning 0 would clobber the
    // interrupted context's RAX (the syscall number for syscall-interrupted
    // deliveries) with zero.
    // Returning to the interrupted context leaves the alt stack.
    ctx.process.signals.on_altstack = false;
    Ok(frame.cpu_state.rax)
}
