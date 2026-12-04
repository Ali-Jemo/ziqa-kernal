#!/usr/bin/env bash
# Arch-compliance hooks. riscv-tests / Arm ACS are documented gaps until the
# multi-arch boot path reaches kmain on virt.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
echo "[arch-compliance] checking target specs"
ok=1
for t in aarch64-unknown-none.json riscv64-unknown-none.json; do
  if [ -f "$ROOT/$t" ]; then
    echo "  OK $t"
  else
    echo "  MISSING $t"; ok=0
  fi
done
echo "[arch-compliance] Arm ACS / SBSA-BSA: documented gap — run upstream suite on real silicon"
echo "[arch-compliance] riscv-arch-test: placeholder until riscv64 start.rs reaches kmain"
echo "[arch-compliance] early-silicon: see docs/TESTING.md (Verilator/litmus/LAVA)"
[ "$ok" -eq 1 ]
