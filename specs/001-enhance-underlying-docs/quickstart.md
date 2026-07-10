# Quickstart & Validation Guide

This guide details the verification steps to validate the underlying documentation changes.

## Prerequisites

- Active Rust nightly toolchain.
- Zig compiler (optional, needed to verify Zig FFI blitter changes).

## 1. Documentation File Existence Verification

Verify that all target documentation files exist in the repository:

```bash
ls -la conductor/docs/ARCHITECTURE_TARGET.md
ls -la conductor/docs/COMPOSITOR_IPC.md
ls -la docs/SecurityDevelopmentWorkflow.md
```

## 2. FFI & Structure Consistency Check

To verify that the documented GDT, IDT, and Zig FFI contracts match the active kernel source, run a dry-run compile of the kernel:

```bash
cargo check --target x86_64-unknown-none.json
```

If the `zig-hotpaths` feature is enabled:

```bash
cargo check --features zig-hotpaths --target x86_64-unknown-none.json
```

## 3. Link and Format Validation

Compile/render the docs locally using any markdown linters or simple link checks:

```bash
# Check for broken links (if a link checker is installed)
# npx markdown-link-check conductor/docs/*.md docs/*.md
```
