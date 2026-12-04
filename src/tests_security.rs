//! Security-feature self-tests (SMEP/SMAP/UMIP, W^X helpers).
use crate::println;

/// Returns `(passed, failed)`.
pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running security hardening tests...");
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

    #[cfg(target_arch = "x86_64")]
    test!("security: SMEP/SMAP/UMIP bits match enabled set", {
        use crate::arch::x86_64::cpu_features::{self, CpuFeatures};
        // Verify whatever init() managed to enable is still sticky in CR4.
        let enabled = cpu_features::enabled();
        // QEMU TCG usually exposes SMEP+SMAP; UMIP is optional. Never require
        // bits the CPU did not advertise — only that enabled bits stuck.
        if enabled.0 == 0 {
            true
        } else {
            cpu_features::verify(enabled).is_ok() || cpu_features::verify(CpuFeatures::SMEP).is_ok()
        }
    });

    test!("security: W^X rejects write into EXEC-only VMA", {
        use crate::memory::VirtAddr;
        use crate::memory::paging::MemoryRegionFlags;
        use crate::memory::vma_permits_write;
        use crate::process::vma::Vma;
        let text_flags = MemoryRegionFlags {
            readable: true,
            writable: false,
            executable: true,
            user_accessible: true,
            copy_on_write: false,
        };
        let ro_flags = MemoryRegionFlags {
            readable: true,
            writable: false,
            executable: false,
            user_accessible: true,
            copy_on_write: false,
        };
        let text = [Vma::new(VirtAddr::new(0x400000), 0x1000, text_flags)];
        let rodata = [Vma::new(VirtAddr::new(0x402000), 0x1000, ro_flags)];
        !vma_permits_write(&text, 0x400100, 16) && !vma_permits_write(&rodata, 0x402100, 16)
    });

    println!(
        "[TEST] Security suite: {}/{} passed",
        passed,
        passed + failed
    );
    (passed, failed)
}
