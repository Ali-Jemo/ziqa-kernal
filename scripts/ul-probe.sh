#!/usr/bin/env bash
# Repeatable Linux-ABI probe suite for ZiqaKernel.
#
#   make ul-probe                 # every probe
# make ul-probe PROBE=mmap      # one of: mmap alias tail hash read id reuse signal reap auxv shlib
#
# Each probe boots the kernel once and asserts a marker line on the serial
# console. Probes are the durable form of the throwaway glibc bring-up harness:
# they pin the loader/mmap/stat behaviours the Linux ABI has to keep.
#
# Notes:
#  - The kernel harness executes ONE /fat/UL-TEST.CMD per boot, so the bootimage
#    is built once and QEMU reboots per probe.
#  - A probe passes only when its marker matches; a paired failure regex marks it
#    FAIL immediately. No marker by the deadline is FAIL(timeout), never green.
#  - Output lands in $OUT (default build/ul-probe). Nothing outside it is written.
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${UL_PROBE_OUT:-$ROOT/build/ul-probe}"
BOOTIMG="${UL_BOOTIMG:-$ROOT/target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin}"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
TARGET=x86_64-unknown-none
TIMEOUT="${UL_TIMEOUT:-60}"
PROBE="${PROBE:-all}"
KFEAT="${UL_KERNEL_FEATURES:-skip-self-tests orbital embed-orbital ul-test}"

ZC=(zig cc -target x86_64-linux-musl -static -no-pie -O2 -s)

# /tmp is a user-quota'd tmpfs on this box: it can show GB free and still refuse
# every write, aborting the C compiles with a bare "Disk quota exceeded". Probe
# it up front and say so, instead of failing three steps later.
#
# A bare `> file` open SUCCEEDS under quota exhaustion (the failure lands on
# close), so this must actually write bytes and close — otherwise the guard is
# useless precisely when it is needed.
TMPDIR="${TMPDIR:-/tmp}"
if ! ( printf 'probe' > "$TMPDIR/.ul-probe-wtest" ) 2>/dev/null; then
  echo "ul-probe: cannot write $TMPDIR (tmpfs user quota is exhausted)." >&2
  echo "          Point TMPDIR at a real filesystem, e.g." >&2
  echo "            TMPDIR=$HOME/.cache/ziqa-tmp make ul-probe" >&2
  exit 2
fi
rm -f "$TMPDIR/.ul-probe-wtest"

need() { command -v "$1" >/dev/null 2>&1 || { echo "ul-probe: missing '$1'" >&2; exit 2; }; }
need mcopy; need mmd; need mkfs.vfat; need parted; need truncate; need qemu-system-x86_64
need zig; need gcc; need readelf; need ldconfig; need nm

mkdir -p "$OUT" "$OUT/lib"

# Kernel ELF matching $BOOTIMG (isolated builds keep both in one directory).
kernel_elf() {
  local d; d="$(dirname "$BOOTIMG")"
  for c in "${UL_ELF:-}" "$d/ziqa-kernel" "$ROOT/target/$TARGET/release/ziqa-kernel"; do
    [ -n "$c" ] && [ -f "$c" ] && { printf '%s\n' "$c"; return 0; }
  done
}

# Kernel .text bounds "lo-hi" in hex, parsed from readelf. Used to tell code
# return addresses from data pointers when walking a stack dump.
# (readelf -SW splits the section index into `[`/`1]`, so match the name token.)
text_range() {
  local elf; elf="$(kernel_elf)" || return 0
  [ -n "$elf" ] || return 0
  readelf -SW "$elf" 2>/dev/null | python3 -c '
import sys
for line in sys.stdin:
    tok = line.split()
    if ".text" in tok:
        i = tok.index(".text")
        addr, size = int(tok[i + 2], 16), int(tok[i + 4], 16)
        print(f"{addr:x}-{addr + size:x}")
        break
'
}

