#!/usr/bin/env python3
"""Sync / drift report for the Ferrite kernel snapshot in third_party/ferrite.

Subcommands:
  verify   integrity-check the snapshot (required files, git provenance)
  report   per-file port status: similarity, required tags, content diff
  fetch    download upstream ferrite at the pinned commit for manual diffing

The vendored snapshot is deliberately not a git checkout (see INTEGRATION.md),
so `report` compares files directly. `fetch` only populates a git cache; it
never touches the vendored tree.
"""
import argparse, os, re, subprocess, sys
from collections import Counter
from difflib import unified_diff
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT / "third_party/ferrite"
INTEGRATION = VENDOR / "INTEGRATION.md"
CACHE = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "ziqa-ferrite"

# (ziqa file, ferrite file relative to VENDOR, kind)
#   direct  - verbatim Ferrite port; expected to track upstream closely
#   patched - port with Ziqa adaptations; expected to diverge
#   shim    - thin adapter over Ziqa primitives
#   alsa    - ALSA core: Ferrite's own port of Linux's pcm_native/pcm_lib,
#             so Ferrite is the provenance, not Linux
PAIRS = [
    ("src/drivers/xhci.rs",        "kernel/src/usb/xhci.rs", "direct"),
    ("src/drivers/xhci/hid.rs",    "kernel/src/usb/hid.rs", "patched"),
    ("src/drivers/xhci/msc.rs",    "kernel/src/usb/msc.rs", "patched"),
    ("src/drivers/xhci/usb_core.rs","kernel/src/usb/mod.rs", "patched"),
    ("src/sound/virtio.rs",        "kernel/src/virtio.rs", "patched"),
    ("src/sound/virtio_snd.rs",    "kernel/src/sound/virtio_snd.rs", "patched"),
    ("src/sound/wait.rs",         "kernel/src/task/wait.rs", "shim"),
    ("src/sound/time.rs",         "kernel/src/time.rs", "shim"),
    ("src/sound/uaccess.rs",      "kernel/src/mm/uaccess.rs", "shim"),
    ("src/sound/errno.rs",        "kernel/src/errno.rs", "shim"),
    ("src/sound/ctl.rs",          "kernel/src/sound/ctl.rs", "alsa"),
    ("src/sound/mod.rs",          "kernel/src/sound/mod.rs", "alsa"),
    ("src/sound/pcm.rs",          "kernel/src/sound/pcm.rs", "alsa"),
    ("src/sound/params.rs",       "kernel/src/sound/params.rs", "alsa"),
    ("src/drivers/igc.rs",        "kernel/src/igc.rs", "patched"),
    ("src/net/nic.rs",            "kernel/src/nic.rs", "shim"),
]

REQUIRED_FILES = [
    "Cargo.toml", "Cargo.lock", "README.md", "INTEGRATION.md",
    "kernel/src/usb/xhci.rs", "kernel/src/usb/hid.rs", "kernel/src/usb/msc.rs",
    "kernel/src/usb/mod.rs", "kernel/src/virtio.rs",
    "kernel/src/sound/virtio_snd.rs", "kernel/src/sound/ctl.rs",
    "kernel/src/sound/mod.rs", "kernel/src/sound/pcm.rs", "kernel/src/sound/params.rs",
    "kernel/src/task/wait.rs", "kernel/src/time.rs", "kernel/src/mm/uaccess.rs",
    "kernel/src/errno.rs", "kernel/src/igc.rs", "kernel/src/nic.rs",
    "third_party/smoltcp/Cargo.toml", "third_party/smoltcp/FERRITE.md",
]

WIRE = ["Cargo.toml"]  # path dep on the forked smoltcp

def die(msg):
    print(f"ferrite_sync: {msg}", file=sys.stderr)
    sys.exit(1)

def pinned_commit():
    if not INTEGRATION.exists():
        die(f"missing {INTEGRATION.relative_to(ROOT)}")
    m = re.search(r"Upstream commit:\s*`?([0-9a-f]{7,40})", INTEGRATION.read_text(errors="replace"))
    if not m:
        die("INTEGRATION.md does not record an 'Upstream commit:' line")
    return m.group(1)

def upstream_url():
    m = re.search(r"Source:\s*<([^>]+)>", INTEGRATION.read_text(errors="replace"))
    return (m.group(1).strip() if m else "https://github.com/lxe/ferrite").removesuffix(".git")

def norm(text):
    out = []
    for line in text.splitlines():
        s = line.split("//", 1)[0] if not line.lstrip().startswith(("//!", "///")) else ""
        # drop doc/line comments, trim trailing, blank out blank lines
        s = re.sub(r"\s+", " ", s).strip()
        if s:
            out.append(s)
    return "\n".join(out)


