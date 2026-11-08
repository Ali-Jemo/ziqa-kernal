//! Process blocking and wakeup mechanism.
//! Ported and simplified from Redox OS.

use crate::process::Pid;
use crate::process::scheduler::SCHEDULER;
use alloc::vec::Vec;
use spin::Mutex;

#[derive(Debug)]
struct WaitSet {
    waiters: Vec<Pid>,
    pending: usize,
}

#[derive(Debug)]
pub struct WaitCondition {
    set: Mutex<WaitSet>,
}

impl WaitCondition {
    pub const fn new() -> Self {
        Self {
            set: Mutex::new(WaitSet {
                waiters: Vec::new(),
                pending: 0,
            }),
        }
    }

    /// Notify all waiting processes to wake up.
    pub fn notify(&self) -> usize {
        // ponytail: hold set lock during wake — preserves LockOrder (WaitSet -> Process -> ReadyQueue) with zero allocations.
        crate::arch::without_interrupts(|| {
            let mut set = self.set.lock();
            if set.waiters.is_empty() {
                set.pending = set.pending.saturating_add(1);
                return 0;
            }
            let count = set.waiters.len();
            for pid in set.waiters.drain(..) {
                crate::process::scheduler::with_process_mut(pid, |p| p.unblock());
            }
            count
        })
    }

    /// Wait until notified. Blocks the current process.
    pub fn wait(&self, _reason: &'static str) {
        let pid = SCHEDULER
            .current_pid()
            .expect("wait called outside of process");

        let should_block = crate::arch::without_interrupts(|| {
            let mut set = self.set.lock();
            if set.pending > 0 {
                set.pending -= 1;
                return false;
            }
            set.waiters.push(pid);
            let blocked = crate::process::scheduler::with_current_task_mut(|p| {
                p.block();
            });
            if blocked.is_none() {
                set.waiters.retain(|&x| x != pid);
                return false;
            }
            true
        });

        if !should_block {
            return;
        }

        SCHEDULER.schedule();

        crate::arch::without_interrupts(|| {
            let mut set = self.set.lock();
            set.waiters.retain(|&x| x != pid);
        });
    }
}
