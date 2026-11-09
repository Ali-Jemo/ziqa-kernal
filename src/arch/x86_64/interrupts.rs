use crate::abi::syscall::abi_error_to_errno;
use crate::println;
use lazy_static::lazy_static;
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};
use x86_64::structures::paging::PageTableFlags;

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

pub static PICS: Mutex<ChainedPics> =
    Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

lazy_static! {
    pub static ref IRQ_WAITERS: Mutex<BTreeMap<u8, crate::process::Pid>> =
        Mutex::new(BTreeMap::new());
}

use alloc::collections::BTreeMap;

fn notify_irq(vector: u8) {
    // FIXME: We need actual data from the device to pass here.
    // For now, pass an empty slice to indicate an interrupt happened.
    crate::scheme::irq::irq_trigger(vector, &[]);
    let mut waiters = IRQ_WAITERS.lock();
    if let Some(pid) = waiters.remove(&vector) {
        crate::process::scheduler::wake_pid(pid);
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = 0x20,           // 32
    Keyboard = 0x21,        // 33
    IpIReschedule = 0x34,   // 52
    IpITlbShootdown = 0x35, // 53
    Mouse = 0x2C,           // 44 (IRQ 12)
    Ata1 = 0x2E,            // 46 (IRQ 14)
    Ata2 = 0x2F,            // 47 (IRQ 15)
    Spurious = 0x30,        // 48
    ApicError = 0x31,       // 49
}

pub const SYSCALL_VECTOR: u8 = 0x80;

lazy_static! {
    pub static ref IDT: InterruptDescriptorTable = {
        let mut idt = InterruptDescriptorTable::new();

        // ── CPU exceptions ──
        idt.divide_error.set_handler_fn(divide_by_zero_handler);
        idt.invalid_opcode.set_handler_fn(invalid_opcode_handler);
        idt.stack_segment_fault.set_handler_fn(stack_segment_fault_handler);
        idt.invalid_tss.set_handler_fn(invalid_tss_handler);
        idt.segment_not_present.set_handler_fn(segment_not_present_handler);
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        idt.general_protection_fault.set_handler_fn(gpf_handler);
        idt.page_fault.set_handler_fn(page_fault_handler);
        unsafe {
            idt.double_fault
                .set_handler_fn(double_fault_handler)
                .set_stack_index(crate::arch::x86_64::gdt::DOUBLE_FAULT_IST_INDEX);
        }

        // ── Hardware interrupts ──
        idt[InterruptIndex::Timer as usize].set_handler_fn(timer_handler);
        idt[InterruptIndex::Keyboard as usize].set_handler_fn(keyboard_handler);
        idt[InterruptIndex::Mouse as usize].set_handler_fn(mouse_handler);
        idt[InterruptIndex::Ata1 as usize].set_handler_fn(ata1_handler);
        idt[InterruptIndex::Ata2 as usize].set_handler_fn(ata2_handler);

        // ── IPI handlers ──
        idt[InterruptIndex::IpIReschedule as usize].set_handler_fn(ipi_reschedule_handler);
        idt[InterruptIndex::IpITlbShootdown as usize].set_handler_fn(ipi_tlb_shootdown_handler);

        // ── int 0x80 syscall gate ──
        // DPL must be Ring3, otherwise every user-mode `int 0x80` raises #GP
        // instead of entering the kernel.
        // Route int 0x80 through the asm stub: the extern "x86-interrupt"
        // handler's epilogue restores RAX, discarding the syscall result.
        unsafe extern "C" {
            fn int80_entry();
        }
        unsafe {
            idt[SYSCALL_VECTOR as usize]
                .set_handler_addr(x86_64::VirtAddr::new(int80_entry as u64))
                .set_privilege_level(x86_64::PrivilegeLevel::Ring3);
        }

        // ── Generic/Unhandled interrupt handlers ──
        for vector in 32..255 {
            if vector == InterruptIndex::Timer as usize
                || vector == InterruptIndex::Keyboard as usize
                || vector == InterruptIndex::Mouse as usize
                || vector == InterruptIndex::Ata1 as usize
                || vector == InterruptIndex::Ata2 as usize
                || vector == InterruptIndex::IpIReschedule as usize
                || vector == InterruptIndex::IpITlbShootdown as usize
                || vector == SYSCALL_VECTOR as usize
            {
                continue;
            }
            idt[vector].set_handler_fn(generic_interrupt_handler);
        }

        idt
    };
}

pub fn init_idt() {
    IDT.load();
}

pub fn init_pics() {
    unsafe { PICS.lock().initialize() };
    x86_64::instructions::interrupts::enable();
}

fn send_eoi(vector: u8) {
    unsafe {
        if crate::arch::x86_64::apic::LAPIC_VADDR != 0 {
            crate::arch::x86_64::apic::eoi();
        } else {
            PICS.lock().notify_end_of_interrupt(vector);
        }
    }
}

// ── Exception handlers ──

fn is_user_frame(frame: &InterruptStackFrame) -> bool {
    frame.code_segment & 0x3 == 0x3
}

fn terminate_current_user_process(code: i64) -> ! {
    if let Some(pid) = crate::process::scheduler::SCHEDULER.current_pid() {
        crate::process::scheduler::SCHEDULER.exit_process(pid, code);
    }
    loop {
        x86_64::instructions::interrupts::enable_and_hlt();
    }
}

extern "x86-interrupt" fn divide_by_zero_handler(frame: InterruptStackFrame) {
    println!("EXCEPTION: DIVIDE BY ZERO\n{:#?}", frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn invalid_opcode_handler(frame: InterruptStackFrame) {
    if is_user_frame(&frame) {
        let rip = frame.instruction_pointer.as_u64();
        // Read the faulting instruction from the PROCESS's own page tables
        // (the handler runs with kernel CR3, so a bare user-VA deref is wrong).
        let mut insn = [0u8; 2];
        let mut read_ok = false;
        let mut via = "none";
        if let Some(pid) = crate::process::scheduler::SCHEDULER.current_pid() {
            crate::process::scheduler::with_process_mut(pid, |proc| {
                let pt_frame = proc.page_table_frame;
                use x86_64::registers::control::{Cr3, Cr3Flags};
                let old = Cr3::read();
                let target = match pt_frame {
                    Some(f) => {
                        via = "proc-pt";
                        f
                    }
                    None => {
                        via = "kernel-pt(shared)";
                        old.0
                    }
                };
                if via != "kernel-pt(shared)" {
                    unsafe {
                        Cr3::write(target, Cr3Flags::empty());
                    }
                }
                unsafe {
                    let ptr = rip as *const u8;
                    insn[0] = *ptr;
                    insn[1] = *ptr.add(1);
                }
                read_ok = true;
                if via != "kernel-pt(shared)" {
                    unsafe {
                        Cr3::write(old.0, old.1);
                    }
                }
            });
        }
        let cr2 = x86_64::registers::control::Cr2::read().as_u64();
        println!(
            "INVALID OPCODE in userspace @ rip={:#x} cs={:#x} rsp={:#x} rflags={:#x} ss={:#x} cr2={:#x}",
            rip,
            frame.code_segment,
            frame.stack_pointer.as_u64(),
            frame.cpu_flags,
            frame.stack_segment,
            cr2
        );
        println!(
            "  insn[0..2]={:02x} {:02x} read_ok={} via={} cs_is_user={}",
            insn[0],
            insn[1],
            read_ok,
            via,
            (frame.code_segment & 0x3) == 0x3
        );
        println!("  full frame: {:#?}", frame);
        terminate_current_user_process(-4);
    }
    println!("EXCEPTION: INVALID OPCODE\n{:#?}", frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn stack_segment_fault_handler(frame: InterruptStackFrame, error_code: u64) {
    println!(
        "EXCEPTION: STACK SEGMENT FAULT (code={:#x})\n{:#?}",
        error_code, frame
    );
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn invalid_tss_handler(frame: InterruptStackFrame, error_code: u64) {
    println!(
        "EXCEPTION: INVALID TSS (code={:#x})\n{:#?}",
        error_code, frame
    );
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn segment_not_present_handler(frame: InterruptStackFrame, error_code: u64) {
    println!(
        "EXCEPTION: SEGMENT NOT PRESENT (code={:#x})\n{:#?}",
        error_code, frame
    );
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn breakpoint_handler(frame: InterruptStackFrame) {
    println!("EXCEPTION: BREAKPOINT\n{:#?}", frame);
}

extern "x86-interrupt" fn gpf_handler(frame: InterruptStackFrame, error_code: u64) {
    println!(
        "EXCEPTION: GENERAL PROTECTION FAULT (code={:#x})\n{:#?}",
        error_code, frame
    );
    // A user-mode GP fault (bad jump, privilege violation) must kill only the
    // offending process — never halt the kernel. Kernel-mode GP faults are
    // fatal.
    if is_user_frame(&frame) {
        terminate_current_user_process(-13); // SIGKILL-ish exit code
    }
    // In a real kernel we'd kill the offending process; for now halt.
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn page_fault_handler(
    frame: InterruptStackFrame,
    error_code: PageFaultErrorCode,
) {
    use x86_64::registers::control::Cr2;
    let fault_addr = Cr2::read();

    // Fast path: Check if this is a compressed page fault
    if crate::memory::compression::fault::handle_compressed_fault(fault_addr, error_code) {
        return;
    }

    let handle_fault_for = |proc: &crate::process::Process| -> bool {
        // Bit 1 in page-fault error code = write access
        let is_write = (error_code.bits() & 2) != 0;
        let is_protection = (error_code.bits() & 1) != 0; // present page
        let access_flags = if is_write {
            PageTableFlags::WRITABLE
        } else {
            PageTableFlags::empty()
        };
        let is_instruction_fetch = (error_code.bits() & 16) != 0;

        // Find matching VMA
        let vma = match proc.vmas.iter().find(|v| v.contains(fault_addr)) {
            Some(v) => v,
            None => return false,
        };

        // Verify permissions
        if access_flags.contains(PageTableFlags::WRITABLE) && !vma.flags.writable {
            return false;
        }
        if is_instruction_fetch && !vma.flags.executable {
            return false;
        }

        // COW: write fault on a present, read-only PTE in a writable VMA.
        if is_write
            && is_protection
            && crate::memory::paging::resolve_cow_fault(proc.page_table_frame, fault_addr)
        {
            return true;
        }

        let page_flags = crate::memory::paging::region_flags_to_page_flags(&vma.flags);
        let page_addr = fault_addr.align_down(4096u64);
        let page_offset_in_vma = page_addr.as_u64() - vma.start.as_u64();

        let mut temp_buf = [0u8; 4096];
        let mut init_data = None;

        if let Some(path) = &vma.file_path {
            // mmap(file): fault the page in from the VFS at the VMA's offset.
            let file_offset = vma.file_offset.saturating_add(page_offset_in_vma);
            if file_offset < vma.file_size {
                let want = ((vma.file_size - file_offset).min(4096)) as usize;
                let vfs = crate::fs::vfs::VFS.read();
                if let Ok(n) = vfs.read_raw(path, &mut temp_buf[..want], file_offset as usize) {
                    // temp_buf is zero-initialised: short reads leave zeros.
                    let filled = n.min(want);
                    init_data = Some(&temp_buf[..filled.max(1)]);
                }
            }
        } else if !proc.binary_data.is_empty() && page_offset_in_vma < vma.file_size {
            let binary_offset = (vma.file_offset + page_offset_in_vma) as usize;
            let copy_len = (vma.file_size - page_offset_in_vma).min(4096) as usize;
            if binary_offset < proc.binary_data.len() {
                let available = proc.binary_data.len() - binary_offset;
                let actual_len = copy_len.min(available);
                temp_buf[..actual_len]
                    .copy_from_slice(&proc.binary_data[binary_offset..binary_offset + actual_len]);
                init_data = Some(&temp_buf[..actual_len]);
            }
        }

        crate::memory::paging::demand_page_for_root(
            proc.page_table_frame,
            fault_addr,
            page_flags,
            init_data,
        )
    };

    let raw = crate::arch::x86_64::per_cpu::current_cpu()
        .current_process_raw
        .load(core::sync::atomic::Ordering::Acquire);
    let handled = if raw != 0 {
        let proc = unsafe { &*(raw as *const crate::process::Process) };
        handle_fault_for(proc)
    } else {
        crate::process::scheduler::with_current_task(handle_fault_for).unwrap_or(false)
    };

    if handled {
        return;
    }

    if is_user_frame(&frame) {
        println!(
            "USER FAULT pid={:?} addr={:?} code={:?} rip={:?}",
            crate::process::scheduler::SCHEDULER.current_pid(),
            fault_addr,
            error_code,
            frame.instruction_pointer
        );
        terminate_current_user_process(-11);
    }

    let cr3 = x86_64::registers::control::Cr3::read()
        .0
        .start_address()
        .as_u64();
    let pid = crate::process::scheduler::SCHEDULER.current_pid();
    println!(
        "EXCEPTION: PAGE FAULT (Unresolved)\n  pid={:?} cr3={:#x} addr={:?} code={:?} rip={:?} rsp={:?}",
        pid, cr3, fault_addr, error_code, frame.instruction_pointer, frame.stack_pointer
    );

    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn double_fault_handler(frame: InterruptStackFrame, _code: u64) -> ! {
    panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", frame);
}

extern crate alloc;

// ── Hardware interrupt handlers ──

extern "x86-interrupt" fn timer_handler(_frame: InterruptStackFrame) {
    notify_irq(InterruptIndex::Timer as u8);
    crate::arch::x86_64::per_cpu::current_cpu().tick();
    if crate::arch::x86_64::per_cpu::current_cpu().cpu_id == 0 {
        crate::process::scheduler::tick();
        crate::timer::tick();
    }
    // Send EOI *before* schedule() — schedule() may context-switch away
    // and never return to this handler, leaving the APIC starved of EOI.
    send_eoi(InterruptIndex::Timer as u8);
    // Drive the network stack from the timer so DHCP/RX progress without
    // depending on the interactive shell looping on keyboard input. A real OS
    // polls its net stack in the background; here the shell only calls
    // poll_network() once before blocking on input, so DHCP never completes.
    // poll_network() uses try_lock and is non-blocking, safe from IRQ context.
    // MUST run BEFORE preempt_current() below: preempt→schedule() may
    // context-switch away and never return to this handler, making any code
    // placed after it unreachable.
    #[cfg(feature = "net")]
    if crate::arch::x86_64::per_cpu::current_cpu().cpu_id == 0 {
        static NET_TICK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if NET_TICK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % 10 == 0 {
            crate::net::stack::poll_network();
        }
    }
    // Only preempt once the kernel has finished boot/init.
    if crate::arch::x86_64::per_cpu::current_cpu().cpu_id == 0
        && crate::process::scheduler::preemption_enabled()
    {
        // ponytail: a userspace process that has not yet made its first syscall
        // has not executed past its first iretq-to-userspace (spawn entry or
        // fork-return). Preempting in that window strands it forever (observed:
        // rip frozen across every timer tick, zero syscalls). Skip preemption
        // until its first syscall sets userspace_entered. This covers fork
        // children (resume at fork-return RIP, not entry_point) without the
        // starvation a cpu_state.rip check causes. Upgrade path: fix the
        // first-switch resume path in schedule()/switch_context.
        let at_user_entry = crate::process::scheduler::try_current_task(|p| {
            p.abi == crate::process::AbiKind::LinuxElf && !p.userspace_entered
        })
        .unwrap_or(false);
        if !at_user_entry {
            crate::process::scheduler::preempt_current();
        }
    }
}

extern "x86-interrupt" fn keyboard_handler(_frame: InterruptStackFrame) {
    use x86_64::instructions::port::Port;
    let mut port = Port::new(0x60);
    let scancode: u8 = unsafe { port.read() };
    crate::drivers::keyboard::push_scancode(scancode);

    notify_irq(InterruptIndex::Keyboard as u8);
    send_eoi(InterruptIndex::Keyboard as u8);
}

extern "x86-interrupt" fn mouse_handler(_frame: InterruptStackFrame) {
    crate::drivers::ps2_mouse::on_interrupt();
    notify_irq(InterruptIndex::Mouse as u8);
    send_eoi(InterruptIndex::Mouse as u8);
}

// ── IPI Handlers ──

extern "x86-interrupt" fn ipi_reschedule_handler(_frame: InterruptStackFrame) {
    send_eoi(InterruptIndex::IpIReschedule as u8);
    crate::arch::x86_64::smp::handle_reschedule_ipi();
}

extern "x86-interrupt" fn ipi_tlb_shootdown_handler(_frame: InterruptStackFrame) {
    send_eoi(InterruptIndex::IpITlbShootdown as u8);
    crate::arch::x86_64::smp::handle_tlb_shootdown();
}

// ── int 0x80 syscall gate ──

/// Called when `int 0x80` is executed.
/// Reads registers directly via inline asm (first statement before any clobbering)
/// and dispatches through the ABI-aware syscall handler.
/// Return value is set in RAX.
extern "x86-interrupt" fn syscall_handler(_frame: InterruptStackFrame) {
    let num: u64;
    let mut args: [u64; 6] = [0; 6];
    unsafe {
        core::arch::asm!(
            "mov {num}, rax",
            "mov {a0}, rdi",
            "mov {a1}, rsi",
            "mov {a2}, rdx",
            "mov {a3}, r10",
            "mov {a4}, r8",
            "mov {a5}, r9",
            num = out(reg) num,
            a0 = out(reg) args[0],
            a1 = out(reg) args[1],
            a2 = out(reg) args[2],
            a3 = out(reg) args[3],
            a4 = out(reg) args[4],
            a5 = out(reg) args[5],
            options(preserves_flags)
        );
    }

    let registry = crate::init_abi_registry();
    // Use the safe closure-based helper so the process lock is bracketed by
    // `without_interrupts`. The lock is only held while we're inside the
    // closure; once it returns, the timer ISR can safely re-lock the process
    // (or skip it via try_lock).
    let dispatch_result = crate::process::scheduler::with_current_task_mut(|proc| {
        let mut ctx = crate::abi::syscall::SyscallContext::new(num, args, proc);

        // Run entry tracepoints
        #[cfg(feature = "ebpf")]
        {
            use crate::ebpf::attach::{TracepointCtx, TracepointType};
            crate::ebpf::attach::EBPF_ATTACHMENTS.run(
                TracepointType::SyscallEntry,
                TracepointCtx::Syscall(ctx.info()),
            );
        }

        let handler = crate::abi::handler::KernelSyscallHandler;
        let res = crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut ctx);

        // Convert the result to the value that should be in RAX
        let retval = match &res {
            Ok(v) => *v,
            Err(e) => {
                // Convert AbiError to errno and then to the returned value (negative errno)
                let errno = abi_error_to_errno(e);
                (errno as i64).wrapping_neg() as u64
            }
        };

        // Run exit tracepoints
        #[cfg(feature = "ebpf")]
        {
            use crate::ebpf::attach::{TracepointCtx, TracepointType};
            ctx.retval = retval;
            crate::ebpf::attach::EBPF_ATTACHMENTS.run(
                TracepointType::SyscallExit,
                TracepointCtx::Syscall(ctx.info()),
            );
        }

        (retval, res)
    });

    if let Some(exited_pid) = crate::process::scheduler::with_current_task(|proc| {
        if matches!(
            proc.state,
            crate::process::ProcessState::Exited(_) | crate::process::ProcessState::Canceled
        ) {
            Some(proc.pid)
        } else {
            None
        }
    })
    .flatten()
    {
        crate::process::scheduler::SCHEDULER.notify_exit(exited_pid);
        // preempt_current() bails on non-Running state; reschedule explicitly.
        crate::process::scheduler::SCHEDULER.schedule();
        loop {
            x86_64::instructions::interrupts::enable_and_hlt();
        }
    }

    match dispatch_result {
        Some((retval, _res)) => unsafe {
            core::arch::asm!(
                "mov rax, {retval}",
                retval = in(reg) retval,
                options(nomem, nostack, preserves_flags)
            );
        },
        None => {
            println!("[ZIQA] int 0x80 but no current process");
            // No EOI needed — software interrupt, not PIC-sourced.
        }
    }
}

extern "x86-interrupt" fn ata1_handler(_frame: InterruptStackFrame) {
    notify_irq(InterruptIndex::Ata1 as u8);
    send_eoi(InterruptIndex::Ata1 as u8);
}

extern "x86-interrupt" fn ata2_handler(_frame: InterruptStackFrame) {
    notify_irq(InterruptIndex::Ata2 as u8);
    send_eoi(InterruptIndex::Ata2 as u8);
}

extern "x86-interrupt" fn generic_interrupt_handler(frame: InterruptStackFrame) {
    let vector = unsafe {
        if crate::arch::x86_64::apic::LAPIC_VADDR != 0 {
            let mut active = None;
            for i in (0..8).rev() {
                let val = crate::arch::x86_64::apic::read_lapic(
                    crate::arch::x86_64::apic::LAPIC_ISR_BASE + i * 0x10,
                );
                if val != 0 {
                    let bit = 31 - val.leading_zeros();
                    active = Some((i * 32) as u8 + bit as u8);
                    break;
                }
            }
            active
        } else {
            None
        }
    };

    if let Some(v) = vector {
        crate::println!(
            "UNHANDLED INTERRUPT: vector {} at rip={:?}",
            v,
            frame.instruction_pointer
        );
        send_eoi(v);
    } else {
        unsafe {
            if crate::arch::x86_64::apic::LAPIC_VADDR != 0 {
                crate::arch::x86_64::apic::eoi();
            }
        }
    }
}
