# ZiqaKernel / YOU OS

ZiqaKernel is an experimental bare-metal operating-system kernel, primarily
written in Rust with Zig hot paths. Its main target is `x86_64-unknown-none`.
YOU OS is the surrounding desktop and userspace exploration. This is research
software, not a production or security-hardened operating system.

## What has actually been exercised

On 2026-12-04, a fresh **default-feature release** image built from the local
working tree booted under headless x86-64 QEMU (512 MiB, VirtIO block and
network devices). Its serial log reported `[TEST] Results: 80/80 passed` and
`ZiqaKernel v1.0 ready`; QEMU was stopped after the observation period. This
demonstrates that boot and the in-kernel tests
completed in that configuration; it does not prove physical hardware, all
syscalls, a GUI session, or other architectures. The working tree used for this
measurement included uncommitted changes and is not necessarily identical to a
published commit.

There are separate experimental display paths: YOU Shell, Orbital, the kernel
compositor, and Linux-userspace Weston. Weston has prior QEMU bring-up evidence;
Hyprland and Omarchy remain compatibility targets, not a verified working
Omarchy desktop. See [GUI paths](gui/LIVE_PATH.md).

## Build and run

Prerequisites include Rust nightly with `rust-src`, `llvm-tools-preview`, the
`x86_64-unknown-none` target, `cargo-bootimage`, Zig, QEMU, and make. Creating a
FAT image also requires `parted`, `mkfs.vfat`, and mtools. The toolchain is
specified in `rust-toolchain.toml`. On systems where distro Cargo shadows rustup:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
make build       # debug kernel ELF
make boot        # bootable debug image
make run         # headless QEMU with serial console
```

**Shared-host warning:** `make run`, `make run-gui`, `make run-headless`, and
`make run-vnc` run `pkill -9 qemu-system-x86_64`; they can kill unrelated QEMU
instances. `make fat-disk` deletes and recreates `disk.img`; `make run-gui`
refreshes its contents. Preserve your disk and run QEMU with private image
copies when other work is active. `make clean` removes the entire `target/`
build directory.

The `full` feature set is enabled by default and includes Zig hot paths, but
not Orbital. To actually select the smaller development feature set, disable
defaults:

```sh
cargo check --target x86_64-unknown-none --bin ziqa-kernel \
  --no-default-features --features fast-dev
```

`make run-gui` builds Orbital and needs additional Redox build tools; it does
not start YOU Shell. Feature definitions are authoritative in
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
[userspace probes](userspace/probes/README.md); `docs/TESTING.md` describes
additional harnesses when present in the local working tree.
Several harnesses build into the same default target directory or manipulate
disk images; isolate artifacts before concurrent runs.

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
- The local build used ignored generated inputs and untracked source; a clean
  checkout must be tested independently before claiming reproducibility.

## Documentation

Start at the [documentation index](docs/index.md), the
[syscall ABI](conductor/SYSCALLS.md), [memory layout](conductor/docs/MEMORY_LAYOUT.md),
and [GUI overview](gui/README.md). Roadmaps and historical test reports describe
plans or past observations, not guarantees about a fresh build.

## License

The package metadata declares `MIT OR Apache-2.0`; individual vendored
components have their own licenses. Verify the repository's license files and
component terms before redistribution.
