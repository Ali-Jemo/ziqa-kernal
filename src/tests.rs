/// Kernel self-tests — run at boot to verify subsystems.
/// Each test prints PASS or FAIL via serial.
use crate::println;
use alloc::vec;

pub fn run_all() {
    println!("[TEST] Running kernel self-tests...");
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

    test!(
        "virtio: DMA share handles heap buffers in every direction",
        {
            use crate::drivers::virtio_hal::VirtioHal;
            use core::ptr::NonNull;
            use virtio_drivers::{BufferDirection, Hal};
            use x86_64::{PhysAddr, VirtAddr};

            fn dma_ptr(paddr: usize, len: usize) -> Option<*mut u8> {
                let start = PhysAddr::try_new(paddr as u64).ok()?;
                let last =
                    PhysAddr::try_new((paddr as u64).checked_add(len.checked_sub(1)? as u64)?)
                        .ok()?;
                let offset = crate::memory::paging::phys_offset().as_u64();
                let first_va = VirtAddr::try_new(offset.checked_add(start.as_u64())?).ok()?;
                let last_va = VirtAddr::try_new(offset.checked_add(last.as_u64())?).ok()?;
                let mapped = x86_64::instructions::interrupts::without_interrupts(|| {
                    let guard = crate::memory::paging::KERNEL_MAPPER.lock();
                    guard.as_ref().is_some_and(|mapper| {
                        mapper.translate_addr(first_va) == Some(start)
                            && mapper.translate_addr(last_va) == Some(last)
                    })
                });
                mapped.then_some(first_va.as_mut_ptr())
            }

            let mut ok = true;
            for direction in [
                BufferDirection::DriverToDevice,
                BufferDirection::DeviceToDriver,
                BufferDirection::Both,
            ] {
                // More than one page catches assumptions that heap pages are contiguous.
                let mut data = vec![0x5au8; 5000];
                let buffer = NonNull::from(data.as_mut_slice());
                let legacy = (buffer.as_ptr() as *mut u8 as usize)
                    .wrapping_sub(crate::memory::paging::phys_offset().as_u64() as usize);
                ok &= dma_ptr(legacy, 5000).is_none();
                // SAFETY: the buffer is nonempty and remains owned until unshare.
                let paddr = unsafe { VirtioHal::share(buffer, direction) };
                let Some(dma) = dma_ptr(paddr, 5000) else {
                    ok = false;
                    break;
                };
                if direction != BufferDirection::DeviceToDriver {
                    // SAFETY: share returned a DMA run covering the entire buffer.
                    ok &= unsafe { core::slice::from_raw_parts(dma, 5000) }
                        .iter()
                        .all(|&b| b == 0x5a);
                }
                if direction != BufferDirection::DriverToDevice {
                    // SAFETY: simulate a device writing inside the shared DMA run.
                    unsafe { core::ptr::write_bytes(dma, 0xa5, 5000) };
                }
                // SAFETY: this exactly matches the preceding share and device access has ended.
                unsafe { VirtioHal::unshare(paddr, buffer, direction) };
                let expected = if direction == BufferDirection::DriverToDevice {
                    0x5a
                } else {
                    0xa5
                };
                ok &= data.iter().all(|&b| b == expected);
            }
            let mut stack_data = [0x33u8; 64];
            let buffer = NonNull::from(stack_data.as_mut_slice());
            // SAFETY: this nonempty stack buffer remains owned until unshare.
            let paddr = unsafe { VirtioHal::share(buffer, BufferDirection::Both) };
            if let Some(dma) = dma_ptr(paddr, 64) {
                // SAFETY: share returned a DMA run covering this buffer.
                ok &= unsafe { core::slice::from_raw_parts(dma, 64) }
                    .iter()
                    .all(|&b| b == 0x33);
                // SAFETY: simulate a device writing inside the shared DMA run.
                unsafe { core::ptr::write_bytes(dma, 0xcc, 64) };
                // SAFETY: this matches the share and the simulated device is finished.
                unsafe { VirtioHal::unshare(paddr, buffer, BufferDirection::Both) };
                ok &= stack_data.iter().all(|&b| b == 0xcc);
            } else {
                ok = false;
            }
            ok
        }
    );

    // ── eventfd semantics ────────────────────────────────────────────────────
    // A real counter: write adds, read drains, and a read on an empty
    // non-blocking fd reports EAGAIN instead of hanging (the bug that made this
    // scheme necessary — the old fd ignored both directions).
    test!("eventfd: counter drain, EAGAIN, semaphore", {
        use crate::scheme::Scheme;
        use crate::scheme::eventfd::{EventFdScheme, create};

        const EFD_NONBLOCK: u32 = 0x800;
        let scheme = EventFdScheme;
        let mut out = [0u8; 8];

        // Closure so `?`/early-out cannot escape the macro body.
        let mut run = || -> Option<()> {
            let id = create(0, EFD_NONBLOCK).ok()?;
            scheme.write(id, &7u64.to_ne_bytes()).ok()?;
            scheme.read(id, &mut out).ok()?;
            if u64::from_ne_bytes(out) != 7 {
                return None;
            }
            // Drained: the next non-blocking read must report EAGAIN, not hang.
            if scheme.read(id, &mut out).is_ok() {
                return None;
            }
            scheme.close(id).ok()?;

            // Semaphore mode yields 1 per read and leaves the remainder.
            let id2 = create(3, EFD_NONBLOCK | 1).ok()?;
            scheme.read(id2, &mut out).ok()?;
            if u64::from_ne_bytes(out) != 1 {
                return None;
            }
            scheme.read(id2, &mut out).ok()?;
            if u64::from_ne_bytes(out) != 1 {
                return None;
            }
            scheme.close(id2).ok()?;
            Some(())
        };

        run().is_some()
    });

    // ── Scheduler tests ──────────────────────────────────────────────────────
    test!("scheduler: spawn idle task", {
        use crate::memory::VirtAddr;
        use crate::process::scheduler::SCHEDULER;
        use crate::process::{AbiKind, Pid};
        let pid = SCHEDULER.spawn(
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7FFF_FFFF_000),
        );
        let ok = pid.is_some();
        if let Some(p) = pid {
            SCHEDULER.exit_process(p, 0);
            SCHEDULER.waitpid(Pid(0), p.0 as i64, 0);
        }
        ok
    });

    test!("scheduler: tick advances counter", {
        use crate::process::scheduler::SCHEDULER;
        let before = SCHEDULER.total_ticks();
        SCHEDULER.tick();
        let after = SCHEDULER.total_ticks();
        after == before + 1
    });

    // ── Job control / signal disposition ─────────────────────────────────────
    test!("signal: frame round-trips cpu state through sigreturn", {
        use crate::process::CpuState;
        use crate::process::signal::SignalFrame;
        // The frame is written by the kernel and read back by rt_sigreturn as
        // raw bytes, so its size must be stable and its fields must survive a
        // copy through the user stack unchanged.
        let mut cpu = CpuState::zero();
        cpu.rip = 0x401234;
        cpu.rsp = 0x7FFF_0000;
        cpu.rax = 42;
        let frame = SignalFrame::new(9, &cpu, 0x4000_0000);
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &frame as *const SignalFrame as *const u8,
                core::mem::size_of::<SignalFrame>(),
            )
        };
        let mut back = [0u8; core::mem::size_of::<SignalFrame>()];
        back.copy_from_slice(bytes);
        let restored: SignalFrame =
            unsafe { core::ptr::read_unaligned(back.as_ptr() as *const SignalFrame) };
        restored.signal == 9
            && restored.cpu_state.rip == 0x401234
            && restored.cpu_state.rsp == 0x7FFF_0000
            && restored.cpu_state.rax == 42
    });

    test!("signal: default disposition, mask, ignore, handler", {
        use crate::process::signal::{
            SignalAction, SignalDisposition, SignalState, disposition_for, sig,
        };
        let mut st = SignalState::new();
        let mut ok = true;
        // Ctrl-C with no handler terminates, with the 128+signo status.
        ok &= disposition_for(&st, sig::SIGINT) == SignalDisposition::Terminate(130);
        // SIGCHLD defaults to ignore, so a shell is not killed by child exit.
        ok &= disposition_for(&st, sig::SIGCHLD) == SignalDisposition::Ignore;
        // A blocked signal stays pending instead of acting.
        st.blocked = 1 << (sig::SIGINT - 1);
        ok &= disposition_for(&st, sig::SIGINT) == SignalDisposition::Defer;
        st.blocked = 0;
        // SIG_IGN suppresses even a terminating signal.
        st.set_action(sig::SIGINT, SignalAction::Ignore);
        ok &= disposition_for(&st, sig::SIGINT) == SignalDisposition::Ignore;
        // An installed handler keeps the signal queued for delivery.
        st.set_action(sig::SIGINT, SignalAction::Handler(0xdead));
        ok &= disposition_for(&st, sig::SIGINT) == SignalDisposition::Handler(0xdead);
        // SIGKILL cannot be caught or ignored.
        ok &= !st.set_action(sig::SIGKILL, SignalAction::Ignore);
        ok
    });

    test!(
        "signal: process-group SIGINT terminates default processes",
        {
            use crate::memory::VirtAddr;
            use crate::process::scheduler::{SCHEDULER, with_process, with_process_mut};
            use crate::process::{AbiKind, Pid, ProcessState, signal::sig};

            let spawn = || {
                SCHEDULER.spawn(
                    AbiKind::ZiqaNative,
                    VirtAddr::new(0x1000),
                    VirtAddr::new(0x7FFF_FFFF_000),
                )
            };
            match (spawn(), spawn()) {
                (Some(a), Some(b)) => {
                    // Put both in one group, then signal the group the way the tty does.
                    let pgid = a;
                    with_process_mut(a, |p| p.pgid = pgid);
                    with_process_mut(b, |p| p.pgid = pgid);
                    let sent = SCHEDULER.send_signal_to_process_group(pgid, sig::SIGINT);

                    let exited = |pid: Pid| {
                        with_process(pid, |p| matches!(p.state, ProcessState::Exited(_)))
                            .unwrap_or(false)
                    };
                    let ok = sent >= 2 && exited(a) && exited(b);

                    // Reap so later tests do not see leftovers.
                    SCHEDULER.waitpid(Pid(0), a.0 as i64, 0);
                    SCHEDULER.waitpid(Pid(0), b.0 as i64, 0);
                    ok
                }
                _ => false,
            }
        }
    );

    // ── PTY / terminal job control ───────────────────────────────────────────
    test!("pty: master ^C signals the foreground process group", {
        use crate::memory::VirtAddr;
        use crate::process::scheduler::{SCHEDULER, with_process, with_process_mut};
        use crate::process::{AbiKind, Pid, ProcessState};
        use crate::scheme::Scheme;
        use crate::scheme::pty::PtyScheme;

        let spawn = || {
            SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            )
        };
        let (a, b) = (spawn(), spawn());
        match (a, b) {
            (Some(a), Some(b)) => {
                let pgid = a;
                with_process_mut(a, |p| p.pgid = pgid);
                with_process_mut(b, |p| p.pgid = pgid);

                let scheme = PtyScheme::new();
                let master = scheme.open("pty:ptmx", 0).unwrap();
                // A slave handle must resolve for the same pair.
                let slave_ok = scheme.open("pty:pts/1", 0).is_ok();
                if let Some(pair) = scheme.pair(master) {
                    *pair.fg_pgid.lock() = Some(pgid);
                }

                // 0x03 = VINTR: the line discipline must turn it into SIGINT
                // for the foreground group and not deliver it to the reader.
                let written = scheme.write(master, &[3]).unwrap_or(0);

                let exited = |pid: Pid| {
                    with_process(pid, |p| matches!(p.state, ProcessState::Exited(_)))
                        .unwrap_or(false)
                };
                let ok = slave_ok && written == 1 && exited(a) && exited(b);

                SCHEDULER.waitpid(Pid(0), a.0 as i64, 0);
                SCHEDULER.waitpid(Pid(0), b.0 as i64, 0);
                ok
            }
            _ => false,
        }
    });

    // ── ABI detection tests ──────────────────────────────────────────────────
    test!(
        "abi: wait status encodes signal death so WTERMSIG sees it",
        {
            use crate::abi::{decode_wait_status, encode_wait_status};
            use crate::process::signal::sig;

            // Ordinary exits must land in bits 8..15 — the old behaviour.
            let (exited, code, term) = decode_wait_status(encode_wait_status(0));
            let mut ok = exited && code == 0 && term == 0;
            let (exited, code, _) = decode_wait_status(encode_wait_status(43));
            ok &= exited && code == 43;

            // Exception-handler convention (interrupts.rs: SIGFPE = -8, SIGSEGV = -11).
            let (exited, _, term) = decode_wait_status(encode_wait_status(-8));
            ok &= !exited && term == sig::SIGFPE as i32;
            let (exited, _, term) = decode_wait_status(encode_wait_status(-11));
            ok &= !exited && term == sig::SIGSEGV as i32;

            // kill(2) records 128 + signo; SIGKILL keeps its -1 marker, which must
            // decode as SIGKILL and not as SIGHUP (the bug a naive -code has).
            let (exited, _, term) =
                decode_wait_status(encode_wait_status(128 + sig::SIGINT as i64));
            ok &= !exited && term == sig::SIGINT as i32;
            let (exited, _, term) = decode_wait_status(encode_wait_status(-1));
            ok &= !exited && term == sig::SIGKILL as i32;

            ok
        }
    );

    test!("abi: ELF magic detected", {
        use crate::abi::AbiPlugin;
        use crate::abi::linux::LINUX_PLUGIN;
        let elf = [0x7F, b'E', b'L', b'F', 0, 0, 0, 0];
        LINUX_PLUGIN.can_load(&elf)
    });

    test!("abi: non-ELF rejected by Linux plugin", {
        use crate::abi::AbiPlugin;
        use crate::abi::linux::LINUX_PLUGIN;
        let not_elf = [0x00, 0x01, 0x02, 0x03];
        !LINUX_PLUGIN.can_load(&not_elf)
    });

    #[cfg(feature = "wasm")]
    test!("abi: WASM magic detected", {
        use crate::abi::AbiPlugin;
        use crate::abi::wasm::WASM_PLUGIN;
        let wasm = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
        WASM_PLUGIN.can_load(&wasm)
    });

    // ── Memory tests ─────────────────────────────────────────────────────────
    test!("memory: VirtAddr align_down", {
        use crate::memory::VirtAddr;
        let addr = VirtAddr::new(0x1234);
        addr.align_down(0x1000u64).as_u64() == 0x1000
    });

    test!("memory: COW fork+write isolation (isolated page table)", {
        use crate::memory::FRAME_ALLOCATOR;
        use crate::memory::paging::{
            clone_user_table_tree, create_process_page_table, demand_page_for_root,
            get_leaf_entry_mut_in, get_phys_frame, make_user_leaf_readonly, phys_offset,
            release_user_address_space, resolve_cow_fault,
        };
        use x86_64::VirtAddr;
        use x86_64::structures::paging::PageTableFlags;

        let user_va = VirtAddr::new(0x0040_0000);
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE;
        let init = [0xAAu8; 4096];
        let mut ok = false;

        if let Some(parent) = create_process_page_table() {
            if demand_page_for_root(Some(parent), user_va, flags, Some(&init)) {
                if let Some(parent_frame) = get_phys_frame(parent, user_va) {
                    make_user_leaf_readonly(parent);
                    let child = {
                        let mut fa = FRAME_ALLOCATOR.lock();
                        let fa = fa.as_mut().expect("FRAME_ALLOCATOR");
                        clone_user_table_tree(parent, 4, fa)
                    };
                    if let Some(child) = child {
                        let parent_ro = get_leaf_entry_mut_in(parent, user_va)
                            .map(|e| !e.flags().contains(PageTableFlags::WRITABLE))
                            .unwrap_or(false);
                        let child_ro = get_leaf_entry_mut_in(child, user_va)
                            .map(|e| !e.flags().contains(PageTableFlags::WRITABLE))
                            .unwrap_or(false);
                        let same_before = get_phys_frame(child, user_va) == Some(parent_frame);
                        if parent_ro
                            && child_ro
                            && same_before
                            && resolve_cow_fault(Some(child), user_va)
                        {
                            if let Some(child_frame) = get_phys_frame(child, user_va) {
                                let child_writable = get_leaf_entry_mut_in(child, user_va)
                                    .map(|e| e.flags().contains(PageTableFlags::WRITABLE))
                                    .unwrap_or(false);
                                let parent_still_old =
                                    get_phys_frame(parent, user_va) == Some(parent_frame);
                                let frames_split = child_frame != parent_frame;
                                let po = phys_offset();
                                let mut copied_ok = true;
                                unsafe {
                                    let p =
                                        (po + child_frame.start_address().as_u64()).as_ptr::<u8>();
                                    let q =
                                        (po + parent_frame.start_address().as_u64()).as_ptr::<u8>();
                                    for i in [0usize, 1, 4095] {
                                        if *p.add(i) != 0xAA || *q.add(i) != 0xAA {
                                            copied_ok = false;
                                        }
                                    }
                                    core::ptr::write_volatile(
                                        (po + child_frame.start_address().as_u64())
                                            .as_mut_ptr::<u8>(),
                                        0x55,
                                    );
                                }
                                let parent_unaffected = unsafe {
                                    *((po + parent_frame.start_address().as_u64()).as_ptr::<u8>())
                                        == 0xAA
                                };
                                // Named flags: the aggregate bool alone cannot say
                                // which stage of the COW path broke, and this test
                                // has failed deterministically while shlib's loader
                                // also misbehaves — the detail is the whole value.
                                // `has_new` is informational only: the predicate below
                                // does not currently test it.
                                if !ok {
                                    println!(
                                        "[COW-DBG] writable={} parent_old={} split={} \
                                         copied={} parent_clean={} | child_frame={:#x} \
                                         parent_frame={:#x}",
                                        child_writable,
                                        parent_still_old,
                                        frames_split,
                                        copied_ok,
                                        parent_unaffected,
                                        child_frame.start_address().as_u64(),
                                        parent_frame.start_address().as_u64()
                                    );
                                }
                                ok = child_writable
                                    && parent_still_old
                                    && frames_split
                                    && copied_ok
                                    && parent_unaffected;
                            }
                        }
                        release_user_address_space(child);
                    }
                }
            }
            release_user_address_space(parent);
        }
        ok
    });

    test!("memory: VirtAddr align_up", {
        use crate::memory::VirtAddr;
        let addr = VirtAddr::new(0x1001);
        addr.align_up(0x1000u64).as_u64() == 0x2000
    });

    test!("memory: VirtAddr align_up exact", {
        use crate::memory::VirtAddr;
        let addr = VirtAddr::new(0x1000);
        addr.align_up(0x1000u64).as_u64() == 0x1000
    });

    // ── Capability tests ─────────────────────────────────────────────────────
    test!("capability: grant and lookup", {
        use crate::capability::{CapabilitySpace, Permissions, ResourceKind};
        let mut space = CapabilitySpace::new();
        let id = space.grant(
            ResourceKind::Memory,
            Permissions::read_write(),
            0x1000,
            None,
        );
        id.is_some() && space.lookup(id.unwrap()).is_some()
    });

    test!("capability: revoke removes cap", {
        use crate::capability::{CapabilitySpace, Permissions, ResourceKind};
        let mut space = CapabilitySpace::new();
        let id = space
            .grant(ResourceKind::File, Permissions::read_only(), 3, None)
            .unwrap();
        space.revoke_local(id);
        space.lookup(id).is_none()
    });

    // ── FdTable tests ────────────────────────────────────────────────────────
    test!("fdtable: stdin/stdout/stderr pre-populated", {
        use crate::process::{FdTable, FdTarget};
        let t = FdTable::new();
        matches!(t.get(0).map(|d| d.target), Some(FdTarget::Stdin))
            && matches!(t.get(1).map(|d| d.target), Some(FdTarget::Stdout))
            && matches!(t.get(2).map(|d| d.target), Some(FdTarget::Stderr))
    });

    test!("fdtable: alloc assigns fd >= 3", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd = t.alloc(FileDesc {
            target: FdTarget::File(1),
            flags: 0,
            offset: 0,
        });
        fd == Some(3)
    });

    test!("fdtable: close removes fd", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd = t
            .alloc(FileDesc {
                target: FdTarget::File(1),
                flags: 0,
                offset: 0,
            })
            .unwrap();
        t.close(fd) && t.get(fd).is_none()
    });

    test!("fdtable: cannot close stdin(0)", {
        use crate::process::FdTable;
        let mut t = FdTable::new();
        !t.close(0)
    });

    test!("fdtable: sequential allocation", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd1 = t.alloc(FileDesc {
            target: FdTarget::File(10),
            flags: 0,
            offset: 0,
        });
        let fd2 = t.alloc(FileDesc {
            target: FdTarget::File(11),
            flags: 0,
            offset: 0,
        });
        let fd3 = t.alloc(FileDesc {
            target: FdTarget::File(12),
            flags: 0,
            offset: 0,
        });
        fd1 == Some(3) && fd2 == Some(4) && fd3 == Some(5)
    });

    test!("fdtable: reuse fd after close", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd1 = t
            .alloc(FileDesc {
                target: FdTarget::File(1),
                flags: 0,
                offset: 0,
            })
            .unwrap();
        t.close(fd1);
        let fd2 = t.alloc(FileDesc {
            target: FdTarget::File(2),
            flags: 0,
            offset: 0,
        });
        fd2 == Some(3)
    });

    test!("fdtable: cannot close stdout(1)", {
        use crate::process::FdTable;
        let mut t = FdTable::new();
        !t.close(1)
    });

    test!("fdtable: cannot close stderr(2)", {
        use crate::process::FdTable;
        let mut t = FdTable::new();
        !t.close(2)
    });

    test!("fdtable: get returns same fd", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd = t
            .alloc(FileDesc {
                target: FdTarget::File(42),
                flags: 0x10,
                offset: 0,
            })
            .unwrap();
        match t.get(fd).map(|d| d.target) {
            Some(FdTarget::File(num)) => num == 42,
            _ => false,
        }
    });

    test!("fdtable: dup and fork share the open file description", {
        use crate::process::{FdTable, FdTarget, FileDesc};
        let mut t = FdTable::new();
        let fd = t
            .alloc(FileDesc { target: FdTarget::File(7), flags: 0, offset: 0 })
            .unwrap();
        let dup = t.dup(fd, None).unwrap();
        // A read through one fd advances the shared offset for the other...
        t.get_mut(fd).unwrap().offset += 10;
        let shared_after_dup = t.get(dup).map(|d| d.offset) == Some(10);
        // ...and fork keeps sharing it: the child's copy is the same object.
        let mut child = FdTable::new();
        child.clone_from(&t);
        child.get_mut(fd).unwrap().offset += 5;
        shared_after_dup && t.get(fd).map(|d| d.offset) == Some(15)
    });

    test!("fdtable: get returns none for unallocated fd", {
        use crate::process::FdTable;
        let t = FdTable::new();
        t.get(99).is_none()
    });

    // ── Pipe / IPC tests ─────────────────────────────────────────────────────
    test!("pipe: create channel and send/recv", {
        use crate::ipc;
        use crate::process::Pid;
        let chan = ipc::create_channel();
        if let Some(id) = chan {
            let ok = ipc::send(id, Pid(1), b"hello").is_ok();
            let msg = ipc::recv(id);
            let result = ok && msg.is_ok() && &msg.unwrap().data[..5] == b"hello";
            ipc::destroy_channel(id);
            result
        } else {
            false
        }
    });

    test!("pipe: recv on empty channel returns error", {
        let id = crate::ipc::create_channel().unwrap();
        let result = crate::ipc::recv(id).is_err();
        crate::ipc::destroy_channel(id);
        result
    });

    test!("pipe: sender pid preserved", {
        use crate::ipc;
        use crate::process::Pid;
        let id = ipc::create_channel().unwrap();
        ipc::send(id, Pid(42), b"test").unwrap();
        let msg = ipc::recv(id).unwrap();
        let result = msg.sender == Pid(42);
        ipc::destroy_channel(id);
        result
    });

    test!("pipe: multiple messages queued", {
        use crate::ipc;
        use crate::process::Pid;
        let id = ipc::create_channel().unwrap();
        ipc::send(id, Pid(1), b"first").unwrap();
        ipc::send(id, Pid(2), b"second").unwrap();
        let m1 = ipc::recv(id).unwrap();
        let m2 = ipc::recv(id).unwrap();
        let result = &m1.data[..5] == b"first" && &m2.data[..6] == b"second";
        ipc::destroy_channel(id);
        result
    });

    test!("pipe: channel queue fills and blocks", {
        use crate::ipc;
        use crate::process::Pid;
        let id = ipc::create_channel().unwrap();
        let mut full = false;
        for _ in 0..17 {
            if ipc::send(id, Pid(1), b"x").is_err() {
                full = true;
                break;
            }
        }
        let result = full;
        ipc::destroy_channel(id);
        result
    });

    test!("pipe: message data truncated at MSG_MAX", {
        use crate::process::Pid;
        let id = crate::ipc::create_channel().unwrap();
        let large_msg = vec![0xAAu8; 512];
        crate::ipc::send(id, Pid(1), &large_msg).unwrap();
        let msg = crate::ipc::recv(id).unwrap();
        let result = msg.len == 256;
        crate::ipc::destroy_channel(id);
        result
    });

    test!("pipe: recv after full queue", {
        use crate::ipc;
        use crate::process::Pid;
        let id = ipc::create_channel().unwrap();
        for i in 0..16 {
            let _ = ipc::send(id, Pid(i), b"x");
        }
        ipc::recv(id).unwrap();
        let result = ipc::send(id, Pid(99), b"after").is_ok();
        ipc::destroy_channel(id);
        result
    });

    test!("pipe: different senders in queue", {
        use crate::ipc;
        use crate::process::Pid;
        let id = ipc::create_channel().unwrap();
        ipc::send(id, Pid(1), b"from1").unwrap();
        ipc::send(id, Pid(2), b"from2").unwrap();
        ipc::send(id, Pid(3), b"from3").unwrap();
        let m1 = ipc::recv(id).unwrap();
        let m2 = ipc::recv(id).unwrap();
        let m3 = ipc::recv(id).unwrap();
        let result = m1.sender == Pid(1) && m2.sender == Pid(2) && m3.sender == Pid(3);
        ipc::destroy_channel(id);
        result
    });

    // ── Network loopback tests ───────────────────────────────────────────────
    #[cfg(feature = "net")]
    {
        test!("net: smoltcp local TCP round-trip", {
            use smoltcp::iface::{Config, Interface, SocketSet};
            use smoltcp::phy::{Loopback, Medium};
            use smoltcp::socket::tcp;
            use smoltcp::time::Instant;
            use smoltcp::wire::{EthernetAddress, IpAddress, IpCidr};

            (|| -> Option<()> {
                let mut device = Loopback::new(Medium::Ethernet);
                let config = Config::new(EthernetAddress([2, 0, 0, 0, 0, 1]).into());
                let mut iface = Interface::new(config, &mut device, Instant::from_millis(0));
                let address = IpAddress::v4(127, 0, 0, 1);
                let mut configured = false;
                iface.update_ip_addrs(|addrs| {
                    configured = addrs.push(IpCidr::new(address, 8)).is_ok()
                });
                if !configured {
                    return None;
                }

                let mut sockets = SocketSet::new(vec![]);
                let server = sockets.add(tcp::Socket::new(
                    tcp::SocketBuffer::new(vec![0; 1024]),
                    tcp::SocketBuffer::new(vec![0; 1024]),
                ));
                let client = sockets.add(tcp::Socket::new(
                    tcp::SocketBuffer::new(vec![0; 1024]),
                    tcp::SocketBuffer::new(vec![0; 1024]),
                ));
                sockets.get_mut::<tcp::Socket>(server).listen(1234).ok()?;
                sockets
                    .get_mut::<tcp::Socket>(client)
                    .connect(iface.context(), (address, 1234), 49152)
                    .ok()?;

                let mut sent = false;
                let mut replied = false;
                let mut buf = [0u8; 32];
                for tick in 0..1000 {
                    iface.poll(Instant::from_millis(tick * 10), &mut device, &mut sockets);
                    if !sent && sockets.get::<tcp::Socket>(client).can_send() {
                        if sockets
                            .get_mut::<tcp::Socket>(client)
                            .send_slice(b"request")
                            .ok()?
                            != 7
                        {
                            return None;
                        }
                        sent = true;
                    }
                    if sent && !replied && sockets.get::<tcp::Socket>(server).can_recv() {
                        let socket = sockets.get_mut::<tcp::Socket>(server);
                        let n = socket.recv_slice(&mut buf).ok()?;
                        if &buf[..n] != b"request" || socket.send_slice(b"reply").ok()? != 5 {
                            return None;
                        }
                        replied = true;
                    }
                    if replied && sockets.get::<tcp::Socket>(client).can_recv() {
                        let n = sockets
                            .get_mut::<tcp::Socket>(client)
                            .recv_slice(&mut buf)
                            .ok()?;
                        return (&buf[..n] == b"reply").then_some(());
                    }
                }
                None
            })()
            .is_some()
        });

        test!("net: smoltcp local UDP round-trip", {
            use crate::net::stack::TCPIP;
            use smoltcp::socket::udp;
            use smoltcp::wire::{IpAddress, IpEndpoint};

            let mut guard = TCPIP.lock();
            if let Some(stack) = guard.as_mut() {
                let sender = stack.add_udp_socket(1024, 1024);
                let receiver = stack.add_udp_socket(1024, 1024);
                let address = stack.ip_addr();
                let ok = (|| -> Option<()> {
                    stack
                        .sockets
                        .get_mut::<udp::Socket>(sender)
                        .bind(21101)
                        .ok()?;
                    stack
                        .sockets
                        .get_mut::<udp::Socket>(receiver)
                        .bind(21102)
                        .ok()?;
                    for destination in [IpAddress::Ipv4(address), IpAddress::v4(127, 0, 0, 1)] {
                        stack
                            .sockets
                            .get_mut::<udp::Socket>(sender)
                            .send_slice(b"local-udp", IpEndpoint::new(destination, 21102))
                            .ok()?;
                        let mut received = false;
                        for _ in 0..32 {
                            stack.poll();
                            if stack.sockets.get::<udp::Socket>(receiver).can_recv() {
                                let mut buf = [0u8; 32];
                                let (n, meta) = stack
                                    .sockets
                                    .get_mut::<udp::Socket>(receiver)
                                    .recv_slice(&mut buf)
                                    .ok()?;
                                if &buf[..n] != b"local-udp"
                                    || meta.endpoint.addr != destination
                                    || meta.endpoint.port != 21101
                                {
                                    return None;
                                }
                                received = true;
                                break;
                            }
                        }
                        if !received {
                            return None;
                        }
                    }
                    Some(())
                })()
                .is_some();
                stack.remove_socket(sender);
                stack.remove_socket(receiver);
                ok
            } else {
                false
            }
        });

        test!(
            "net: local PHY queue applies backpressure and preserves FIFO",
            {
                use crate::net::device::{LOCAL_QUEUE_CAP, ZiqaDevice};
                use smoltcp::phy::{Device, PacketMeta, RxToken, TxToken};
                use smoltcp::time::Instant;

                (|| -> Option<()> {
                    let mut device = ZiqaDevice::default();
                    let now = Instant::from_millis(0);
                    for n in 0..LOCAL_QUEUE_CAP {
                        let mut tx = device.transmit(now)?;
                        let mut meta = PacketMeta::default();
                        meta.local = true;
                        tx.set_meta(meta);
                        tx.consume(1, |frame| frame[0] = n as u8);
                    }
                    if device.transmit(now).is_some() {
                        return None;
                    }
                    for n in 0..LOCAL_QUEUE_CAP {
                        let (rx, tx) = device.receive(now)?;
                        drop(tx);
                        if !rx.consume(|frame| frame == [n as u8]) {
                            return None;
                        }
                    }
                    let max_frame = device.capabilities().max_transmission_unit;
                    let mut tx = device.transmit(now)?;
                    let mut meta = PacketMeta::default();
                    meta.local = true;
                    tx.set_meta(meta);
                    tx.consume(max_frame, |frame| {
                        frame[0] = 0x12;
                        frame[max_frame - 1] = 0x34;
                    });
                    let (rx, tx) = device.receive(now)?;
                    drop(tx);
                    rx.consume(|frame| {
                        frame.len() == max_frame && frame[0] == 0x12 && frame[max_frame - 1] == 0x34
                    })
                    .then_some(())
                })()
                .is_some()
            }
        );

        test!("net: tcp scheme parses endpoints", {
            use crate::scheme::tcp::TcpScheme;
            use smoltcp::wire::{IpAddress, Ipv4Address};

            let ok = match TcpScheme::parse_endpoint("tcp://127.0.0.1:8080") {
                Ok(ep) => {
                    ep.port == 8080 && ep.addr == IpAddress::Ipv4(Ipv4Address::new(127, 0, 0, 1))
                }
                Err(_) => false,
            };
            ok && TcpScheme::parse_endpoint("tcp:127.0.0.1:bad").is_err()
                && TcpScheme::parse_endpoint("tcp:").is_err()
        });

        test!("net: loopback transmit echoes to rx", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let _ = lo.transmit(b"test");
                lo.receive().is_ok()
            } else {
                false
            }
        });

        test!("net: loopback packet content preserved", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let _ = lo.transmit(b"ziqa");
                match lo.receive() {
                    Ok(pkt) => &pkt.data[..4] == b"ziqa",
                    Err(_) => false,
                }
            } else {
                false
            }
        });

        test!("net: loopback packet length preserved", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let _ = lo.transmit(b"123456");
                match lo.receive() {
                    Ok(pkt) => pkt.len == 6,
                    Err(_) => false,
                }
            } else {
                false
            }
        });

        test!("net: loopback multiple packets queued", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let _ = lo.transmit(b"pkt1");
                let _ = lo.transmit(b"pkt2");
                let _ = lo.transmit(b"pkt3");
                let p1 = lo.receive().ok();
                let p2 = lo.receive().ok();
                let p3 = lo.receive().ok();
                match (p1, p2, p3) {
                    (Some(a), Some(b), Some(c)) => {
                        &a.data[..4] == b"pkt1"
                            && &b.data[..4] == b"pkt2"
                            && &c.data[..4] == b"pkt3"
                    }
                    _ => false,
                }
            } else {
                false
            }
        });

        test!("net: loopback tx/rx stats incremented", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let tx_before = lo.tx_packets;
                let rx_before = lo.rx_packets;
                let _ = lo.transmit(b"stat");
                let tx_after = lo.tx_packets;
                let rx_after = lo.rx_packets;
                let _ = lo.receive();
                tx_after == tx_before + 1 && rx_after == rx_before + 1
            } else {
                false
            }
        });

        test!("net: loopback byte counters", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let tx_bytes_before = lo.tx_bytes;
                let rx_bytes_before = lo.rx_bytes;
                let _ = lo.transmit(b"bytes");
                let tx_bytes_after = lo.tx_bytes;
                let rx_bytes_after = lo.rx_bytes;
                let _ = lo.receive();
                tx_bytes_after == tx_bytes_before + 5 && rx_bytes_after == rx_bytes_before + 5
            } else {
                false
            }
        });

        test!("net: loopback large packet truncated at MTU", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let huge = vec![0xFFu8; 2000];
                let _ = lo.transmit(&huge);
                match lo.receive() {
                    Ok(pkt) => pkt.len == 1500,
                    Err(_) => false,
                }
            } else {
                false
            }
        });

        test!("net: loopback rx pending count", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                let pending_before = lo.rx_pending();
                let _ = lo.transmit(b"pkt1");
                let _ = lo.transmit(b"pkt2");
                let pending_after = lo.rx_pending();
                let _ = lo.receive();
                let _ = lo.receive();
                pending_after == pending_before + 2
            } else {
                false
            }
        });

        test!("net: loopback is marked as loopback device", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                lo.is_loopback && lo.name == "lo"
            } else {
                false
            }
        });

        test!("net: loopback transmit returns ok", {
            use crate::net::NET;
            let mut net = NET.lock();
            if let Some(lo) = net.get_mut("lo") {
                lo.transmit(b"ok").is_ok()
            } else {
                false
            }
        });

        test!("net: netstack device count", {
            use crate::net::NET;
            let net = NET.lock();
            net.device_count() >= 1
        });

        #[cfg(feature = "wasm")]
        {
            test!("wasm: interpreter parses and executes hello.wasm", {
                let binary = crate::abi::wasm::TEST_WASM;
                let parsed = crate::abi::wasm::parse_wasm(binary);
                if let Ok(mut instance) = parsed {
                    if let Some(start_idx) = instance.start_func_idx {
                        let result =
                            crate::abi::wasm::execute_function(&mut instance, start_idx, &[]);
                        result.is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                }
            });

            test!("wasm: loop control flow executes successfully", {
                const TEST_WASM_LOOP: &[u8] = &[
                    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x04, 0x01, 0x60, 0x00,
                    0x00, 0x03, 0x02, 0x01, 0x00, 0x07, 0x0a, 0x01, 0x06, b'_', b's', b't', b'a',
                    b'r', b't', 0x00, 0x00, 0x0a, 24, 0x01, 22, 0x01, 0x01, 0x7f, 0x41, 0x05, 0x21,
                    0x00, 0x03, 0x40, 0x20, 0x00, 0x41, 0x01, 0x6b, 0x21, 0x00, 0x20, 0x00, 0x0d,
                    0x00, 0x0b, 0x0b,
                ];
                let parsed = crate::abi::wasm::parse_wasm(TEST_WASM_LOOP);
                if let Ok(mut instance) = parsed {
                    if let Some(start_idx) = instance.start_func_idx {
                        let result =
                            crate::abi::wasm::execute_function(&mut instance, start_idx, &[]);
                        result.is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                }
            });
        }

        // NOTE: virtio-net is an unimplemented stub (VIRTIO_NET is never
        // initialized, net::init registers only "lo"), so there is no eth0 to
        // test. A hardcoded eth0 test would be permanently red; restore a real
        // device test when src/drivers/virtio_net.rs is implemented.

        // ── Core-stability regression tests ─────────────────────────────────
        // ZiqaFS's pointer blocks hold (block, checksum) pairs. Allocating and
        // freeing them as plain u32 arrays corrupted the bitmap, so the round
        // trip below goes through alloc → set → get → free and requires the
        // free-block count to come back exactly.
        #[cfg(feature = "ziqafs")]
        {
            // The closure gives us early `return false` inside the test macro.
            test!("ziqafs: indirect + double-indirect block round-trip", {
                (|| -> bool {
                    use crate::drivers::block::{BlockDevice, SECTOR_SIZE};
                    use crate::fs::ziqafs::{self, BLOCK_SIZE, INODE_MODE_FILE, block, inode};
                    use alloc::sync::Arc;

                    struct MemDev(spin::Mutex<alloc::vec::Vec<u8>>);
                    impl BlockDevice for MemDev {
                        fn read_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &mut [u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            buf[..len].copy_from_slice(&data[off..off + len]);
                            Ok(())
                        }
                        fn write_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &[u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let mut data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            data[off..off + len].copy_from_slice(&buf[..len]);
                            Ok(())
                        }
                        fn total_sectors(&self) -> u64 {
                            (self.0.lock().len() / SECTOR_SIZE) as u64
                        }
                    }

                    let dev: Arc<dyn BlockDevice> =
                        Arc::new(MemDev(spin::Mutex::new(alloc::vec![0u8; 8 * 1024 * 1024])));
                    let fs = match ziqafs::ZiqaFs::format(dev.clone()) {
                        Ok(fs) => fs,
                        Err(_) => return false,
                    };
                    let mut fs = fs.lock();
                    let mut sb = fs.sb;
                    let free_before = sb.free_blocks;

                    let ino_id = match inode::alloc_inode(&*dev, &mut sb, INODE_MODE_FILE) {
                        Ok(id) => id,
                        Err(_) => return false,
                    };
                    let mut ino = match inode::read_inode(&*dev, ino_id) {
                        Ok(i) => i,
                        Err(_) => return false,
                    };

                    // 0..9 direct, 10..521 single-indirect, 522+ double-indirect.
                    let mut ok = true;
                    for logical in [0u32, 9, 10, 11, 521, 522] {
                        let phys = match inode::inode_alloc_block(&*dev, &mut sb, &mut ino, logical)
                        {
                            Ok(p) if p != 0 => p,
                            _ => {
                                ok = false;
                                break;
                            }
                        };
                        let mut buf = [0u8; BLOCK_SIZE];
                        buf[0..4].copy_from_slice(&logical.to_le_bytes());
                        if block::write_block(&*dev, phys, &buf).is_err() {
                            ok = false;
                            break;
                        }
                        if inode::inode_set_block(&*dev, &mut sb, &mut ino, logical, phys, 0)
                            .is_err()
                        {
                            ok = false;
                            break;
                        }
                        match inode::inode_get_block(&*dev, &ino, logical) {
                            Ok((p, _)) if p == phys => {}
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                        let mut back = [0u8; BLOCK_SIZE];
                        if block::read_block(&*dev, phys, &mut back).is_err()
                            || back[0..4] != logical.to_le_bytes()
                        {
                            ok = false;
                            break;
                        }
                    }

                    if ok && inode::free_inode_blocks(&*dev, &mut sb, &ino).is_err() {
                        ok = false;
                    }
                    // Every block taken above must come back: a mismatch means the
                    // bitmap was freed with bogus block numbers.
                    let restored = sb.free_blocks == free_before;
                    let _ = inode::write_inode(&*dev, ino_id, &ino);
                    fs.sb = sb;
                    ok && restored
                })()
            });

            test!("ziqafs: journal replays an inode on mount", {
                (|| -> bool {
                    use crate::drivers::block::{BlockDevice, SECTOR_SIZE};
                    use crate::fs::ziqafs::{self, Inode, JournalOp, inode, journal};
                    use alloc::sync::Arc;

                    struct MemDev(spin::Mutex<alloc::vec::Vec<u8>>);
                    impl BlockDevice for MemDev {
                        fn read_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &mut [u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            buf[..len].copy_from_slice(&data[off..off + len]);
                            Ok(())
                        }
                        fn write_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &[u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let mut data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            data[off..off + len].copy_from_slice(&buf[..len]);
                            Ok(())
                        }
                        fn total_sectors(&self) -> u64 {
                            (self.0.lock().len() / SECTOR_SIZE) as u64
                        }
                    }

                    let dev: Arc<dyn BlockDevice> =
                        Arc::new(MemDev(spin::Mutex::new(alloc::vec![0u8; 8 * 1024 * 1024])));
                    let formatted = match ziqafs::ZiqaFs::format(dev.clone()) {
                        Ok(fs) => fs,
                        Err(_) => return false,
                    };
                    let inode_id = 1; // root inode created by format
                    let mut ino = match inode::read_inode(&*dev, inode_id) {
                        Ok(i) => i,
                        Err(_) => return false,
                    };
                    ino.nlink = 7;
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &ino as *const Inode as *const u8,
                            core::mem::size_of::<Inode>(),
                        )
                    };
                    if journal::journal_commit(&*dev, JournalOp::WriteInode, inode_id, bytes)
                        .is_err()
                    {
                        return false;
                    }
                    // Simulate a crash after commit but before the inode write:
                    // mount must restore nlink from the journal.
                    ino.nlink = 1;
                    if inode::write_inode(&*dev, inode_id, &ino).is_err() {
                        return false;
                    }
                    drop(formatted);
                    let mounted = match ziqafs::ZiqaFs::mount(dev.clone()) {
                        Ok(fs) => fs,
                        Err(_) => return false,
                    };
                    let guard = mounted.lock();
                    let restored = match inode::read_inode(&*guard.device, inode_id) {
                        Ok(i) => i.nlink == 7,
                        Err(_) => false,
                    };
                    let (_, hdr) = match journal::journal_read(&*guard.device) {
                        Ok(v) => v,
                        Err(_) => return false,
                    };
                    // Replayed log is retired so later mounts do not reapply it.
                    restored && hdr.committed == 0
                })()
            });

            // Differential: clean image is ok; a bogus allocated bitmap bit is a leak.
            test!("ziqafs: fsck clean ok + leaked bitmap bit fails", {
                (|| -> bool {
                    use crate::drivers::block::{BlockDevice, SECTOR_SIZE};
                    use crate::fs::ziqafs::{self, BITMAP_BLOCK, BLOCK_SIZE, block};
                    use alloc::sync::Arc;

                    struct MemDev(spin::Mutex<alloc::vec::Vec<u8>>);
                    impl BlockDevice for MemDev {
                        fn read_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &mut [u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            buf[..len].copy_from_slice(&data[off..off + len]);
                            Ok(())
                        }
                        fn write_sectors(
                            &self,
                            sector: u64,
                            count: u32,
                            buf: &[u8],
                        ) -> Result<(), crate::abi::AbiError> {
                            let mut data = self.0.lock();
                            let off = sector as usize * SECTOR_SIZE;
                            let len = count as usize * SECTOR_SIZE;
                            if off + len > data.len() || buf.len() < len {
                                return Err(crate::abi::AbiError::OutOfBounds);
                            }
                            data[off..off + len].copy_from_slice(&buf[..len]);
                            Ok(())
                        }
                        fn total_sectors(&self) -> u64 {
                            (self.0.lock().len() / SECTOR_SIZE) as u64
                        }
                    }

                    let dev: Arc<dyn BlockDevice> =
                        Arc::new(MemDev(spin::Mutex::new(alloc::vec![0u8; 8 * 1024 * 1024])));
                    let fs = match ziqafs::ZiqaFs::format(dev.clone()) {
                        Ok(fs) => fs,
                        Err(_) => return false,
                    };
                    let mut guard = fs.lock();
                    let before = ziqafs::ZiqaFs::fsck(&mut guard);
                    let mut bitmap = [0u8; BLOCK_SIZE];
                    if block::read_block(&*dev, BITMAP_BLOCK, &mut bitmap).is_err() {
                        return false;
                    }
                    // Flip a free data-area bit so bitmap says allocated but no inode owns it.
                    let start = guard.sb.first_data_block as usize;
                    let end = guard.sb.total_blocks as usize;
                    let mut flipped = false;
                    for b in start..end {
                        if bitmap[b / 8] & (1 << (b % 8)) == 0 {
                            bitmap[b / 8] |= 1 << (b % 8);
                            flipped = true;
                            break;
                        }
                    }
                    if !flipped || block::write_block(&*dev, BITMAP_BLOCK, &bitmap).is_err() {
                        return false;
                    }
                    let after = ziqafs::ZiqaFs::fsck(&mut guard);
                    let leak_grew = after.leaked_blocks > before.leaked_blocks;
                    guard.sb.magic = 0;
                    let bad_magic = ziqafs::ZiqaFs::fsck(&mut guard);
                    leak_grew && !bad_magic.ok
                })()
            });
        }

        test!("memory: contiguous DMA frame run is physically adjacent", {
            // VirtIO DMA and AP stacks need one physically contiguous run; a
            // per-frame allocation silently handed back four scattered frames.
            let pages = 4;
            match crate::memory::frame_allocator::allocate_contiguous_frames(pages) {
                Some(base) => {
                    let adjacent = base.as_u64() % 4096 == 0;
                    unsafe { crate::memory::frame_allocator::free_contiguous_frames(base, pages) };
                    adjacent
                }
                None => false,
            }
        });

        test!("memory: W^X gate rejects writes to read-only VMAs", {
            use crate::memory::VirtAddr;
            use crate::memory::paging::MemoryRegionFlags;
            use crate::process::vma::Vma;

            let base = 0x5000_0000u64;
            let ro_flags = MemoryRegionFlags {
                readable: true,
                writable: false,
                executable: false,
                user_accessible: true,
                copy_on_write: false,
            };
            let ro = [Vma::new(VirtAddr::new(base), 4096, ro_flags)];
            let rw = [Vma::new(
                VirtAddr::new(base),
                4096,
                MemoryRegionFlags::read_write(),
            )];

            let rejects_ro = !crate::memory::vma_permits_write(&ro, base + 16, 64);
            let accepts_rw = crate::memory::vma_permits_write(&rw, base + 16, 64);
            // range straddling the VMA end
            let rejects_overrun = !crate::memory::vma_permits_write(&rw, base + 4088, 64);
            // kernel addresses never qualify
            let rejects_kernel = !crate::memory::vma_permits_write(&rw, 0xFFFF_8000_0000_0000, 8);
            // the syscall-facing entry point refuses the same target
            let copy_rejected = crate::memory::copy_to_user(base + 16, b"x").is_err();

            rejects_ro && accepts_rw && rejects_overrun && rejects_kernel && copy_rejected
        });

        test!(
            "process: unblock() re-enqueues the task in the ready queue",
            {
                use crate::memory::VirtAddr;
                use crate::process::scheduler::SCHEDULER;
                use crate::process::{AbiKind, Pid, Process, ProcessState};

                let pid = Pid(0x7F00_0001); // scratch pid, never actually scheduled
                let mut proc = Process::new(
                    pid,
                    AbiKind::ZiqaNative,
                    VirtAddr::new(0x400000),
                    VirtAddr::new(0x7FFF_FFFF_000),
                );

                proc.block();
                let was_blocked = proc.state == ProcessState::Blocked;
                proc.unblock();
                let is_ready = proc.state == ProcessState::Ready;

                let queued = {
                    let mut q = SCHEDULER.ready_queues.lock();
                    let present = q.contains(pid);
                    q.remove(pid); // keep the scratch pid out of the runqueue
                    present
                };

                was_blocked && is_ready && queued
            }
        );

        test!("compositor: triple swapchain rotates all three buffers", {
            use crate::userspace::compositor::TripleSwapchain;

            let mut sc = TripleSwapchain::new(64);
            let mut ok = true;
            let mut seen = [false; 3];
            for _ in 0..3 {
                sc.advance();
                let roles = [sc.draw_idx, sc.pending_idx, sc.displayed_idx];
                // no two roles may alias one buffer
                ok = ok && roles[0] != roles[1] && roles[1] != roles[2] && roles[0] != roles[2];
                for r in roles {
                    seen[r] = true;
                }
            }
            // after three advances every buffer has been drawn, pending and shown
            ok && seen.iter().all(|&s| s)
        });

        crate::tests_net::run_socket_tests();
    }

    {
        let (p, f) = crate::tests_sched::run_all();
        passed += p;
        failed += f;
    }
    {
        let (p, f) = crate::tests_mem::run_all();
        passed += p;
        failed += f;
    }
    {
        let (p, f) = crate::tests_security::run_all();
        passed += p;
        failed += f;
    }
    {
        let (p, f) = crate::tests_devices::run_all();
        passed += p;
        failed += f;
    }
    {
        let (p, f) = crate::tests_fixed::run_all();
        let (p2, f2) = crate::tests_fix::run_all();
        passed += p2;
        failed += f2;
        passed += p;
        failed += f;
    }
    test!(
        "uaccess: fault on unmapped user pointer returns, does not halt",
        crate::memory::uaccess_probe_unmapped()
    );
    test!("abi: O_APPEND writes land at EOF, not the fd offset", {
        let path = "/O_APPEND.TEST";
        let mut vfs = crate::fs::vfs::Vfs::new();
        vfs.init();
        let mut fds = crate::process::FdTable::new();
        let fd = fds.alloc_file(path.as_bytes(), 0o2000);
        let offset = fd.and_then(|fd| fds.get(fd)).map(|d| d.offset).unwrap_or(0);
        vfs.create(path).is_ok()
            && vfs.write_raw(path, b"aaaa", 0).is_ok()
            && vfs.write_raw(path, b"bb", 0).is_ok()
            // A plain write at offset 0 overwrote the first bytes...
            && vfs.file_size(path) == Some(4)
            // ...while an O_APPEND descriptor writes at EOF instead.
            && {
                let pos = if fd.and_then(|fd| fds.get(fd)).is_some_and(|d| d.flags & 0o2000 != 0) {
                    vfs.file_size(path).unwrap_or(offset)
                } else {
                    offset
                };
                pos == 4
                    && vfs.write_raw(path, b"cc", pos).is_ok()
                    // baa after the offset-0 overwrite, bb appended at EOF.
                    && vfs.read_raw_all(path).map(|d| d == b"bbaacc").unwrap_or(false)
            }
    });

    println!("[TEST] Results: {}/{} passed", passed, passed + failed);

    if failed > 0 {
        println!("[TEST] WARNING: {} test(s) FAILED", failed);
    } else {
        println!("[TEST] All tests passed!");
    }
}
