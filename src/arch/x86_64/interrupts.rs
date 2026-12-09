use crate::abi::syscall::abi_error_to_errno;
use crate::println;
use lazy_static::lazy_static;
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::VirtAddr;
use x86_64::structures::idt::{
    InterruptDescriptorTable, InterruptStackFrame, InterruptStackFrameValue, PageFaultErrorCode,
};
use x86_64::structures::paging::PageTableFlags;

// ── Register-dumping page-fault entry ──
// Saves all GP regs to the kernel stack, calls pf_shim (which prints them and
// delegates to page_fault_handler), restores regs, irets. #PF stack at entry:
// [errcode][rip][cs][rflags][rsp][ss]  (errcode lowest).
core::arch::global_asm!(
    r#"
    .global pf_dump_entry
    pf_dump_entry:
        push rax
        push rcx
        push rdx
        push rbx
        push rbp
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15
        # 15 pushes=0x78 ; saved regs at rsp+0x00..0x70 (r15 lowest, rax highest)
        # errcode at rsp+0x78 ; frame(rip..) at rsp+0x80
        mov rdi, rsp
        lea rsi, [rsp+0x78]
        call pf_shim
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rbp
        pop rbx
        pop rdx
        pop rcx
        pop rax
        add rsp, 8
        iretq
    "#
);

unsafe extern "C" {
    fn pf_dump_entry();
}

