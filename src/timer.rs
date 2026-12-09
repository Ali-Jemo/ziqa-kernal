use crate::process::Pid;
/// Monotonic timer and clock subsystem for ZiqaKernel
///
/// - Global tick counter incremented by the PIT/APIC timer ISR
/// - Uptime in milliseconds (assuming 100 Hz PIT = 10 ms/tick)
/// - Sleep queue: processes can register a wake-up tick
use spin::Mutex;

/// PIT configured at 100 Hz → 10 ms per tick
pub const TICKS_PER_SEC: u64 = 100;
pub const MS_PER_TICK: u64 = 1000 / TICKS_PER_SEC;

pub static TSC_PER_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// Maximum vruntime charge per scheduling slice in microseconds (20 ms).
/// Clamps unreasonable elapsed charges if TSC calibration drifts or wraps.
pub const MAX_VRUNTIME_CHARGE_US: u64 = 20_000;

/// Calibrate TSC against a known millisecond duration using the PIT (Channel 2 one-shot) or fallback.
pub fn calibrate_tsc(duration_ms: u64) -> u64 {
    use x86_64::instructions::port::Port;

    let duration_ms = duration_ms.max(1);
    // PIT operates at 1.193182 MHz (1193182 Hz)
    let pit_freq = 1193182u64;
    let pit_ticks = (pit_freq * duration_ms) / 1000;
    let pit_ticks = pit_ticks.min(0xFFFF) as u16;

    let measured_tsc_per_us = unsafe {
        // Configure PIT Channel 2: one-shot mode (mode 0), binary, access lo/hi
        // Port 0x43 (mode/command): 10110000b = 0xB0 (channel 2, lobyte/hibyte, mode 0, 16-bit binary)
        let mut port_cmd = Port::<u8>::new(0x43);
        let mut port_ch2 = Port::<u8>::new(0x42);
        let mut port_gate = Port::<u8>::new(0x61);

        // Disable speaker/gate on port 0x61 (bits 0 and 1)
        let gate_val = port_gate.read();
        port_gate.write(gate_val & !0x03);

        port_cmd.write(0xB0);
        port_ch2.write((pit_ticks & 0xFF) as u8);
        port_ch2.write((pit_ticks >> 8) as u8);

        // Start counting by setting bit 0 (gate high)
        let t0 = core::arch::x86_64::_rdtsc();
        port_gate.write((gate_val & !0x02) | 0x01);

        // Wait until OUT2 (bit 5 on port 0x61) goes high
        let mut timeout = 10_000_000usize;
        while (port_gate.read() & 0x20) == 0 && timeout > 0 {
            core::hint::spin_loop();
            timeout -= 1;
        }
        let t1 = core::arch::x86_64::_rdtsc();

        // Restore gate port
        port_gate.write(gate_val);

        if timeout > 0 && t1 > t0 {
            let cycles = t1 - t0;
            let us = (pit_ticks as u64 * 1_000_000) / pit_freq;
            if us > 0 { cycles / us } else { 0 }
        } else {
            0
        }
    };

    let final_rate = if measured_tsc_per_us > 10 {
        measured_tsc_per_us
    } else {
        // Fallback: estimate ~2.0 GHz (2000 cycles/us) or default 1000 cycles/us
        1000
    };

    TSC_PER_US.store(final_rate, core::sync::atomic::Ordering::SeqCst);
    final_rate
}

const MAX_SLEEPERS: usize = 256;

#[derive(Clone, Copy)]
struct SleepEntry {
    pid: Pid,
    wake_tick: u64,
}

/// A pending per-process interval timer (ITIMER_REAL only).
#[derive(Clone, Copy)]
struct ItimerEntry {
    pid: Pid,
    /// Tick at which SIGALRM fires; 0 = disarmed.
    next: u64,
    /// Reload interval in ticks; 0 = one-shot.
    interval: u64,
}

const MAX_ITIMERS: usize = 64;

