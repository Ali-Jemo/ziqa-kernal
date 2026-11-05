# YOU OS / ZiqaKernel Agent Rules

This repository is a Rust `no_std` operating system kernel project.

For any kernel, GUI, scheduler, ELF, IPC, syscall, framebuffer, boot, QEMU, serial-log, or userspace task:

1. Use the `you-os-kernel-accelerator` skill when available.
2. Use Ponytail policy: smallest safe change only.
3. Do not patch before reading the exact file.
4. Do not guess file contents.
5. Search error memory before debugging if available.
6. Use Graphify/GitNexus for relationships or impact analysis when unclear.
7. Prefer serial logs over visual guessing.
8. Do not treat GUI freeze as kernel freeze without timer/PID evidence.
9. Do not touch unrelated subsystems.
10. After a successful fix, record the incident.

Default verification style:

- Use the smallest relevant check.
- Prefer diagnostic mode before full boot.
- Report exact files changed.

<!-- gitnexus:start -->
# GitNexus — Code Intelligence

This project is indexed by GitNexus as **ziqa-kernal** (8761 symbols, 22379 relationships, 441 execution flows).

> Index stale? Run `node .gitnexus/run.cjs analyze --index-only` from the project root — it auto-selects an available runner. No `.gitnexus/run.cjs` yet? Bootstrap with `npx`, `bunx`, or `pnpm dlx` — e.g. `bunx gitnexus@latest analyze` (npm 11 npx crash; #1939).

## Always Do

- **MUST run impact before editing.** Use `impact({target: "symbolName", direction: "upstream"})` or `node .gitnexus/run.cjs impact "symbolName" --direction upstream --repo .`; report callers, processes, and risk. Never substitute grep for graph analysis.
- **MUST analyze graph changes before committing.** Use `detect_changes({scope: "all"})` (MCP) or `node .gitnexus/run.cjs detect-changes --scope all --repo .` (CLI fallback). `partial: true` or `truncated: true` is not a clean check — a zero means unseen, not unaffected; re-run it. For regression review: `detect_changes({scope: "compare", base_ref: "main"})` or `node .gitnexus/run.cjs detect-changes --scope compare --base-ref "main" --repo .`.
- MUST warn on HIGH/CRITICAL `risk` pre-edit; never use `riskSharedAxes` to waive a HIGH/CRITICAL `risk` warning. Compare File/symbol: MCP File omits axes; Graph-RAG expands File.
- **MUST treat `risk: UNKNOWN` as unresolved, not as low.** An empty caller set is not evidence the symbol is unused — it can also mean the callers are not resolvable by the index (plain-object property access, dynamic dispatch, cross-language calls). `impact` pairs `UNKNOWN` with a `riskNote` saying so. Confirm with a text search before treating the symbol as safe to change or delete; do not proceed on the strength of a zero.
- **MUST use `query({search_query: "concept"})` for concepts/flows, `context({name: "symbolName"})` for a named symbol, or `impact` for blast radius, on read-only callers, dependencies, imports, or execution flow.** Graph first; text search only for empty/`UNKNOWN`/literals.
- For security review, `explain({target: "fileOrSymbol"})` lists taint findings (source→sink flows; needs `analyze --pdg`).

## Never Do

- NEVER edit a function, class, or method before MCP/CLI impact analysis.
- NEVER ignore HIGH or CRITICAL risk warnings from impact analysis, and never read `UNKNOWN` as an all-clear — it means the walk could not answer, which is the one verdict that requires confirming by other means.
- NEVER rename symbols with find-and-replace — use `rename` which understands the call graph.
- NEVER commit before MCP/CLI graph change analysis.

## Resources

| Resource | Use for |
| --- | --- |
| `gitnexus://repo/ziqa-kernal/context` | Codebase overview, check index freshness |
| `gitnexus://repo/ziqa-kernal/clusters` | All functional areas |
| `gitnexus://repo/ziqa-kernal/processes` | All execution flows |
| `gitnexus://repo/ziqa-kernal/process/{name}` | Step-by-step execution trace |

## CLI

| Task | Read this skill file |
| --- | --- |
| Understand architecture / "How does X work?" | `.claude/skills/gitnexus-exploring/SKILL.md` |
| Blast radius / "What breaks if I change X?" | `.claude/skills/gitnexus-impact-analysis/SKILL.md` |
| Trace bugs / "Why is X failing?" | `.claude/skills/gitnexus-debugging/SKILL.md` |
| Rename / extract / split / refactor | `.claude/skills/gitnexus-refactoring/SKILL.md` |
| Tools, resources, schema reference | `.claude/skills/gitnexus-guide/SKILL.md` |
| Index, status, clean, wiki CLI commands | `.claude/skills/gitnexus-cli/SKILL.md` |

<!-- gitnexus:end -->

## graphify

This project has a knowledge graph at `graphify-out/` with god nodes, community structure, and cross-file relationships.

Rules:

- For codebase questions, first run `graphify query "<question>"` when `graphify-out/graph.json` exists.
- Use `graphify path "<A>" "<B>"` for relationships and `graphify explain "<concept>"` for focused concepts.
- Dirty `graphify-out/` files are expected after hooks or incremental updates; dirty graph files are not a reason to skip graphify.
- If `graphify-out/wiki/index.md` exists, use it for broad navigation instead of raw source browsing.
- Read `graphify-out/GRAPH_REPORT.md` only for broad architecture review or when query/path/explain do not surface enough context.
- After modifying code, run `graphify update .` to keep the graph current.

## Project Overview

ZiqaKernel is an experimental OS kernel for x86_64 (with aarch64/riscv64/i686 support) written in Rust nightly with Zig hotpath FFI components.

Features include:

- Pluggable ABI architecture (Linux ELF, Redox ELF, WASM)
- Capability-based security
- Redox-inspired scheme resource system (`tcp://`, `pipe://`, etc.)
- CFS-style DWRR scheduler
- IPC via fixed-size ring-buffer channels + shared memory
- Hierarchical VFS with mount points
- smoltcp-based networking
- PCI device manager with VirtIO/ATA/NVMe drivers
- LZ4 memory compression tiered swap
- Verified eBPF VM
- Graphical compositor with SHM-backed surfaces

Boot flow:

```text
bootloader → _start (linker.ld) → kernel_main (main.rs) → init.rs → shell
                          ↓
                abi::plugin::handle_syscall ← userspace
                          ↓
                process scheduler ↔ VFS ↔ drivers
```

## Key Directories

|Directory|Purpose|
|---|---|
|`src/`|Kernel source (Rust)|
|`src/arch/x86_64/`|x86_64-specific code|
|`src/drivers/`|Hardware drivers|
|`src/fs/`|Filesystems|
|`src/memory/`|Memory management|
|`src/process/`|Process/thread management|
|`src/scheme/`|URL-based resource schemes|
|`gui/`|Orbital compositor (Zig)|
|`userspace/`|Userspace test binaries|
|`third_party/rmm/`|Frame allocator library|

## Development Commands

```bash
cargo build
cargo build --features fast-dev
cargo build --release
make run
make run-gui
make boot
make test
make fast
cargo build --features zig-hotpaths
```

## Cargo Features

- `skip-self-tests`
- `orbital`
- `net`
- `wasm`
- `perf-benchmarks`
- `userspace-drivers-test`

## Testing & QA

```bash
cargo test
make run
make userspace-test
```

Test files:

- `src/tests.rs` — main self-test runner
- `src/tests_fix.rs` — eBPF, snapshot tests
- `src/tests_net.rs` — network tests

## Code Conventions

- Entry point: `src/main.rs` → `init()` → `shell::start()`
- Error handling: `Result<T, Error>` with module-local `Error` enums
- Async: no async/await; cooperative multitasking via scheduler
- FFI: Zig hotpaths in `build.rs` (`blitter`, `kernel_ops`)
- Testing: boot-time tests via `test!()` macro, unit tests via `#[cfg(test)]`
