# Vendored Wayland stack

Upstream sources used to bring the Wayland protocol to ZiqaKernel's Linux ABI.
Neither tree is modified; they are reference sources for the ABI work and for
rebuilding the guest binaries that run under `ul-test`.

| Tree | Version | Upstream |
|---|---|---|
| `weston-16.0.1/` | 16.0.1 | https://gitlab.freedesktop.org/wayland/weston |
| `wayland-1.26.0/` | 1.26.0 | https://gitlab.freedesktop.org/wayland/wayland |

## What runs where

- The **client** library is stock upstream `libwayland-client` built for x86_64
  and placed at `/fat/lib/` in the test disk image. Its protocol code is the
  acceptance oracle: if upstream libwayland is happy, the ABI is right.
- The **server** is `src/wayland/server.rs`, a kernel-side implementation of the
  core protocol (`wl_display`, `wl_registry`, `wl_compositor`, `wl_shm`,
  `xdg_shell`). It is not built from these sources.
- `weston` 16.0.1 is the end-to-end stress case; it drives far more of the
  protocol than the smoke client.

## Building the kernel side

The in-kernel server is behind a feature that is **not** part of `default`/`full`:

```sh
cargo bootimage --release --target x86_64-unknown-none --bin ziqa-kernel \
  --no-default-features \
  --features "skip-self-tests ul-test vfs fat32 net wayland"
```

Without `wayland` no server is compiled in, and clients block forever in
`connect()` waiting for a peer that never accepts.

## Verification

```sh
make wayland-smoke   # stock libwayland-client: connect, registry, xdg
                     # configure, memfd+SCM_RIGHTS, attach, frame callbacks
make test            # kernel self-tests, must stay green
./scripts/ul-probe.sh  # Linux ABI probes
```

## Weston 16 DRM bring-up (ul-test)

Boot with exclusive DRM userspace (no in-kernel `wayland` server feature):

```sh
cargo bootimage --release --target x86_64-unknown-none --bin ziqa-kernel \
  --no-default-features \
  --features "drm fat32 net skip-self-tests ul-test vfs"
# UL-TEST.CMD: bin/weston --backend=drm --socket=wayland-0
```

Known kernel fixes required for this path:

| Symptom | Cause | Fix |
|---|---|---|
| `caught signal 15` then `12` right after helpers launch | `signal:` fds always epoll-readable; libwayland runs `on_term_signal` | `epoll`/`poll` report no readiness for `signal:` |
| Guest dies on first real scanout | `DrmDevice::present` added `phys_offset` to an already-virtual BGA addr and used bpp as pitch | present uses virt addr + `width*(bpp/8)` pitch |
| `message too short, bind(usun)` / desktop-shell disconnect | `socket.remove` rehomed a forked socketpair end without retargeting `peer.paired` | retarget peer on rehome; alias close drops name only |
| socketpair parent→child EAGAIN after fork rehome | `sys_read` AF_UNIX blocking loop called `sleep_ms` without `schedule()`, so the child busy-spun while Blocked and the parent never ran | call `SCHEDULER.schedule()` after `sleep_ms`; Connected+unpaired writes return EPIPE (not silent `tx_buf`) |
| Kernel compositor / Wayland kthread stomps BGA during DRM ul-test | `main` spawned `compositor_main` whenever BGA/VirtIO display came up, even under `ul-test` | skip in-kernel compositor (+ wayland server) when `ul-test` is set |
| `Unimplemented syscall: 288` while clients connect | `accept4` (x86_64 NR 288) missing; libwayland prefers it over `accept` | `SYS_ACCEPT4` aliases existing `sys_accept` (CLOEXEC/NONBLOCK flags ignored for now) |
| `weston -- client` appears stuck on configure | `--` client blocks in `connect` until the compositor event loop accepts; configure arrives after `weston-desktop-shell` is up (live7/11 `WLPROBE PASS`). Artificial pre-connect sleep can starve TCG (live8). | Wait for configure in-client; do not sleep before `wl_display_connect` |
| `connect` times out while weston dlopens helpers | AF_UNIX connect waited only 20s guest; epoll is sampled (50ms) and weston may stay out of `epoll_wait` during desktop-shell load | `sys_connect` unix wait raised to 120s guest (`src/abi/linux/net.rs`) |
| `WLPROBE PASS` but screencap has no client pixels (Tokyo Night bg only) | Three stacked bugs: (1) CRTC lacked `ACTIVE` so weston aborted atomic compile in userspace before `drmModeAtomicCommit`; (2) weston arms the repaint timer with a **1 ns** relative delay, which `read_timespec_ms` truncated to 0 → `timerfd_settime` disarmed → **zero** KMS commits; (3) `memfd::read_into` used raw phys addrs (not `frame_ptr`), so `present()` #PF'd every page and stalled the first atomic. Earlier “panel” colors were fb_console Tokyo Night, not Weston. | Advertise CRTC `ACTIVE`; round positive sub-ms timespecs up to 1 ms; `read_into` uses `frame_ptr`. Prove with kiosk-shell + configure-sized magenta (`live24`). |
| desktop-shell / weston-keyboard `SIGABRT` | fontconfig has no fonts on the FAT image | Prefer `--shell=kiosk-shell.so` for client paint proof |
| epoll always EPOLLIN on `/dev/dri/*` | Fell through to generic File readiness | Match `poll`: EPOLLIN only while flip events are queued |
| desktop-shell / weston-keyboard `SIGABRT` after `FcInit` | No `/etc/fonts/fonts.conf` on FAT; `sys_open` does not remap `/etc`→`/fat/etc` | Stage minimal `fonts.conf` + 8.3 Liberation TTFs under `/fat/usr/share/fonts`; set `FONTCONFIG_FILE=/fat/etc/fonts/fonts.conf` in `run_ul_test` |
| `Fatal glibc error: cannot get entropy for arc4random` while parsing fonts | `scheme::rand::fill` returned EAGAIN when RDRAND missing (QEMU TCG) | Prefer RDRAND; TSC-seeded SplitMix64 fallback so `getrandom`/`/dev/urandom` always fill |