# Symbolize many addresses in one nm pass: prints "name+0xoff" per address.
symbolize_many() {
  local elf; elf="$(kernel_elf)"; [ -n "$elf" ] || return 0
  nm -nC --defined-only "$elf" 2>/dev/null | python3 -c '
import bisect, sys
addrs = [int(a, 16) for a in sys.argv[1:]]
syms = []
for line in sys.stdin:
    p = line.split(maxsplit=2)
    if len(p) < 3: continue
    try: syms.append((int(p[0], 16), p[2].strip()))
    except ValueError: pass
syms.sort()
starts = [s[0] for s in syms]
for a in addrs:
    i = bisect.bisect_right(starts, a) - 1
    print(f"{syms[i][1]}+{a - syms[i][0]:#x}" if i >= 0 else f"{a:#x}")
' $*
}

# Nearest defined symbol below one address, demangled: "name+0x12".
symbolize() { symbolize_many "$1" 2>/dev/null; }

# Address of a static symbol by (demangled) name, hex, no 0x. Empty if absent.
sym_addr() {
  local elf; elf="$(kernel_elf)"; [ -n "$elf" ] || return 0
  nm -nC --defined-only "$elf" 2>/dev/null | awk -v want="$1" '$3==want {print $1; exit}'
}

# ---------------------------------------------------------------- build stage
build_kernel() {
  if [ -n "${UL_SKIP_BUILD:-}" ]; then
    echo "[ul-probe] reusing existing bootimage (UL_SKIP_BUILD set)"
  else
    echo "[ul-probe] building kernel (features: $KFEAT)"
    CARGO_MANIFEST_DIR="$ROOT" "$CARGO" bootimage --release --target "$TARGET" \
      --bin ziqa-kernel --no-default-features --features "$KFEAT" >/dev/null || exit 1
  fi
  [ -f "$BOOTIMG" ] || { echo "ul-probe: no bootimage at $BOOTIMG" >&2; exit 2; }
}

# Copy named host libraries into $OUT/lib (flat). The kernel resolves shared
# objects by basename out of /fat/lib, so a flat copy is the right shape.
# Names arrive one per whitespace/line break; empties are ignored.
pack_libs() {
  local name path missing=0
  for name in $*; do
    [ -n "$name" ] || continue
    [ -f "$OUT/$name" ] && continue          # built locally (libleaf/libmiddle)
    [ -f "$OUT/lib/$name" ] && continue       # already packed
    path="$(ldconfig -p 2>/dev/null | awk -v s="$name" '$1==s {print $NF; exit}')"
    if [ -z "$path" ]; then
      echo "ul-probe: host library '$name' not found via ldconfig" >&2
      missing=1
      continue
    fi
    cp -f "$path" "$OUT/lib/$name"
  done
  [ "$missing" -eq 0 ]
}

needed_of() { readelf -dW "$1" | awk '/NEEDED/{gsub(/[\[\]]/,"");print $NF}'; }
interp_of() { readelf -lW "$1" | awk '/Requesting program interpreter/{gsub(/[\[\]]/,"");print $NF}'; }

# glprobe -> libmiddle -> libleaf, linked against host glibc so the loader has a
# real three-level chain plus a real libc closure to resolve.
build_shlib() {
  echo "[ul-probe] building shared-library chain"
  gcc -fPIC -shared -Wl,-soname,libleaf.so   -o "$OUT/libleaf.so"   "$ROOT/userspace/probes/shlib/leaf.c"
  gcc -fPIC -shared -Wl,-soname,libmiddle.so -o "$OUT/libmiddle.so" "$ROOT/userspace/probes/shlib/middle.c" \
      -L"$OUT" -Wl,-rpath-link,"$OUT" -lleaf
  gcc -o "$OUT/glprobe" "$ROOT/userspace/probes/shlib/main.c" \
      -L"$OUT" -Wl,-rpath-link,"$OUT" -lmiddle
  # Host glibc closure (libc.so.6 etc.) plus the interpreter the ELF asks for.
  pack_libs "$(needed_of "$OUT/glprobe") $(basename "$(interp_of "$OUT/glprobe")") $(needed_of "$OUT/libmiddle.so")" || return 1
}