/// Runs on every #PF (wired via `pf_dump_entry`). Optionally dumps the user GP
/// registers (rate-limited — logging every demand-page stalls Weston/TCG),
/// rebuilds the InterruptStackFrame from the stack, then delegates to `pf_body`
/// so normal demand-paging / fatal handling still occurs.
#[unsafe(no_mangle)]
pub extern "C" fn pf_shim(regs: *const u64, errcode_ptr: *const u64) {
    unsafe {
        // regs[] push order: r15,r14,r13,r12,r11,r10,r9,r8,rdi,rsi,rbp,rbx,rdx,rcx,rax
        let r = core::slice::from_raw_parts(regs, 15);
        let err = *errcode_ptr;
        // interrupt frame above errcode: rip,cs,rflags,rsp,ss
        let rip = *errcode_ptr.add(1);
        let cs = *errcode_ptr.add(2);
        let rflags = *errcode_ptr.add(3);
        let ursp = *errcode_ptr.add(4);
        let ss = *errcode_ptr.add(5);
        // Full register dumps on every #PF make mmap of multi-MB ELF/.so/dumb
        // buffers crawl (thousands of serial lines). Keep a short sample only.
        static PFREGS_LOGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let n = PFREGS_LOGS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if n < 32 {
            crate::println!(
                "[PFREGS] rip={:#x} rax={:#x} rbx={:#x} rcx={:#x} rdx={:#x} rsi={:#x} rdi={:#x} rbp={:#x} rsp={:#x} r8={:#x} r9={:#x} r10={:#x} r11={:#x} r12={:#x} r13={:#x} r14={:#x} r15={:#x} err={:#x}",
                rip,
                r[14],
                r[11],
                r[13],
                r[12],
                r[9],
                r[8],
                r[10],
                ursp,
                r[7],
                r[6],
                r[5],
                r[4],
                r[3],
                r[2],
                r[1],
                r[0],
                err
            );
        } else if n == 32 {
            crate::println!("[PFREGS] further dumps suppressed");
        }
        let fval = InterruptStackFrameValue {
            instruction_pointer: VirtAddr::new(rip),
            code_segment: cs,
            cpu_flags: rflags,
            stack_pointer: VirtAddr::new(ursp),
            stack_segment: ss,
        };
        let frame: InterruptStackFrame = core::mem::transmute(fval);
        let errc = PageFaultErrorCode::from_bits_truncate(err);
        pf_body(&frame, errc, errcode_ptr.add(1) as *mut u64);
    }
}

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
        // Route #PF through the register-dumping entry (saves GP regs, calls
        // pf_shim -> pf_body). TEMP DEBUG for userspace fault triage.
        unsafe {
            idt.page_fault
                .set_handler_addr(x86_64::VirtAddr::new(pf_dump_entry as usize as u64));
        }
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
    // A user-mode #DE must kill only the offending process (SIGFPE, signal 8),
    // exactly as gpf/invalid-opcode do. Halting here stops the whole machine on
    // one bad user instruction — with IRQs off and no timer, every other task
    // and the timer tick freeze with it. Kernel-mode #DE is a real bug: report
    // and halt.
    if is_user_frame(&frame) {
        println!(
            "USER FAULT pid={:?} SIGFPE at rip={:?}",
            crate::process::scheduler::SCHEDULER.current_pid(),
            frame.instruction_pointer
        );
        terminate_current_user_process(-8);
    }
    println!("EXCEPTION: DIVIDE BY ZERO (kernel mode)\n{:#?}", frame);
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
    // User-mode #NP must kill only the offending process — never halt the
    // kernel. Kernel-mode #NP is a real bug: report and halt.
    if is_user_frame(&frame) {
        let raw = crate::arch::x86_64::per_cpu::current_cpu()
            .current_process_raw
            .load(core::sync::atomic::Ordering::Acquire);
        let rip = frame.instruction_pointer.as_u64();
        let pid = crate::process::scheduler::SCHEDULER.current_pid();
        if raw != 0 {
            let proc = unsafe { &*(raw as *const crate::process::Process) };
            if let Some(v) = proc
                .vmas
                .iter()
                .find(|v| rip >= v.start.as_u64() && rip < v.end.as_u64())
            {
                let off = rip - v.start.as_u64();
                match &v.file_path {
                    Some(p) => println!("  [np] pid={:?} rip in {}+{:#x}", pid, p, off),
                    None => println!("  [np] pid={:?} rip in [anon]+{:#x}", pid, off),
                }
            } else {
                println!("  [np] pid={:?} rip {:#x} in NO vma", pid, rip);
            }
            // Instruction bytes identify the segment-load opcode
            // (8e/1f/07/17/cb/ca/9a/ea/0f 00/01/02/03/06 ...).
            let bytes = unsafe { core::ptr::read_volatile(rip as *const [u8; 16]) };
            println!("  [np] bytes@rip = {:02x?}", bytes);
            // #NP is raised by a segment load/iret, but the RIPs seen are SSE
            // ops. Dump surrounding bytes and the live data-segment selectors:
            // DS/ES/FS keep their user values across the interrupt entry, so a
            // bad selector there (matching error_code) names the real cause.
            let around = unsafe { core::ptr::read_volatile((rip - 16) as *const [u8; 32]) };
            println!("  [np] bytes@rip-16 = {:02x?}", around);
            use x86_64::instructions::segmentation::{DS, ES, FS, GS, Segment};
            let ds = DS::get_reg().0;
            let es = ES::get_reg().0;
            let fs = FS::get_reg().0;
            let gs = GS::get_reg().0;
            println!(
                "  [np] segs ds={:#06x} es={:#06x} fs={:#06x} gs={:#06x}",
                ds, es, fs, gs
            );
            // Descriptor-table state: a #NP whose error selector has TI=1
            // (LDT) is self-contradictory when LDTR is null or the GDT limit
            // excludes that index — that combination can only come from a
            // KVM delivery bug, not a real segment load.
            let mut gdtr = [0u8; 10];
            let mut idtr = [0u8; 10];
            let mut ldt_sel: u16 = 0;
            let mut tr_sel: u16 = 0;
            unsafe {
                core::arch::asm!(
                    "sgdt [{gdtr}]",
                    "sidt [{idtr}]",
                    "sldt {ldt}",
                    "str {tr}",
                    gdtr = in(reg) gdtr.as_mut_ptr(),
                    idtr = in(reg) idtr.as_mut_ptr(),
                    ldt = out(reg) ldt_sel,
                    tr = out(reg) tr_sel,
                    options(nostack),
                );
            }
            let gdt_base = u64::from_le_bytes(gdtr[2..10].try_into().unwrap());
            let gdt_limit = u16::from_le_bytes([gdtr[0], gdtr[1]]);
            let idt_base = u64::from_le_bytes(idtr[2..10].try_into().unwrap());
            println!(
                "  [np] gdtr base={:#x} limit={:#x} idt base={:#x} ldt={:#06x} tr={:#06x}",
                gdt_base, gdt_limit, idt_base, ldt_sel, tr_sel
            );
            // error_code=0x9b -> selector index 19. If the GDT limit covers
            // byte offset 19*8=152, dump that entry to see what it describes.
            if gdt_limit as usize >= 152 + 8 {
                let ent = unsafe { core::ptr::read_volatile((gdt_base + 152) as *const u64) };
                println!("  [np] gdt[19] = {:#018x}", ent);
            } else {
                println!("  [np] gdt limit {:#x} excludes index 19", gdt_limit);
            }
            let rsp = frame.stack_pointer.as_u64();
            for off in (0u64..0x40).step_by(8) {
                let val = unsafe { core::ptr::read_volatile((rsp + off) as *const u64) };
                let desc = proc
                    .vmas
                    .iter()
                    .find(|v| val >= v.start.as_u64() && val < v.end.as_u64())
                    .map(|v| {
                        let o = val - v.start.as_u64();
                        match &v.file_path {
                            Some(p) => alloc::format!("{}+0x{:x}", p, o),
                            None => alloc::format!("[anon]+0x{:x}", o),
                        }
                    })
                    .unwrap_or_else(|| alloc::format!("{:#x}", val));
                println!("  [nusp+{:#x}] = {}", off, desc);
            }
        }
        // A user-mode #NP must kill only the offending process — never halt
        // the kernel. (Diagnostics above identify the faulting RIP/VMA.)
        terminate_current_user_process(-11);
    }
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
        // Same diagnostic as the page-fault path: which VMA holds RIP, and
        // the top user-stack qwords resolved to VMAs — identifies the
        // caller chain without user-space symbols.
        let raw = crate::arch::x86_64::per_cpu::current_cpu()
            .current_process_raw
            .load(core::sync::atomic::Ordering::Acquire);
        let rip = frame.instruction_pointer.as_u64();
        if raw != 0 {
            let proc = unsafe { &*(raw as *const crate::process::Process) };
            if let Some(v) = proc
                .vmas
                .iter()
                .find(|v| rip >= v.start.as_u64() && rip < v.end.as_u64())
            {
                let off = rip - v.start.as_u64();
                match &v.file_path {
                    Some(p) => println!("  [gpf] rip in {}+{:#x}", p, off),
                    None => println!("  [gpf] rip in [anon]+{:#x}", off),
                }
            } else {
                println!("  [gpf] rip {:#x} in NO vma", rip);
            }
            let rsp = frame.stack_pointer.as_u64();
            for off in (0u64..0x40).step_by(8) {
                let val = unsafe { core::ptr::read_volatile((rsp + off) as *const u64) };
                let desc = proc
                    .vmas
                    .iter()
                    .find(|v| val >= v.start.as_u64() && val < v.end.as_u64())
                    .map(|v| {
                        let o = val - v.start.as_u64();
                        match &v.file_path {
                            Some(p) => alloc::format!("{}+0x{:x}", p, o),
                            None => alloc::format!("[anon]+0x{:x}", o),
                        }
                    })
                    .unwrap_or_else(|| alloc::format!("{:#x}", val));
                println!("  [gusp+{:#x}] = {}", off, desc);
            }
            // Dump the faulting instruction bytes — JIT/anon code has no
            // file to compare against, so the bytes are the only oracle.
            let bytes = unsafe { core::ptr::read_volatile(rip as *const [u8; 16]) };
            println!("  [gpf] bytes@rip = {:02x?}", bytes);
        }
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
    pf_body(&frame, error_code, core::ptr::null_mut());
}

