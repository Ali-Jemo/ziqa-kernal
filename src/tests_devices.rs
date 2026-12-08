//! Device self-tests: the USB mass-storage path when QEMU provides it.
//!
//! `/dev/usb1` is not exposed to Linux userspace (only `vda`-style names
//! map), so the sector round trip is checked here. The block is only touched
//! when the USB disk is attached (`-device usb-storage`); otherwise the test
//! reports SKIP, never a false PASS.
use crate::println;

/// Returns `(passed, failed)`.
pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running device tests...");
    let mut passed = 0u32;
    let mut failed = 0u32;

    macro_rules! test {
        ($name:expr, $body:expr) => {{
            let ok: bool = $body;
            if ok {
                println!("[TEST]   PASS  {}", $name);
                passed += 1;
            } else {
                println!("[TEST]   FAIL  {}", $name);
                failed += 1;
            }
        }};
    }

    match crate::drivers::block_registry::get("usb1") {
        None => println!("[TEST]   SKIP  usb: mass-storage sector write/read round trip (usb1 not attached)"),
        Some(dev) => test!("usb: mass-storage sector write/read round trip", {
            (|| -> bool {
                // Last sector of the scratch image: nothing mounts it during boot.
                let sector = dev.total_sectors() - 1;
                let mut orig = [0u8; 512];
                if dev.read_sectors(sector, 1, &mut orig).is_err() {
                    return false;
                }
                let mut pat = [0u8; 512];
                for (i, b) in pat.iter_mut().enumerate() {
                    *b = (i * 37 + 11) as u8;
                }
                let mut back = [0u8; 512];
                let ok = dev.write_sectors(sector, 1, &pat).is_ok()
                    && dev.read_sectors(sector, 1, &mut back).is_ok()
                    && back == pat;
                // Leave the image as it was.
                let _ = dev.write_sectors(sector, 1, &orig);
                ok
            })()
        }),
    }

    (passed, failed)
}