# netio needs a kernel built with the `net` feature (UL_KERNEL_FEATURES=... net)
# and a host peer (tools/netio_peer.py); it builds with the rest but only runs
# when named via PROBE=netio.
probe_names() { echo "mmap alias tail hash read id reuse signal reap auxv shlib userptr fd_stress mmap_stress signal_stress libc_smoke xcopy robust shmem musl_threads lock inotify stack_grow snd snd-capture snd-race evdev"; }
probe_build_names() { echo "$(probe_names) netio"; }

probe_source() {
  case "$1" in
    mmap)  echo "$ROOT/userspace/probes/mmap_probe.c" ;;
    alias) echo "$ROOT/userspace/probes/alias_probe.c" ;;
    tail)  echo "$ROOT/userspace/probes/tail_probe.c" ;;
    hash)  echo "$ROOT/userspace/probes/mmap_hash.c" ;;
    read)  echo "$ROOT/userspace/probes/read_probe.c" ;;
    id)    echo "$ROOT/userspace/probes/identity.c" ;;
    reuse)  echo "$ROOT/userspace/probes/idreuse.c" ;;
    signal) echo "$ROOT/userspace/probes/signal.c" ;;
    reap)   echo "$ROOT/userspace/probes/reap_probe.c" ;;
    auxv)   echo "$ROOT/userspace/probes/auxv.c" ;;
    userptr) echo "$ROOT/userspace/probes/userptr.c" ;;
    fd_stress) echo "$ROOT/userspace/probes/fd_stress.c" ;;
    mmap_stress) echo "$ROOT/userspace/probes/mmap_stress.c" ;;
    signal_stress) echo "$ROOT/userspace/probes/signal_stress.c" ;;
    libc_smoke) echo "$ROOT/userspace/probes/libc_smoke.c" ;;
    xcopy) echo "$ROOT/userspace/probes/xcopy_probe.c" ;;
    robust) echo "$ROOT/userspace/probes/robust_probe.c" ;;
    shmem) echo "$ROOT/userspace/probes/shmem_probe.c" ;;
    musl_threads) echo "$ROOT/userspace/probes/musl_threads_probe.c" ;;
    lock) echo "$ROOT/userspace/probes/lock_probe.c" ;;
    inotify) echo "$ROOT/userspace/probes/inotify_probe.c" ;;
    stack_grow) echo "$ROOT/userspace/probes/stack_grow_probe.c" ;;
    snd|snd-capture) echo "$ROOT/userspace/probes/snd_probe.c" ;;
    evdev) echo "$ROOT/userspace/probes/evdev_probe.c" ;;
    netio) echo "$ROOT/userspace/probes/netio_probe.c" ;;
    snd-race) echo "$ROOT/third_party/ferrite/user/sound/pcm_hwparams_race.c" ;;
  esac
}

# Marker that means PASS, and the marker that means FAIL. Both are ERE.
probe_expect() {
  case "$1" in
    mmap)  echo 'MMAPCHECK before=A after=B' ;;
    alias) echo 'ALIASCHECK distinct=1' ;;
    tail)  echo 'TAILCHECK first=A last=C' ;;
    hash)  echo 'HASHCHECK .*verdict=PASS' ;;
    read)  echo 'READCHECK .*verdict=PASS' ;;
    id)    echo 'IDCHECK .*verdict=PASS' ;;
    reuse)  echo 'REUSECHECK .*verdict=PASS' ;;
    signal) echo 'SIGNAL_ISOLATION .*verdict=PASS' ;;
    reap)   echo 'REAPCHECK phases=2 verdict=PASS' ;;
    auxv)   echo 'AUXVCHECK .*verdict=PASS' ;;
    shlib) echo 'GLIBC_SHARED value=43 verdict=PASS' ;;
    userptr) echo 'USERPTRCHECK .*verdict=PASS' ;;
    fd_stress) echo 'FDSTRESS .*verdict=PASS' ;;
    mmap_stress) echo 'MMAPSTRESS .*verdict=PASS' ;;
    signal_stress) echo 'SIGNALSTRESS .*verdict=PASS' ;;
    libc_smoke) echo 'LIBCPASS' ;;
    xcopy) echo 'XCOPYCHECK .*verdict=PASS' ;;
    robust) echo 'ROBUSTCHECK .*verdict=PASS' ;;
    shmem) echo 'SHMEMCHECK .*verdict=PASS' ;;
    musl_threads) echo 'MUSL_THREADS .*verdict=PASS' ;;
    lock) echo 'LOCKCHECK .*verdict=PASS' ;;
    inotify) echo 'INOTIFYCHECK .*verdict=PASS' ;;
    stack_grow) echo 'STACKGROW .*verdict=PASS' ;;
    snd|snd-capture) echo 'SNDCHECK verdict=PASS' ;;
    evdev) echo 'EVDEVCHECK verdict=PASS' ;;
    netio) echo 'NETIOCHECK .*verdict=PASS' ;;
    snd-race) echo 'pcm_hwparams_race: PASS' ;;
  esac
}

