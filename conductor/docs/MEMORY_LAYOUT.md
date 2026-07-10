# Memory Layout & Privilege Transitions

This document specifies the virtual and physical memory layout of the ZiqaKernel, detailing the 4-level paging structure and stack transitions during privilege ring context switches (Ring 3 to Ring 0).

## 1. Virtual Address Space Layout

ZiqaKernel splits the 64-bit virtual address space into Low Half (User Space) and High Half (Kernel Space):

```text
+------------------------------------+ 0xFFFF_FFFF_FFFF_FFFF
|                                    |
|          Kernel Stack / Heap       |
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
|         User Stack & Heap          |
|                                    |
+------------------------------------+
|       User Program Segments        |
|          (text, rodata)            |
|                                    |
+------------------------------------+ 0x0000_0000_0000_0000
```

* **Physical Memory Mapping**: The bootloader maps all physical memory starting at `physical_memory_offset`. Any physical address `P` can be accessed virtually at `physical_memory_offset + P`.
* **Kernel Heap**: Initialized in `src/memory/heap.rs` with a custom allocator size (typically 8 MiB) mapped in the kernel virtual memory range.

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
