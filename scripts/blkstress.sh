#!/usr/bin/env bash
# Under soak, random 4KiB virtio-blk I/O then offline fsck note.
# Ponytail: reuses soak boot + prints BLKSTRESS marker from a kthread when
# feature=soak; this script just validates the log/image survived.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${BLKSTRESS_OUT:-$ROOT/build/blkstress}"
export SOAK_OUT="$OUT"
export SOAK_TIMEOUT="${SOAK_TIMEOUT:-120}"
mkdir -p "$OUT"
bash "$ROOT/scripts/soak.sh" || exit 1
if grep -q '\[SOAK\] FAIL\|\[PANIC\]' "$OUT/serial.log"; then
  echo "blkstress: soak failed"; exit 1
fi
echo "blkstress: soak log clean (offline ziqafs::fsck is host-side; see docs/TESTING.md)"
exit 0