probe_fail_re() {
  case "$1" in
    mmap)  echo 'MMAPFAIL' ;;
    alias) echo 'ALIASFAIL' ;;
    tail)  echo 'TAILFAIL' ;;
    hash)  echo 'HASHCHECK .*verdict=FAIL' ;;
    read)  echo 'READCHECK .*verdict=FAIL|FAIL read|FAIL open' ;;
    id)    echo 'IDCHECK .*verdict=FAIL' ;;
    reuse)  echo 'REUSECHECK .*verdict=FAIL' ;;
    signal) echo 'SIGNAL_ISOLATION .*verdict=FAIL' ;;
    reap)   echo 'REAPCHECK .*verdict=FAIL' ;;
    auxv)   echo 'AUXVCHECK .*verdict=FAIL' ;;
    shlib) echo 'GLIBC_SHARED .*verdict=FAIL|error while loading|undefined symbol' ;;
    userptr) echo 'USERPTRFAIL|USERPTRCHECK .*verdict=FAIL' ;;
    fd_stress) echo 'FDSTRESS .*verdict=FAIL' ;;
    mmap_stress) echo 'MMAPSTRESS .*verdict=FAIL' ;;
    signal_stress) echo 'SIGNALSTRESS .*verdict=FAIL' ;;
    libc_smoke) echo 'LIBCFAIL' ;;
    snd|snd-capture) echo 'SNDCHECK verdict=FAIL|SNDFAIL' ;;
    evdev) echo 'EVDEVCHECK verdict=FAIL|EVDEVFAIL' ;;
    netio) echo 'NETIOCHECK .*verdict=FAIL|NETIOFAIL' ;;
    snd-race) echo 'pcm_hwparams_race: FAIL' ;;
  esac
}

probe_cmd() {
  case "$1" in
    snd-capture) echo "probe.bin cap" ;;
    *)           echo "probe.bin" ;;
  esac
}

# Extra QEMU devices a probe needs beyond blk + net.
probe_qemu_extra() {
  case "$1" in
    # Output to a WAV file the host checks; capture has no input side there,
    # so snd-capture runs on the null backend instead.
    snd) echo "-audiodev wav,id=a0,path=$OUT/$1.wav -device virtio-sound-pci,audiodev=a0" ;;
    snd-capture|snd-race) echo "-audiodev none,id=a0 -device virtio-sound-pci,audiodev=a0" ;;
    # PS/2 off: every key/mouse event then comes from the USB HID port. A VNC
    # console over a unix socket gives QMP input-send-event somewhere to land;
    # without a console the events have no handler to reach the HID devices.
    evdev) echo "-machine pc,i8042=off -device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0,id=kbd0 -device usb-mouse,bus=xhci.0,id=mou0 -vnc unix:$OUT/vnc-$1.sock -qmp unix:$OUT/qmp-$1.sock,server=on,wait=off" ;;
    *) echo "" ;;
  esac
}

