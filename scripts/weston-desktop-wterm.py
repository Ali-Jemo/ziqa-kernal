#!/usr/bin/env python3
"""Desktop-shell + weston-terminal smoke on ZiqaKernel (QEMU TCG).

Reuses a known-good FAT image, stages the rebuilt wterm + Tokyo Night assets,
boots, waits for configure/redraw/present, optionally injects keys via QMP,
then screendumps and prints a color summary.

  python3 scripts/weston-desktop-wterm.py
  SRC_DISK=/tmp/ziqa-weston-wterm25/disk.img python3 scripts/weston-desktop-wterm.py
"""
from __future__ import annotations

import json
import os
import shutil
import signal
import socket
import subprocess
import time
from collections import Counter
from pathlib import Path

from PIL import Image

ROOT_DIR = Path(__file__).resolve().parents[1]
OUT = Path(os.environ.get("WTERM_OUT", "/tmp/ziqa-weston-wterm41"))
SRC_DISK = Path(
    os.environ.get(
        "SRC_DISK",
        # Prefer latest durable desktop FAT; fall back to earlier greened images.
        next(
            (
                p
                for p in (
                    "/tmp/ziqa-weston-wterm40/disk.img",
                    "/tmp/ziqa-weston-wterm39/disk.img",
                    "/tmp/ziqa-weston-wterm38/disk.img",
                    "/tmp/ziqa-weston-wterm37/disk.img",
                    "/tmp/ziqa-weston-wterm36/disk.img",
                    "/tmp/ziqa-weston-wterm35/disk.img",
                    "/tmp/ziqa-weston-wterm34/disk.img",
                    "/tmp/ziqa-weston-wterm33/disk.img",
                    "/tmp/ziqa-weston-wterm31/disk.img",
                    "/tmp/ziqa-weston-wterm25/disk.img",
                )
                if Path(p).exists()
            ),
            "/tmp/ziqa-weston-wterm39/disk.img",
        ),
    )
)
BOOT = Path(
    os.environ.get(
        "BOOTIMG",
        str(
            ROOT_DIR
            / "target/x86_64-unknown-none/release/bootimage-ziqa-kernel.bin"
        ),
    )
)
# Weston DRM smoke needs exclusive userspace DRM + UL-TEST.CMD (not the
# default full kernel / DemoClient path). wterm30 showed why: a stock
# bootimage ignores UL-TEST.CMD and floods serial with compositor refresh.
KERNEL_FEATURES = os.environ.get(
    "WTERM_KERNEL_FEATURES",
    "drm fat32 net skip-self-tests ul-test vfs",
)
BUILD_KERNEL = os.environ.get("WTERM_BUILD_KERNEL", "1") == "1"
WTERM_BUILD = Path(os.environ.get("WTERM_BUILD", "/tmp/weston-drm"))
# Prefer a known-good musl/Ziqa shell; host Arch busybox RELRO-faults under our ELF loader.
ZSH = Path(
    os.environ.get(
        "ZSH_STATIC",
        next(
            (
                p
                for p in (
                    "/tmp/ziqa-wterm18/zsh",
                    str(ROOT_DIR / "userspace/busybox-1.36.1/busybox"),
                )
                if Path(p).exists()
            ),
            str(ROOT_DIR / "userspace/busybox-1.36.1/busybox"),
        ),
    )
)
FONTS_CONF = Path("/tmp/ziqa-weston-fonts/fonts.conf")
SEND_KEYS = os.environ.get("WTERM_SEND_KEYS", "1") == "1"
# ponytail: default none for headless smoke; set gtk/sdl to watch live
DISPLAY_BACKEND = os.environ.get("WTERM_DISPLAY", "none")
USE_KVM = os.environ.get("WTERM_KVM", "1") == "1"
# TCG desktop bring-up often exceeds 200s under load (wterm63).
WAIT_SECS = int(os.environ.get("WTERM_WAIT", "200"))
KEEP_QEMU = os.environ.get("WTERM_KEEP", "0") == "1"
# Seconds wterm sleeps before display_create so desktop-shell owns theme first.
# Fast theme (skip-cursors) makes 2 enough; 0 races roundtrip (wterm65).
WTERM_DELAY_SECS = int(os.environ.get("WTERM_DELAY", "2"))


def mcopy(disk: Path, src: Path, dest: str) -> None:
    subprocess.check_call(["mcopy", "-o", "-i", f"{disk}@@1M", str(src), dest])


