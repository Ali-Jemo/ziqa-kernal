# Measured failure classes (2026-11-14)

> **2026-11-16: suite is 11/11.** The two long-standing red probes are fixed and
> the `signal`/`reap` entries below now describe *historical* symptoms. Root
> causes (all fixed, verified by a green 11/11 run):
>
> 1. **`waitpid` self-deadlock** — iterated under `process_table.read()` and then
>    took `process_table.write()` to reap, inside `without_interrupts`. A
>    non-reentrant `spin::RwLock` spins forever with IRQs off (`FRAME_ALLOCATOR=free`,
>    `rip` in `RwLock::write`). Fixed by collecting the zombie under the read
>    guard, dropping it, then re-acquiring for the reap.
> 2. **Read-only leaves never refcounted on fork** — `make_user_leaf_readonly`
>    claimed a reference only for *writable* pages (`init_used`+`add_ref`, i.e.
>    parent+child). Text/rodata leaves were shared by the clone with **no**
>    accounting, so `release_user_leaf_frame` treated them as untracked and freed
>    frames the other side still mapped → parent killed by its own child's reap
>    (fault address tracked `fork`'s return value in `rax`, since the zeroed page
>    decoded as `add [rax],al`). Fixed by claiming the child's reference for
>    read-only leaves and huge pages too.
> 3. **Page-table frames double-freed** — `release_user_page_table` skipped
>    non-user entries only at the root, but `deep_copy_table` gives the child a
>    *private* L4 kernel subtree it owns, while below L4 non-user entries are
>    shared by reference. The walk must free L4 non-user subtrees and skip deeper
>    ones. Getting this backwards either double-frees (leak the ownership rule) or
>    leaks the private copy — the fault storm in the compositor is what a leak
>    looks like.
>
> Also fixed while bisecting: `reap`'s phase-B child never trapped, because
> `(void)(one / zero)` is removable — division by zero is UB and the discarded
> result lets GCC delete it, so the probe silently fell through to `_exit(3)`.
> Assigning to a `volatile` makes the `#DE` real. A probe that "fails" here is a
> probe bug, not a kernel bug.


What the suite actually does when it goes red, so a red run is triaged instead of
re-debugged. Evidence is from private runs (`UL_PROBE_OUT=~/.cache/ulab/mine`)
against the 12:07 bootimage, which the suite otherwise passes 9/11.

## Re-measured 2026-11-15 (bootimage 08:23:40, private run) — still 9/11

```
PASS mmap alias tail hash read id reuse auxv shlib
FAIL signal reap
```

Unchanged since 2026-11-14: the reap path is still the single blocker. The
kernel-side WIP in `src/process/scheduler.rs` + `src/memory/paging.rs` that owns
this fix was edited ~25 min before this measurement, so the lane is live; do not
"fix" it from another session without coordinating.

### Reap: measured signature, clean HEAD vs dirty tree (2026-11-15 ~16:16)

