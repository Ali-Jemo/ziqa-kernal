/// Supplementary kernel tests for fixed and new subsystems.
use crate::println;
use crate::process::{AbiKind, Pid, Process};
use x86_64::VirtAddr;

pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running fixed kernel tests...");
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

    test!("memory scheme: write needs a write-capable Memory cap", {
        // Regression: `memory:` used to gate write() on the same read-only
        // capability check as open(), so any process holding a read Memory cap
        // could write arbitrary physical memory. The gate must reject a
        // read-only capability before touching the physical mapping.
        use crate::capability::{Permissions, ResourceKind};
        use crate::process::scheduler::{SCHEDULER, with_process_mut};
        use crate::process::{AbiKind, Pid};
        use crate::scheme::{Scheme, memory::MemoryScheme};
        let mut ok = true;

        for (label, perms, expect_write) in [
            ("read-only", Permissions::read_only(), false),
            ("read-write", Permissions::read_write(), true),
        ] {
            let pid = match SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            ) {
                Some(p) => p,
                None => {
                    ok = false;
                    break;
                }
            };
            with_process_mut(pid, |proc| {
                proc.capabilities
                    .grant(ResourceKind::Memory, perms, 0, None);
                // `memory:physical` additionally requires DeviceIo (it maps
                // arbitrary RAM); without it open() is denied outright.
                proc.capabilities
                    .grant(ResourceKind::DeviceIo, Permissions::full(), 0, None);
            });

            let prev = SCHEDULER.current_pid();
            SCHEDULER.set_current_pid(Some(pid));

            let scheme = MemoryScheme::new();
            let opened = scheme.open("physical", 0);
            let write_result = match &opened {
                Ok(id) => scheme.write(*id, &[]),
                Err(_) => Err(crate::abi::AbiError::Other("open failed")),
            };
            let wrote = write_result.is_ok();

            SCHEDULER.set_current_pid(prev);
            SCHEDULER.exit_process(pid, 0);
            SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);

            if opened.is_err() || wrote != expect_write {
                crate::println!(
                    "[TEST]   memory scheme write gate: '{}' expected write={} got open_err={} write={}",
                    label,
                    expect_write,
                    opened.is_err(),
                    wrote
                );
                ok = false;
            }
        }

        // A full Memory cap without DeviceIo must be denied at open():
        // memory:physical maps arbitrary RAM, which is a DeviceIo-class
        // privilege, not a Memory one.
        let mut devio_denied = false;
        if let Some(pid) = SCHEDULER.spawn(
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7FFF_FFFF_000),
        ) {
            with_process_mut(pid, |proc| {
                proc.capabilities
                    .grant(ResourceKind::Memory, Permissions::full(), 0, None);
            });
            let prev = SCHEDULER.current_pid();
            SCHEDULER.set_current_pid(Some(pid));
            let scheme = MemoryScheme::new();
            devio_denied = scheme.open("physical", 0).is_err();
            SCHEDULER.set_current_pid(prev);
            SCHEDULER.exit_process(pid, 0);
            SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);
        }
        if !devio_denied {
            crate::println!(
                "[TEST]   memory scheme: physical open without DeviceIo was NOT denied"
            );
            ok = false;
        }
        ok
    });

    test!("keyboard scheme: write needs a DeviceIo cap", {
        // Regression: `keyboard:` accepted any process's open()/write() and
        // pushed the bytes straight into the shared input stream, so an
        // unprivileged process could forge keystrokes for every reader.
        use crate::capability::{Permissions, ResourceKind};
        use crate::process::scheduler::{SCHEDULER, with_process_mut};
        use crate::process::{AbiKind, Pid};
        use crate::scheme::{Scheme, keyboard::KeyboardScheme};
        let mut ok = true;

        for (label, perms, expect_write) in [
            ("no DeviceIo", None, false),
            ("DeviceIo", Some(Permissions::read_only()), true),
        ] {
            let pid = match SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            ) {
                Some(p) => p,
                None => {
                    ok = false;
                    break;
                }
            };
            if let Some(perms) = perms {
                with_process_mut(pid, |proc| {
                    proc.capabilities
                        .grant(ResourceKind::DeviceIo, perms, 0, None);
                });
            }

            let prev = SCHEDULER.current_pid();
            SCHEDULER.set_current_pid(Some(pid));

            let scheme = KeyboardScheme::new();
            let opened = scheme.open("kbd", 0);
            // Empty buffer: proves the gate is reached without injecting bytes.
            let write_result = match opened {
                Ok(id) => scheme.write(id, &[]),
                Err(_) => Err(crate::abi::AbiError::Other("open failed")),
            };
            let wrote = write_result.is_ok();

            SCHEDULER.set_current_pid(prev);
            SCHEDULER.exit_process(pid, 0);
            SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);

            if opened.is_ok() != expect_write || wrote != expect_write {
                crate::println!(
                    "[TEST]   keyboard scheme gate: '{}' expected={} open_ok={} write_ok={}",
                    label,
                    expect_write,
                    opened.is_ok(),
                    wrote
                );
                ok = false;
            }
        }
        ok
    });

    test!("serio scheme: write needs a DeviceIo cap", {
        // Regression: `serio:1` write() reached raw PS/2 command ports
        // (mouse_write → 0x60/0x64) behind only an owner check.
        use crate::capability::{Permissions, ResourceKind};
        use crate::process::scheduler::{SCHEDULER, with_process_mut};
        use crate::process::{AbiKind, Pid};
        use crate::scheme::{Scheme, serio::SerioScheme};
        let mut ok = true;

        for (label, perms, expect_write) in [
            ("no DeviceIo", None, false),
            ("DeviceIo", Some(Permissions::read_only()), true),
        ] {
            let pid = match SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            ) {
                Some(p) => p,
                None => {
                    ok = false;
                    break;
                }
            };
            if let Some(perms) = perms {
                with_process_mut(pid, |proc| {
                    proc.capabilities
                        .grant(ResourceKind::DeviceIo, perms, 0, None);
                });
            }

            let prev = SCHEDULER.current_pid();
            SCHEDULER.set_current_pid(Some(pid));

            let scheme = SerioScheme::new();
            let opened = scheme.open("1", 0);
            // Empty buffer: exercises the gate without emitting device bytes.
            let wrote = match opened {
                Ok(id) => scheme.write(id, &[]).is_ok(),
                Err(_) => false,
            };

            SCHEDULER.set_current_pid(prev);
            SCHEDULER.exit_process(pid, 0);
            SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);

            if opened.is_err() || wrote != expect_write {
                crate::println!(
                    "[TEST]   serio scheme gate: '{}' expected={} open_ok={} write_ok={}",
                    label,
                    expect_write,
                    opened.is_ok(),
                    wrote
                );
                ok = false;
            }
        }
        ok
    });

    test!("event scheme: write needs the queue owner", {
        // Regression: `event:` write() only checked that the queue existed, so
        // any process that guessed an id could register watchers on another
        // process's queue. close() already checked the owner; write() must too.
        use crate::process::scheduler::SCHEDULER;
        use crate::process::{AbiKind, Pid};
        use crate::scheme::{Scheme, event::EventScheme};

        // Closure so early-out cannot escape the macro body.
        let mut run = || -> Option<()> {
            let owner = SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            )?;
            let other = SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            )?;

            let prev = SCHEDULER.current_pid();
            let scheme = EventScheme::new();

            SCHEDULER.set_current_pid(Some(owner));
            let queue_id = scheme.open("", 0).ok();
            // Empty buffer: an ungated write returns Ok(0), so this isolates
            // the ownership gate from the payload parser.
            let owner_write = match queue_id {
                Some(id) => scheme.write(id, &[]).is_ok(),
                None => false,
            };

            let other_write = match queue_id {
                Some(id) => {
                    SCHEDULER.set_current_pid(Some(other));
                    scheme.write(id, &[]).is_ok()
                }
                None => false,
            };

            SCHEDULER.set_current_pid(prev);
            for pid in [other, owner] {
                SCHEDULER.exit_process(pid, 0);
                SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);
            }

            if !owner_write || other_write {
                crate::println!(
                    "[TEST]   event scheme owner gate: owner_write_ok={} other_write_ok={}",
                    owner_write,
                    other_write
                );
                return None;
            }
            Some(())
        };
        run().is_some()
    });

    test!(
        "namespace scheme: registry write needs a ZiqaFsMount cap",
        {
            // Regression: `namespace:` write() registered a service into the GLOBAL
            // registry with no capability check, so any process could advertise an
            // arbitrary scheme name to every other process.
            use crate::capability::{Permissions, ResourceKind};
            use crate::process::scheduler::{SCHEDULER, with_process_mut};
            use crate::process::{AbiKind, Pid};
            use crate::scheme::{Scheme, namespace::NamespaceScheme};

            // Closure so early-out cannot escape the macro body.
            let mut run = || -> Option<()> {
                let mut results = [false; 2];
                for (i, grant) in [false, true].into_iter().enumerate() {
                    let pid = SCHEDULER.spawn(
                        AbiKind::ZiqaNative,
                        VirtAddr::new(0x1000),
                        VirtAddr::new(0x7FFF_FFFF_000),
                    )?;
                    if grant {
                        with_process_mut(pid, |proc| {
                            proc.capabilities.grant(
                                ResourceKind::ZiqaFsMount,
                                Permissions::full(),
                                0,
                                None,
                            );
                        });
                    }

                    let prev = SCHEDULER.current_pid();
                    SCHEDULER.set_current_pid(Some(pid));

                    let scheme = NamespaceScheme::new();
                    // "orbital" is a default entry, so the creation handle opens
                    // for either process; only the gate distinguishes them.
                    let opened = scheme.open("/orbital/scheme-creation-cap", 0);
                    let wrote = match opened {
                        Ok(id) => scheme.write(id, b"probe-scheme\0/probe/path").is_ok(),
                        Err(_) => false,
                    };

                    SCHEDULER.set_current_pid(prev);
                    SCHEDULER.exit_process(pid, 0);
                    SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);

                    results[i] = wrote;
                }

                if results[1] != results[0] && results[0] == false && results[1] == true {
                    return Some(());
                }
                crate::println!(
                    "[TEST]   namespace gate: ungranted_write_ok={} granted_write_ok={}",
                    results[0],
                    results[1]
                );
                None
            };
            run().is_some()
        }
    );

    // ── eBPF Refinement tests ────────────────────────────────────────────────
    #[cfg(feature = "ebpf")]
    {
        test!("ebpf: basic register mapping", {
            use crate::ebpf::vm::BpfVm;
            use crate::ebpf::{BpfInstruction, op};
            let prog = [
                BpfInstruction {
                    code: op::MOV,
                    regs: 0x00,
                    off: 0,
                    imm: 42,
                },
                BpfInstruction {
                    code: op::RET,
                    regs: 0x00,
                    off: 0,
                    imm: 0,
                },
            ];
            let mut vm = BpfVm::new();
            vm.execute(&prog) == Ok(42)
        });

        test!("ebpf: syscall context mapping", {
            use crate::abi::syscall::SyscallContext;
            use crate::ebpf::vm::BpfVm;
            use crate::ebpf::{BpfInstruction, op};
            let prog = [
                BpfInstruction {
                    code: op::MOV_X,
                    regs: 0x10,
                    off: 0,
                    imm: 0,
                }, // dst=0, src=1
                BpfInstruction {
                    code: op::ALU_ADD_X,
                    regs: 0x20,
                    off: 0,
                    imm: 0,
                }, // dst=0, src=2
                BpfInstruction {
                    code: op::RET,
                    regs: 0x00,
                    off: 0,
                    imm: 0,
                },
            ];
            let mut proc = Process::new(
                Pid(999),
                AbiKind::LinuxElf,
                VirtAddr::new(0),
                VirtAddr::new(0),
            );
            let ctx = SyscallContext::new(100, [10, 20, 30, 40, 50, 60], &mut proc);
            let mut vm = BpfVm::new();
            vm.execute_with_syscall_context(&prog, &ctx) == Ok(110) // R0 = 100 + 10
        });

        test!("ebpf: packed register indices", {
            use crate::ebpf::BpfInstruction;
            let insn = BpfInstruction {
                code: 0,
                regs: 0x21,
                off: 0,
                imm: 0,
            };
            insn.dst_reg() == 1 && insn.src_reg() == 2
        });

        test!("ebpf: maps and helpers", {
            use crate::ebpf::map::{BPF_MAPS, BpfMap, BpfMapType};
            use crate::ebpf::vm::BpfVm;
            use crate::ebpf::{BpfInstruction, helpers, op};

            let map = BpfMap::new(BpfMapType::Array, 4, 8, 10);
            let map_id = BPF_MAPS.register(map);

            let prog = [
                BpfInstruction {
                    code: op::ST_W,
                    regs: 0x0a,
                    off: -4,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ST_DW,
                    regs: 0x0a,
                    off: -16,
                    imm: 1234,
                },
                BpfInstruction {
                    code: op::MOV,
                    regs: 0x01,
                    off: 0,
                    imm: map_id as i32,
                },
                BpfInstruction {
                    code: op::MOV_X,
                    regs: 0xa2,
                    off: 0,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ALU_ADD,
                    regs: 0x02,
                    off: 0,
                    imm: -4,
                },
                BpfInstruction {
                    code: op::MOV_X,
                    regs: 0xa3,
                    off: 0,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ALU_ADD,
                    regs: 0x03,
                    off: 0,
                    imm: -16,
                },
                BpfInstruction {
                    code: op::CALL,
                    regs: 0x00,
                    off: 0,
                    imm: helpers::MAP_UPDATE_ELEM,
                },
                BpfInstruction {
                    code: op::RET,
                    regs: 0x00,
                    off: 0,
                    imm: 0,
                },
            ];

            let mut vm = BpfVm::new();
            // Key was stored at R10-4 (ST_W regs=0x0a, off=-4); that is a real
            // pointer into vm.stack, valid for map.lookup after execute.
            let key_ptr = vm.registers[10].wrapping_sub(4);
            let res = vm.execute(&prog);

            if res == Ok(0) {
                if let Some(m) = BPF_MAPS.get(map_id) {
                    if let Ok(ptr) = m.lookup(key_ptr) {
                        unsafe { *(ptr as *const u64) == 1234 }
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        });

        test!("ebpf: stack and memory ops", {
            use crate::ebpf::vm::BpfVm;
            use crate::ebpf::{BpfInstruction, op};

            let prog = [
                BpfInstruction {
                    code: op::ST_W,
                    regs: 0x0A,
                    off: -4,
                    imm: 0xDEADBEEF_u32 as i32,
                },
                BpfInstruction {
                    code: op::LDX_W,
                    regs: 0xA0,
                    off: -4,
                    imm: 0,
                }, // dst=0, src=10
                BpfInstruction {
                    code: op::RET,
                    regs: 0x00,
                    off: 0,
                    imm: 0,
                },
            ];

            let mut vm = BpfVm::new();
            vm.execute(&prog) == Ok(0xDEADBEEF)
        });

        test!("ebpf: verifier rejects R10 writes, loops, pointer confusion", {
            use crate::ebpf::verifier::BpfVerifier;
            use crate::ebpf::{BpfInstruction, helpers, op};

            let mov_r10 = [
                BpfInstruction { code: op::MOV, regs: 0x0A, off: 0, imm: 0 },
                BpfInstruction { code: op::RET, regs: 0x00, off: 0, imm: 0 },
            ];
            let self_jump = [
                BpfInstruction { code: op::JMP_JA, regs: 0x00, off: -1, imm: 0 },
                BpfInstruction { code: op::RET, regs: 0x00, off: 0, imm: 0 },
            ];
            // MAP_LOOKUP dereferences R2; a scalar must not be accepted there.
            let scalar_key_ptr = [
                BpfInstruction { code: op::MOV, regs: 0x00, off: 0, imm: 0 },
                BpfInstruction { code: op::MOV, regs: 0x02, off: 0, imm: 0 },
                BpfInstruction { code: op::CALL, regs: 0x00, off: 0, imm: helpers::MAP_LOOKUP_ELEM },
                BpfInstruction { code: op::RET, regs: 0x00, off: 0, imm: 0 },
            ];
            // Derived frame pointer is a valid key pointer.
            let stack_key_ptr = [
                BpfInstruction { code: op::MOV, regs: 0x00, off: 0, imm: 0 },
                BpfInstruction { code: op::MOV_X, regs: 0xA2, off: 0, imm: 0 }, // r2 = r10
                BpfInstruction { code: op::ST_W, regs: 0x0A, off: -4, imm: 0 },
                BpfInstruction { code: op::CALL, regs: 0x00, off: 0, imm: helpers::MAP_LOOKUP_ELEM },
                BpfInstruction { code: op::RET, regs: 0x00, off: 0, imm: 0 },
            ];
            let valid = [
                BpfInstruction { code: op::MOV, regs: 0x00, off: 0, imm: 1 },
                BpfInstruction { code: op::RET, regs: 0x00, off: 0, imm: 0 },
            ];

            BpfVerifier::new(&mov_r10).verify().is_err()
                && BpfVerifier::new(&self_jump).verify().is_err()
                && BpfVerifier::new(&scalar_key_ptr).verify().is_err()
                && BpfVerifier::new(&stack_key_ptr).verify().is_ok()
                && BpfVerifier::new(&valid).verify().is_ok()
        });

        test!("ebpf: hash maps", {
            use crate::ebpf::map::{BPF_MAPS, BpfMap, BpfMapType};
            use crate::ebpf::vm::BpfVm;
            use crate::ebpf::{BpfInstruction, helpers, op};

            let map = BpfMap::new(BpfMapType::Hash, 8, 8, 5);
            let map_id = BPF_MAPS.register(map);

            let key: u64 = 0xAAAA_BBBB;
            let key_ptr = &key as *const _ as u64;

            let prog = [
                BpfInstruction {
                    code: op::ST_W,
                    regs: 0x0a,
                    off: -8,
                    imm: 0xAAAA_BBBBu32 as i32,
                },
                BpfInstruction {
                    code: op::ST_W,
                    regs: 0x0a,
                    off: -4,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ST_DW,
                    regs: 0x0a,
                    off: -16,
                    imm: 0x1111_2222,
                },
                BpfInstruction {
                    code: op::MOV,
                    regs: 0x01,
                    off: 0,
                    imm: map_id as i32,
                },
                BpfInstruction {
                    code: op::MOV_X,
                    regs: 0xa2,
                    off: 0,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ALU_ADD,
                    regs: 0x02,
                    off: 0,
                    imm: -8,
                },
                BpfInstruction {
                    code: op::MOV_X,
                    regs: 0xa3,
                    off: 0,
                    imm: 0,
                },
                BpfInstruction {
                    code: op::ALU_ADD,
                    regs: 0x03,
                    off: 0,
                    imm: -16,
                },
                BpfInstruction {
                    code: op::CALL,
                    regs: 0x00,
                    off: 0,
                    imm: helpers::MAP_UPDATE_ELEM,
                },
                BpfInstruction {
                    code: op::RET,
                    regs: 0x00,
                    off: 0,
                    imm: 0,
                },
            ];

            let mut vm = BpfVm::new();
            if vm.execute(&prog) != Ok(0) {
                false
            } else {
                if let Some(m) = BPF_MAPS.get(map_id) {
                    if let Ok(ptr) = m.lookup(key_ptr) {
                        unsafe { *(ptr as *const u64) == 0x1111_2222 }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        });
    }

    // ── Snapshot Persistence tests ───────────────────────────────────────────
    test!("[Path 1] snapshot: RAM serialization and restore", {
        use crate::process::snapshot::Snapshotable;

        let mut proc = Process::new(
            Pid(1234),
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7000),
        );
        proc.cpu_state.rax = 0xDEADBEEF;
        proc.cpu_state.rbx = 0x12345678;
        proc.brk = 0x5000_0000;

        let data = proc.snapshot();
        if data.is_empty() {
            false
        } else {
            let mut proc2 = Process::new(
                Pid(5678),
                AbiKind::ZiqaNative,
                VirtAddr::new(0),
                VirtAddr::new(0),
            );
            if !proc2.restore(&data) {
                false
            } else {
                proc2.cpu_state.rax == 0xDEADBEEF
                    && proc2.cpu_state.rbx == 0x12345678
                    && proc2.brk == 0x5000_0000
                    && proc2.abi == AbiKind::ZiqaNative
            }
        }
    });

    test!("[Path 1] snapshot: page content persistence", {
        use crate::memory::paging::MemoryRegionFlags;
        use crate::process::snapshot::Snapshotable;
        use crate::process::vma::Vma;

        let mut proc = Process::new(
            Pid(1234),
            AbiKind::ZiqaNative,
            VirtAddr::new(0x1000),
            VirtAddr::new(0x7000),
        );

        // 0x100_0000 sits inside the kernel image (linked at 0x100000, ~40MB
        // of .text/.rodata/.bss), which every cloned page table inherits —
        // map_to correctly reported PageAlreadyMapped. Use a VA above the
        // kernel image and outside every other test's scratch range.
        let vaddr = VirtAddr::new(0x4000_0000);
        let vma = Vma::new(vaddr, 4096, MemoryRegionFlags::read_write());
        proc.add_region(vma);

        let init_ok = if let Some(frame) = crate::memory::paging::create_process_page_table() {
            proc.page_table_frame = Some(frame);

            let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
            let fa = fa_guard.as_mut().unwrap();
            use x86_64::structures::paging::mapper::Translate;
            use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags};
            let page_frame = fa.allocate_frame().unwrap();
            drop(fa_guard);

            let po = crate::memory::paging::phys_offset();
            unsafe {
                let l4 = &mut *((po + frame.start_address().as_u64()).as_mut_ptr());
                let mut mapper = x86_64::structures::paging::OffsetPageTable::new(l4, po);
                let page = Page::containing_address(vaddr);
                let flags = PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE;
                let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
                let fa = fa_guard.as_mut().unwrap();
                let mapped = mapper.map_to(page, page_frame, flags, fa);
                if mapped.is_err() {
                    // Diagnostic: what does the cloned table already hold here?
                    let existing = mapper.translate_addr(page.start_address());
                    crate::println!(
                        "[TEST-DIAG] map_to failed at {:#x}: existing={:?}",
                        vaddr.as_u64(),
                        existing.map(|p| p.as_u64())
                    );
                }
                let _ = mapped.unwrap().flush();
            }

            let virt = po + page_frame.start_address().as_u64();
            unsafe {
                core::ptr::write(virt.as_mut_ptr::<u32>(), 0xABCD_EF01);
            }
            true
        } else {
            false
        };

        if !init_ok {
            false
        } else {
            let data = proc.snapshot();
            let mut proc2 = Process::new(
                Pid(5678),
                AbiKind::ZiqaNative,
                VirtAddr::new(0),
                VirtAddr::new(0),
            );
            if !proc2.restore(&data) {
                false
            } else {
                if proc2.vmas.len() != 1 || proc2.vmas[0].start != vaddr {
                    false
                } else {
                    if let Some(root) = proc2.page_table_frame {
                        let po = crate::memory::paging::phys_offset();
                        if let Some(f) = crate::memory::paging::get_phys_frame(root, vaddr) {
                            let val =
                                unsafe { *((po + f.start_address().as_u64()).as_ptr::<u32>()) };
                            val == 0xABCD_EF01
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            }
        }
    });

    test!(
        "[Path 2] userspace: capability-based I/O (libposix simulation)",
        {
            use crate::abi::syscall::{SyscallContext, nr};
            use crate::memory::paging::MemoryRegionFlags;
            use crate::process::vma::Vma;
            use core::sync::atomic::Ordering;
            use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags};

            // Use an actual user mapping, not kernel static/stack addresses. Usercopy
            // validates against the current process, not SyscallContext::process.
            x86_64::instructions::interrupts::without_interrupts(|| {
                let addr = VirtAddr::new(0x6000_0000_0000);
                let page = Page::containing_address(addr);
                let mut mapper = unsafe { crate::memory::paging::current_mapper() };
                let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
                let fa = match fa_guard.as_mut() {
                    Some(fa) => fa,
                    None => return false,
                };
                let frame = match fa.allocate_frame() {
                    Some(frame) => frame,
                    None => return false,
                };
                let flags = PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE;
                // SAFETY: this reserved test page is mapped only if vacant; its frame
                // remains allocated until the mapping is removed below.
                let mapped = unsafe { mapper.map_to(page, frame, flags, fa) };
                drop(fa_guard);
                match mapped {
                    Ok(flush) => flush.flush(),
                    Err(_) => {
                        // SAFETY: map_to failed, so this frame was not mapped.
                        unsafe { crate::memory::frame_allocator::deallocate_frame(frame) };
                        return false;
                    }
                }

                let path = b"pipe:test_cap";
                let data = b"cap-test";
                let backing = crate::memory::paging::phys_offset() + frame.start_address().as_u64();
                // SAFETY: frame is exclusively allocated above and accessed through
                // the kernel's physical-memory mapping, within this 4 KiB page.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        path.as_ptr(),
                        backing.as_mut_ptr::<u8>(),
                        path.len(),
                    );
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr(),
                        (backing + 32u64).as_mut_ptr::<u8>(),
                        data.len(),
                    );
                    core::ptr::write_bytes((backing + 64u64).as_mut_ptr::<u8>(), 0, data.len());
                }

                let mut proc = Process::new(
                    Pid(777),
                    AbiKind::ZiqaNative,
                    VirtAddr::new(0),
                    VirtAddr::new(0),
                );
                proc.add_region(Vma::new(addr, 4096, MemoryRegionFlags::read_write()));
                // cap_request now enforces the caller's File capability before
                // minting an fd token. Grant it explicitly, as a spawned
                // userland process would have.
                proc.capabilities.grant(
                    crate::capability::ResourceKind::File,
                    crate::capability::Permissions::read_write(),
                    0,
                    None,
                );
                let cpu = crate::arch::x86_64::per_cpu::current_cpu();
                let previous = cpu
                    .current_process_raw
                    .swap(&mut proc as *mut Process as u64, Ordering::Relaxed);
                let registry = crate::abi::AbiRegistry::new();
                let handler = crate::abi::handler::KernelSyscallHandler;
                let result = (|| -> bool {
                    let invalid = SyscallContext::new(
                        nr::ZIQA_CAP_REQUEST,
                        [1, u64::MAX, 1, 0, 0, 0],
                        &mut proc,
                    );
                    let mut invalid = invalid;
                    if crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut invalid)
                        .is_ok()
                    {
                        return false;
                    }
                    let mut request = SyscallContext::new(
                        nr::ZIQA_CAP_REQUEST,
                        [1, addr.as_u64(), path.len() as u64, 2, 0, 0], // O_RDWR
                        &mut proc,
                    );
                    let cap_id = match crate::abi::syscall::dispatch_syscall(
                        &registry,
                        &handler,
                        &mut request,
                    ) {
                        Ok(id)
                            if proc
                                .capabilities
                                .lookup(crate::capability::CapabilityId(id))
                                .is_some() =>
                        {
                            id
                        }
                        _ => return false,
                    };
                    let mut write = SyscallContext::new(
                        nr::ZIQA_CAP_WRITE,
                        [cap_id, addr.as_u64() + 32, data.len() as u64, 0, 0, 0],
                        &mut proc,
                    );
                    let wrote = matches!(crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut write), Ok(n) if n == data.len() as u64);
                    let mut read = SyscallContext::new(
                        nr::ZIQA_CAP_READ,
                        [cap_id, addr.as_u64() + 64, data.len() as u64, 0, 0, 0],
                        &mut proc,
                    );
                    let read_ok = wrote
                        && matches!(crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut read), Ok(n) if n == data.len() as u64);
                    // SAFETY: the initialized result remains inside the owned frame.
                    let bytes_ok = unsafe {
                        core::slice::from_raw_parts((backing + 64u64).as_ptr::<u8>(), data.len())
                    } == data;
                    let fd = proc
                        .capabilities
                        .lookup(crate::capability::CapabilityId(cap_id))
                        .unwrap()
                        .target;
                    let mut close =
                        SyscallContext::new(nr::ZIQA_CAP_CLOSE, [fd, 0, 0, 0, 0, 0], &mut proc);
                    let closed = matches!(
                        crate::abi::syscall::dispatch_syscall(&registry, &handler, &mut close),
                        Ok(0)
                    );
                    read_ok && bytes_ok && closed
                })();
                cpu.current_process_raw.store(previous, Ordering::Relaxed);
                match mapper.unmap(page) {
                    Ok((unmapped, flush)) => {
                        flush.flush();
                        // SAFETY: the test mapping was removed and is the frame's
                        // only non-physical-map reference.
                        unsafe { crate::memory::frame_allocator::deallocate_frame(unmapped) };
                        result
                    }
                    Err(_) => false,
                }
            })
        }
    );

    test!(
        "memory: compressed-fault restore keeps the page's own frame",
        {
            use crate::memory::compression::fault::COMPRESSED_BIT;
            use crate::memory::compression::{COMPRESSION_ENGINE, PAGE_STORE};
            use crate::memory::paging::{get_leaf_entry_mut_any, phys_offset};
            use x86_64::instructions::interrupts::without_interrupts;
            use x86_64::structures::idt::PageFaultErrorCode;
            use x86_64::structures::paging::PageTableFlags;

            without_interrupts(|| {
                // Scratch VA: candidates genuinely unmapped in the active
                // (kernel) page table, all below USER_ADDR_MAX which
                // handle_compressed_fault requires. The x86_64 mapper walk
                // resolves huge-page regions (the direct physical map), so a
                // candidate inside it is rejected instead of overwritten; the
                // "any" walker then confirms no leaf entry survives from an
                // earlier test.
                let va = {
                    use x86_64::structures::paging::Translate;
                    let mapper = unsafe { crate::memory::paging::current_mapper() };
                    [
                        0x7000_0000_0000u64,
                        0x6800_0000_0000u64,
                        0x5800_0000_0000u64,
                    ]
                    .iter()
                    .map(|a| VirtAddr::new(*a))
                    .find(|a| {
                        mapper.translate_addr(*a).is_none() && get_leaf_entry_mut_any(*a).is_none()
                    })
                };
                let va = match va {
                    Some(a) => a,
                    None => return false,
                };

                // Compressible content, whole-page checked: 4096 bytes of
                // repeating "ABC" (a kernel-stack array of that size would
                // overflow the test thread's stack).
                let mut init = alloc::vec![0u8; crate::memory::PAGE_SIZE];
                for (i, b) in init.iter_mut().enumerate() {
                    *b = b"ABC"[i % 3];
                }
                let flags = PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE;
                if !crate::memory::paging::demand_page_for_root(None, va, flags, Some(&init)) {
                    return false;
                }

                let entry = match get_leaf_entry_mut_any(va) {
                    Some(e) => e,
                    None => return false,
                };
                let own_frame = entry.addr();
                if own_frame.as_u64() == 0 {
                    return false;
                }

                // Mirror the production compress path: store the compressed
                // bytes, then tombstone the PTE (PRESENT cleared, frame address
                // kept, COMPRESSED_BIT set).
                let page = unsafe {
                    core::slice::from_raw_parts(
                        (phys_offset() + own_frame.as_u64()).as_ptr::<u8>(),
                        crate::memory::PAGE_SIZE,
                    )
                };
                let compressed = match COMPRESSION_ENGINE.compress(page) {
                    Some(c) => c,
                    None => return false,
                };
                let tier = crate::memory::compression::classifier::classify(page).recommended_tier;
                let space = crate::memory::compression::store::current_space();
                if !PAGE_STORE.store_in(space, va, &compressed, tier) {
                    return false;
                }
                let mut tomb = flags;
                tomb.remove(PageTableFlags::PRESENT);
                tomb.insert(COMPRESSED_BIT);
                entry.set_addr(own_frame, tomb);
                crate::memory::paging::smp_tlb_flush(va);

                // Drive the real handler (it ignores the error code).
                let handled = crate::memory::compression::fault::handle_compressed_fault(
                    va,
                    PageFaultErrorCode::empty(),
                );

                let restored = match get_leaf_entry_mut_any(va) {
                    Some(e) => e,
                    None => return false,
                };
                let pte_ok = handled
                    && restored.flags().contains(PageTableFlags::PRESENT)
                    && !restored.flags().contains(COMPRESSED_BIT)
                    && restored.addr() == own_frame; // the invariant this pins
                let content_ok = unsafe {
                    core::slice::from_raw_parts(
                        (phys_offset() + own_frame.as_u64()).as_ptr::<u8>(),
                        crate::memory::PAGE_SIZE,
                    ) == &init[..]
                };
                let slot_ok = !PAGE_STORE.is_compressed(va);

                // Teardown (pass or fail): drop any store slot the handler did
                // not release, unmap, and free the frame.
                PAGE_STORE.release_in(space, va);
                let unmap_ok = unsafe {
                    use x86_64::structures::paging::{Mapper, Page};
                    let mut mapper = crate::memory::paging::current_mapper();
                    match mapper.unmap(Page::containing_address(va)) {
                        Ok((unmapped, flush)) => {
                            flush.flush();
                            // SAFETY: the test mapping was removed and is the
                            // frame's only non-physical-map reference.
                            unsafe { crate::memory::frame_allocator::deallocate_frame(unmapped) };
                            unmapped.start_address() == own_frame
                        }
                        Err(_) => false,
                    }
                };

                pte_ok && content_ok && slot_ok && unmap_ok
            })
        }
    );

    // ── FAT32 persistence ──────────────────────────────────────────────────
    test!("fat32: cross-directory rename persists on disk", {
        #[cfg(not(feature = "fat32"))]
        {
            true
        }
        #[cfg(feature = "fat32")]
        {
            use crate::fs::fat32;
            if fat32::FAT32.lock().is_some() {
                let mut ok = fat32::mkdir_on_disk("/fat/zzmvdir").is_ok();
                ok = ok && fat32::create_file_on_disk("/fat/zzmv1.txt").is_ok();
                ok = ok
                    && fat32::rename_on_disk("/fat/zzmv1.txt", "/fat/zzmvdir/zzmv1.txt").is_ok();
                // Source path must be gone on disk (renaming it again fails).
                ok = ok && fat32::rename_on_disk("/fat/zzmv1.txt", "/fat/zzmv2.txt").is_err();
                ok = ok && fat32::unlink_on_disk("/fat/zzmvdir/zzmv1.txt").is_ok();
                ok = ok && fat32::rmdir_on_disk("/fat/zzmvdir").is_ok();
                ok
            } else {
                true // no FAT disk in this boot config; nothing to persist to
            }
        }
    });

    println!(
        "[TEST] Fixed results: {}/{} passed",
        passed,
        passed + failed
    );
    (passed, failed)
}