# Host-side helper for the probe run: a peer server (netio) or an input
# injector (evdev) writing to the QMP socket. Started backgrounded, stopped
# after the guest run. $2 is the monitor socket, $3 the log.
probe_host_helper() {
  case "$1" in
    netio) echo "python3 $ROOT/tools/netio_peer.py 17777 17778" ;;
    evdev) echo "python3 $ROOT/tools/qmp_inject.py $OUT/qmp-$1.sock key a move 7 5 click" ;;
  esac
}

# Host-side check run after the guest exits (the WAV header is only finalized
# then). Non-zero turns the probe's PASS into a FAIL.
probe_host_check() {
  case "$1" in
    snd) python3 "$ROOT/tools/wavcheck.py" "$OUT/$1.wav" 440 ;;
  esac
}


# Fixtures the probe reads from /fat (names in userspace/probes/fixtures/).
probe_fixtures() {
  case "$1" in
    mmap|alias) echo "map-a map-b" ;;
    tail|hash|read|xcopy|lock) echo "large-a" ;;
    *)          echo "" ;;
  esac
}

# Libraries the probe expects under /fat/lib.
probe_libs() {
  case "$1" in
    id|reuse) echo "libmiddle.so libc.so.6" ;;
    auxv|shlib) echo "libleaf.so libmiddle.so $(needed_of "$OUT/glprobe") $(basename "$(interp_of "$OUT/glprobe")")" ;;
    *)        echo "" ;;
  esac
}

# ------------------------------------------------------------- disk assembly
make_disk() {
  local probe="$1"
  local disk="$OUT/disk-$probe.img"
  rm -f "$disk"
  truncate -s 64M "$disk"
  parted -s "$disk" mklabel msdos mkpart primary fat32 1MiB 100% set 1 lba on
  mkfs.vfat --offset=2048 -F 32 "$disk" >/dev/null

  local f
  for f in $(probe_fixtures "$probe"); do
    mcopy -o -i "$disk@@1M" "$ROOT/userspace/probes/fixtures/$f" "::$f"
  done
  mcopy -o -i "$disk@@1M" "$OUT/bin-$probe" "::probe.bin"

  local libs
  libs="$(probe_libs "$probe")"
  if [ -n "$libs" ]; then
    mmd -i "$disk@@1M" ::lib 2>/dev/null
    for f in $libs; do
      if [ -f "$OUT/$f" ]; then
        mcopy -o -i "$disk@@1M" "$OUT/$f" "::lib/$f"
      elif [ -f "$OUT/lib/$f" ]; then
        mcopy -o -i "$disk@@1M" "$OUT/lib/$f" "::lib/$f"
      else
        echo "ul-probe: $probe needs '$f' but it was never built" >&2
        return 1
      fi
    done
  fi

  printf '%s\n' "$(probe_cmd "$probe")" > "$OUT/cmd-$probe.txt"
  mcopy -o -i "$disk@@1M" "$OUT/cmd-$probe.txt" ::UL-TEST.CMD
  echo "$disk"
}

# -------------------------------------------------------------------- run
# When a probe times out, the interesting question is what the CPU was doing.
# Ask QEMU's monitor for the register state, a symbol-resolvable RIP, and the
# frame-allocator lock byte (argv[3], when the symbol was found). The socket is
# only used on failure; normal runs pay nothing. Prints "<rip> <lock> <stack>".
monitor_postmortem() {
  local sock="$1" out="$2" lock="${3:-}" trange="${4:-}"
  [ -S "$sock" ] || return 0
  python3 - "$sock" "$out" "$lock" "$trange" <<'PY'
import socket, sys, time, re
sock, out = sys.argv[1], sys.argv[2]
lock = sys.argv[3] if len(sys.argv) > 3 else ""
trange = sys.argv[4] if len(sys.argv) > 4 else ""
try:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); s.settimeout(5); s.connect(sock)
except OSError:
    sys.exit(0)
time.sleep(0.3)
try:
    while True:
        s.settimeout(0.4); s.recv(65536)
except Exception:
    pass
