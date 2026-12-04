# Build configuration

ZiqaKernel is a `no_std` kernel. Use the nightly toolchain declared in
`rust-toolchain.toml` and specify the bare-metal target for kernel commands.
`make` puts the rustup proxy directory on `PATH`; when invoking Cargo directly,
do the same if the system Cargo is stable:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --target x86_64-unknown-none --bin ziqa-kernel
```

The `dev` profile sets `opt-level = 0` and 16 codegen units. The `release`
profile optimizes for size with fat LTO and one codegen unit. There is no
`dev-fast` Cargo profile or repository-configured sccache wrapper.

For a smaller feature selection, disable the defaults explicitly; adding
`fast-dev` alone does not disable `full`:

```sh
cargo check --target x86_64-unknown-none --bin ziqa-kernel \
  --no-default-features --features fast-dev
```

The default `full` feature includes `zig-hotpaths` and requires Zig. It does
not enable `orbital`; the GUI boot target chooses its own features. See
[`Cargo.toml`](Cargo.toml), [`build.rs`](build.rs), and the [README](README.md)
for the actual feature lists and boot commands. Use `cargo build --timings`
with the same target and features to measure a build on your machine; no
portable speedup is claimed.

