/// Supplementary kernel tests for fixed and new subsystems.
///
/// ponytail: concurrent session deleted the untracked 1k-line original mid-task.
/// Recovered the capability/scheme gate cases from session transcripts; full
/// eBPF/snapshot suites remain covered by `tests.rs` / `ul-probe` where applicable.
use crate::println;
use crate::process::{AbiKind, Pid};
use x86_64::VirtAddr;

/// Returns `(passed, failed)`.
pub fn run_all() -> (u32, u32) {
    println!("[TEST] Running fixed kernel tests...");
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

    test!("capability: grant and lookup", {
        use crate::capability::{CapabilitySpace, Permissions, ResourceKind};
        let mut space = CapabilitySpace::new();
        let id = space.grant(
            ResourceKind::Memory,
            Permissions::read_write(),
            0x1000,
            None,
        );
        id.is_some() && space.lookup(id.unwrap()).is_some()
    });

    test!("capability: revoke removes cap", {
        use crate::capability::{CapabilitySpace, Permissions, ResourceKind};
        let mut space = CapabilitySpace::new();
        let id = space
            .grant(ResourceKind::File, Permissions::read_only(), 3, None)
            .unwrap();
        space.revoke_local(id);
        space.lookup(id).is_none()
    });

    test!("memory scheme: write needs a write-capable Memory cap", {
        use crate::capability::{Permissions, ResourceKind};
        use crate::process::scheduler::{SCHEDULER, with_process_mut};
        use crate::scheme::Scheme;
        use crate::scheme::memory::MemoryScheme;
        let mut ok = true;

        for (label, perms, expect_write) in [
            ("read-only", Permissions::read_only(), false),
            ("read-write", Permissions::read_write(), true),
        ] {
            let pid = match SCHEDULER.spawn(
                AbiKind::ZiqaNative,
                VirtAddr::new(0x1000),
                VirtAddr::new(0x7FFF_FFFF_000),
            ) {
                Some(p) => p,
                None => {
                    ok = false;
                    break;
                }
            };
            with_process_mut(pid, |proc| {
                proc.capabilities
                    .grant(ResourceKind::Memory, perms, 0, None);
                proc.capabilities
                    .grant(ResourceKind::DeviceIo, Permissions::full(), 0, None);
            });
            let prev = SCHEDULER.current_pid();
            SCHEDULER.set_current_pid(Some(pid));
            let scheme = MemoryScheme::new();
            let id = scheme.open("physical", 0);
            let write_ok = match id {
                Ok(id) => scheme.write(id, &[0u8; 8]).is_ok(),
                Err(_) => false,
            };
            if write_ok != expect_write {
                println!(
                    "[TEST]   memory scheme {} write_ok={} expect={}",
                    label, write_ok, expect_write
                );
                ok = false;
            }
            if let Ok(id) = id {
                let _ = scheme.close(id);
            }
            SCHEDULER.set_current_pid(prev);
            SCHEDULER.exit_process(pid, 0);
            SCHEDULER.waitpid(Pid(0), pid.0 as i64, 0);
        }
        ok
    });

    // Snapshot round-trip: TLS bases and ABI metadata survive save/restore.
    test!("snapshot: TLS bases and ABI round-trip", {
        use crate::process::snapshot::Snapshotable;
        let path = "/fat/snapshot-tls-regression";
        crate::fs::vfs::VFS.write().mount(
            path,
            alloc::sync::Arc::new(spin::Mutex::new(crate::fs::ramfs::RamFile::new())),
        );
        let mut source = crate::process::Process::new(
            Pid(1),
            AbiKind::ZiqaNative,
            VirtAddr::new(0),
            VirtAddr::new(0),
        );
        let fd = source.fds.alloc_file_at(12, path.as_bytes(), 0x42).unwrap();
        source.fds.get_mut(fd).unwrap().offset = 37;
        source.fs_base = 0x7f00_0000_1234;
        source.gs_base = 0x55;
        source.abi = AbiKind::RedoxElf;
        let data = source.snapshot();
        let mut restored = crate::process::Process::new(
            Pid(2),
            AbiKind::LinuxElf,
            VirtAddr::new(0),
            VirtAddr::new(0),
        );
        let ok = !data.is_empty()
            && restored.restore(&data)
            && restored.fs_base == 0x7f00_0000_1234
            && restored.gs_base == 0x55
            && restored.abi == AbiKind::RedoxElf
            && restored.fds.get(12).map(|d| d.offset) == Some(37);
        if let Some(frame) = restored.page_table_frame {
            crate::memory::paging::release_user_address_space(frame);
        }
        ok
    });

    println!("[TEST] Fixed suite: {}/{} passed", passed, passed + failed);
    (passed, failed)
}