Verified (`/tmp/ziqa-weston-live24` + cleaned `live25`, ~58s QEMU, `CLIENT_PAINT_OK True`):

- Boot: `--no-default-features --features "drm fat32 net skip-self-tests ul-test vfs"`
- UL-TEST: `bin/weston --backend=drm --shell=kiosk-shell.so --socket=wayland-0 -- /fat/bin/wlprobe`
- Atomic flip + `present` strip-copy into BGA; client `WLPROBE PASS`
- QEMU screendump 1280×960: **exact magenta `(255,0,255)` ≈ 1.20M pixels** (dominant); residual Tokyo Night only at untiled edges
- Earlier milestones still hold: `accept4`, unix connect wait, dumb FB + shadow, kiosk without fontconfig abort
- Temporary `[DRM] ATOMIC` / `present` / `DIRTYFB` / ioctl-sample bring-up logs removed; `live25` still `CLIENT_PAINT_OK True`

Also verified stock client (`/tmp/ziqa-weston-live26`, ~60s QEMU, `SIMPLESHM_OK True`):

- UL-TEST: `bin/weston --backend=drm --shell=kiosk-shell.so --socket=wayland-0 -- /fat/bin/simpleshm`
- Upstream `weston-simple-shm` (FAT name `simpleshm`); no Quitting / atomic / font abort
- Screendump dominated by animated RGB ring pixels (not Tokyo Night panel)

Desktop-shell verified (`/tmp/ziqa-weston-live28` soft-rand + `/tmp/ziqa-weston-live27b` `+rdrand`, `DESKTOP_SIMPLESHM_OK True`):

- UL-TEST: `bin/weston --backend=drm --socket=wayland-0 -- /fat/bin/simpleshm` (default desktop-shell)
- FAT: `/etc/fonts/fonts.conf`, `/usr/share/fonts/{SANS,SANSB,MONO,SERIF}.TTF`
- No Fontconfig default-config miss, no arc4random entropy abort, no SIGSTK
- Screendump: desktop background `(0,0,51)` + animated simple-shm RGB (not Tokyo Night-only)

FPS / full-desktop enhancements:

- Fixed `DRM_IOCTL_WAIT_VBLANK` match: constant was `0x643e`, Linux uses nr `0x3a` → `0x643a`
- When `DRM_VBLANK_EVENT` is set, queue a synthetic `DRM_EVENT_VBLANK` (Weston 16
  `start_repaint_loop` usually takes the non-EVENT timestamp path first; EVENT
  clients would otherwise hang forever in `epoll_wait`)