dead = []
# Keep each answer with its own command: mixing all output into one blob and
# regexing across it reads the WRONG reply's address (a real bug in v1).
def ask(cmd, wait=0.8):
    s.settimeout(5); s.sendall((cmd + "\n").encode()); time.sleep(wait)
    buf = b""; s.settimeout(2.0)
    try:
        while True:
            d = s.recv(65536)
            if not d: break
            buf += d
    except Exception:
        pass
    out = buf.decode(errors="replace")
    dead.append(f"(qemu) {cmd}\n{out}")
    return out

try:
    regs = ask("info registers", 1.0)
    lock_line = ""
    if lock:
        # spin::Mutex is {locked: AtomicBool, data}: byte 0 is the flag, so the
        # frozen byte says whether the spinner waits on a lock nobody holds or
        # on one the interrupted context never released. Symbols are VIRTUAL
        # addresses, so this must be `x` (virtual), never `xp` (physical) —
        # `xp` silently returns unrelated bytes and reports a false "free".
        lock_line = ask(f"x/1xb 0x{int(lock, 16):016x}", 0.5)
    # RSP shares its line with RBP ("... RBP=… RSP=…"), so an anchored ^RSP=
    # never matches. Search anywhere in the reply. ANSI escapes from the
    # monitor's line editor must be stripped first.
    clean = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", regs)
    m = re.search(r"\bRSP=([0-9a-f]+)", clean)
    stack = ""
    if m:
        rsp = int(m.group(1), 16)
        if 0x1000 <= rsp < (1 << 48):
            dump = ask(f"x/96gx 0x{rsp:016x}", 0.8)
            words = []
            for line in dump.splitlines():
                l = line.split(":", 1)
                if len(l) != 2: continue
                for w in l[1].split():
                    try: words.append(int(w, 16))
                    except ValueError: pass
            # Keep only words that look like kernel .text return addresses; the
            # rest of the stack is pointers and saved flags that symbolize to
            # noise. Bounds come from the caller (arg 4), not guessed here.
            lo = hi = 0
            if "-" in trange:
                try:
                    lo, hi = (int(x, 16) for x in trange.split("-", 1))
                except ValueError:
                    lo = hi = 0
            if hi > lo:
                words = [w for w in words if lo <= w < hi]
            stack = " ".join(f"{w:x}" for w in words[:24])
finally:
    s.close()
with open(out, "w") as fh:
    fh.write("\n".join(dead))
# RIP is the actionable datum: symbolise with `nm` on the matching kernel ELF.
# Unanchored + ANSI-stripped: the monitor echoes on a shared line with other
# registers, so `^RIP=` misses.
m = re.search(r"\bRIP=([0-9a-f]+)", re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", regs))
rip = m.group(1) if m else ""
held = ""
if lock:
    m = re.search(r":\s+0x([0-9a-f]+)\s*$", lock_line, re.M)
    if m:
        held = "HELD" if int(m.group(1), 16) else "free"
    else:
        held = "unreadable"
print(rip, held, stack)
PY
}

