# ZiqaKernel Testing

## Layers

1. **Boot-time `test!()` self-tests** — `make test` → release bootimage → headless QEMU → `[TEST] Results:`. Suites: `src/tests.rs`, `tests_fixed.rs`, `tests_sched.rs`, `tests_mem.rs`, `tests_security.rs`, `tests_net.rs`.
2. **Userspace probes** — `make ul-probe` / `make ul-test` / `scripts/sysfuzz.sh` / `scripts/fs-consistency.sh`.
3. **Soak** — `make soak` (`SOAK_TIMEOUT=600` for a short run). Feature `soak` (+ `skip-self-tests`) prints `[SOAK] heartbeat`. Default `SOAK_SMP=1` (TCG AP bring-up can stall; set `SOAK_SMP=2` to stress APs).
4. **CI configuration** — the local `.github/workflows/nightly.yml` specifies pushes to `main`, pull requests, and a schedule. It is currently untracked in this working tree, so it is not present in a checkout unless published separately; its existence does not prove a successful CI run. Some smoke steps are explicitly non-gating.

## Fault injection

Feature `fault-injection` exposes `configure(site_id, rate_per_million)` and `should_fail(site_id)` in `src/fault_injection.rs`. The helper defines allocator and block-I/O site IDs, but defining a site does not establish that it is wired into those paths. `make test-fault` builds with the feature and checks for a self-test summary and no `[PANIC]`; it does not by itself prove that a fault was injected or that an error path was exercised.

## Multi-arch

- `make run-aarch64` attempts a QEMU `-M virt -kernel` boot; `make run-riscv64` currently only attempts a build and prints a caveat. These targets do not establish a successful multi-architecture boot.
- `scripts/arch-compliance.sh` — target-spec presence + documented Arm ACS / riscv-arch-test gaps.
- **Early silicon / FPGA** (not executed in CI): Verilator + `herd7` litmus for memory ordering; LAVA board farm for nightly once boards exist. QEMU TCG does not model weak memory or errata.

## syzkaller

`scripts/sysfuzz.sh` is a syzkaller-*lite* random syscall hammer. A full syzkaller port (coverage-guided executor) is out of scope.

## Differential positive controls

Temporarily break an invariant (e.g. skip COW refcount in `clone_user_table_tree`, or remove `vma_permits_write`) and confirm `make test` goes red, then revert.
