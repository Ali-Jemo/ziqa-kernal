// src/arch/x86_64/switch.rs

use core::arch::global_asm;

global_asm!(
    r#"
    .global switch_context
    switch_context:
        # Save caller-saved (callee-saved in System V)
        push rbp
        push rbx
        push r12
        push r13
        push r14
        push r15

        # Save current RSP to the location pointed to by RDI
        mov [rdi], rsp

        # Load new RSP from RSI
        mov rsp, rsi

        # Restore registers from the new stack
        pop r15
        pop r14
        pop r13
        pop r12
        pop rbx
        pop rbp

        # Return to the new context (pops RIP)
        ret

    .global jump_to_user_stub
    jump_to_user_stub:
        # RSP points to CpuState. Pop fields in #[repr(C)] order.
        pop rax
        pop rcx
        pop rdx
        pop rbx
        pop rbp
        pop rsi
        pop rdi
        pop r8
        pop r9
        pop r10
        pop r11
        pop r12
        pop r13
        pop r14
        pop r15

        # Sanitize rflags: clear IOPL/TF/RF/NT/VM/AC/DF, set IF
        # Bits cleared: TF(8), DF(10), IOPL(12-13), NT(14), RF(16), VM(17), AC(18)
        # Mask: ~0x77500 = 0xFFF88AFF, OR: IF(9) = 0x200
        # Use 32-bit ops (ecx) for simpler immediate encoding
        mov ecx, [rsp + 16]         # load saved rflags (lower 32 bits)
        and ecx, 0xFFF88AFF         # clear dangerous bits
        or  ecx, 0x200              # ensure IF is set
        mov [rsp + 16], rcx         # write back sanitized rflags

        # Paranoid: clear XMM registers to prevent leakage of kernel data
        pxor xmm0, xmm0
        pxor xmm1, xmm1
        pxor xmm2, xmm2
        pxor xmm3, xmm3
        pxor xmm4, xmm4
        pxor xmm5, xmm5
        pxor xmm6, xmm6
        pxor xmm7, xmm7
        pxor xmm8, xmm8
        pxor xmm9, xmm9
        pxor xmm10, xmm10
        pxor xmm11, xmm11
        pxor xmm12, xmm12
        pxor xmm13, xmm13
        pxor xmm14, xmm14
        pxor xmm15, xmm15

        iretq

    .global jump_to_user
    jump_to_user:
        # RDI points to the TrapFrame (rip, cs, rflags, rsp, ss)
        mov rsp, rdi

        # Sanitize rflags: clear IOPL/TF/RF/NT/VM/AC/DF, set IF
        # Use 32-bit ops (ecx) for simpler immediate encoding
        mov ecx, [rsp + 16]         # load saved rflags (lower 32 bits)
        and ecx, 0xFFF88AFF         # clear dangerous bits
        or  ecx, 0x200              # ensure IF is set
        mov [rsp + 16], rcx         # write back sanitized rflags

        # Paranoid: clear general purpose registers (not in TrapFrame)
        xor rax, rax
        xor rbx, rbx
        xor rcx, rcx
        xor rdx, rdx
        xor rsi, rsi
        xor rbp, rbp
        xor r8, r8
        xor r9, r9
        xor r10, r10
        xor r11, r11
        xor r12, r12
        xor r13, r13
        xor r14, r14
        xor r15, r15
        xor rdi, rdi

        iretq

    .global int80_entry
    int80_entry:
        # CPU already switched to kernel stack via TSS.RSP0 and pushed
        # SS, RSP (user), RFLAGS, CS, RIP onto it.
        #
        # At this point RSP points to the interrupt frame:
        #   [RSP+0]  = RIP
        #   [RSP+8]  = CS
        #   [RSP+16] = RFLAGS
        #   [RSP+24] = RSP (user)
        #   [RSP+32] = SS
        #
        # We need to push GPRs in CpuState order (below the interrupt frame),
        # so that RSP points to r15 at the top of a full CpuState.

        # Make room for CpuState registers between current RSP and the int frame.
        # Push GPRs below the existing interrupt frame.
        push r15
        push r14
        push r13
        push r12
        push r11
        push r10
        push r9
        push r8
        push rdi
        push rsi
        push rbp
        push rbx
        push rdx
        push rcx
        push rax

        # Now RSP points to saved_rax — which is the CpuState.rax field.
        # The interrupt frame is 40 bytes higher up:
        #   rax rcx rdx rbx rbp rsi rdi r8 r9 r10 r11 r12 r13 r14 r15 [gap] rip cs rflags rsp ss
        # This matches CpuState layout:
        #   struct CpuState {{
        #       r15..rax (15 regs = 120 bytes),
        #       rip, cs, rflags, rsp, ss (5 regs = 40 bytes)
        #   }}
        # But wait — we pushed in reverse order (rax last), which matches CpuState
        # where rax is at the highest offset within the GPR block:
        #   r15 (lowest addr), r14, ..., rax (highest addr)
        # Then the interrupt frame continues: rip, cs, rflags, rsp, ss.

        # Call Rust handler (RDI = &mut CpuState)
        mov rdi, rsp
        sti
        call rust_syscall_handler

        # Restore registers (reverse push order: rax first, r15 last)
        pop rax
        pop rcx
        pop rdx
        pop rbx
        pop rbp
        pop rsi
        pop rdi
        pop r8
        pop r9
        pop r10
        pop r11
        pop r12
        pop r13
        pop r14
        pop r15

        # Now RSP points to the original interrupt frame: rip, cs, rflags, rsp, ss
        # Sanitize rflags at [RSP+16]
        mov ecx, [rsp + 16]
        and ecx, 0xFFF88AFF
        or  ecx, 0x200
        mov [rsp + 16], rcx

        # Clear XMM registers
        pxor xmm0, xmm0
        pxor xmm1, xmm1
        pxor xmm2, xmm2
        pxor xmm3, xmm3
        pxor xmm4, xmm4
        pxor xmm5, xmm5
        pxor xmm6, xmm6
        pxor xmm7, xmm7
        pxor xmm8, xmm8
        pxor xmm9, xmm9
        pxor xmm10, xmm10
        pxor xmm11, xmm11
        pxor xmm12, xmm12
        pxor xmm13, xmm13
        pxor xmm14, xmm14
        pxor xmm15, xmm15

        # Return via iretq (pops rip, cs, rflags, rsp, ss)
        iretq

    .global syscall_entry
    syscall_entry:
        # 1. Per-CPU stack switch.
        #    GS.base is the current CPU's PerCpu area in *both* rings: no entry
        #    path executes swapgs, and user ARCH_SET_GS only writes
        #    IA32_KERNEL_GS_BASE, which is never exchanged into GS.base. So
        #    user GS is unsupported until swapgs is added to every entry path.
        #    Offsets asserted in per_cpu.rs (24 = kernel_stack_top,
        #    32 = syscall_user_rsp).
        #    SFMASK cleared IF on the `syscall` instruction, so no interrupt or
        #    context switch can see the half-built frame or overwrite the
        #    scratch slot before it is pushed below.
        #    No GPR may be clobbered here: step 3 pushes the user's values.
        mov qword ptr gs:[32], rsp      # save user RSP (this CPU only)
        mov rsp, qword ptr gs:[24]      # switch to this CPU's kernel stack

        # 2. Push fake interrupt frame
        push 0x1B                       # ss (User DS)
        push qword ptr gs:[32]          # rsp (User RSP, saved in step 1)
        push r11                        # rflags (User RFLAGS)
        push 0x23                       # cs (User CS)
        push rcx                        # rip (User RIP)

        # 3. Push general purpose registers in CpuState order (r15 lowest addr)
        push r15
        push r14
        push r13
        push r12
        push r11
        push r10
        push r9
        push r8
        push rdi
        push rsi
        push rbp
        push rbx
        push rdx
        push rcx
        push rax

        # 4. Call Rust handler (RDI = &mut CpuState matching struct layout).
        mov rdi, rsp
        sti
        call rust_syscall_handler

        # 5. Restore registers (reverse of push: rax first, r15 last)
        pop rax
        pop rcx
        pop rdx
        pop rbx
        pop rbp
        pop rsi
        pop rdi
        pop r8
        pop r9
        pop r10
        pop r11
        pop r12
        pop r13
        pop r14
        pop r15

        # 6. Sanitize rflags in fake frame before restoring
        # Clear: IOPL(12-13), TF(8), DF(10), NT(14), RF(16), VM(17), AC(18)
        # Mask: ~0x77500 = 0xFFF88AFF | Set: IF(9) = 0x200
        # Use 32-bit ops (ecx) for simpler immediate encoding
        mov ecx, [rsp + 16]         # load rflags from fake frame (lower 32 bits)
        and ecx, 0xFFF88AFF         # clear dangerous bits
        or  ecx, 0x200              # ensure IF is set
        mov [rsp + 16], rcx         # store sanitized rflags

        # 7. SYSRET #GPs in kernel mode if RCX is not canonical-low, and by
        # then RSP is already the user stack (CVE-2012-0217). Reject that
        # RIP while the fake frame is still on the kernel stack and iretq.
        mov rcx, [rsp]
        mov r11, rcx
        shr r11, 47
        jnz .Lsyscall_iret

        mov r11, [rsp + 16] # sanitized rflags
        mov rsp, [rsp + 24] # user RSP

        # Paranoid: clear XMM registers before returning to user space
        pxor xmm0, xmm0
        pxor xmm1, xmm1
        pxor xmm2, xmm2
        pxor xmm3, xmm3
        pxor xmm4, xmm4
        pxor xmm5, xmm5
        pxor xmm6, xmm6
        pxor xmm7, xmm7
        pxor xmm8, xmm8
        pxor xmm9, xmm9
        pxor xmm10, xmm10
        pxor xmm11, xmm11
        pxor xmm12, xmm12
        pxor xmm13, xmm13
        pxor xmm14, xmm14
        pxor xmm15, xmm15

        # gs: still points at the kernel PerCpu area (no swapgs), so the
        # next entry finds it intact.
        sysretq
    .Lsyscall_iret:
        iretq
    "#
);

