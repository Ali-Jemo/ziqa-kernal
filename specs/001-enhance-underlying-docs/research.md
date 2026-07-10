# Research: Underlying Subsystems Architecture

This research document details the architectural choices, structures, and files for the key underlying components of the ZiqaKernel.

## 1. Global Descriptor Table (GDT) & Interrupt Descriptor Table (IDT)

- **Decision**: Define a single GDT structure with segment selectors for kernel code, kernel data, user code, user data, and a Task State Segment (TSS). Use the standard `x86_64` crate abstractions to load and configure the table. Define the IDT to handle CPU exceptions (page faults, double faults, stack segment faults) and hardware interrupts (Timer, Keyboard, Mouse, ATA, IPIs).
- **Rationale**: 
  - TSS is required to switch privilege stacks on interrupts/exceptions (specifically using the `DOUBLE_FAULT_IST_INDEX` stack to handle double faults safely).
  - The Kernel Data segment is explicitly set to UserSegment flags required by the `STAR` MSR for `syscall`/`sysret` operations, as STAR expects user stack segment = kernel CS + 8.
  - PIC offsets are mapped to 32 (IRQ 0-7) and 40 (IRQ 8-15) to avoid collision with CPU exceptions (0-31).
- **Alternatives Considered**: 
  - Dynamic GDT per CPU: Rejected for simplicity; static lazy-static GDT with a TSS stack mutation hook (`set_tss_stack`) is sufficient for multi-core thread scheduling.
  - APIC-only interrupts: The kernel uses APIC interrupts when `LAPIC_VADDR` is set, falling back to 8259 PIC if uninitialized.

## 2. Rust-Zig FFI Blitter Boundary

- **Decision**: Use a statically linked library `blitter` (and `kernelops`) compiled from Zig code to handle performance-critical framebuffer and memory algorithms. These are called via `extern "C"` declarations in `src/zig_ffi.rs`.
- **Rationale**: 
  - Zig provides high-performance vector/SIMD compilation optimization without memory overhead or runtime libraries (compiled freestanding-none).
  - All blitter operations work directly on raw byte pointers `[*]u8` / `*mut u8` representing the linear framebuffer memory layout (XRGB8888, 4 bytes/pixel, pitch in bytes).
- **Alternatives Considered**: 
  - Native Rust blitter implementation: Zig is preferred for hotpaths because it supports easy freestanding cross-compilation with excellent vectorization out of the box, integrated into the build pipeline via `build.zig`.

## 3. Physical Memory Allocator (RMM)

- **Decision**: Integrate the Redox Memory Manager (`rmm`) `BuddyAllocator` to manage physical page frames.
- **Rationale**:
  - The kernel parses the bootloader's memory map for `Usable` regions, creates physical `MemoryArea` descriptors, and initializes the RMM buddy allocator with a temporary `BumpAllocator`.
  - Frame mapping and allocation are performed through the thread-safe `RMM_ALLOC` mutex.
- **Alternatives Considered**: 
  - Custom Buddy Allocator: Rejected; reusing `rmm` saves development time and ensures a validated implementation from a mature project.

## 4. Redox-inspired VFS Scheme Interface

- **Decision**: Implement a trait `Scheme` containing standard POSIX-like operations (`open`, `read`, `write`, `close`, `fevent`) mapped to resource URLs (e.g. `debug://`, `pipe://`, `irq://`).
- **Rationale**: 
  - A scheme-based VFS allows unified resource management where files, pipes, processes, and drivers share a single, elegant abstraction.
  - Global `SCHEME_REGISTRY` mapping manages names to `Box<dyn Scheme>` objects.
- **Alternatives Considered**: 
  - Unix-like inode/vnode file system: Too heavy for an experimental microkernel-like OS; scheme namespace mappings are simpler and highly flexible.
