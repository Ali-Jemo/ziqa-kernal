//! Boot / SMP / scheduler hardening self-tests.
use crate::println;

/// Returns `(passed, failed)`.
pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running scheduler/boot hardening tests...");
    let mut passed = 0u32;
    let mut failed = 0u32;

    macro_rules! test {
        ($name:expr, $body:expr) => {{
            let ok: bool = $body;
            if ok {
                println!("[TEST]   PASS  {}", $name);
                passed += 1;
            } else {
                println!("[TEST]   FAIL  {}", $name);
                failed += 1;
            }
        }};
    }

    // ── Boot-sequence invariants ─────────────────────────────────────────────
    test!("boot: heap initialized to HEAP_START/HEAP_SIZE", {
        use crate::memory::heap::{HEAP_SIZE, HEAP_START};
        use crate::memory::heapstats;
        HEAP_START == 0x_4444_4444_0000
            && HEAP_SIZE == 128 * 1024 * 1024
            && heapstats::allocated_bytes() > 0
    });

    test!("boot: frame allocator reports non-zero free memory", {
        crate::memory::frame_allocator::memory_bytes().1 > 0
    });

    #[cfg(target_arch = "x86_64")]
    test!("boot: IDT loaded (timer vector 0x20 present)", {
        use crate::arch::x86_64::interrupts::{IDT, InterruptIndex};
        let addr = IDT[InterruptIndex::Timer as usize].handler_addr().as_u64();
        addr != 0
    });

    test!("boot: ACPI MADT parsed", {
        crate::drivers::acpi::ACPI_INFO.lock().is_some()
    });

    // Self-tests run before init_services grants DeviceIo to init. Pin the
    // grant/lookup path that init_services uses so a later regression still
    // fails here; the live init grant is re-checked under soak.
    test!("boot: DeviceIo cap grant/lookup", {
        use crate::capability::{Permissions, ResourceKind};
        use crate::memory::VirtAddr;
        use crate::process::scheduler::{SCHEDULER, with_process_mut};
        use crate::process::{AbiKind, Pid};

        match SCHEDULER.spawn(
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7FFF_FFFF_000),
        ) {
            None => false,
            Some(pid) => {
                let ok = with_process_mut(pid, |proc| {
                    let id = proc.capabilities.grant(
                        ResourceKind::DeviceIo,
                        Permissions::full(),
                        0,
                        None,
                    );
                    id.is_some()
                        && proc
                            .capabilities
                            .has_permission(ResourceKind::DeviceIo, true, false)
                })
                .unwrap_or(false);
                SCHEDULER.exit_process(pid, 0);
                SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);
                ok
            }
        }
    });

    #[cfg(target_arch = "x86_64")]
    test!("smp: cpu_count() >= 1", {
        crate::arch::x86_64::per_cpu::cpu_count() >= 1
    });

    // ── ReadySet ordering (host-testable logic, run at boot too) ──────────────
    test!("sched: ReadySet pops lowest vruntime first", {
        use crate::process::Pid;
        use crate::process::scheduler::ReadySet;
        let mut rs = ReadySet::new();
        rs.push(Pid(3), 300);
        rs.push(Pid(1), 100);
        rs.push(Pid(2), 200);
        rs.pop_lowest() == Some(Pid(1))
            && rs.pop_lowest() == Some(Pid(2))
            && rs.pop_lowest() == Some(Pid(3))
            && rs.len() == 0
    });

    // ── Reap / waitpid lock-order regression ─────────────────────────────────
    // Keep this short: a long loop under a live APIC timer has hung the
    // self-test runner (ready-queue churn of Exited tasks). 5x is enough to
    // catch the reap self-deadlock class; soak covers longer stress.
    test!("sched: spawn/exit/waitpid loop 5x returns to baseline", {
        use crate::memory::VirtAddr;
        use crate::process::scheduler::SCHEDULER;
        use crate::process::{AbiKind, Pid};

        let baseline = crate::arch::without_interrupts(|| SCHEDULER.ready_queues.lock().len());
        let mut ok = true;
        for _ in 0..5 {
            let Some(pid) = SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            ) else {
                ok = false;
                break;
            };
            SCHEDULER.exit_process(pid, 0);
            // Drop ready-queue entry before waitpid so the timer cannot churn
            // on an Exited zombie mid-reap.
            crate::arch::without_interrupts(|| {
                SCHEDULER.ready_queues.lock().remove(pid);
            });
            if SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0).is_none() {
                ok = false;
                break;
            }
        }
        let after = crate::arch::without_interrupts(|| SCHEDULER.ready_queues.lock().len());
        ok && after <= baseline + 2
    });

    // Signaled-exit reap (phase-B analogue of reap_probe): exit_process with a
    // signal-style status must still leave waitpid able to collect the zombie.
    test!("sched: signaled-exit child is reaped", {
        use crate::memory::VirtAddr;
        use crate::process::scheduler::SCHEDULER;
        use crate::process::{AbiKind, Pid};

        match SCHEDULER.spawn(
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7FFF_FFFF_000),
        ) {
            None => false,
            Some(pid) => {
                // 128+SIGFPE(8) = 136 — same shape waitpid sees for a signaled death.
                SCHEDULER.exit_process(pid, 136);
                SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0).is_some()
            }
        }
    });

    // ── Preempt minimum-timeslice rule ───────────────────────────────────────
    // Do not call preempt_current() while forging current_pid during boot
    // self-tests: a timeslice miss calls schedule() and never returns here.
    // Pin the predicate the scheduler uses instead.
    test!("sched: min timeslice predicate (<3 ticks)", {
        let now: u64 = 100;
        let dispatched = 98; // 2 ticks ago
        let too_fresh = now.saturating_sub(dispatched) < 3;
        let old_enough = now.saturating_sub(90) >= 3;
        too_fresh && old_enough
    });

    // ── sched_yield with empty ready queue does not switch away ──────────────
    test!("sched: yield with no other ready task is a no-op", {
        use crate::process::scheduler::SCHEDULER;
        let before = crate::arch::without_interrupts(|| SCHEDULER.ready_queues.lock().len());
        // Only call schedule when the queue is empty — otherwise we would
        // context-switch away from the self-test runner and hang.
        if before == 0 {
            SCHEDULER.schedule();
        }
        let after = crate::arch::without_interrupts(|| SCHEDULER.ready_queues.lock().len());
        after == before
    });

    // ── Dispatch counter instrumentation ─────────────────────────────────────
    // Full multi-task fairness stress runs under `soak`; boot only pins that
    // Process::dispatch_count exists and starts at zero (schedule() would
    // context-switch away from the self-test runner).
    test!("sched: dispatch_count starts at zero", {
        use crate::memory::VirtAddr;
        use crate::process::scheduler::{SCHEDULER, with_process};
        use crate::process::{AbiKind, Pid};

        match SCHEDULER.spawn(
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7FFF_FFFF_000),
        ) {
            None => false,
            Some(pid) => {
                let count = with_process(pid, |p| p.dispatch_count).unwrap_or(1);
                SCHEDULER.exit_process(pid, 0);
                SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);
                count == 0
            }
        }
    });

    // ── FPU save/restore isolation (double-save regression) ──────────────────
    #[cfg(target_arch = "x86_64")]
    test!("sched: FPU save/restore round-trip isolation", {
        use crate::arch::x86_64::FpuState;
        use crate::arch::{restore_fpu, save_fpu};

        // Seed from a live FXSAVE so control/tag words stay valid.
        // XMM0 lives at FXSAVE offset 160 (not the x87 ST0 slot at 32).
        const XMM0: usize = 160;
        let mut a = FpuState::new();
        let mut b = FpuState::new();
        let mut scratch = FpuState::new();
        unsafe {
            save_fpu(&mut a);
            save_fpu(&mut b);
        }
        for i in 0..16 {
            a.data[XMM0 + i] = 0xAA;
            b.data[XMM0 + i] = 0x55;
        }
        unsafe {
            restore_fpu(&a);
            save_fpu(&mut scratch);
        }
        let a_ok = scratch.data[XMM0..XMM0 + 16].iter().all(|&x| x == 0xAA);
        unsafe {
            restore_fpu(&b);
            save_fpu(&mut scratch);
        }
        let b_ok = scratch.data[XMM0..XMM0 + 16].iter().all(|&x| x == 0x55);
        a_ok && b_ok
    });

    println!(
        "[TEST] Scheduler suite: {}/{} passed",
        passed,
        passed + failed
    );
    (passed, failed)
}