def mmd(disk: Path, path: str) -> None:
    subprocess.run(["mmd", "-i", f"{disk}@@1M", "-D", "s", path], check=False)


def mdel(disk: Path, path: str) -> None:
    subprocess.run(["mdel", "-i", f"{disk}@@1M", path], check=False)


def qmp_connect(path: str) -> socket.socket:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(5)
    s.connect(path)
    s.recv(4096)
    s.sendall(b'{"execute":"qmp_capabilities"}\n')
    s.recv(4096)
    return s


def qmp_exec(s: socket.socket, cmd: dict) -> bytes:
    s.sendall((json.dumps(cmd) + "\n").encode())
    return s.recv(8192)


def build_ul_test_kernel() -> None:
    """Rebuild the DRM+ul-test bootimage used by this smoke."""
    env = os.environ.copy()
    env["PATH"] = f"{Path.home() / '.cargo' / 'bin'}:{env.get('PATH', '')}"
    env["CARGO_MANIFEST_DIR"] = str(ROOT_DIR)
    cmd = [
        "cargo",
        "bootimage",
        "--release",
        "--target",
        "x86_64-unknown-none",
        "--bin",
        "ziqa-kernel",
        "--no-default-features",
        "--features",
        KERNEL_FEATURES,
    ]
    print("BUILD_KERNEL", " ".join(cmd), flush=True)
    subprocess.check_call(cmd, cwd=str(ROOT_DIR), env=env)
    print("BOOTIMG", BOOT, "size", BOOT.stat().st_size, flush=True)


