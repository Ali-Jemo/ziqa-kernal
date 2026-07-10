# Tasks: Enhance Underlying Docs

**Input**: Design documents from `/specs/001-enhance-underlying-docs/`

**Prerequisites**: plan.md (required), spec.md (required for user stories), research.md, data-model.md, contracts/

**Tests**: None requested.

**Organization**: Tasks are grouped by user story to enable independent implementation and testing of each story.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependencies)
- **[Story]**: Which user story this task belongs to (e.g., US1, US2, US3)
- Include exact file paths in descriptions

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Project initialization and basic structure

- [X] T001 Initialize documentation spec directories and files
- [X] T002 Setup documentation index table of contents in docs/index.md

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Core infrastructure that MUST be complete before ANY user story can be implemented

- [X] T003 Research and map out physical memory addresses and interrupt vectors from source code to ensure exact documentation

**Checkpoint**: Foundation ready - user story implementation can now begin in parallel

---

## Phase 3: User Story 1 - Kernel Architecture and Memory Layout Reference (Priority: P1) 🎯 MVP

**Goal**: Document memory maps, GDT, IDT, and paging structures.

**Independent Test**: Verify document accuracy against `src/memory/` and `src/arch/x86_64/` source code.

### Implementation for User Story 1

- [X] T004 [US1] Document GDT, IDT, and Interrupt routing configuration in conductor/docs/ARCHITECTURE_TARGET.md
- [X] T005 [P] [US1] Create a memory layout diagram explaining page table levels and user/kernel stacks in conductor/docs/MEMORY_LAYOUT.md

**Checkpoint**: User Story 1 completed and verified.

---

## Phase 4: User Story 2 - Rust-Zig FFI Blitter Reference (Priority: P1)

**Goal**: Document the Zig blitter FFI boundary and blitter composition.

**Independent Test**: Verify FFI signatures against `src/zig_ffi.rs` and `src/zig/blitter.zig`.

### Implementation for User Story 2

- [X] T006 [P] [US2] Document all blitter FFI signatures and shared memory parameters in conductor/docs/ZIG_BLITTER_FFI.md
- [X] T007 [US2] Document compositor IPC interface and blitter call graphs in conductor/docs/COMPOSITOR_IPC.md

**Checkpoint**: User Story 2 completed and verified.

---

## Phase 5: User Story 3 - Physical Frame Allocator and Boot Handoff (Priority: P2)

**Goal**: Document RMM integration and bootloader memory handoff.

**Independent Test**: Verify allocator APIs against `src/memory/frame_allocator.rs` and `third_party/rmm/`.

### Implementation for User Story 3

- [X] T008 [US3] Document RMM Buddy Allocator setup, memory regions parsing, and bootloader handoff protocol in docs/PHYSICAL_MEMORY.md

**Checkpoint**: All user stories completed.

---

## Phase 6: Polish & Cross-Cutting Concerns

**Purpose**: Improvements that affect multiple user stories

- [X] T009 [P] Update main README.md and documentation index to link all newly generated system docs
- [X] T010 Validate all documentation formatting and hyperlinks via markdown validation tools

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (Phase 1)**: No dependencies
- **Foundational (Phase 2)**: Depends on Setup
- **User Stories (Phase 3+)**: All depend on Foundational (Phase 2)
- **Polish (Phase 6)**: Depends on all user stories being complete

### Parallel Opportunities

- T005 (US1) and T006 (US2) can run in parallel.
- Once Phase 2 completes, US1, US2, and US3 documentation phases can be drafted in parallel.

---

## Implementation Strategy

### MVP First (User Story 1 Only)

1. Complete Setup and Foundational phases.
2. Complete User Story 1.
3. Validate GDT/IDT/Paging documentation.
