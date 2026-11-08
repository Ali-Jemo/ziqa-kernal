/// Supplementary kernel tests for fixed and new subsystems.
use crate::println;
use crate::process::{AbiKind, Pid, Process};
use x86_64::VirtAddr;

pub fn run_all() {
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

        let vaddr = VirtAddr::new(0x100_0000);
        let vma = Vma::new(vaddr, 4096, MemoryRegionFlags::read_write());
        proc.add_region(vma);

        let init_ok = if let Some(frame) = crate::memory::paging::create_process_page_table() {
            proc.page_table_frame = Some(frame);

            let mut fa_guard = crate::memory::FRAME_ALLOCATOR.lock();
            let fa = fa_guard.as_mut().unwrap();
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
                let _ = mapper.map_to(page, page_frame, flags, fa).unwrap().flush();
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
                        [1, addr.as_u64(), path.len() as u64, 0, 0, 0],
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

    println!(
        "[TEST] Fixed results: {}/{} passed",
        passed,
        passed + failed
    );
}