pub struct Timer {
    ticks: u64,
    sleepers: [Option<SleepEntry>; MAX_SLEEPERS],
    sleeper_count: usize,
    itimers: [Option<ItimerEntry>; MAX_ITIMERS],
}

impl Timer {
    pub const fn new() -> Self {
        const NONE: Option<SleepEntry> = None;
        Self {
            ticks: 0,
            sleepers: [NONE; MAX_SLEEPERS],
            sleeper_count: 0,
            itimers: [None; MAX_ITIMERS],
        }
    }

    /// Reset timer state (called at kernel init)
    pub fn reset(&mut self) {
        self.ticks = 0;
        for slot in self.sleepers.iter_mut() {
            *slot = None;
        }
        self.sleeper_count = 0;
        for slot in self.itimers.iter_mut() {
            *slot = None;
        }
    }

    /// Called from the timer ISR (every tick)
    pub fn tick(&mut self) {
        self.ticks += 1;
        self.wake_sleepers();
        self.fire_itimers();
    }

    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Uptime in milliseconds
    pub fn uptime_ms(&self) -> u64 {
        self.ticks * MS_PER_TICK
    }

    /// Uptime in seconds
    pub fn uptime_secs(&self) -> u64 {
        self.ticks / TICKS_PER_SEC
    }

    /// Register a process to be woken after `ms` milliseconds
    pub fn sleep_ms(&mut self, pid: Pid, ms: u64) -> bool {
        if self.sleeper_count >= MAX_SLEEPERS {
            return false;
        }
        let wake_tick = self.ticks + (ms + MS_PER_TICK - 1) / MS_PER_TICK;
        for slot in self.sleepers.iter_mut() {
            if slot.is_none() {
                *slot = Some(SleepEntry { pid, wake_tick });
                self.sleeper_count += 1;
                return true;
            }
        }
        false
    }

    /// Wake any processes whose sleep deadline has passed
    fn wake_sleepers(&mut self) {
        for slot in self.sleepers.iter_mut() {
            if let Some(entry) = slot {
                if self.ticks >= entry.wake_tick {
                    // Transition process back to Ready
                    let pid = entry.pid;
                    // ISR context: the process table's RwLock read could
                    // spin forever behind a writer preempted by this very
                    // interrupt. try_read and retry next tick on contention
                    // instead of risking a wedged CPU.
                    let proc_arc = match crate::process::scheduler::SCHEDULER
                        .process_table
                        .try_read()
                    {
                        Some(table) => table.get(pid),
                        None => continue,
                    };
                    let mut woke = false;
                    if let Some(proc_arc) = proc_arc {
                        let try_wake = |proc: &mut crate::process::Process| {
                            if proc.state == crate::process::ProcessState::Blocked {
                                proc.timed_out = true;
                                proc.schedule_ready();
                                true
                            } else {
                                false
                            }
                        };
                        if let Some(mut proc) = proc_arc.try_lock() {
                            woke = try_wake(&mut proc);
                        } else {
                            // A blocked/sleeping process is not running
                            // anywhere, so the lock-less borrow is safe.
                            unsafe {
                                let proc =
                                    crate::process::scheduler::get_process_lockless(&proc_arc);
                                woke = try_wake(proc);
                            }
                        }
                        // Retire the slot once the wake landed or the
                        // process is gone. Otherwise retry next tick.
                        *slot = None;
                        self.sleeper_count = self.sleeper_count.saturating_sub(1);
                    } else {
                        // Process no longer exists — retire the slot.
                        *slot = None;
                        self.sleeper_count = self.sleeper_count.saturating_sub(1);
                    }
                }
            }
        }
    }

    /// Fire due ITIMER_REAL entries: send SIGALRM, reload or retire.
    fn fire_itimers(&mut self) {
        let now = self.ticks;
        for slot in self.itimers.iter_mut() {
            let Some(entry) = slot.as_mut() else { continue };
            if entry.next == 0 || now < entry.next {
                continue;
            }
            let pid = entry.pid;
            if entry.interval == 0 {
                *slot = None;
            } else {
                entry.next = now.saturating_add(entry.interval);
            }
            crate::process::scheduler::SCHEDULER
                .send_signal(pid, crate::process::signal::sig::SIGALRM);
        }
    }