def main() -> None:
    if not SRC_DISK.exists():
        raise SystemExit(f"missing SRC_DISK {SRC_DISK}")
    if BUILD_KERNEL:
        build_ul_test_kernel()
    if not BOOT.exists():
        raise SystemExit(f"missing BOOTIMG {BOOT}")

    print(
        subprocess.check_output(
            [
                "ninja",
                "-C",
                str(WTERM_BUILD),
                # libweston: [kbd] focus enter logs
                "libweston/libweston-16.so.0.0.1",
                # libinput-backend lives in drm-backend.so (eager pointer caps)
                "libweston/liblibinput-backend.a",
                "libweston/backend-drm/drm-backend.so",
                "clients/libtoytoolkit.a",
                "clients/weston-terminal",
                "clients/weston-desktop-shell",
                # Compositor plugin owns click-to-activate → kbd focus.
                "desktop-shell/desktop-shell.so",
            ],
            text=True,
        ),
        flush=True,
    )
    wterm = WTERM_BUILD / "clients/weston-terminal"
    desk = WTERM_BUILD / "clients/weston-desktop-shell"
    shell_so = WTERM_BUILD / "desktop-shell/desktop-shell.so"
    libweston = WTERM_BUILD / "libweston/libweston-16.so.0.0.1"
    drm_backend = WTERM_BUILD / "libweston/backend-drm/drm-backend.so"
    print(
        "WTERM_SIZE",
        wterm.stat().st_size,
        "DESK_SIZE",
        desk.stat().st_size,
        "SHELLSO",
        shell_so.stat().st_size if shell_so.exists() else 0,
        "LIBWESTON",
        libweston.stat().st_size if libweston.exists() else 0,
        "DRM_BACKEND",
        drm_backend.stat().st_size if drm_backend.exists() else 0,
        flush=True,
    )

    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir()
    disk = OUT / "disk.img"
    shutil.copy2(SRC_DISK, disk)

    mcopy(disk, wterm, "::/bin/wterm")
    mcopy(disk, wterm, "::/bin/weston-terminal")
    if desk.exists():
        mcopy(disk, desk, "::/libexec/weston-desktop-shell")
        mcopy(disk, desk, "::/lib/weston-desktop-shell")
    if shell_so.exists():
        mcopy(disk, shell_so, "::/lib/weston/desktop-shell.so")
    if libweston.exists():
        mcopy(disk, libweston, "::/lib/libweston-16.so.0")
        mcopy(disk, libweston, "::/lib/libweston-16.so")
    if drm_backend.exists():
        mcopy(disk, drm_backend, "::/lib/libweston-16/drm-backend.so")
    if ZSH.exists():
        mcopy(disk, ZSH, "::/bin/sh")
        mcopy(disk, ZSH, "::/bin/busybox")
        mcopy(disk, ZSH, "::/bin/ash")
        mcopy(disk, ZSH, "::/bin/zsh-static")
    mdel(disk, "::/wchild.log")

    # Skip FAT cursor-theme walks; window.c bakes a 16×16 arrow instead.
    (OUT / "ziqa.skip-cursors").write_text("1\n")
    mcopy(disk, OUT / "ziqa.skip-cursors", "::/ziqa.skip-cursors")
    # Let desktop-shell finish theme/fonts before wterm joins (TCG).
    delay = max(0, min(WTERM_DELAY_SECS, 60))
    (OUT / "ziqa.wterm-delay").write_text(f"{delay}\n")
    mcopy(disk, OUT / "ziqa.wterm-delay", "::/ziqa.wterm-delay")

    mmd(disk, "::/etc")
    mmd(disk, "::/etc/fonts")
    mmd(disk, "::/share")
    mmd(disk, "::/share/weston")
    # Fontconfig requires an existing, access()-writable cachedir. Pre-create
    # on FAT; prefer /run/fontconfig when the kernel seeds that ramfs dir
    # (long cache filenames are happier on ramfs than FAT LFN).
    mmd(disk, "::/tmp")
    mmd(disk, "::/tmp/fontconfig")
    fonts_conf = OUT / "fonts.conf"
    if FONTS_CONF.exists():
        shutil.copy2(FONTS_CONF, fonts_conf)
        text = fonts_conf.read_text()
        if "<cachedir>/run/fontconfig</cachedir>" not in text:
            text = text.replace(
                "<cachedir>/fat/tmp/fontconfig</cachedir>",
                "<cachedir>/run/fontconfig</cachedir>\n"
                "  <cachedir>/fat/tmp/fontconfig</cachedir>",
                1,
            )
            if "<cachedir>/run/fontconfig</cachedir>" not in text:
                text = text.replace(
                    "<fontconfig>",
                    "<fontconfig>\n  <cachedir>/run/fontconfig</cachedir>"
                    "\n  <cachedir>/fat/tmp/fontconfig</cachedir>",
                    1,
                )
            fonts_conf.write_text(text)
    else:
        fonts_conf.write_text(
            '<?xml version="1.0"?>\n'
            '<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">\n'
            "<fontconfig>\n"
            "  <dir>/fat/usr/share/fonts</dir>\n"
            "  <dir>/usr/share/fonts</dir>\n"
            "  <cachedir>/run/fontconfig</cachedir>\n"
            "  <cachedir>/fat/tmp/fontconfig</cachedir>\n"
            "  <alias><family>monospace</family>"
            "<prefer><family>DejaVu Sans Mono</family></prefer></alias>\n"
            "  <alias><family>sans-serif</family>"
            "<prefer><family>DejaVu Sans</family></prefer></alias>\n"
            "</fontconfig>\n"
        )
    mcopy(disk, fonts_conf, "::/etc/fonts/fonts.conf")
    # Drop on-screen keyboard helper — avoids seat focus fights under TCG.
    mdel(disk, "::/libexec/weston-keyboard")
    mdel(disk, "::/lib/weston-keyboard")
    mdel(disk, "::/usr/local/libexec/weston-keyboard")
    # Solid Tokyo Night fill only — full-size PNG scale-crop under TCG
    # starves peer clients (wterm27/28 hang after font metrics / xdg roundtrip).
    # Fail-closed: delete wallpaper even if a stale weston.ini reappears.
    mdel(disk, "::/usr/local/share/weston/background.png")
    mdel(disk, "::/share/weston/background.png")
    mdel(disk, "::/usr/share/weston/background.png")

    (OUT / "weston.ini").write_text(
        "[core]\n"
        "backend=drm-backend.so\n"
        "shell=desktop-shell.so\n"
        "repaint-window=8\n"
        "require-input=false\n"
        "idle-time=0\n"
        "\n"
        "[shell]\n"
        "client=/fat/usr/local/libexec/weston-desktop-shell\n"
        # Super may be intercepted by the host; Ctrl reaches the guest.
        "binding-modifier=ctrl\n"
        "background-color=0xff1a1b26\n"
        "panel-color=0xf01a1b26\n"
        "locking=false\n"
        "panel-position=top\n"
        "cursor-theme=ziqa\n"
        "cursor-size=32\n"
        "\n"
        # Empty path → text-backend skips launch (weston text-backend.c).
        # Leaving the default would ENOENT on every boot after we mdel the binary.
        "[input-method]\n"
        "path=\n"
        "\n"
        "[terminal]\n"
        "font=monospace\n"
        "font-size=16\n"
    )
    (OUT / "ul-test.cmd").write_text(
        "bin/weston --backend=drm --socket=wayland-0 --shell=desktop-shell.so -- "
        "/fat/bin/weston-terminal --shell=/fat/bin/sh\n"
    )
    mmd(disk, "::/xdg")
    mmd(disk, "::/xdg/config")
    mcopy(disk, OUT / "weston.ini", "::/xdg/config/weston.ini")
    mcopy(disk, OUT / "ul-test.cmd", "::/UL-TEST.CMD")
    mcopy(disk, OUT / "ul-test.cmd", "::/ul-test.cmd")

    shutil.copy2(BOOT, OUT / "boot.bin")
    serial = OUT / "serial.log"
    serial.write_text("")
    qmp_path = str(OUT / "qmp.sock")
    cmd = [
        "qemu-system-x86_64",
        "-drive",
        f"format=raw,file={OUT / 'boot.bin'}",
        "-drive",
        f"file={disk},if=none,format=raw,id=hdr0",
        "-device",
        "virtio-blk-pci,drive=hdr0",
        "-m",
        "1024M",
        "-display",
        DISPLAY_BACKEND,
        "-vga",
        "std",
        "-no-reboot",
        "-serial",
        f"file:{serial}",
        "-device",
        "virtio-net-pci,netdev=net0",
        "-netdev",
        "user,id=net0",
        # Default PS/2 kbd is enough for QMP send-key. Extra virtio
        # input devices made libinput/udev thrash under TCG (wterm27 hang).
        "-qmp",
        f"unix:{qmp_path},server,nowait",
    ]
    if USE_KVM and Path("/dev/kvm").exists():
        # KVM without -cpu host: host CPU model hung in wterm display_create
        # (wterm49). Plain kvm still beats TCG for present rate.
        cmd[1:1] = ["-enable-kvm"]
        print("ACCEL kvm", flush=True)
    else:
        cmd[1:1] = ["-accel", "tcg,thread=multi"]
        print("ACCEL tcg,thread=multi", flush=True)
    err = open(OUT / "qemu.err", "w")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=err)
    (OUT / "qemu.pid").write_text(str(proc.pid))
    print("QEMU_PID", proc.pid, flush=True)

    marks = [
        "UL-TEST",
        "[wterm] start",
        "skip cursor",
        "roundtrip",
        "[toy] xdg_surface configure",
        "create done",
        "display_run",
        "forkpty ok",
        "[wterm] redraw",
        "pty read",
        "[wterm] key",
        "kbd_focus",
        "[KBD]",
        "[EVKEY]",
        "[shell] click_to_activate",
        "[shell] activate_binding",
        "[shell] map activate",
        "[shell] click_to_activate pick_view",
        "[kbd] focus",
        "[kbd] send_key",
        "[li] key",
        "[toy] key DROP",
        "[toy] key EVT",
        "[toy] kbd enter",
        "[toy] seat caps",
        "[toy] ptr btn",
        "present first",
        "present ~",
        "error in client",
        "USER FAULT",
        "DemoClient",
        "Pango-WARNING",
    ]
    last = 0
    stall = 0
    keyed = False
    keyed_at = 0.0
    t0 = time.time()
    print(f"WAIT_SECS {WAIT_SECS} KEEP={int(KEEP_QEMU)} DELAY={WTERM_DELAY_SECS}", flush=True)
    while time.time() - t0 < WAIT_SECS:
        time.sleep(2)
        b = serial.stat().st_size if serial.exists() else 0
        d = b - last
        txt = serial.read_text(errors="replace") if serial.exists() else ""
        hit = [m for m in marks if m in txt]
        print(f"b={b} d={d} marks={hit}", flush=True)
        # Ignore tiny present-fps drips when judging stalls.
        stall = stall + 1 if d < 64 else 0
        last = b

        # wterm37: idle TCG often only presents once, so "present ~" (1 Hz
        # sampler needing ≥2 frames) never appeared and we STALLed with 0
        # clicks/keys. Wait for the terminal to own keyboard focus too:
        # Weston drops key events before map-activate focus.
        present_ok = ("present ~" in txt) or ("present first" in txt)
        focus_ready = (
            "[wterm] kbd_focus enter" in txt or "[kbd] focus enter" in txt
        )
        if (
            SEND_KEYS
            and not keyed
            and focus_ready
            and "[wterm] redraw" in txt
            and (present_ok or stall >= 2)
        ):
            try:
                s = qmp_connect(qmp_path)
                # Click via input-send-event (QEMU 11), then type hi+ret
                # with the same API (send-key alone was a no-op on some
                # builds). PS/2 kbd+mouse are default machine devices.
                def inp(events):
                    return qmp_exec(
                        s,
                        {
                            "execute": "input-send-event",
                            "arguments": {"events": events},
                        },
                    )

                def type_qcode(code: str) -> None:
                    for down in (True, False):
                        inp(
                            [
                                {
                                    "type": "key",
                                    "data": {
                                        "down": down,
                                        "key": {
                                            "type": "qcode",
                                            "data": code,
                                        },
                                    },
                                }
                            ]
                        )
                        time.sleep(0.05)

                # Weston pointer starts near output center (~640,480).
                # Avoid large pin-to-origin moves (−4000): they flood PS/2
                # packets and produced 0 [toy] ptr btn on wterm33/34.
                # wterm33 bbox ~(206,228)-(845,611), center ~(525,419) →
                # delta from center ≈ (−115,−61). Step in small REL chunks.
                def rel(dx: int, dy: int) -> None:
                    # PS/2 packets are ±127; split large deltas.
                    while dx != 0 or dy != 0:
                        sx = max(-127, min(127, dx))
                        sy = max(-127, min(127, dy))
                        inp(
                            [
                                {
                                    "type": "rel",
                                    "data": {"axis": "x", "value": sx},
                                },
                                {
                                    "type": "rel",
                                    "data": {"axis": "y", "value": sy},
                                },
                            ]
                        )
                        dx -= sx
                        dy -= sy
                        time.sleep(0.02)

                def click() -> None:
                    for down in (True, False):
                        inp(
                            [
                                {
                                    "type": "btn",
                                    "data": {
                                        "button": "left",
                                        "down": down,
                                    },
                                }
                            ]
                        )
                        time.sleep(0.25)

                # wterm39: pointer was at ~(22,69) after −100,−40 — not
                # output center. Fade/black surface ate the click. Map
                # activate already set [kbd] focus enter on wterm, so try
                # keys-only first; if that fails the next run can retarget.
                # Terminal bbox ~(206,228)-(845,611). From near-origin,
                # nudge into content with +520,+360 before click.
                if "[kbd] focus" in txt:
                    print("KEYS_ONLY (map activate already focused)", flush=True)
                else:
                    rel(520, 360)
                    time.sleep(0.5)
                    click()
                    time.sleep(2.0)
                for code in ("h", "i", "ret"):
                    type_qcode(code)
                    time.sleep(0.3)
                # Belt-and-suspenders: also send-key once.
                for code in ("h", "i", "ret"):
                    qmp_exec(
                        s,
                        {
                            "execute": "send-key",
                            "arguments": {
                                "keys": [{"type": "qcode", "data": code}]
                            },
                        },
                    )
                    time.sleep(0.2)
                s.close()
                print("SENT_KEYS click+hi+ret", flush=True)
                keyed = True
                keyed_at = time.time()
                stall = 0
            except Exception as e:
                print("send-key fail", e, flush=True)

        if (
            keyed
            and "[kbd] send_key OK" in txt
            and "[wterm] key" in txt
        ):
            print("KEY_OK", flush=True)
            break
        if keyed and keyed_at and time.time() - keyed_at >= 20:
            print("KEY_TIMEOUT", flush=True)
            break
        if "[wterm] redraw" in txt and present_ok and stall >= 3:
            if not SEND_KEYS or keyed:
                if SEND_KEYS and "[wterm] key" not in txt and stall < 8:
                    continue
                break
        if "DemoClient" in txt and "UL-TEST" not in txt and "[wterm] start" not in txt:
            print("WRONG_BOOTIMG (DemoClient, missing ul-test feature)", flush=True)
            break
        if stall >= 12 and "display_run" in txt and b > 160000:
            if SEND_KEYS and not keyed:
                # Inject path should have fired at stall>=2; don't hang the run.
                print("STALL_BEFORE_KEYS", flush=True)
            else:
                print("STALL", flush=True)
            break
        if stall >= 20 and "[wterm] start" not in txt and b > 50000:
            print("NO_UL_TEST", flush=True)
            break

    snap = OUT / "snap.ppm"
    bga_raw = OUT / "bga.raw"
    try:
        s = qmp_connect(qmp_path)
        # Default screendump is the graphic console (stdvga/BGA). Quote the
        # pmemsave path — HMP treats bare `/tmp/...` as division expressions.
        print(
            "qmp",
            qmp_exec(
                s,
                {
                    "execute": "screendump",
                    "arguments": {"filename": str(snap)},
                },
            ),
            flush=True,
        )
        print(
            "pmemsave",
            qmp_exec(
                s,
                {
                    "execute": "human-monitor-command",
                    "arguments": {
                        "command-line": f'pmemsave 0xFD000000 4915200 "{bga_raw}"'
                    },
                },
            ),
            flush=True,
        )
        s.close()
    except Exception as e:
        print("qmp fail", e, flush=True)

    time.sleep(1)
    if KEEP_QEMU:
        print(f"KEEP_QEMU pid={proc.pid} qmp={qmp_path}", flush=True)
    else:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()

    subprocess.run(
        [
            "mcopy",
            "-n",
            "-i",
            f"{disk}@@1M",
            "::/wchild.log",
            str(OUT / "wchild.log"),
        ],
        check=False,
    )
    txt = serial.read_text(errors="replace")
    keys = [
        "UL-TEST",
        "[wterm] start",
        "skip cursor",
        "roundtrip",
        "[toy] xdg_surface configure",
        "create done",
        "display_run",
        "forkpty ok",
        "[wterm] redraw",
        "pty read",
        "[wterm] key",
        "kbd_focus",
        "[KBD]",
        "[EVKEY]",
        "[i8042]",
        "[shell] click_to_activate",
        "[shell] activate_binding",
        "[shell] map activate",
        "[shell] click_to_activate pick_view",
        "[kbd] focus",
        "[kbd] send_key",
        "[li] key",
        "[toy] key DROP",
        "[toy] key EVT",
        "[toy] kbd enter",
        "[toy] seat caps",
        "present first",
        "present ~",
        "error in client",
        "USER FAULT",
        "DemoClient",
        "Pango-WARNING",
        "file-not-found",
        "button-debounce",
        "too slow",
        "[toy] ptr btn",
    ]
    print("SUMMARY", {k: txt.count(k) for k in keys}, flush=True)
    print(
        "wterm/toy lines",
        [
            ln
            for ln in txt.splitlines()
            if "[wterm]" in ln
            or "[toy]" in ln
            or "[shell]" in ln
            or "[kbd]" in ln
            or "present" in ln
        ][:80],
        flush=True,
    )

    def summarize_ppm(label: str, path: Path) -> None:
        if not path.exists() or path.stat().st_size < 64:
            print(label, "MISSING", flush=True)
            return
        im = Image.open(path).convert("RGB")
        if label == "snap":
            im.save(OUT / "snap.png")
        c = Counter(im.getdata())
        top = c.most_common(6)
        total = im.size[0] * im.size[1]
        tn = sum(
            v
            for (r, g, b), v in c.items()
            if abs(r - 26) <= 4 and abs(g - 27) <= 4 and abs(b - 38) <= 6
        )
        panel = sum(
            v
            for (r, g, b), v in c.items()
            if abs(r - 36) <= 8 and abs(g - 40) <= 8 and abs(b - 59) <= 12
        )
        mag = sum(1 for (r, g, b) in c if r >= 250 and g <= 5 and b >= 250)
        print(
            label,
            "size",
            im.size,
            "unique",
            len(c),
            "top",
            top,
            "tn_frac",
            round(tn / total, 4),
            "panelish",
            panel,
            "magenta_colors",
            mag,
            flush=True,
        )

    summarize_ppm("snap", snap)

    if bga_raw.exists() and bga_raw.stat().st_size >= 16:
        raw = bga_raw.read_bytes()
        # BGA is little-endian XRGB8888 in guest memory.
        pix = []
        step = 32
        w, h = 1280, 960
        for y in range(0, h, step):
            for x in range(0, w, step):
                off = (y * w + x) * 4
                b, g, r = raw[off], raw[off + 1], raw[off + 2]
                pix.append((r, g, b))
        c = Counter(pix)
        non = 0
        for i in range(0, len(raw) - 3, 4):
            if raw[i] | raw[i + 1] | raw[i + 2]:
                non += 1
                if non > 200:
                    break
        print(
            "bga.raw",
            "bytes",
            len(raw),
            "sample_unique",
            len(c),
            "top",
            c.most_common(4),
            "nonblack_scan",
            non,
            flush=True,
        )
    else:
        print("NO BGA RAW", flush=True)
    print("DONE", flush=True)


if __name__ == "__main__":
    main()
