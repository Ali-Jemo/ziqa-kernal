//! Soak-mode stress loops. Enabled with `--features soak`.
//!
//! Spawns SMP counter workers and logs a `[SOAK]` heartbeat until a failure
//! marker is printed or the host `timeout` kills QEMU.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static SOAK_COUNTER: AtomicU64 = AtomicU64::new(0);
static SOAK_BARRIER: AtomicU32 = AtomicU32::new(0);
static SOAK_ITERS: AtomicU64 = AtomicU64::new(0);
static SOAK_FAIL: AtomicU32 = AtomicU32::new(0);

fn worker(_arg: *const ()) {
    let cpus = crate::arch::x86_64::per_cpu::cpu_count().max(1);
    loop {
        for _ in 0..1000 {
            SOAK_COUNTER.fetch_add(1, Ordering::SeqCst);
            core::hint::spin_loop();
        }
        SOAK_BARRIER.fetch_add(1, Ordering::SeqCst);
        let target = cpus;
        let mut spins = 0u64;
        while SOAK_BARRIER.load(Ordering::SeqCst) % target != 0 && spins < 1_000_000 {
            core::hint::spin_loop();
            spins += 1;
        }
        SOAK_ITERS.fetch_add(1, Ordering::Relaxed);
        // Ponytail: schedule() not yield_now — workers need a real ready-queue pick.
        crate::process::scheduler::SCHEDULER.schedule();
    }
}

fn emit_heartbeat(tick: u64, last_free: &mut u64) {
    let (_total, free) = crate::memory::frame_allocator::memory_bytes();
    let heap = crate::memory::heapstats::allocated_bytes();
    let rq = crate::arch::without_interrupts(|| {
        crate::process::scheduler::SCHEDULER
            .ready_queues
            .lock()
            .len()
    });
    let cpus = crate::arch::x86_64::per_cpu::cpu_count();
    let iters = SOAK_ITERS.load(Ordering::Relaxed);
    let counter = SOAK_COUNTER.load(Ordering::Relaxed);

    crate::println!(
        "[SOAK] heartbeat tick={} free={} heap={} rq={} cpus={} iters={} counter={}",
        tick,
        free,
        heap,
        rq,
        cpus,
        iters,
        counter
    );

    if *last_free > 0 {
        let lo = *last_free - *last_free / 4;
        let hi = *last_free + *last_free / 4;
        if free < lo || free > hi.saturating_add(16 * 4096) {
            if tick > 3 {
                crate::println!(
                    "[SOAK] FAIL free-bytes drift: was {} now {}",
                    *last_free,
                    free
                );
                SOAK_FAIL.store(1, Ordering::SeqCst);
            }
        }
    }
    *last_free = free;
}

/// Enter the soak loop after self-tests. Never returns on success path —
/// the host kills QEMU via `timeout`.
pub fn run() -> ! {
    crate::println!("[SOAK] starting stress workers");
    let n = crate::arch::x86_64::per_cpu::cpu_count().max(1) as usize;
    for _ in 0..n {
        let _ = crate::process::scheduler::spawn_kthread(worker, core::ptr::null());
    }

    let mut last_free = crate::memory::frame_allocator::memory_bytes().1;
    // Immediate first heartbeat so a short host timeout still sees [SOAK].
    emit_heartbeat(0, &mut last_free);

    let mut tick = 0u64;
    loop {
        // Prefer timer ticks (~10s at 100Hz); also advance on spin budget so a
        // stalled tick counter cannot silence heartbeats forever.
        let start = crate::process::scheduler::SCHEDULER.total_ticks();
        let mut spins = 0u64;
        while crate::process::scheduler::SCHEDULER
            .total_ticks()
            .saturating_sub(start)
            < 1000
            && spins < 50_000_000
        {
            // Bare yield_now() with no current task never runs ready kthreads.
            crate::process::scheduler::SCHEDULER.schedule();
            for _ in 0..1_000 {
                core::hint::spin_loop();
            }
            spins += 1;
        }
        tick += 1;
        emit_heartbeat(tick, &mut last_free);

        if SOAK_FAIL.load(Ordering::SeqCst) != 0 {
            crate::println!("[SOAK] FAIL abort");
            loop {
                crate::arch::disable_interrupts();
                unsafe {
                    core::arch::asm!("hlt");
                }
            }
        }
    }
}
