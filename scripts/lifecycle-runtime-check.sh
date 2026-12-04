#!/usr/bin/env bash
# Builds the freestanding lifecycle ELF, then runs each case on its own
# throwaway FAT disk using the existing ZiqaKernel userland harness.
# Usage: bash scripts/lifecycle-runtime-check.sh [wx|munmap|fork|wake ...]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/ziqa-lifecycle.XXXXXXXX")"
trap 'rm -rf -- "$SCRATCH"' EXIT

if [ "$#" -eq 0 ]; then
  set -- wx munmap fork wake
fi
for case_name in "$@"; do
  case "$case_name" in wx|munmap|fork|wake|compress) ;; *)
    printf 'unknown lifecycle case: %s\n' "$case_name" >&2; exit 2 ;;
  esac
done

zig cc -target x86_64-linux-musl -nostdlib -static -no-pie -O2 \
  -fno-stack-protector -fno-pic -fno-pie -Wl,-e,_start \
  -o "$SCRATCH/lifecycle.bin" "$ROOT/userspace/lifecycle_runtime_check.c"
printf Z > "$SCRATCH/lc-data"

for case_name in "$@"; do
  printf '\n[lifecycle] %s\n' "$case_name"
  # ul-test.sh builds the kernel and uses build/ul; invoke sequentially and do
  # not run concurrently with another copy of that shared harness.
  UL_MODE=static UL_BIN_NAME=lifecycle.bin UL_BIN_PATH="$SCRATCH/lifecycle.bin" \
    UL_CMD="lifecycle.bin $case_name" UL_PASS_MARKER="ULPASS lifecycle $case_name" \
    UL_EXTRA="lc-data=$SCRATCH/lc-data" \
    bash "$ROOT/scripts/ul-test.sh"
  # Reject explicit failures and verify the exact case marker in the serial log.
  if grep -Fq 'LIFECYCLE_FAIL' "$ROOT/build/ul/serial.log"; then
    printf '[lifecycle] FAIL: failure marker present for %s\n' "$case_name" >&2
    exit 1
  fi
  if ! grep -Fq "ULPASS lifecycle $case_name" "$ROOT/build/ul/serial.log"; then
    printf '[lifecycle] FAIL: missing exact marker for %s\n' "$case_name" >&2
    exit 1
  fi
  if [ "$case_name" = fork ] && \
     ! grep -Fq 'LIFECYCLE_CHILD executed' "$ROOT/build/ul/serial.log"; then
    printf '[lifecycle] FAIL: child execution marker missing\n' >&2
    exit 1
  fi
  if [ "$case_name" = wake ] && \
     ! grep -Fq 'LIFECYCLE_WAKE one waiter' "$ROOT/build/ul/serial.log"; then
    printf '[lifecycle] FAIL: wake count marker missing\n' >&2
    exit 1
  fi
done