unsafe extern "C" {
    /// Save current RSP to `old_rsp`, then switch to `new_rsp`.
    pub fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    /// Jump to user-mode by restoring TrapFrame and executing iretq.
    pub fn jump_to_user(trap_frame: *const TrapFrame) -> !;
    /// Entry point for jumping to user mode via context switch return path.
    pub fn jump_to_user_stub();
}

// Dummy reference for graph analysis
#[allow(unused_imports)]
use crate::process::scheduler as _ref_to_scheduler;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TrapFrame {
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

/// Bounded debug-log budget for PID 2 (the embedded Orbital compositor).
/// Orbital issues a high volume of syscalls in its ~16 ms render loop; logging
/// all of them floods the serial console. After this many non-essential lines,
/// the debug prints stop — errors are still always logged by the caller's
/// `else if res.is_err()` branch.
const PID2_DEBUG_CAP: u64 = 30;
static PID2_DEBUG_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn should_log_syscall(pid: u64, number: u64) -> bool {
    if pid != 2 {
        return true;
    }

    // Bring-up tracing: only syscalls the udev/sd-device enumeration path
    // can touch, so the log reaches the DRM scan instead of stopping at
    // the 30-syscall startup budget.
    const TRACE_SET: &[u64] = &[
        0, 1, 2, 3, 5, 7, 8, 9, 11, 16, 21, 32, 41, 44, 45, 46, 47, 49, 72, 79, 89, 138, 202, 217,
        228, 232, 257, 262, 267, 269, 270, 271, 273, 281, 288, 289, 293, 302, 318, 332, 334, 435,
        437, 439,
    ];
    if TRACE_SET.contains(&number) {
        return true;
    }

    // Hot render-loop syscalls (read / clock / nanosleep) are never logged.
    if matches!(number, 162 | 265 | 570_425_347) {
        return false;
    }

    // Every other PID 2 syscall counts against the bounded budget above so the
    // console shows Orbital's startup (display fmap, input open, …) and then
    // goes quiet instead of streaming forever.
    let prev = PID2_DEBUG_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    prev < PID2_DEBUG_CAP
}

/// Set the kernel stack top used by Ring 3 -> Ring 0 syscall entry on the
/// *current* CPU. Called on every context switch, so this CPU's slot always
/// names the process running here — a shared global would be clobbered by the
/// other CPUs (or by a preempting task on this one).
pub fn set_kernel_stack(stack: u64) {
    crate::arch::x86_64::per_cpu::current_cpu_mut().kernel_stack_top = stack;
}

pub fn init_syscalls() {
    use x86_64::registers::model_specific::{Efer, EferFlags, Msr};

    // 1. Enable syscall/sysret in EFER MSR
    unsafe {
        Efer::write(Efer::read() | EferFlags::SYSTEM_CALL_EXTENSIONS);
    }

    // 2. Configure STAR MSR (0xC0000081)
    // STAR[47:32] = Kernel CS (0x08)
    // STAR[63:48] = User CS Base (0x10) -> User SS = 0x1B, User CS = 0x23
    let mut star = Msr::new(0xC0000081);
    let star_val = ((0x10 as u64) << 48) | ((0x08 as u64) << 32);
    unsafe {
        star.write(star_val);
    }

    // 3. Configure LSTAR MSR (0xC0000082) with syscall_entry
    unsafe extern "C" {
        fn syscall_entry();
    }
    let mut lstar = Msr::new(0xC0000082);
    unsafe {
        lstar.write(syscall_entry as *const () as u64);
    }

    // 4. SFMASK (0xC0000084). Linux syscall_init: TF|IF|DF|IOPL|NT|AC.
    // AC (bit 18) must be cleared on entry; otherwise a Ring-3 popfq leaves
    // SMAP off for the whole handler.
    let mut sfmask = Msr::new(0xC0000084);
    unsafe {
        sfmask.write(0x47700);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_syscall_handler(frame: &mut crate::process::CpuState) {
    unsafe {
        let num = frame.rax;
        let args = [
            frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
        ];
        if num == 158 && args[0] == u64::MAX && args[1] == u64::MAX && args[2] == u64::MAX {
            frame.rax = 0;
            return;
        }
        let pid = match crate::process::scheduler::SCHEDULER.current_pid() {
            Some(pid) => pid,
            None => return,
        };
        let cpu = crate::arch::x86_64::per_cpu::current_cpu();
        let raw = cpu
            .current_process_raw
            .load(core::sync::atomic::Ordering::Relaxed)
            as *mut crate::process::Process;
        let proc_ptr = if !raw.is_null() && (*raw).pid == pid {
            (*raw).cpu_state = *frame;
            raw
        } else {
            let proc_arc = match crate::process::scheduler::SCHEDULER.get_process(pid) {
                Some(proc_arc) => proc_arc,
                None => return,
            };
            let mut proc = proc_arc.lock();
            proc.cpu_state = *frame;
            &mut *proc as *mut crate::process::Process
        };
        cpu.current_process_raw
            .store(proc_ptr as u64, core::sync::atomic::Ordering::Relaxed);

        let registry = crate::init_abi_registry();
        let handler = crate::abi::handler::KernelSyscallHandler;
        let (cpu_state, is_exited) = {
            let proc = &mut *proc_ptr;
            let pid_val = proc.pid.0;
            // First syscall means the process ran past its entry-window resume
            // point; re-enable normal preemption for it.
            proc.userspace_entered = true;
            let mut ctx = crate::abi::syscall::SyscallContext::new(num, args, proc);
            let log_syscall = cfg!(feature = "syscall-trace") && should_log_syscall(pid_val, num);
            let _ = log_syscall;
            #[cfg(feature = "syscall-trace")]
            {
                if pid_val == 3 || pid_val == 4 || num == 202 {
                    crate::println!(
                        "[Syscall Debug] PID {}: number={} args={:x?} rip={:#x} rsp={:#x}",
                        pid_val,
                        num,
                        args,
                        frame.rip,
                        frame.rsp
                    );
                } else if log_syscall {
                    crate::println!(
                        "[Syscall Debug] PID {}: number={} args={:x?}",
                        pid_val,
                        num,
                        args
                    );
                }
            }
            let res = crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut ctx);
            #[cfg(feature = "syscall-trace")]
            {
                // Catch any hardcoded Ok(-ENOSYS) return that bypasses the
                // UnsupportedSyscall error path (e.g. rseq, futex ops).
                if pid_val == 2 {
                    if let Ok(v) = res {
                        if v == (-(38_i64) as u64) {
                            crate::println!(
                                "[ENOSYS-HIT] PID {}: number={} args={:x?}",
                                pid_val,
                                num,
                                args
                            );
                        }
                    }
                }
                if log_syscall {
                    crate::println!("[Syscall Debug] PID {}: res={:?}", pid_val, res);
                } else if res.is_err() {
                    crate::println!(
                        "[Syscall Debug] PID {}: number={} res={:?}",
                        pid_val,
                        num,
                        res
                    );
                }
            }

            match res {
                Ok(v) => {
                    proc.cpu_state.rax = v;
                }
                Err(e) => {
                    // Same mapping as the int 0x80 path; the local match here
                    // used to collapse every scheme errno (e.g. snd's EBUSY)
                    // into EPERM.
                    let errno_val = crate::abi::syscall::abi_error_to_errno(&e);
                    proc.cpu_state.rax = (errno_val as i64).wrapping_neg() as u64;
                }
            }

            // Sanitize rflags before returning to Ring 3:
            proc.cpu_state.rflags &= 0xFFF88AFF;
            proc.cpu_state.rflags |= 0x200;

            // Deliver a pending catchable signal before resuming Ring 3, so
            // the handler starts from the exact interrupted context.
            crate::process::signal::deliver_pending(proc);

            (
                proc.cpu_state,
                matches!(proc.state, crate::process::ProcessState::Exited(_)),
            )
        };

        #[cfg(feature = "syscall-trace")]
        if pid.0 == 3 || pid.0 == 4 {
            crate::println!(
                "[Syscall Debug] PID {}: exit num={} ret_rip={:#x} ret_rax={:#x}",
                pid.0,
                num,
                cpu_state.rip,
                cpu_state.rax
            );
        }

        *frame = cpu_state;

        if is_exited {
            crate::process::scheduler::with_current_task_mut(|proc| {
                proc.clear_child_tid_on_exit();
                proc.release_robust_list_on_exit();
            });
            crate::process::scheduler::SCHEDULER.notify_exit(pid);
            // Schedule another process instead of returning to user mode.
            crate::process::scheduler::SCHEDULER.schedule();
            // If schedule returns, we have no more work to do — loop halt.
            loop {
                x86_64::instructions::interrupts::enable_and_hlt();
            }
        }
    }
}