run_probe() {
  local probe="$1"
  local log="$OUT/$probe.log" disk status=1 forbidden=""
  local sock="$OUT/mon-$probe.sock" monlog="$OUT/$probe.monitor.txt"
  local qerr="$OUT/$probe.qemu.txt"
  disk="$(make_disk "$probe")" || { echo "FAIL $probe  (disk assembly)"; return; }

  cp "$BOOTIMG" "$OUT/boot-$probe.bin"
  rm -f "$log" "$monlog" "$sock" "$qerr" "$OUT/vnc-$probe.sock" "$OUT/qmp-$probe.sock"
  # Keep stderr: when QEMU refuses to start (image write lock from a leftover
  # instance, missing KVM, bad -device) the ONLY explanation is on stderr, and
  # discarding it turns a one-line diagnosis into a bare "no serial output".
  qemu-system-x86_64 -cpu qemu64,+popcnt,+abm,+bmi1,+bmi2,+movbe \
    -drive format=raw,file="$OUT/boot-$probe.bin" \
    -drive file="$disk",if=none,format=raw,id=hdr0 \
    -device virtio-blk-pci,drive=hdr0 \
    -m 512M -display none -no-reboot \
    -serial "file:$log" \
    -monitor "unix:$sock,server,nowait" \
    -device virtio-net-pci,netdev=net0 -netdev user,id=net0 \
    $(probe_qemu_extra "$probe") \
    >/dev/null 2>"$qerr" &
  local qpid=$!
  local HELPER_PID=""
  local helper="$(probe_host_helper "$probe" "$sock" "$log")"
  if [ -n "$helper" ]; then
    ${helper} >"$OUT/$probe.helper.txt" 2>&1 &
    HELPER_PID=$!
  fi

  local expect fail deadline died=0
  expect="$(probe_expect "$probe")"
  fail="$(probe_fail_re "$probe")"
  deadline=$((SECONDS + TIMEOUT))
  while kill -0 "$qpid" 2>/dev/null && [ "$SECONDS" -lt "$deadline" ]; do
    if [ -s "$log" ]; then
      if [ -n "$fail" ]; then
        forbidden="$(grep -aE "$fail" "$log" | head -1 || true)"
        [ -n "$forbidden" ] && { status=1; break; }
      fi
      if grep -aqE "$expect" "$log"; then status=0; break; fi
    fi
    sleep 0.2
  done
  # Distinguish "QEMU exited on its own" (panic / early shutdown) from "we hit
  # the deadline and had to kill a still-running guest". Both leave status=1,
  # but only the latter is a hang, and reporting a crash as a timeout sends the
  # reader hunting for a deadlock that is not there.
  kill -0 "$qpid" 2>/dev/null || died=1

  local rip="" held="" stack="" note=""
  if [ "$status" -ne 0 ] && [ "$died" -eq 0 ]; then
    # Capture CPU state before killing: a timeout is otherwise an unactionable
    # "it hung". RIP + CR2 usually name the exact spinning lock or fault site.
    local lock_addr="" trange="" elf
    elf="$(kernel_elf 2>/dev/null)"
    lock_addr="$(sym_addr 'ziqa_kernel::memory::FRAME_ALLOCATOR')"
    trange="$(text_range)"
    read -r rip held stack <<<"$(monitor_postmortem "$sock" "$monlog" "$lock_addr" "$trange")"
    # CR2 lives in the monitor's register dump (full width); the serial log only
    # carries it when the kernel chose to print a page-fault line.
    local cr2
    cr2="$(sed -e 's/\x1b\[[0-9;]*[A-Za-z]//g' "$monlog" 2>/dev/null \
          | grep -aoE '\bCR2=[0-9a-f]{6,}' | head -1 | cut -d= -f2)"
    [ -n "$cr2" ] || cr2="$(grep -aoE 'addr=0x[0-9a-f]+' "$log" 2>/dev/null | tail -1 | grep -oE '[0-9a-f]+$')"
    local parts=()
    [ -n "$rip" ] && parts+=("rip=$(symbolize "$rip")")
    [ -n "$cr2" ] && parts+=("CR2=0x$cr2")
    [ -n "$held" ] && parts+=("FRAME_ALLOCATOR=$held")
    # A bare `note="$note X"` leaves a leading space; join deliberately.
    note="${parts[0]:-}"
    for p in "${parts[@]:1}"; do note="$note; $p"; done
  fi
  # A vCPU spinning in-kernel with IRQs off ignores SIGTERM, so a plain `kill`
  # leaks the instance; the leftover then holds a write lock on the disk image
  # and every later run dies with an empty serial log. Escalate, then wait.
  kill "$qpid" 2>/dev/null || true
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    kill -0 "$qpid" 2>/dev/null || break
    sleep 0.2
  done
  if kill -0 "$qpid" 2>/dev/null; then kill -9 "$qpid" 2>/dev/null || true; fi
  wait "$qpid" 2>/dev/null || true
  if [ -n "$HELPER_PID" ]; then kill "$HELPER_PID" 2>/dev/null || true; wait "$HELPER_PID" 2>/dev/null || true; HELPER_PID=""; fi

  # Belt and braces: any instance still holding THIS disk image would poison the
  # next run. Match the full image path, not the basename: matching "disk-mmap.img"
  # also matches a concurrent run of this same script and kills its healthy guest.
  if command -v pgrep >/dev/null 2>&1; then
    pkill -9 -f "$disk" 2>/dev/null || true
  fi

  local post=""
  if [ "$status" -eq 0 ] && [ -n "$(probe_host_check "$probe")" ]; then
    post="$(probe_host_check "$probe" 2>&1)"
    [ $? -eq 0 ] || status=1
  fi
  if [ "$status" -eq 0 ]; then
    echo "PASS $probe  $(grep -aE "$expect" "$log" | head -1 | cut -c1-150)${post:+; $post}"
  elif [ -n "$forbidden" ]; then
    echo "FAIL $probe  $forbidden"
  elif [ ! -s "$log" ]; then
    # Empty serial almost always means QEMU died at startup; its stderr says why.
    local why
    why="$(head -c 200 "$qerr" 2>/dev/null | tr '\n' ' ')"
    echo "FAIL $probe  (no serial output${why:+; qemu: $why})"
  else
    # Report the last thing the probe managed to do, plus the frozen RIP and
    # frame-allocator lock byte, so a hang names the kernel symbol and says
    # whether the spinning lock was held (self-deadlock) or free (lost wakeup).
    local last halt
    last="$(grep -aE '\[UL\]|\[Syscall Debug\]' "$log" | tail -1 | cut -c1-90)"
    # A kernel exception handler that halts prints its reason before the `hlt`
    # loop, so the log says more than the monitor's RIP does (which lands in the
    # handler's own spin). Surface it, or the failure is misread as a timeout.
    halt="$(grep -aoE 'EXCEPTION: [A-Z ]+|PANIC[^|]*|kernel panic[^|]*' "$log" | head -1)"
    if [ "$died" -eq 1 ]; then
      echo "FAIL $probe  (guest exited early${halt:+; $halt}; last: ${last:-none})"
    elif [ -n "$halt" ]; then
      echo "FAIL $probe  ($halt — kernel halted, not a hang${note:+; $note})"
      echo "        last: ${last:-none}"
    elif [ -n "$note" ]; then
      echo "FAIL $probe  (timeout ${TIMEOUT}s; $note; last: ${last:-none})"
    else
      echo "FAIL $probe  (timeout ${TIMEOUT}s; last: ${last:-none})"
    fi
    if [ -n "$stack" ]; then
      # Return addresses found on the frozen stack, nearest symbol first. These
      # name the frames BELOW the spinner — i.e. who took the lock and never
      # released it, which RIP alone cannot show. Symbolized in one nm pass.
      local hex="" w
      for w in $stack; do hex="$hex 0x$w"; done
      echo "        stack: $(symbolize_many $hex | paste -sd'|' -)"
    fi
    [ -s "$monlog" ] && echo "        post-mortem: $monlog   log: $log"
  fi
}

