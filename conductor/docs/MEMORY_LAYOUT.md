# Memory Layout & Privilege Transitions

This document specifies the virtual and physical memory layout of the ZiqaKernel, detailing the 4-level paging structure and stack transitions during privilege ring context switches (Ring 3 to Ring 0).

## 1. Virtual Address Space Layout

ZiqaKernel splits the 64-bit virtual address space into Low Half (User Space) and High Half (Kernel Space):

```text
+------------------------------------+ 0xFFFF_FFFF_FFFF_FFFF
|                                    |
|          Kernel mappings           |
|                                    |
+------------------------------------+
|                                    |
|      Physical Memory Mapping       |
| (base: BootInfo.phys_mem_offset)   |
|                                    |
+------------------------------------+ 0xFFFF_8000_0000_0000 (Kernel Space Start)
:                                    :
:           Unmapped Gap             :
:                                    :
+------------------------------------+ 0x0000_7FFF_FFFF_FFFF (User Space End)
|                                    |
+------------------------------------+ 0x0000_4444_5554_0000  kernel heap end
|   Kernel heap: 128 MiB @           |
|   0x0000_4444_4444_0000            |
|   (inside the canonical user       |
|    half — see hazard note below)   |
+------------------------------------+
|   SHM slots: 16 MiB stride         |
|   base 0x0000_0000_8000_0000       |
+------------------------------------+
|       User Stack & Heap            |
|                                    |
+------------------------------------+
|       User Program Segments        |
|          (text, rodata)            |
|                                    |
+------------------------------------+ 0x0000_0000_0000_0000
```

* **Physical Memory Mapping**: The bootloader maps all physical memory starting at `physical_memory_offset`. Any physical address `P` can be accessed virtually at `physical_memory_offset + P`.
* **Kernel Heap**: 128 MiB (`HEAP_START = 0x4444_4444_0000`, `HEAP_SIZE` in `src/memory/heap.rs`), backed by the frame allocator — **not** a fixed 8 MiB region.
* **SHM**: `ipc::shm` computes each region's base from `SHM_BASE = 0x8000_0000` and a 16 MiB stride; a region is at most 16 MiB. Attach maps frames after owner/capability checks. This layout does not establish a 32-slot limit.

### Low-half kernel heap

The exclusive `USER_ADDR_MAX` is `0x0000_8000_0000_0000`; the kernel heap at `0x4444_4444_0000` is inside that canonical half. The current Linux `sys_mmap` explicitly rejects any range overlapping the heap, including `MAP_FIXED` (`src/abi/linux/mod.rs`). The ELF loader also checks overlap. This targeted guard does not by itself prove overall address-space isolation.

### Paging model notes

- Each process gets its own L4 (`create_process_page_table`), cloned via `clone_user_table_tree` (`src/memory/paging.rs`), which **deep-copies all four levels** including kernel-half subtrees — there is no phys/virt split in the clone.
- Page faults demand-populate VMA-covered not-present pages; `verify_user_region` (`src/memory/mod.rs`) checks VMA containment only, not page-table presence.
- Kernel `.text` sits at `0x100000` (per `linker.ld`), also below `USER_ADDR_MAX`.

## 2. Four-Level Paging (x86_64)

The kernel uses 4-level paging to translate virtual addresses to physical frames. The translation flow through page tables is managed by `x86_64::structures::paging`:

```text
VirtAddr
 [47..39] --> PML4 (Page Map Level 4) Entry --> physical frame of PDPT
 [38..30] --> PDPT (Page Directory Pointer Table) Entry --> physical frame of PDT
 [29..21] --> PDT (Page Directory Table) Entry --> physical frame of PT
 [20..12] --> PT (Page Table) Entry --> Page Frame Address
 [11..0]  --> Offset in physical 4 KiB frame
```

Each page table entry is a 64-bit descriptor detailing the target physical address and access flags (e.g. `PRESENT`, `WRITABLE`, `USER_ACCESSIBLE`, `NO_EXECUTE`).

## 3. Stacks & Privilege Transitions (Ring 3 <-> Ring 0)

When executing in user space (Ring 3), the CPU executes with privilege level 3 and uses the user stack. On an interrupt, exception, or syscall, the privilege level elevates to Ring 0:

```text
      Userspace (Ring 3)              Kernel (Ring 0)
    +--------------------+          +--------------------+
    |                    |          |                    |
    |  User Stack (RSP)  |          | Kernel Stack (RSP) |
    |                    |          |                    |
    +--------------------+          +--------------------+
              |                               ^
              | Interrupt / Exception / Syscall|
              +-------------------------------+
                     (TSS RSP0 Switch)
```

1. **Stack Switching**:
   - On an exception/interrupt gate transition, the CPU reads the Task State Segment (TSS) structure for `RSP0` (the kernel stack pointer configured for the current thread/CPU).
   - The CPU automatically pushes the old `SS`, `RSP`, `RFLAGS`, `CS`, and `RIP` onto the new `RSP0` stack, preserving the user state for resumption.
2. **Double Fault Stack (IST)**:
   - Double faults use the Interrupt Stack Table (IST) index `DOUBLE_FAULT_IST_INDEX = 0` configured in `src/arch/x86_64/gdt.rs`.
   - This bypasses the default stack swap logic to switch to a dedicated stack, ensuring the exception handler can execute even if the kernel stack has overflowed.
