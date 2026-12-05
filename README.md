# ZiqaKernel / YOU OS

**An experimental capability-based bare-metal x86_64 kernel in Rust and Zig**

ZiqaKernel is a research operating system kernel exploring pluggable ABI
architectures (Linux, Redox, ZiqaNative, WASM), capability-based security, and
Redox-inspired scheme resources (`tcp://`, `pipe://`, etc.). The kernel is
primarily written in Rust (`no_std`) with optional Zig hot paths for performance
-critical operations. YOU OS is the surrounding userspace and desktop exploration,
including experimental GUI paths (YOU Shell, Orbital compositor).

**Status:** Early research / experimental. Not production-ready or security-hardened.

**License:** Dual-licensed under MIT OR Apache-2.0

## Quick Start

**Prerequisites:** The Rust toolchain in [`rust-toolchain.toml`](rust-toolchain.toml)
(`nightly-2026-07-07`, with `rust-src`, `llvm-tools-preview`, and
`x86_64-unknown-none`), `cargo-bootimage` 0.10.4, Zig 0.15.2 (for the
`zig-hotpaths` feature, which is part of the default `full` set), QEMU, and make.
That nightly is pinned because this tree uses `x86_64` 0.14.13: nightlies from
2026-07-09 onward require `Step::forward_overflowing` / `backward_overflowing`,
which that crate does not implement. `x86_64` 0.15+ implements them but changes
IDT indexing and page-table constructors this kernel still calls. Edition 2024
also rules out nightlies from 2024.

```sh
# Build and run in QEMU with serial console
make run

# Build only (debug kernel ELF)
make build

# Release build with tests
make test
```

**Warning:** `make run*` targets call `pkill -9 qemu-system-x86_64` and can kill
unrelated QEMU instances. `make fat-disk` overwrites `disk.img`. Use private copies
in shared environments.

## Verification Status

**Last tested:** 2026-12-05, GitHub Actions run
[47496712571](https://github.com/Ali-Jemo/ziqa-kernal/actions/runs/47496712571),
commit `36ff88bb607d424bcf046787f17e155e3b6388fa` (kernel sources; this
documentation commit does not change them).

The `self-tests` job built a default-feature release image from that commit and
booted it under headless x86-64 QEMU on a GitHub-hosted runner. The serial log
reported `[TEST] Results: 80/80 passed` and `kernel self-tests passed`. The same
run's `ul-test` step reported `ULPASS`. `ul-probe` passed its static probes and
timed out on the dynamic glibc `auxv` and `shlib` probes, so that job failed.

**What this demonstrates:**
- Boot sequence and in-kernel self-tests complete in that QEMU configuration
- VirtIO device drivers initialize

**What this does NOT prove:**
- Physical hardware compatibility
- Complete Linux/Redox syscall coverage or semantic correctness
- GUI session functionality (Orbital, YOU Shell, kernel compositor, Wayland)
- Other architectures (aarch64, riscv64, i686)
- Production stability or security

**GUI paths:** There are separate experimental display stacks: YOU Shell, Orbital,
the kernel compositor, and Linux-userspace Weston. Weston has prior QEMU bring-up
evidence; Hyprland and Omarchy remain compatibility targets, not verified working
desktops. See [GUI paths](gui/LIVE_PATH.md).

## Building

**Additional prerequisites for FAT disk images:** `parted`, `mkfs.vfat`, mtools

```sh
# On systems where distro Cargo shadows rustup
export PATH="$HOME/.cargo/bin:$PATH"

# Build targets
make build       # debug kernel ELF
make boot        # bootable debug image
make run         # headless QEMU with serial console
```

**Feature sets:** The `full` feature set is enabled by default and includes Zig
hot paths, but not Orbital. To select a smaller development feature set:

```sh
cargo check --target x86_64-unknown-none --bin ziqa-kernel \
  --no-default-features --features fast-dev
```

**GUI build:** `make run-gui` builds Orbital and requires additional Redox build
tools; it does not start YOU Shell. Feature definitions are in
[`Cargo.toml`](Cargo.toml). For profiles and build options see
[build configuration](BUILD_OPTIMIZATION.md).

## Testing

```sh
make test             # release image; boot-time self-test summary
make ul-test          # run one Linux userspace program from a FAT image
make ul-probe         # Linux ABI probe suite
make wayland-smoke    # experimental Wayland client/compositor smoke test
```

These harnesses have different feature sets and prerequisites; a passing boot
self-test is not equivalent to passing userspace or graphics tests. See
[testing](docs/TESTING.md) and [userspace probes](userspace/probes/README.md).
Several harnesses build into the same default target directory or manipulate
disk images; isolate artifacts before concurrent runs.

Pull-request CI builds the feature matrix, runs `make test`, and runs the
userspace probes. The multi-hour `make soak` job runs only on the nightly
schedule or a manual dispatch. A hosted pull-request runner would hit its
time limit before that soak finished, so the workflow does not treat a
skipped soak on a pull request as a pass.

## Source map

- `src/`: kernel initialization, architecture, memory, scheduling, ABIs,
  drivers, filesystems, IPC, and optional in-kernel Wayland server.
- `src/zig/`: freestanding Zig routines linked when `zig-hotpaths` is enabled.
- `gui/`: YOU Shell and Orbital sources; these are different display stacks.
- `userspace/` and `scripts/`: guest programs, probes, and QEMU harnesses.
- `conductor/` and `docs/`: design, ABI, build and testing documentation.

The kernel registers Linux, Redox and ZiqaNative ABI plugins; WASM is
feature-gated. ABI routing or a driver implementation is not a claim of full
Linux/Redox compatibility or a complete hardware driver. Scheme resources,
capability checks, shared-memory IPC, VFS filesystems, and scheduler/memory
facilities are experimental and require the relevant path to be tested.

## Important limitations

- The system is not a security boundary suitable for untrusted workloads.
  When hardware RDRAND is unavailable, the random source falls back to a
  TSC-seeded SplitMix64 generator that is **not cryptographically secure**.
- Linux syscall coverage is partial; implemented handlers may have missing
  semantics or stubs. The WASM interpreter runs in kernel space.
- USB, audio, graphics, networking, SMP and non-x86 targets must not be assumed
  complete merely because code or device probes exist. Runtime support depends
  on the exact feature set and environment.
- The kernel heap occupies the low canonical half; `mmap` explicitly rejects
  overlapping it, but isolation and memory safety still need further audit.
- LZ4 page compression and swap/eviction have limitations; an LZ4 store is not
  proof of memory savings or working swap.
- A clean GitHub Actions checkout of `36ff88bb` passed the in-kernel suite.
  The dynamic glibc `auxv` and `shlib` probes still time out on that runner.

## Documentation

Start at the [documentation index](docs/index.md), the
[syscall ABI](conductor/SYSCALLS.md), [memory layout](conductor/docs/MEMORY_LAYOUT.md),
and [GUI overview](gui/README.md). Roadmaps and historical test reports describe
plans or past observations, not guarantees about a fresh build.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

Individual vendored components in `third_party/` and `userspace/` have their own
licenses. Verify component license files before redistribution.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