    /// Arm/disarm ITIMER_REAL for `pid`. Returns the previous (value, interval)
    /// in milliseconds. Value 0 disarms.
    pub fn set_itimer_real(&mut self, pid: Pid, value_ms: u64, interval_ms: u64) -> (u64, u64) {
        let ms_to_ticks = |ms: u64| (ms + MS_PER_TICK - 1) / MS_PER_TICK;
        let mut prev = (0u64, 0u64);
        let mut free_slot = false;
        for slot in self.itimers.iter_mut() {
            match slot {
                Some(entry) if entry.pid == pid => {
                    prev = (
                        entry.next.saturating_sub(self.ticks) * MS_PER_TICK,
                        entry.interval * MS_PER_TICK,
                    );
                    if value_ms == 0 {
                        *slot = None;
                    } else {
                        entry.next = self.ticks + ms_to_ticks(value_ms).max(1);
                        entry.interval = ms_to_ticks(interval_ms);
                    }
                    return prev;
                }
                None => free_slot = true,
                _ => {}
            }
        }
        if value_ms != 0 && free_slot {
            for slot in self.itimers.iter_mut() {
                if slot.is_none() {
                    *slot = Some(ItimerEntry {
                        pid,
                        next: self.ticks + ms_to_ticks(value_ms).max(1),
                        interval: ms_to_ticks(interval_ms),
                    });
                    break;
                }
            }
        }
        prev
    }

    /// Remaining time for `pid`'s ITIMER_REAL as (value_ms, interval_ms).
    pub fn get_itimer_real(&self, pid: Pid) -> (u64, u64) {
        for entry in self.itimers.iter().flatten() {
            if entry.pid == pid {
                return (
                    entry.next.saturating_sub(self.ticks) * MS_PER_TICK,
                    entry.interval * MS_PER_TICK,
                );
            }
        }
        (0, 0)
    }
}

pub static TIMER: Mutex<Timer> = Mutex::new(Timer::new());

/// Called from the timer interrupt handler
pub fn tick() {
    TIMER.lock().tick();
}

/// Current tick count (lock-free read via brief lock)
pub fn uptime_ticks() -> u64 {
    x86_64::instructions::interrupts::without_interrupts(|| TIMER.lock().ticks())
}

/// Uptime in milliseconds
pub fn uptime_ms() -> u64 {
    x86_64::instructions::interrupts::without_interrupts(|| TIMER.lock().uptime_ms())
}
/// Arm/disarm ITIMER_REAL for a process. Returns previous (value_ms, interval_ms).
pub fn set_itimer_real(pid: Pid, value_ms: u64, interval_ms: u64) -> (u64, u64) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        TIMER.lock().set_itimer_real(pid, value_ms, interval_ms)
    })
}

/// Remaining ITIMER_REAL for a process as (value_ms, interval_ms).
pub fn get_itimer_real(pid: Pid) -> (u64, u64) {
    x86_64::instructions::interrupts::without_interrupts(|| TIMER.lock().get_itimer_real(pid))
}


/// Block a process for `ms` milliseconds
pub fn sleep_ms(pid: Pid, ms: u64) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut marked = false;

        #[cfg(target_arch = "x86_64")]
        {
            let raw = crate::arch::x86_64::per_cpu::current_cpu()
                .current_process_raw
                .load(core::sync::atomic::Ordering::Relaxed);
            if raw != 0 {
                let proc = unsafe { &mut *(raw as *mut crate::process::Process) };
                if proc.pid == pid {
                    proc.state = crate::process::ProcessState::Blocked;
                    marked = true;
                }
            }
        }

        if !marked {
            crate::process::scheduler::with_process_mut(pid, |proc| {
                proc.state = crate::process::ProcessState::Blocked;
            });
        }
        TIMER.lock().sleep_ms(pid, ms);
    });
}