Two isolated reap runs, same harness and same staging, differing only in the
**kernel** they booted. The old one-line description ("`REAPING process PID 3!`
is the last line") is **not** the whole story, and the tree matters:

**A. Kernel at committed HEAD (`e277188`), main-tree staging — the authoritative
reading of committed code.** The **reap branch does run**; what kills the probe is
the *next* `fork` returning into a bad context:

```
REAPCHECK phase=A start=normal
[WB-DBG] waitpid_blocking iter parent=3
[NE-DBG] notify_exit pid=4 / locking exited proc / parent=3 waiters=0 / signal sent / done
[Scheduler] REAPING process PID 4!             # reap branch runs
[Syscall Debug] PID 3: res=Ok(4)               # wait4(61) returned the reaped child
[Syscall Debug] PID 3: number=20 args=[1, 7ffffffeae0, 2, 100030d, …] rip=0x1003343
[Syscall Debug] PID 3: res=Ok(0)               # writev(20) SHORT WRITE
[Syscall Debug] PID 3: number=20 args=[1, 7ffffffed00, 2, 100030d, …] rip=0x1003343
[Syscall Debug] PID 3: res=Ok(1)               # writev(20) SHORT WRITE (1 of 30 bytes)
[Syscall Debug] PID 3: number=14 args=[0, 10003b8, 7ffffffece8, 8, …] rip=0x1002ccf
[Syscall Debug] PID 3: res=Err(Other("EFAULT"))    # rt_sigprocmask on valid args
[Syscall Debug] PID 3: number=14 args=[0, 10003b0, 7ffffffec48, 8, …] rip=0x1002cb7
[Syscall Debug] PID 3: res=Err(Other("EFAULT"))
[Syscall Debug] PID 3: number=57 args=[10078d8, 10003b0, 7ffffffec48, …] rip=0x1002c26
USER FAULT pid=Some(Pid(5)) addr=VirtAddr(0x0) code=PageFaultErrorCode(USER_MODE) rip=VirtAddr(0x1002c26)
[PROC_EXIT] pid=5 code=-11                    # the CHILD dies first
[Syscall Debug] PID 3: res=Ok(5)               # parent gets fork's return value 5
USER FAULT pid=Some(Pid(3)) addr=VirtAddr(0x5) code=PageFaultErrorCode(USER_MODE) rip=VirtAddr(0x1002c26)
[PROC_EXIT] pid=3 code=-11                     # then the parent; reap never confirmed
```

Never printed: `REAPCHECK phase=A reaped=…`, the phase-A verdict, phase B, the
final verdict. Note `addr` equals each process's fork return value (`0x0`
child, `0x5` parent) — the fault address tracks `rax`, not a real dereference.