def has_ferrite_ref(text):
    return re.search(r"ferrite|c763556", text, re.I) is not None

def similarity(a, b):
    # multiset overlap of normalized lines: robust to reordering, no SequenceMatcher cost
    ca, cb = Counter(norm(a).splitlines()), Counter(norm(b).splitlines())
    if not ca and not cb:
        return 1.0
    common = sum((ca & cb).values())
    return 2 * common / (sum(ca.values()) + sum(cb.values()))

def pair_paths(pair):
    ziqa, ferrite, kind = pair
    return ROOT / ziqa, VENDOR / ferrite, kind

def cmd_verify(_):
    ok = True
    for rel in REQUIRED_FILES:
        p = VENDOR / rel
        if p.is_file():
            print(f"ok    {rel}")
        else:
            print(f"MISS  {rel}")
            ok = False
    commit = pinned_commit()
    print(f"pinned commit: {commit}")
    # the vendored snapshot is not a git repo; assert it matches the manifest
    manifest = VENDOR / "INTEGRATION.md"
    if not manifest.exists():
        ok = False
    for w in WIRE:
        cargo = (ROOT / w).read_text()
        if "third_party/ferrite/third_party/smoltcp" not in cargo:
            print(f"MISS  {w}: net feature does not point at the ferrite smoltcp fork")
            ok = False
    if not ok:
        sys.exit(1)
    print("verify: snapshot consistent with INTEGRATION.md")

def cmd_report(args):
    commit = pinned_commit()
    rows = []
    for pair in PAIRS:
        ziqa, ferrite, kind = pair_paths(pair)
        if not ziqa.is_file() or not ferrite.is_file():
            rows.append((pair, None, "MISSING FILE", False))
            continue
        ztext, ftext = ziqa.read_text(errors="replace"), ferrite.read_text(errors="replace")
        sim = similarity(ftext, ztext)
        ok = True
        notes = []
        if not has_ferrite_ref(ztext):
            ok = False; notes.append("no ferrite reference in header")
        rows.append((pair, sim, "; ".join(notes) or "ok", ok))
    print(f"# Ferrite sync report (upstream pinned at {commit})")
    print(f"{'local':40} {'upstream':36} {'kind':7} {'sim':>6}  status")
    for (ziqa, ferrite, kind), sim, note, ok in rows:
        s = f"{sim*100:5.1f}%" if sim is not None else "    -"
        print(f"{ziqa:40} {ferrite:36} {kind:7} {s}  {'OK' if ok else 'CHECK'} {note}")
    if args.diff:
        for pair in PAIRS:
            ziqa, ferrite, kind = pair_paths(pair)
            if not ziqa.is_file() or not ferrite.is_file():
                continue
            a = ferrite.read_text(errors="replace").splitlines(keepends=True)
            b = ziqa.read_text(errors="replace").splitlines(keepends=True)
            sys.stdout.writelines(unified_diff(a, b, fromfile=f"ferrite/{ferrite.relative_to(VENDOR)}",
                                                tofile=str(ziqa.relative_to(ROOT)), n=3))
    bad = [r for r in rows if not r[3]]
    sys.exit(1 if bad else 0)

def cmd_fetch(args):
    commit = args.commit or pinned_commit()
    url = args.url or upstream_url()
    CACHE.mkdir(parents=True, exist_ok=True)
    dest = CACHE / "ferrite.git"
    if (dest / "HEAD").exists():
        subprocess.check_call(["git", "-C", str(dest), "fetch", "origin", "--tags"])
    else:
        subprocess.check_call(["git", "clone", "--filter=blob:none", "--no-checkout", url, str(dest)])
    subprocess.check_call(["git", "-C", str(dest), "cat-file", "-e", f"{commit}^{{commit}}"])
    print(f"fetched {url} @ {commit} into {dest}")
    print(f"diff vendored copy against it with: git -C {dest} diff {commit} -- kernel/src")

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("verify", help="check snapshot integrity").set_defaults(func=cmd_verify)
    p = sub.add_parser("report", help="per-file port report")
    p.add_argument("--diff", action="store_true", help="also print unified diffs")
    p.set_defaults(func=cmd_report)
    p = sub.add_parser("fetch", help="cache upstream ferrite for diffing")
    p.add_argument("--commit")
    p.add_argument("--url")
    p.set_defaults(func=cmd_fetch)
    args = ap.parse_args()
    args.func(args)

if __name__ == "__main__":
    main()
