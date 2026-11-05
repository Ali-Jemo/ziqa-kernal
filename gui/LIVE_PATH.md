# GUI Live Path — Ground Truth

> **Canonical reference** for which stack owns the screen.  
> **Updated:** 2026-07-14  
> **Rule:** Never attribute a capability from stack A to the live path of stack B.

---

## One rule

**Only one stack may own the framebuffer at a time.**  
Kernel boot feature gates enforce this (`src/main.rs`). Dual paint causes flicker, tearing, and two cursors.

---

## Three stacks (mutually exclusive)

| Stack | How you enable it | Who owns pixels | Damage / dirty rects? | Role |
|-------|-------------------|-----------------|------------------------|------|
| **YOU Shell** | `--features you-shell-checkpoint` | `you-shell-core` via `you_shell_checkpoint` → BGA | **No** — full-frame draw + full-frame present | **Product / research desktop spine** |
| **Orbital** | `--features orbital` (+ often `embed-orbital`); `make run-gui` | `gui/orbital-master` (BGA direct or scheme bridge) | **Yes** — `Compositor::schedule` / dirty rects | Redox-style compositor port; experimental / alternate |
| **Kernel compositor** | VirtIO GPU path **and** not `orbital` / not `you-shell-checkpoint` | `src/userspace/compositor.rs` (SHM surfaces, IPC ch 3) | Partial (surface dirty regions) | Protocol / SHM composite path |

### Product decision (roadmap)

For development planning and “what is the Ziqa desktop?”:

- **Spine = YOU Shell** (`you-shell-core` + `src/you_shell_checkpoint.rs`).
- Orbital and the kernel compositor are **sibling stacks**, not features of YOU Shell.
- Do **not** claim Orbital damage tracking as a YOU Shell capability until one present path is shared.

---

## YOU Shell (live product path)

### Entry

```text
feature: you-shell-checkpoint
src/main.rs
  → you_shell_checkpoint::run_shell_loop()
  → Shell::run_frame(display, input, time)
  → BgaDisplay::present()   // full backbuffer → BGA scanout
```

### Code map

| Piece | Path |
|-------|------|
| Shell state machine | `gui/you-shell-core/src/shell.rs` |
| Windows / chrome | `gui/you-shell-core/src/window.rs` |
| Cursor | `gui/you-shell-core/src/cursor.rs` |
| Primitives | `gui/you-shell-core/src/render.rs` |
| Kernel host | `src/you_shell_checkpoint.rs` |
| Host preview (no QEMU) | `gui/you-shell-host/` (SDL2) |

### Render model (verified)

1. `draw()` always paints full scene: background → nucleus → top rail → windows → dock → overlays → cursor.  
2. No dirty-flag skip in `you-shell-core`.  
3. `BgaDisplay::present()` copies **every pixel** of the backbuffer to scanout (`copy_nonoverlapping` over full frame).  
4. Present-copy has TSC instrumentation; that measures **full-frame blit cost**, not partial damage.

### What YOU Shell does **not** do (today)

- Damage / dirty-region compositing  
- SHM-backed third-party surfaces (built-in window `Kind`s only)  
- Orbital scheme protocol  
- Sharing the framebuffer with `compositor_main` or Orbital while active  

---

## Orbital (alternate path — has damage)

### Entry

```text
tools/run-gui.sh  →  KERNEL_FEATURES="orbital skip-self-tests embed-orbital …"
                  →  orbital ELF (often ziqa-bga-direct)
```

### Damage model (Orbital only)

- `gui/orbital-master/src/compositor.rs` — `redraws: Vec<Rect>`, `schedule()`, redraw paths  
- `gui/orbital-master/src/scheme.rs` — `handle_window_sync` with optional damage list  
- `gui/orbital-master/src/prof.rs` — dirty area / work-frame counters  

This is **real damage tracking**, but it is **not** on the YOU Shell path.

### Kernel bridge (when not BGA-direct)

- `src/scheme/orbital_bridge.rs` — window SHM + IPC to compositor channel 3  
- Still separate from `you-shell-core`

---

## Kernel compositor (SHM / IPC path)

### Entry

```text
VirtIO GPU init succeeds
AND feature you-shell-checkpoint is OFF
AND feature orbital is OFF
  → spawn_kthread(compositor_main)
```

### Role

- Surface registry, SHM attach, dirty composite, input keybindings  
- Used for protocol demos / non-Orbital / non-YOU-Shell boots  
- Must not run alongside Orbital (commented in `main.rs`) or YOU Shell checkpoint  

---

## How to boot each path

| Goal | Command / features |
|------|--------------------|
| YOU Shell desktop (product spine) | Build kernel with `--features you-shell-checkpoint` (and display init as required) |
| Orbital GUI (default script today) | `make run-gui` → `tools/run-gui.sh` (orbital + embed-orbital) |
| Host UI iteration without QEMU | `gui/you-shell-host` (same `you-shell-core`) |
| Native compositor demo | `tools/run-native-gui.sh` (`native-gui-demo`) |

**Important:** As of this document, **`make run-gui` launches Orbital**, not YOU Shell.  
If the product spine is YOU Shell, boot scripts and docs must say so explicitly — do not assume `run-gui` equals the report screenshots.

---

## Claim checklist (use before writing docs)

| Claim | Allowed if… |
|-------|-------------|
| “Desktop has Living Nucleus / dock / workspaces” | YOU Shell path |
| “Damage tracking / dirty regions” | Orbital compositor (or future shell work), **not** current YOU Shell |
| “60 FPS present ~750µs” | YOU Shell present-copy measurements only; full-frame |
| “SHM window surfaces + Flush” | Kernel compositor / orbital_bridge |
| “Same code on host and kernel” | `you-shell-core` + backend traits only |

---

## Related docs

| Doc | Role |
|-----|------|
| `gui/ZIQA_GUI_DEV_ROADMAP.md` | Development tracks (after ground truth) |
| `gui/GUI_REPORT.md` | Architecture report (must not overclaim damage on live YOU Shell) |
| `src/main.rs` | Feature-gated ownership of display |

---

*If this file and any other GUI doc disagree, this file wins until updated with code evidence.*
