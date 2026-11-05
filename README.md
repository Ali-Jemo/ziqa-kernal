# ZiqaKernel

An experimental bare-metal operating-system kernel for `x86_64` written in Rust and Zig.

> [!WARNING]
> **Experimental Sandbox:** Not production-ready. Active architecture lab for exploring OS design.

## Quickstart

```bash
# Requires: Rust nightly, Zig, QEMU
make boot && make run
```

## Project Status

![Rust Nightly](https://img.shields.io/badge/rust-nightly-orange?logo=rust)
![Zig](https://img.shields.io/badge/zig-★-gold?logo=zig)
![x86_64](https://img.shields.io/badge/arch-x86__64-purple)
![License](https://img.shields.io/badge/license-MIT-blue)

## Features

- **Pluggable ABI:** Supports Linux and WASM ABI plugins.
- **Capability-based Security:** Resource access managed via capabilities.
- **Hybrid Architecture:** Rust kernel with Zig hot paths for performance.
- **VFS System:** URL-based scheme resource system (Redox-inspired).
- **Orbital GUI Compositor:** Full windowing system with TSC-based 60 Hz frame pacing.
- **Visual Effects:** CRT scanline and vignette effects (toggle via Super+1 / Super+2).
- **Performance Profiler:** Built-in per-frame instrumentation for compositor performance analysis.

## Architecture Highlights

ZiqaKernel is a bare-metal OS designed for flexibility:

- **Target:** Built for `x86_64-unknown-none`.
- **Hybrid:** Rust core with Zig hot paths (e.g., blitter).
- **Boot:** Booted via `bootimage` and QEMU.
- **Memory:** Custom memory management with page-table and heap abstractions.

For deep dives, see `conductor/docs/ARCHITECTURE_TARGET.md`.

## Getting Started

### Prerequisites
- **Rust:** Nightly toolchain
- **Zig:** Compiler
- **Build Tools:** QEMU, `make`, standard Unix utilities

### Build & Run
```bash
# Core Build
make build     # Debug build
make boot      # Generate bootable image
make run       # Execute in QEMU (serial console)

# Testing & Graphics
make run-gui   # QEMU with GTK display
make test      # Run project-wide cargo tests
make clean     # Clean build artifacts
```

## Testing & Benchmarking

The kernel includes a robust test suite and benchmarking support.

```bash
# Run all unit and integration tests
make test

# Boot QEMU, run a static-musl binary from a FAT image, assert its marker
make ul-test

# Same, but through a real PT_INTERP + dynamic loader (Alpine ld-musl)
UL_MODE=dynamic make ul-test

# Run any program name/args: UL_BIN_PATH=./bash UL_BIN_NAME=bash \
#   UL_CMD="bash -c 'echo hello'" make ul-test

# Build with performance benchmarks enabled
cargo build --features perf-benchmarks
```

`ul-test` is a headless acceptance harness: it builds the `ul-test` kernel
feature (no interactive shell), injects the binary into a FAT image, boots
QEMU, and fails unless the program prints `ULPASS` on the serial console.

## Development Environment

The repository includes a `Dockerfile` for a consistent build environment:

```bash
docker compose run dev
```

## Code Intelligence

This project uses **GitNexus** and **Graphify** for codebase navigation and impact analysis. If index files appear stale, rebuild them:

```bash
# Update GitNexus index
node .gitnexus/run.cjs analyze

# Update Graphify graph
graphify update .
```

## Cargo Features

The kernel provides several features for customization. The `default` feature set is `full`.

| Feature | Description |
| :--- | :--- |
| `full` | Enables all features (default). |
| `fast-dev` | Lightweight build (shell, vfs). |
| `net` | Enables networking stack (`smoltcp`). |
| `ebpf` | Enables eBPF VM support. |
| `wasm` | Enables WebAssembly ABI support. |
| `games` | Includes demo games. |
| `orbital` | Includes Orbital GUI compositor. |

## Project Structure

| Directory | Description |
| :--- | :--- |
| `src/` | Kernel source (Rust) |
| `gui/` | Orbital compositor (Zig) |
| `userspace/` | Test binaries and utilities |
| `conductor/` | Architecture specs and roadmaps |

## Troubleshooting

- **Host-side crates (e.g. `fluxfont`, `orbclient`, `orbfont`):** Built for the host target; use `cargo build`/`cargo test` from the crate's directory (no extra flags needed). Kernel builds use `--target x86_64-unknown-none` via `make` or `.cargo/config.toml`'s per-target rustflags.
- **QEMU locks:** If `make run` fails with write-lock errors, run `make kill-qemu` to clear zombie processes.
- **Disk images:** If disk operations fail, run `make clean` and `make fat-disk` to rebuild the FAT32 disk image.

## Known Limitations

- **Frame pacing:** Busy-spin used for precise 60 Hz timing when APIC timer granularity limits `thread::sleep()` resolution.
- **Experimental ABI:** Syscall implementations are incomplete and subject to change.
- **Hardware Support:** Driver support is limited to essential QEMU-emulated hardware.
- **Stability:** The kernel is not hardened; expect panics during advanced feature testing.

## Documentation

Detailed documentation is available in the `conductor/` directory:

- [Architecture Specs](conductor/docs/ARCHITECTURE_TARGET.md)
- [Syscall ABI](conductor/SYSCALLS.md)
- [Project Roadmap](conductor/ZIQA_KERNEL_ROADMAP.md)
- [Changelog](conductor/docs/CHANGELOG.md)

## Contributing

1. **Explore:** Review architecture and design in `conductor/`.
2. **Build:** Run `make build` and `make test` to ensure environment readiness.
3. **Verify:** Use `make zig-check` for Zig hot paths and run GitNexus impact analysis before any changes.
4. **Submit:** Open a pull request for review.

## Reporting Issues

If you encounter bugs, please open a GitHub issue with the following information:
- A brief description of the issue.
- Steps to reproduce the problem.
- Serial logs or error messages (if applicable).

## Security

This is an experimental OS. We do not have a formal security disclosure policy yet. If you find critical vulnerabilities, please open an issue or contact the maintainer directly.

## Community & Support

For questions or discussions, please open a GitHub issue. We appreciate community engagement.

## Acknowledgments

ZiqaKernel incorporates designs and inspiration from the following projects:
- [Redox OS](https://www.redox-os.org/)
- [Philipp Oppermann's Blog OS](https://os.phil-opp.com/)

## License

MIT
