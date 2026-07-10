# Feature Specification: Enhance Underlying Docs

**Feature Branch**: `001-enhance-underlying-docs`

**Created**: 2026-07-05

**Status**: Draft

**Input**: User description: "enhance the under doc of the system"

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Kernel Architecture and Memory Layout Reference (Priority: P1)

Developers need a clear representation of memory maps, paging, global descriptor table (GDT), interrupt descriptor table (IDT), and transition stacks to debug memory access issues or add kernel-level features.

**Why this priority**: Crucial for developers to safely write kernel-space code without causing page faults or memory corruption.

**Independent Test**: Verification of markdown accuracy by comparing documented memory maps and structures with kernel source code definitions (`src/memory/`, `src/arch/x86_64/`).

**Acceptance Scenarios**:

1. **Given** developer looking for GDT memory layout, **When** searching the documentation, **Then** they find a complete diagram and breakdown of segment selectors and privilege ring levels.
2. **Given** developer debugging page faults, **When** examining memory maps, **Then** they find detailed page table structures and kernel vs user space virtual memory split.

---

### User Story 2 - Rust-Zig FFI Blitter Reference (Priority: P1)

Developers modifying the GUI/compositor need to understand the FFI boundary between Zig blitter code and Rust kernel/GUI services.

**Why this priority**: GUI changes happen across both language boundaries; undocumented FFI targets increase risk of undefined behavior and blitter freezes.

**Independent Test**: Code verification against FFI declarations in `build.zig`, FFI signatures in `gui/`, and blitter integration in `src/`.

**Acceptance Scenarios**:

1. **Given** developer adding support for new graphics format, **When** reading FFI docs, **Then** they find mapping details for shared memory frames and blitter call graphs.

---

### User Story 3 - Physical Frame Allocator and Boot Handoff (Priority: P2)

Developers need documentation on the physical frame allocator (RMM) integration and bootloader handoff structure.

**Why this priority**: Important for diagnostic verification during low-level memory allocation debug sessions.

**Independent Test**: Match documented frame manager API calls with `third_party/rmm/` and `src/memory/frame.rs` implementations.

**Acceptance Scenarios**:

1. **Given** developer debugging low-memory allocator failure, **When** tracing allocator initialization, **Then** they find detailed frame allocation flow and RMM interaction specs.

---

### Edge Cases

- Documenting outdated specifications: If the source code changes, docs must still accurately map to current stable structs.
- Divergent multi-arch documentation: As kernel supports x86_64, aarch64, and riscv64, architecture-specific pages must clearly state target architecture boundaries.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Documentation MUST detail GDT, IDT, and Interrupt routing configuration.
- **FR-002**: Documentation MUST describe memory page layout and stack layout during user/kernel transitions.
- **FR-003**: Documentation MUST document Zig FFI rendering blitter APIs.
- **FR-004**: Documentation MUST define the Redox-style scheme interface API (`open`/`read`/`write`/`close` equivalent trait methods in the kernel).
- **FR-005**: Documentation MUST explain physical memory allocator (RMM) integration.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Developers can locate detailed structural layouts of all key kernel subsystems in under 30 seconds.
- **SC-002**: FFI blitter boundary is documented with precise struct mappings, reducing FFI-related memory safety issues during updates.
- **SC-003**: All documented memory offsets and transition states are verified against the active source code, ensuring 100% accuracy.

## Assumptions

- Documentation target is Markdown files under `conductor/docs/` and `docs/`.
- No code changes are required, only documentation updates.
- Standard Markdown parser handles rendering of visual diagrams (Mermaid or ASCII tables).
