# Implementation Plan: Enhance Underlying Docs

**Branch**: `001-enhance-underlying-docs` | **Date**: 2026-07-05 | **Spec**: `/specs/001-enhance-underlying-docs/spec.md`

**Input**: Feature specification from `/specs/001-enhance-underlying-docs/spec.md`

## Summary

Enhance underlying bare-metal documentation of the ZiqaKernel system. This includes detailed specifications of memory layouts (GDT, IDT, page tables, stacks), Rust-Zig FFI blitter interface, physical frame allocator (RMM) integration, and the Redox-style VFS scheme interface.

## Technical Context

**Language/Version**: Rust nightly (defined in `rust-toolchain.toml`), Zig 0.11+ (defined in `build.zig`)

**Primary Dependencies**: None (bare-metal environment, self-contained dependencies like smoltcp, rmm)

**Storage**: Filesystem (VFS mounting, memory-backed schemes)

**Testing**: Diagnostic boot tests (`cargo test`, `make test`, `make userspace-test`)

**Target Platform**: bare-metal x86_64 (primary), aarch64, riscv64

**Project Type**: Operating System Kernel

**Performance Goals**: N/A (Documentation only)

**Constraints**: Strict FFI memory-safety constraints between Rust and Zig blitter code; RMM page boundaries

**Scale/Scope**: System documentation under `conductor/docs/` and `docs/`

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

- **Test-First**: Passed (verification is documentation sanity check against active code).
- **Simplicity**: Passed (direct markdown documents with no added toolchain complexity).
- **FFI boundary safety**: Passed (exact struct mappings will be documented).

## Project Structure

### Documentation (this feature)

```text
specs/001-enhance-underlying-docs/
├── plan.md              # This file
├── research.md          # Phase 0 output
├── data-model.md        # Phase 1 output
├── quickstart.md        # Phase 1 output
└── contracts/           # Phase 1 output
```

### Source Code (repository root)

This documentation feature focuses on documenting existing structures across:

```text
src/
├── arch/x86_64/         # GDT, IDT, paging, context-switching
├── memory/              # physical frame allocator, heap, paging
└── scheme/              # Redox-style VFS scheme interface

gui/                     # Zig blitter source code
conductor/docs/          # Target documentation files
```

**Structure Decision**: No source code files will be modified. Documentation artifacts will be added to `conductor/docs/` and referenced from `docs/`.

## Complexity Tracking

No violations.
