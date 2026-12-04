# ZiqaKernel Documentation Index

Welcome to the ZiqaKernel architecture and developer documentation.

## Core System Architecture & Setup
- [Project overview and quickstart](../README.md) - Feature selection, prerequisites, and limitations.
- [Build configuration](../BUILD_OPTIMIZATION.md) - Current Cargo profiles and target-specific commands.
- `docs/TESTING.md` (when present) - Boot tests, userspace probes, and experimental test tooling.
- [Build Configuration & Targets](../conductor/docs/ARCHITECTURE_TARGET.md) - Details target JSON, linker scripts, and bootimage configuration.
- [Memory Layout & Transitions](../conductor/docs/MEMORY_LAYOUT.md) - Maps physical and virtual layouts, page tables, and privilege stacks.
- [Physical Memory Management](PHYSICAL_MEMORY.md) - Documents Redox Memory Manager (RMM) integration and boot handoff.

## Graphics & FFI Interfaces
- [Rust-Zig FFI Blitter Boundary](../conductor/docs/ZIG_BLITTER_FFI.md) - Specifies the FFI function signatures and memory contracts for Zig blitter.
- [Graphical Compositor & IPC](../conductor/docs/COMPOSITOR_IPC.md) - Details compositor IPC protocol and graphic presentation flow.

## Project Management & Workflows
- [Implementation Roadmap](../conductor/docs/IMPLEMENTATION_ROADMAP.md) - Status of kernel subsystems.
- [Security Development Workflow](SecurityDevelopmentWorkflow.md) - Security guidelines and code audits.
- [Changelog](../conductor/docs/CHANGELOG.md) - Version history and updates.
