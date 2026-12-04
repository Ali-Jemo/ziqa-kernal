# Physical Memory Management & RMM Frame Allocator

This document details the physical memory frame allocation architecture of the ZiqaKernel, including the bootloader handoff memory map parsing and the integration of the Redox Memory Manager (`rmm`).

## 1. Bootloader Handoff & Memory Map Parsing

At startup, the bootloader passes control to the kernel entry point (`_start`) with a pointer to the `BootInfo` structure containing the system memory map.

The kernel's physical frame allocation logic initializes itself in `src/memory/frame_allocator.rs` through `rmm_init_from_bootinfo(boot_info)`:

1. **Memory Map Scan**: The kernel loops through all memory regions in the bootloader's memory map:
   ```rust
   for region in boot_info.memory_map.iter() {
       if region.region_type == MemoryRegionType::Usable {
           // Capture base address and size
       }
   }
   ```
2. **Buffer Allocation**: Usable regions are collected into a static physical `MemoryArea` array (max 32 entries).
3. **Bump Allocator Stage**: A temporary `BumpAllocator` is created on top of these usable regions to bootstrap memory.

## 2. Buddy Allocator Initialization (`rmm`)

Once the temporary bump allocator is live:

1. **Buddy Allocation Setup**: The kernel instantiates a buddy allocator (`BuddyAllocator`) using the temporary bump allocator.
2. **Global Registration**: The initialized buddy allocator is stored in a thread-safe global `RMM_ALLOC` static mutex:
   ```rust
   static RMM_ALLOC: IrqMutex<Option<rmm::BuddyAllocator<rmm::x86_64::X8664Arch>>> = IrqMutex::new(None);
   ```

All subsequent dynamic page frame allocations utilize the buddy allocator for optimal physical page distribution.

## 3. FrameAllocator Trait Integration

The kernel implements the standard `x86_64` crate's `FrameAllocator<Size4KiB>` trait for `BootInfoFrameAllocator` to hook into page table mapping routines:

```rust
unsafe impl FrameAllocator<Size4KiB> for BootInfoFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let phys = RMM_ALLOC.lock().as_mut()?.allocate(rmm::FrameCount::new(1))?;
        Some(PhysFrame::containing_address(PhysAddr::new(phys.data() as u64)))
    }
}
```

* **Allocation**: Locks `RMM_ALLOC`, allocates a single 4 KiB frame from the RMM buddy allocator, and returns the physical address as a `PhysFrame`.
* **Verification**: Memory allocations can be debugged and verified by observing logs printed to the serial interface (`[RMM] Usable areas count: ...`).