/// Shared page-fault body. Called by the IDT `extern "x86-interrupt"` wrapper
/// above AND by `pf_shim` (the register-dumping entry that runs first on #PF).
fn pf_body(frame: &InterruptStackFrame, error_code: PageFaultErrorCode, rip_slot: *mut u64) {
    use x86_64::registers::control::Cr2;
    let fault_addr = Cr2::read();

    // Stack growth needs a mutable Process; the read-only fast path below
    // never mutates. Only a user-mode write fault can grow the stack.
    let is_user = is_user_frame(frame);
    let is_write_fault = (error_code.bits() & 2) != 0;
    let is_present = (error_code.bits() & 1) != 0;
    if is_user && is_write_fault && !is_present {
        let grown = crate::process::scheduler::with_current_task_mut(|proc| {
            proc.grow_stack_to(fault_addr).map(|flags| (flags, proc.page_table_frame))
        })
        .flatten();
        if let Some((flags, pt)) = grown {
            let page_flags = crate::memory::paging::region_flags_to_page_flags(&flags);
            if crate::memory::paging::demand_page_for_root(
                pt,
                fault_addr.align_down(4096u64),
                page_flags,
                None,
            ) {
                return;
            }
        }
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

        // x86 permits reads from writable or executable pages. A VMA with no
        // permissions (PROT_NONE) must never be demand-mapped on a read fault.
        if !vma.flags.readable && !vma.flags.writable && !vma.flags.executable {
            return false;
        }
        if access_flags.contains(PageTableFlags::WRITABLE) && !vma.flags.writable {
            return false;
        }
        if is_instruction_fetch && !vma.flags.executable {
            return false;
        }
        if crate::memory::compression::fault::handle_compressed_fault(fault_addr, error_code) {
            return true;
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

        if let Some(memfd_id) = vma.memfd {
            // MAP_SHARED memfd: map the object's own page, writable if the
            // mapping requested it. No copy is made; all mappers see writes.
            let file_offset = vma.file_offset.saturating_add(page_offset_in_vma) as usize;
            return match crate::ipc::memfd::frame_at(memfd_id, file_offset) {
                Some(frame) => crate::memory::paging::map_frame_at(
                    proc.page_table_frame,
                    page_addr,
                    frame,
                    page_flags,
                ),
                // Beyond EOF: a real SIGBUS. Silent — the caller sees the
                // fault, and logging here floods serial on every bad access.
                None => false,
            };
        }

        if let Some(path) = &vma.file_path {
            // mmap(file): fault the page in from the VFS at the VMA's offset.
            let file_offset = vma.file_offset.saturating_add(page_offset_in_vma);
            if file_offset < vma.file_size {
                let want = ((vma.file_size - file_offset).min(4096)) as usize;
                // Never fabricate a zero page if backing data is unavailable.
                // IRQ context cannot wait for a VFS writer; fail this fault.
                let Some(vfs) = crate::fs::vfs::VFS.try_read() else {
                    return false;
                };
                match vfs.read_raw(path, &mut temp_buf[..want], file_offset as usize) {
                    Ok(n) if n == want => init_data = Some(&temp_buf[..n]),
                    Ok(n) => {
                        println!(
                            "[PF] short read {} off={} want={} got={}",
                            path, file_offset, want, n
                        );
                        return false;
                    }
                    Err(e) => {
                        println!(
                            "[PF] read FAIL {} off={} want={} err={:?}",
                            path, file_offset, want, e
                        );
                        return false;
                    }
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

    if is_user_frame(frame) {
        // Diagnostic: which VMA contains the faulting RIP? Identifies the
        // library/executable without needing user-space symbols.
        let rip = frame.instruction_pointer.as_u64();
        let vma_path = if raw != 0 {
            let proc = unsafe { &*(raw as *const crate::process::Process) };
            proc.vmas
                .iter()
                .find(|v| rip >= v.start.as_u64() && rip < v.end.as_u64())
                .map(|v| {
                    let off = rip - v.start.as_u64();
                    match &v.file_path {
                        Some(p) => alloc::format!("{}+0x{:x}", p, off),
                        None => alloc::format!("[anon/main]+0x{:x}", off),
                    }
                })
        } else {
            None
        };
        println!(
            "USER FAULT pid={:?} addr={:?} code={:?} rip={:?} vma={:?}",
            crate::process::scheduler::SCHEDULER.current_pid(),
            fault_addr,
            error_code,
            frame.instruction_pointer,
            vma_path
        );
        // Only inspect stack words if the complete diagnostic range is mapped;
        // dereferencing an unmapped user stack here causes a nested kernel fault.
        let rsp = frame.stack_pointer.as_u64();
        let stack_mapped = rsp.checked_add(0x8000).is_some_and(|end| {
            end <= crate::memory::USER_ADDR_MAX
                && ((rsp & !0xfff)..end).step_by(4096).all(|page| {
                    crate::memory::paging::get_leaf_entry_mut(VirtAddr::new(page)).is_some_and(
                        |entry| entry.flags().contains(PageTableFlags::USER_ACCESSIBLE),
                    )
                })
        });
        if raw != 0 && stack_mapped {
            // SAFETY: every page in the diagnostic range was checked above.
            unsafe { crate::arch::x86_64::cpu_features::stac() };
            let proc = unsafe { &*(raw as *const crate::process::Process) };
            let rsp = frame.stack_pointer.as_u64();
            // Scan deep enough to pass vfscanf's ~0x6e8 frame and surface the
            // caller chain; print only file-backed VMA hits (return addresses
            // into mapped libs/binaries), skipping [anon] heap/stack noise.
            for off in (0u64..0x8000).step_by(8) {
                let val = unsafe { core::ptr::read_volatile((rsp + off) as *const u64) };
                // Only executable, file-backed VMAs: these are code pointers
                // (return addresses), not data/vtable pointers into .rodata.
                let hit = proc.vmas.iter().find(|v| {
                    val >= v.start.as_u64()
                        && val < v.end.as_u64()
                        && v.file_path.is_some()
                        && v.flags.executable
                });
                if let Some(v) = hit {
                    let o = val - v.start.as_u64();
                    if let Some(p) = &v.file_path {
                        println!("  [stk+{:#x}] = {}+0x{:x}", off, p, o);
                    }
                }
            }
            // Focused dump around vfscanf's caller frame (~rsp+0x6e0..0x7c0):
            // rbp+8 holds the return address into the scanf wrapper (sscanf/
            // fscanf/vsscanf), identifying which libc entry led here.
            for off in (0x680u64..0x7c0).step_by(8) {
                let val = unsafe { core::ptr::read_volatile((rsp + off) as *const u64) };
                let desc = proc
                    .vmas
                    .iter()
                    .find(|v| val >= v.start.as_u64() && val < v.end.as_u64())
                    .map(|v| {
                        let o = val - v.start.as_u64();
                        match &v.file_path {
                            Some(p) => alloc::format!("{}+0x{:x}", p, o),
                            None => alloc::format!(
                                "[anon{}]+0x{:x}",
                                if v.flags.executable { "-x" } else { "" },
                                o
                            ),
                        }
                    })
                    .unwrap_or_else(|| alloc::format!("{:#x}", val));
                println!("  [fr+{:#x}] = {}", off, desc);
            }
            // SAFETY: closes the user-memory access window opened above.
            unsafe { crate::arch::x86_64::cpu_features::clac() };
        }
        // Diagnostic: read back the page containing RIP from the VMA file and
        // print a checksum so we can compare against the host file and detect
        // mmap/demand-paging corruption vs. an ld.so relocation bug.
        if raw != 0 {
            let proc = unsafe { &*(raw as *const crate::process::Process) };
            if let Some(vma) = proc
                .vmas
                .iter()
                .find(|v| rip >= v.start.as_u64() && rip < v.end.as_u64())
            {
                if let Some(path) = &vma.file_path {
                    let page_off_in_vma = (rip - vma.start.as_u64()) & !0xFFF;
                    let file_off = vma.file_offset + page_off_in_vma;
                    let mut buf = [0u8; 4096];
                    if file_off < vma.file_size {
                        let want = ((vma.file_size - file_off).min(4096)) as usize;
                        if let Some(vfs) = crate::fs::vfs::VFS.try_read() {
                            if let Ok(n) = vfs.read_raw(path, &mut buf[..want], file_off as usize) {
                                let filled = n.min(want);
                                let mut sum: u64 = 0;
                                for b in &buf[..filled] {
                                    sum = sum.wrapping_add(*b as u64);
                                }
                                println!(
                                    "  [pagechk] {} file_off={:#x} n={} sum={:#x} first16={:02x?}",
                                    path,
                                    file_off,
                                    filled,
                                    sum,
                                    &buf[..16.min(filled)]
                                );
                            }
                        }
                    }
                }
            }
        }
        terminate_current_user_process(-11);
    }

    if !rip_slot.is_null() {
        if let Some(fixup) = crate::memory::uaccess_fixup_for(frame.instruction_pointer.as_u64())
        {
            unsafe { *rip_slot = fixup };
            return;
        }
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
    // TEMP DEBUG: dump the top of the faulting kernel stack so the caller
    // chain can be symbolized offline. The stack words are mapped (not the
    // faulting page), so reading them is safe.
    unsafe {
        let sp = frame.stack_pointer.as_u64();
        for off in (0u64..0x60).step_by(8) {
            let val = core::ptr::read_volatile((sp + off) as *const u64);
            println!("  [rsp+{:#x}] = {:#x}", off, val);
        }
    }

    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn double_fault_handler(frame: InterruptStackFrame, _code: u64) -> ! {
    panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", frame);
}

extern crate alloc;

// ── Hardware interrupt handlers ──

extern "x86-interrupt" fn timer_handler(frame: InterruptStackFrame) {
    // Polling drivers from here is only safe when the interrupted context
    // was user mode: a kernel context may hold VIRTIO_NET / the xHCI ring
    // lock (e.g. inside a syscall), and the poll would spin on it forever.
    let from_user = frame.code_segment & 0x3 == 0x3; // CS.RPL: came from user mode
    notify_irq(InterruptIndex::Timer as u8);
    crate::arch::x86_64::per_cpu::current_cpu().tick();
    if crate::arch::x86_64::per_cpu::current_cpu().cpu_id == 0 {
        crate::process::scheduler::tick();
        crate::timer::tick();
    }
    // Send EOI *before* schedule() — schedule() may context-switch away
    // and never return to this handler, leaving the APIC starved of EOI.
    send_eoi(InterruptIndex::Timer as u8);
    // The network stack is NOT polled here: iface.poll takes VIRTIO_NET and
    // other net locks, and a timer interrupt can land on a kernel context that
    // already holds one (observed: nested timer handler spinning on
    // VIRTIO_NET forever). The idle loop and the shell poll it instead, where
    // no kernel lock is held.
    // Same for USB HID: without this the interrupt-IN reports sit on the
    // xHCI event ring forever whenever MSI-X is not armed (QEMU xHCI), so
    // keyboard/mouse input never reaches evdev. Every tick, not every 10th:
    // a HID report is one TRB and the drain is cheap when the ring is empty.
    if from_user && crate::arch::x86_64::per_cpu::current_cpu().cpu_id == 0 {
        if let Some(c) = crate::drivers::xhci::XHCI.get() {
            c.poll_events();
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
        // A preempted socket-table holder can strand another task spinning
        // on that lock. Keep timer/network progress, but let the holder finish.
        #[cfg(feature = "net")]
        let socket_table_busy = crate::net::socket::SOCKETS.is_locked();
        #[cfg(not(feature = "net"))]
        let socket_table_busy = false;
        if !at_user_entry && !socket_table_busy {
            crate::process::scheduler::preempt_current();
        }
    }
}

extern "x86-interrupt" fn keyboard_handler(_frame: InterruptStackFrame) {
    use x86_64::instructions::port::Port;
    // Only consume keyboard bytes (OBF set, AUX clear). Mouse packets that
    // race onto port 0x60 must stay for IRQ12 — otherwise the mouse state
    // machine desyncs and later keyboard IRQs can be lost in the controller.
    let mut status_port: Port<u8> = Port::new(0x64);
    let status = unsafe { status_port.read() };
    if status & 0x01 != 0 && status & 0x20 == 0 {
        let mut port: Port<u8> = Port::new(0x60);
        let scancode: u8 = unsafe { port.read() };
        crate::drivers::keyboard::push_scancode(scancode);
    }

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

    #[cfg(feature = "syscall-trace")]
    {
        let cur = crate::process::scheduler::SCHEDULER.current_pid();
        if let Some(p) = cur {
            if p.0 == 2 {
                if let Some((rv, _)) = &dispatch_result {
                    if *rv == (-(38_i64) as u64) {
                        println!("[ENOSYS-HIT-INT80] PID {} number={}", p.0, num);
                    }
                }
            }
        }
    }

    if let Some(exited_pid) = crate::process::scheduler::with_current_task_mut(|proc| {
        if matches!(
            proc.state,
            crate::process::ProcessState::Exited(_) | crate::process::ProcessState::Canceled
        ) {
            proc.clear_child_tid_on_exit();
            proc.release_robust_list_on_exit();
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
        if crate::drivers::irqs::dispatch(v, &frame) {
            send_eoi(v);
            return;
        }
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