# -------------------------------------------------------------------- main
build_kernel
build_shlib || exit 1

echo "[ul-probe] static probes"
for p in $(probe_build_names); do
  case "$p" in
    shlib) cp -f "$OUT/glprobe" "$OUT/bin-shlib" ;;
    auxv)  # dynamic: the interpreter's view of the auxv differs from a static
           # binary's (AT_BASE appears, and glibc reads the page size from it),
           # which is the configuration that crashes inside libc.
           gcc -O2 -o "$OUT/bin-auxv" "$(probe_source auxv)" ;;
    *)     "${ZC[@]}" -o "$OUT/bin-$p" "$(probe_source "$p")" ;;
  esac
done

names="$(probe_names)"
[ "$PROBE" != "all" ] && names="$PROBE"

echo "[ul-probe] output: $OUT"
results=()
for p in $names; do
  [ -f "$OUT/bin-$p" ] || { echo "ul-probe: unknown probe '$p'" >&2; exit 2; }
  results+=("$(run_probe "$p")")
done

echo
echo "=== ul-probe summary ==="
passed=0
for r in "${results[@]}"; do
  echo "  $r"
  case "$r" in PASS*) passed=$((passed+1));; esac
done
echo "  $passed/${#results[@]} passed"
[ "$passed" -eq "${#results[@]}" ]