- `present()` strip size 32→128; 1 Hz `[DRM] present ~N fps` serial sample
- Mute `GPU_CONSOLE_ACTIVE` under `ul-test` so kernel println cannot stomp BGA
- Remap baked `/tmp/weston-drm-install/share/weston/*` → `/fat/share/weston/*`
- `/dev/ptmx` + `/dev/pts/N` dentries; Linux ABI rewrites to `pty:`; `SHELL=/fat/bin/sh`
- Clients on FAT: `wterm` (weston-terminal), `flower`, `editor`, `simpleshm`, `sh`

Verified FPS (`/tmp/ziqa-weston-shmfps`, GTK QEMU TCG, ~40s):

- UL-TEST: `bin/weston --backend=drm --shell=kiosk-shell.so --socket=wayland-0 -- /fat/bin/simpleshm`
- Serial: `[DRM] present ~3–6 fps` sustained (e.g. `~6 fps (7 frames / 1040 ms)`)
- Screendump 1280×960: animated RGB rings on white (`colorful_frac ≈ 0.90`)

Desktop-shell wallpaper (`/tmp/ziqa-weston-desk2` / `wterm3`):

- UL-TEST: `bin/weston --backend=drm --socket=wayland-0` (+ optional `-- /fat/bin/wterm`)
- Screendump: Tokyo Night–style wallpaper + top panel (not fb_console)
- `wterm` unblock (`/tmp/ziqa-weston-wterm7` → `wterm17`):
  - Root cause #1: `PtyScheme::close` destroyed the whole pair when forkpty's
    **child** closed its inherited master while the parent still held one →
    parent master EPOLLHUP → `io_handler` destroyed the terminal window;
    shell never reached `execve` (no 6th ELF / no `[execve]` log).
  - Kernel fix: do not remove the pty pair on master close (true refcount later).
  - Root cause #2: child `syscall(SYS_execve, path, argv, envp)` with **stack**
    `argv[]`/`envp[]` returned `errno=14` (`EFAULT`). gcc spilled XMM into the
    same frame slots after taking their addresses, so the kernel usercopied
    garbage pointers. Fix: keep path/argv/envp in `static` storage (and a
    minimal envp — full parent `environ` previously hung usercopy).
  - Verified `/tmp/ziqa-weston-wterm17`: `[fork] parent=4 child=7`,
    `[execve] ok pid=7 path=/fat/bin/sh`, `/fat/wchild.log` ends at
    `pid=7 exec /fat/bin/sh` (no fail line). Desktop wallpaper + panel paint;
    FPS ~3–12 on TCG.
  - Root cause #3 (no terminal window in screendump): `/fat/bin/sh` is bash
    needing `libreadline.so.8`. Child envp was minimal (`PATH`+`TERM` only) so
    the dynamic linker could not resolve readline → shell exited → PTY
    `EPOLLHUP` → `io_handler` destroyed the window before paint was obvious.
    Fixes: ship readline/ncurses on FAT; `LD_LIBRARY_PATH` in child envp;
    keep window on PTY HUP; static mini-shell `/fat/bin/sh` (`/tmp/ziqa-wterm18/zsh`).
  - Root cause #4 (wterm18 hang): measuring the full ASCII glyph string via
    Cairo/fontconfig under TCG+VFS stalled after opening `mono.ttf`. Fast path
    measures `"M"` only; `create done` now logs.
  - Root cause #5 (still no window): `terminal_resize()` only schedules xdg
    configure; cells stayed `0x0` and redraw stays **inhibited until configure**.
    Pre-allocate with `terminal_resize_cells(80,24)`. Do **not** call
    `window_uninhibit_redraw` before configure — wterm20 got
    `error in client communication (pid 4)` / black screendump.
  - Root cause #6 (configure never reached toytoolkit): after `window_create`'s
    initial commit, wterm did Cairo/font work + `forkpty` before `display_run`,
    so the first xdg configure was never waited on. Fix: `wl_display_roundtrip`
    after `terminal_create` (before fork). wterm22 kiosk proof:
    `[toy] xdg_surface configure serial=2`, resize `1920x1080`, redraw
    `cells=239x67`, pty read 23 bytes, **no** client error; screendump
    `unique=121`, `term_blue_frac≈0.99` (fullscreen kiosk blue terminal).
  - Root cause #7 (desktop-shell stall after `[wterm] start`): concurrent
    Bibata cursor theme walks on FAT (desktop-shell + wterm `create_cursors`)
    never finished under TCG. Fix: `/fat/ziqa.skip-cursors` short-circuits
    toytoolkit `create_cursors`.
  - **Verified `/tmp/ziqa-weston-wterm25` (desktop-shell + wterm)**:
    configure → resize `650x410` → redraw → pty read → `present ~3 fps`;
    screendump `unique=723`, `term_blue_frac≈0.21`, bbox≈`(206,351)-(845,750)`;
    window title "Wayland Terminal"; text `ZiqaTerm ready` / `ZiqaShell ready`
    / `ziqa$` visible. No client protocol error.
  - Enhancement pass (wterm26 / `scripts/weston-desktop-wterm.py`):
    Tokyo Night `#1a1b26` wallpaper asset; fonts.conf binds `sans.ttf` /
    `sansb.ttf` / `mono.ttf` by file; TN terminal palette (`#24283b` bg);
    QMP `send-key` probe for keyboard; durable smoke runner.
  - wterm26 gaps: wallpaper fell through to stock `pattern.png` (helper
    often misses `[shell]` so `background-image` stays NULL); titlebar
    Pango `"sans-serif Bold 10"` → `Liberation Sans Bold` file-not-found;
    QMP keys with no focus / no useful input path → 0 `[wterm] key`.
  - Fixes staged for wterm27+:
    - `cairo-util.c` title font → `"sans-serif 10"` (Regular).
    - `weston.ini` sets `background-color=0xff1a1b26` (no image).
    - fonts.conf aliases `Liberation Sans Bold` → `sansb.ttf`.
  - wterm27: TN wallpaper **works** (`tn_frac≈0.95`, solid `#1a1b26`) but
    wterm hung after font metrics / before `create done`. First blamed
    virtio-kbd/mouse; wterm28 (PS/2 only) still hung earlier at bold
    font select. Real cause: desktop-shell PNG fallback loaded a
    1280×960 wallpaper and cairo scale-crop under TCG starved peers.
  - wterm29 fix: `desktop-shell.c` NULL-config path paints solid
    `#1a1b26` (no PNG); smoke drops `background-image`. PS/2 + QMP
    `send-key` / `input-send-event`. Smoke: `scripts/weston-desktop-wterm.py`.
  - wterm29 result: map/redraw/present OK, `tn_frac≈0.73`, shell prompt
    visible; titlebar still Pango `Liberation Sans` file-not-found;
    QMP click reached libinput (`button-debounce … too slow`) but
    0 `[wterm] key`.
  - Root cause #8 (titlebar font): fonts.conf used `weight` less_eq/more
    tests; Pango's weight enums skipped both → no `file` bind. Fix:
    strong file binds for `sans-serif` / `Liberation Sans` with **no**
    weight tests; `cachedir=/tmp/fontconfig-cache`.
  - Root cause #9 (keys/clicks flaky): `evdev.rs` emitted zero `timeval`
    on `/dev/input/event*`. libinput debounce saw expiry ~67s in the
    past and warned "system is too slow". Fix: stamp events with
    `timer::uptime_ms()`. Smoke now uses `input-send-event` key qcodes
    (plus `send-key`), drops `weston-keyboard` helper from the FAT.
  - Root cause #10 (wterm30): stock `cargo bootimage` (no `ul-test`)
    ignored `UL-TEST.CMD` and ran DemoClient + in-kernel compositor
    refresh spam. Smoke now rebuilds with
    `--features "drm fat32 net skip-self-tests ul-test vfs"`
    (`WTERM_BUILD_KERNEL=1`, override via `WTERM_KERNEL_FEATURES`).
  - wterm31 (ul-test bootimage + stamped timeval): desktop green —
    configure/redraw/present, `tn_frac≈0.73`, panel + `ziqa$` prompt,
    shell exec in `wchild.log`. Titlebar Pango still
    `Liberation Sans` file-not-found (switched title to `monospace 10`).
    QMP click reached libinput debounce (−95ms “too slow”, not −67s);
    0 `[wterm] key` / `kbd_focus` — relative +640,+480 from center
    missed the window. Fixes for wterm32: pin pointer to (0,0) then
    click terminal spots; evdev stamp bias +250ms; smoke KEY_TIMEOUT.
  - Root cause #11 (wterm32): desktop-shell painted TN panel
    (`Activities` + clock) but wterm hung after skip-cursors inside
    `theme_create`/`blur_surface` — two concurrent Cairo blurs under
    TCG starve. Fix: skip shadow blur when `/fat/ziqa.skip-cursors`
    exists; stage `/fat/ziqa.wterm-delay` (default 8s) so wterm
    `display_create` waits for the shell; `[toy] theme_create` logs.
  - wterm33: create/redraw/present green (`tn_frac≈0.73`, panelish,
    bbox~(206,228)-(845,611)); no blur hang; no “too slow”. Still
    0 `kbd_focus` / 0 `[wterm] key`; Pango title `Liberation Mono`
    file-not-found.
  - Root cause #12 (wterm33 keys): evdev stamp bias +2s parked clicks
    ~2s ahead of guest MONOTONIC so libinput debounce held the button
    past the smoke script’s type window. Fix: bias +500ms (covers the
    ~345ms read→process lag from wterm31) and wait after clicks before
    keys. Titlebar: skip Pango when skip-cursors is set; draw with
    `cairo_select_font_face("monospace")` (same path as cell glyphs).
  - wterm34: paint green (`tn_frac≈0.67`, panelish↑); Pango-WARNING 0
    (cairo title path); still 0 `kbd_focus` / 0 `[wterm] key`.
  - Root cause #13 (wterm34 keys never reach evdev): `keyboard::init`
    cleared i8042 IRQ1 unless `orbital` / `you-shell-checkpoint`. The
    DRM/ul-test bootimage has neither, so QMP keys sat in the PS/2
    buffer while Weston only read `/dev/input/event0`. `read_stdin`
    polling never runs during DRM seat ownership. Fix: enable IRQ1
    when `drm` is set; skip `poll_ps2_keyboard` under `drm` so the ISR
    owns the buffer. Smoke also drops −4000 pin floods (split REL into
    ±127 chunks from output center) and logs `[toy] ptr btn`.
  - wterm36: IRQ1 fix + `[KBD]` diag. Clicks green (`[toy] ptr btn` 12);
    still 0 `kbd_focus` / 0 `[wterm] key`. Post-mortem: QMP keys **do**
    reach `[KBD]` when sent after `present` *without* a REL flood; the
    multi-hop mouse sequence before type could drop keyboard bytes.
    Root cause #14 (i8042 AUX race): mouse ISR drained OBF without
    requiring status bit5 (AUX), so keyboard scancodes could be eaten
    as mouse bytes (no `[KBD]`). Keyboard ISR now requires AUX clear;
    mouse ISR requires AUX set. Smoke wterm37: one gentle REL + click,
    then type; rebuild/stage `desktop-shell.so` with
    `[shell] click_to_activate` / `activate_binding` logs; `[EVKEY]` +
    `[toy] seat caps` to separate kernel→evdev vs seat focus failures.
  - wterm37 post-mortem: seat caps stayed `0x2` (kbd only) because
    Weston defers `weston_seat_init_pointer` until the first mouse
    event; smoke never injected because it gated on `present ~` and
    idle TCG only presented one frame (FPS sampler needs ≥2). Fixes for
    wterm38: eager pointer caps in `evdev_device_create`; `[DRM] present
    first frame` log; inject after redraw(+stall) without requiring
    `present ~`; `[kbd] focus enter` / `[shell] map activate` logs.
  - Root cause #15 (wterm38): seat caps green (`ptr=1 kbd=1`) and
    `[shell] click_to_activate` fired, then USER FAULT in
    `weston_surface_is_desktop_surface` (`cmp … 0x320(%rdi)` with
    `rdi=0`). Kernel VMA offset is RX-segment-relative
    (`+0x417c7` → ELF VA `0x1b000+0x417c7=0x5c7c7`), not ELF VA.
    `activate_binding` called `get_shell_surface(NULL)` when pointer
    focus had a NULL surface / `get_main_surface` walked to NULL.
    Fixes for wterm39: null-check in
    `weston_surface_is_desktop_surface` / `get_shell_surface` /
    `is_black_surface_view`; rich `[shell] activate_binding` logs;
    `click_to_activate` falls back to `pick_view` when focus is not a
    shell surface.
  - wterm39: crash gone. Map activate + `[kbd] focus enter` on wterm
    succeed. Click still misses: pointer at `(22,69)` hits
    `desktop shell fade surface` (black_surface → main_view with NULL
    surface). Kernel still gets `[EVKEY]` for typed `hi`+ret, but 0
    `[wterm] key`. wterm40: keys-only when focus already set; `[kbd]
    send_key` / `[li] key` / `[toy] key DROP` diagnostics; retarget
    REL to `+520,+360` when click is needed.
  - Core `dispatch_syscall` nr 59 still owns execve (do not delegate to
    `linux::sys_execve` — that path USER-FAULTed wterm in libexpat).
  - FPS demo: kiosk+simpleshm `/tmp/ziqa-weston-live` (~3–6 fps TCG).
  - Root cause #16 (wterm63/64): even with blur skipped, dual 128²
    `theme_create` under TCG hung after `[toy] theme_create…`. Fix:
    `theme_create fast` (4×4 solid frames) when `ziqa.skip-cursors`.
  - Root cause #17 (wterm57 dual cursor): baked Wayland arrow + kernel
    overlay. Fix: hide compositor cursor (`set_cursor NULL`); drop baked
    cursor; log hide once.
  - wterm66: `theme_create fast` + `WTERM_DELAY=2` + `WTERM_KEEP=1` →
    `display_run`, `present ~3–4 fps`, `KEY_OK`, `[pty] slave line read`,
    single soft cursor. Live: `/tmp/ziqa-weston-wterm66-live/`.
  - wterm73 UX: `MOUSE_GAIN=3`, soft-cursor skip no-op IRQs, FPS log in
    tenths every 2s (less serial). Always `--no-default-features` for
    ul-test bootimage (default `full` ≈2.4 MiB + USER FAULT in wterm).
    Plain KVM still hits `SEGMENT NOT PRESENT` — stay on TCG multi.
    Strip-buffer reuse under `present` stalled first flip; keep per-call
    `vec` + 480-row strips. Live: `/tmp/ziqa-weston-wterm73-live/`.
  - Root cause #18 (KVM #10, static triage): two latent SMP/APIC defects
    that TCG forgives but KVM enforces.
    - `smp::build_trampoline_gdt` data descriptor (offset 16) had flags
      `0xCF` (G|L|D|16-bit). The **L bit is code-only**; KVM rejects a
      data segment with L=1 → #10 when the trampoline `mov ss,0x10` /
      `mov ds,es,0x10` loads it. Fixed: flags → `0x80` (G only).
    - `apic::send_sipi` / `send_ipi_fixed` / `send_ipi_broadcast` wrote
      the IPI vector into **bits 0–7 of ICR.LOW** (the delivery-mode byte).
      Spec: vector goes in **bits 8–18** of ICR.LOW. A mis-encoded SIPI
      sends the AP to vector 0x18 (real-memory offset 0x180) instead of
      the trampoline at 0x700, leaving the AP with inconsistent segment
      state; reschedule/TLB IPIs land in the wrong IDT slot. Fixed:
      `((vector as u32) << 8) | ((mode as u32) << 8)`.
    - Both fixes are **latent under TCG** (single-CPU boots never call
      `boot_aps`; TCG does not validate GDT descriptor encoding or ICR
      layout). Under KVM with >1 CPU they are fatal.
    - TCG `make test` stays 80/80 after the fix. KVM verification
      pending (sandbox cannot run KVM).
  - Root cause #19 (wayland-smoke regression): `main.rs` had the
    `wayland` server spawn nested inside the `!ul-test` compositor guard,
    so any feature set that included both `ul-test` and `wayland` (the
    `wayland-smoke` build) never bound `/run/wayland-0` → client
    `connect()` got ECONNREFUSED (errno=111). Un-nested the spawn:
    the server now starts on **any** boot with `feature=wayland`; the
    in-kernel compositor still stays gated on `!ul-test`. Verified:
    `[Wayland] listening on /run/wayland-0` + `ULPASS:
    musl-wayland-shm`.

Licences: Weston is MIT; libwayland is MIT. See each tree's `COPYING`.
