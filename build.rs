use std::process::Command;

fn main() {
    // Check if zig-hotpaths feature is enabled
    let link_zig = std::env::var("CARGO_FEATURE_ZIG_HOTPATHS").is_ok();

    // ul-test embeds a static musl ELF as the fallback when /fat has no
    // command file. scripts/ul-test.sh builds the same source for the disk;
    // the include_bytes! still needs the file at compile time.
    if std::env::var("CARGO_FEATURE_UL_TEST").is_ok() {
        let status = Command::new("zig")
            .args([
                "cc",
                "-target",
                "x86_64-linux-musl",
                "-static",
                "-no-pie",
                "-O2",
                "-s",
                "-o",
                "assets/ulpass.elf",
                "userspace/ul_test.c",
            ])
            .status()
            .expect("Failed to execute zig cc. The ul-test feature needs Zig.");
        if !status.success() {
            panic!("zig cc failed to build assets/ulpass.elf");
        }
        println!("cargo:rerun-if-changed=userspace/ul_test.c");
    }

    if link_zig {
        // Invoke `zig build` to build the blitter library
        let status = Command::new("zig")
            .args(&[
                "build",
                "-Dtarget=x86_64-freestanding-none",
                "-Dskip-cargo=true",
                "--release=fast",
            ])
            .status()
            .expect("Failed to execute zig build. Is zig installed?");

        if !status.success() {
            panic!("Zig build of blitter library failed");
        }

        // Tell cargo where to find the static library
        println!("cargo:rustc-link-search=native=zig-out/lib");
        println!("cargo:rustc-link-lib=static=blitter");
        println!("cargo:rustc-link-lib=static=kernelops");

        // Re-run if any zig source changes
        println!("cargo:rerun-if-changed=src/zig/blitter.zig");
        println!("cargo:rerun-if-changed=src/zig/kernel_ops.zig");
    }

    // Always re-run on build config changes
    println!("cargo:rerun-if-changed=build.zig");
    println!("cargo:rerun-if-changed=build.rs");
}