The addresses name the bug. The shared fault rip `0x1002c26` is the instruction
right after `syscall` in the probe's `fork()` stub — `mov %rax,%r14` (from
`objdump -d bin-reap`: `… mov $0x39,%eax; syscall; 0x1002c26: mov %rax,%r14 …`),
which touches **no memory**. Yet each process faults on `addr` equal to its own
fork return value (child `0x0`, the *child* faults first; parent `0x5`), so the
reported `addr` tracks `rax`, not a real dereference. The resumed userspace
context after `fork` is therefore inconsistent, and the two
`rt_sigprocmask` (14) `EFAULT`s just before it point at the same class (the
kernel's copy of userspace state).

Measured extras that matter for triage:

- **The parent's printfs short-write.** Right after the reap, the two
  `writev` (20) calls that should emit `REAPCHECK phase=A reaped=…` return
  `res=Ok(0)` then `res=Ok(1)` (lines 209, 213) — the bytes never reach the
  serial log. That is the mechanical reason `reaped=`/`verdict=`/`phase=B`
  appear **zero** times in the log; it is not that the probe skipped them.
- **This is a cry-wolf "fork fault".** Case A's `USER FAULT` line already
  shows `addr == rax == fork's return value`, so the `addr` is the syscall
  result, not a dereferenced pointer.
- **Case A ran the *committed* fault-printer.** Its `USER FAULT` line has no
  `vma=` field (`addr=… code=… rip=…` only) and the log has **zero** `PFREGS`
  lines — both match the HEAD format, not the dirty tree's extra diagnostics.
  Bootimage fingerprint: `bootimage.bin`/`boot-reap.bin` sha256 `a9c07fcf…`,
  `USER FAULT`×1, `PFREGS`×0.

Practical consequence for triage: on this tree **phase A's reap itself is not
what fails** — `REAPING` prints and `wait4` returns the child. What you lose is
the *confirmation*: the parent's `printf` of `REAPCHECK phase=A reaped=…`
short-writes (`res=Ok(0)`, then `res=Ok(1)`), so the line never reaches the log,
and the parent then dies on the next `fork`, so the verdict and phase B never
run either. PID 1 then spins in `schedule()` (`[RQ-DBG] … cur=Some(1)`, 969
lines of it) until the 60 s timeout. Repro: `PROBE=reap UL_PROBE_OUT=<dir>
UL_SKIP_BUILD=1 UL_BOOTIMG=<HEAD bootimage> bash scripts/ul-probe.sh reap`
(log preserved at `/tmp/ziqa-reap-clean/reap.log`).

**B. Kernel from the shared dirty tree (built 14:25).** Different, earlier
signature — the reap branch never runs at all, so the parent parks:

```
REAPCHECK phase=A start=normal
[PFREGS] rip=0x1002c2c ... err=0x7            # user WRITE fault
[PFREGS] rip=0x1002bb1 ... err=0x7
[PFREGS] rip=0x1002c2c ... err=0x7            # same rip again
[WB-DBG] waitpid_blocking iter parent=2       # <-- log ends here
```


Both are the same lane (`process/scheduler.rs` + the signal/exit path), and the
dirty tree moves the failure *earlier*, so triage the log you actually got:
`REAPING` present + a `USER FAULT ... addr=0x5` afterwards means case A; ending
at `waitpid_blocking` with no `REAPING` means case B. See errmem incidents 117
(measurement), 118 (differential/stall context) and 122 (clean-HEAD re-measure,
including the short-`writev` finding).

### Shared-tree stall (not the reap bug; worth knowing before a full `make test`)

A bootimage built from the shared **dirty** tree on 2026-11-15 (including the
other session's uncommitted `src/memory/paging.rs` +88/-14, `src/tests.rs`,
`src/abi/linux/*`, `src/process/scheduler.rs`) **stalls inside the self-test
suite**: `[TEST] PASS eventfd: counter drain, EAGAIN, semaphore` prints, then
the run never reaches test #2 (`scheduler: spawn idle task`) and never prints
`[TEST] Results:`. No panic, no `EXCEPTION`, no `[TEST] FAIL` — it simply stops.
Reproduced twice (200 s and 900 s deadlines, same last line). The same tree at
committed HEAD (with the compression fix + its regression test, no WIP) runs the
full suite to `51/51` + `17/17` in ~204 s. So the stall is introduced by the
uncommitted WIP, not by HEAD. Boot log: `/tmp/ziqa-mine-test.log`.

**Staging trap for isolated worktrees.** A `git worktree add` has none of the
untracked build inputs, so a full suite run from it fails for the wrong reason
(measured: 3/11, with `tail`/`read`/`id`/`reuse`/`shlib` red because the shared
library chain and `lib/` never got staged). Copy at minimum `assets/test_elf.bin`
and `assets/ulpass.elf` (both are `include_bytes!` inputs to `shell.rs` /
`main.rs`), `userspace/*.elf`, `lib/`, and `UL-TEST.CMD` before building there.


## Status: 9/11 — `signal` and `reap` both die in the same kernel bug

```
PASS mmap alias tail hash read id reuse auxv shlib
FAIL signal reap
```

`shlib` is **green 3/3** (`GLIBC_SHARED value=43`) as of this build — the
dynamic-linking frontier that failed all morning is closed.

## 1. The bug is the reap path, not signals

`reap` is a bisection probe added to separate the four things `signal` conflates
(fork, user fault, signal death, parent reap). It runs two phases in one boot:

* **phase A** — child exits *normally*, parent `waitpid`s it.
* **phase B** — child dies from a real `#DE`, parent `waitpid`s it.

**Phase A is enough to kill the machine.** The log reaches
`[Scheduler] REAPING process PID 3!` and then stops; the `reaped=…` line never
prints, and neither does phase B's start line. A plain `exit(0)` child needs no
signal delivery at all, so this is **any `fork()`+`wait()` reap** — not a
signal-path defect. Treat `signal` and `reap` as one bug.

```
REAPCHECK phase=A start=normal
[NE-DBG] notify_exit pid=3 ... [NE-DBG] locking exited proc
[Scheduler] REAPING process PID 3!        <-- last line; machine then faults
```

Note the crash is sometimes reported as `guest exited early` (QEMU itself dies)
rather than as a harness timeout — both are this bug.

### The fault, in detail

The kernel faults inside its own page-fault handler and recurses, so there is no
`[PANIC]` line:

```
rip = ziqa_kernel::memory::paging::phys_offset+0xf
CR2 = 0x0000000000112ef4   ==  a kernel text address (the handler cannot even
                               fetch its next instruction)
RFL = 0x93 [--S-A-C]  CPL=0, II=0        (interrupts off)
FRAME_ALLOCATOR = HELD or free  (both seen; the spin byte varies with where the
                                 run is interrupted)
stack: frame_as_page_table | get_leaf_entry_mut_any | page_fault_handler+0x63
       | phys_offset   (repeating)
```

`CR2 == 0x112ef4` is in the kernel's own `.text`, and the monitor's `CR3`
(`0x9312000`) is the address space being torn down — the handler is running on
page tables the reap is freeing underneath it.

### Why, in outline (site measured; mechanism is inference)

`Scheduler::waitpid` prints `REAPING` (`src/process/scheduler.rs:~1110`), then
calls `release_user_address_space(child.page_table_frame)`. That walks the
child's tables with the same helpers the fault handler needs
(`frame_as_page_table` → `get_leaf_entry_mut_any`), while holding the frame
allocator.

`clone_user_table_tree` (`src/memory/paging.rs:~655`) makes the child's L4
**share** kernel entries by reference rather than deep-copying them
(`if !is_l4 && !USER_ACCESSIBLE { new[i] = src[i].clone(); continue; }`), and
`release_user_page_table` (`~931`) is supposed to skip exactly those. The crash
lands in the gap between those two rules: a frame reachable from the dying
address space is freed while still backing live kernel mappings, so the next
fault cannot be handled. Both halves live in the concurrent session's
uncommitted work — this is a report, not a fix.

### Earlier variant of the same site (08:22, before the 09:58 kernel edits)

Same crash site, different surface — zeroed stack instead of an
instruction-fetch fault. Recorded because the surface changed but the site did
not, so it is one bug, not two:

```
RIP=0x131b04 -> page_fault_handler::{closure#0}
CR2=0x2d (garbage)   RSP=0x498048 (96 consecutive zero qwords there)
CR3=0x95fe000 (still the address space being torn down)
rate: 13/13 across two bootimages (07:38, 07:53)
```

## 2. Ambient IRQ-path faults — seen earlier today, not in recent runs

A distinct class where the probe times out with the harness's last event still
`[UL] RUN probe.bin pid=5` and `rip` inside the kernel's interrupt path, with a
different probe dying each time (the probe is not the variable):

| Probe    | `rip`                                     | `CR2`           |
|----------|-------------------------------------------|-----------------|
| `read`   | `interrupts::notify_irq+0x22`              | `0x0`           |
| `alias`  | `drivers::virtio_gpu::flush+0x1d`          | `0x0`           |
| `shlib`  | `interrupts::notify_irq+0x22`              | `0x7ffffffdc28` |

`read` passed 4/4 in isolation while the *same binary* timed out once, and
`alias` passed in one full suite and failed in the next. **Re-run once before
investigating.** This class did not reproduce in the 12:23/12:36/12:56 runs.

The harness's `stack:` lines are unwind artifacts — unrelated frames interleave
(e.g. `memcmp` next to `timer_handler`, `vga::Writer::newline` next to
`GlobalProcessTable::get`). The top frame is the usable datum; the rest is noise.

## Isolating your runs from other sessions

`build/ul-probe/` is shared, so a concurrent session running probes overwrites
your `signal.log` / `signal.monitor.txt` mid-read (observed twice). The harness
supports both overrides:

```sh
UL_PROBE_OUT=~/.cache/myruns UL_BOOTIMG=/path/to/boot.bin \
  PROBE=signal UL_SKIP_BUILD=1 ./scripts/ul-probe.sh
```

Use a private `UL_PROBE_OUT` for any evidence you intend to cite.

## Both-directions verification (done once, for the content probes)

| Probe | Positive | Negative control (fixture corrupted) |
|-------|----------|--------------------------------------|
| `hash` | `HASHCHECK pages=3 len=12288 fnv=85925b83830c4325 verdict=PASS` | page 1 zeroed → `verdict=FAIL … first mismatch=0x1000` |
| `read` | `READCHECK len=12288 read=12288 eof=0 verdict=PASS` | page 2 staled to `'A'` → `verdict=FAIL mismatches=4096 first=0x2000 got=0x41 want=0x43` |

The corrupted-fixture control restores the fixture afterwards
(`sha256 be9b10a62c2e9197f2b46195cc6f3944b0707391049c10fbf6287d9eaf710f10`);
keep that hash to confirm the fixture is intact before trusting a `hash`/`read`
verdict.
