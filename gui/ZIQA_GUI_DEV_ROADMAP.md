# Ziqa GUI Development Roadmap

> **Purpose:** Turn YOU Shell / Orbital from a research desktop demo into a full OS UI system.  
> **Focus:** Development velocity and system completeness — not only runtime FPS.  
> **Ground truth:** Live path is `you-shell-core` + `you_shell_checkpoint` (PID 2 / BGA).  
> **Date:** 2026-07-14  
> **Status of this doc:** Corrected after code audit + critique review.

---

## 0. Ground truth (code-verified)

| Claim | Reality |
|-------|---------|
| YOU Shell is the live desktop | **Yes** — `you-shell-checkpoint` → `Shell::run_frame` → BGA |
| Full-frame redraw every frame | **Yes** — `draw()` always paints background → chrome → windows → cursor |
| Full-frame present | **Yes** — `present()` copies entire backbuffer (`copy_nonoverlapping` all pixels) |
| Damage tracking on live path | **No** — not in `you-shell-core` |
| Damage tracking exists somewhere | **Yes** — Orbital `compositor.schedule()` / dirty rects + prof counters |
| Orbital ↔ shell unified | **No** — roadmap still has open IPC integration checkboxes |
| GUI_REPORT "damage tracking done" | **Overclaim** — true for Orbital code, false for live YOU Shell path |
| Screenshots prove partial redraw | **No** — only prove visual stability (uptime tick) |

**Principle:** Do not treat Orbital capabilities as YOU Shell capabilities until they share one present path.

---

## 1. What is already done (infrastructure)

Stable and demonstrated:

- Software desktop UI (`you-shell-core`): windows, dock, top bar, workspaces, tiling, cursor
- Backend traits: `DisplayBackend` / `InputBackend` / `TimeBackend` (host SDL2 + kernel BGA)
- Kernel present path with TSC present-copy instrumentation
- PS/2 keyboard + mouse input path
- Orbital port with damage scheduling (separate stack)
- Kernel compositor + SHM + `orbital_bridge` (IPC channel 3 path)
- Bitmap font (8×16, ASCII-ish)
- Host preview loop for fast UI iteration without QEMU

This is enough to **look like a desktop**. It is not yet enough to be a **full OS UI system** (apps, protocol, text, multi-process, durable services).

---

## 2. Decision rules (development, not FPS)

1. **One live owner of pixels** at a time (feature gate already protects this).
2. **Import > invent** for mature problem domains (text, protocol design patterns).
3. **Host-first iteration** for pure UI (`you-shell-host`); QEMU only for integration.
4. **Evidence over claims** — serial/TSC counters before marketing language in docs.
5. **no_std boundary is sacred** — never assume Linux/std crates drop into kernel.
6. **Research ideas go last**, documented as speculative until instrumented.

---

## 3. Tracks (ordered by ROI for a complete OS UI)

### Track 0 — Single source of truth — **DONE (2026-07-14)**

| Item | Status | Where |
|------|--------|--------|
| Canonical live-path doc | **Done** | [`LIVE_PATH.md`](LIVE_PATH.md) |
| Fix `GUI_REPORT.md` overclaims (damage = Orbital only) | **Done** | §0, §1, §4, §12–15, §19, §23 |
| Document feature paths: `you-shell-checkpoint` vs `orbital` vs kernel compositor | **Done** | `LIVE_PATH.md` + `GUI_REPORT` §0 |
| Product spine = YOU Shell | **Decided** | Planning uses YOU Shell; Orbital is alternate |

**Note:** `make run-gui` still launches **Orbital** today. Product spine boot is `you-shell-checkpoint` until scripts are aligned (roadmap near-term).

---

### Track A — App / surface model (makes it an OS UI)

Goal: third-party (or multi-process) windows, not only built-in `Kind`s.

| Step | Action | Notes |
|------|--------|-------|
| A1 | Define minimal surface API: create / damage / move / close / input | Can be Ziqa-native first |
| A2 | Wire SHM surfaces already in kernel compositor to shell chrome | Reuse `shm` + channel 3 |
| A3 | Spawn one real client (terminal or demo) as separate task | Proof of multi-process UI |
| A4 | Protocol study only: Smithay / Wayland concepts | **Read, do not depend** |

**Smithay (corrected stance):**

- Smithay is excellent **building blocks for hosted Wayland compositors**.
- It sits on `wayland-server`, Unix sockets, `calloop`, std environment.
- **Not** a `no_std` / in-kernel dependency.
- Use as **architecture reference** (surface lifecycle, damage, seat, xdg-shell concepts).
- Do **not** put Smithay on the critical path of ZiqaKernel boot.

---

### Track B — Render backend abstraction (speeds development)

You already have Display/Input/Time backends. Extend the same pattern:

```text
Shell / Scene
    → Renderer trait
        → SoftwareBackend (current put_pixel / fill_rect)   // default, proven
        → HostGpuBackend (optional, SDL/OpenGL later)
        → ExperimentalBackend (Vello CPU / other)          // feature-gated only
```

| Step | Action |
|------|--------|
| B1 | Extract `Renderer` from `render.rs` + window/chrome draw calls |
| B2 | Keep SoftwareBackend as default on kernel |
| B3 | Optional: evaluate Vello **CPU** only on **host** first |

**Vello (corrected stance):**

- Interesting for rich 2D; CPU path exists; still research-grade maturity.
- **Never** hard-depend for kernel path until host parity is proven.
- Fits Track B as an experimental backend, not a rewrite of the shell.

---

### Track C — Real text (Arabic / RTL / i18n) — high identity value

Current: 8×16 bitmap, effectively Latin.

| Step | Action |
|------|--------|
| C1 | Host-only text experiment with `cosmic-text` (+ HarfRust / swash) |
| C2 | Define kernel-safe subset: shaped glyph cache → software blit |
| C3 | Arabic UI strings in theme / window titles |
| C4 | Bidirectional layout for mixed AR/EN |

**cosmic-text (stance):** Strong candidate for **host tooling and offline shaping**; kernel integration must be carefully bounded (font assets, cache, no full OS font stack overnight).

---

### Track D — Desktop completeness (product feel)

From `GUI_REPORT` roadmap + gaps:

| Priority | Item |
|----------|------|
| P0 | Terminal: real keyboard line editing + scrollback |
| P0 | Window resize (report already lists it) |
| P1 | Context menus, About/Settings that read real kernel stats |
| P1 | App launcher that starts real processes (not only window kinds) |
| P2 | Drag-and-drop, themes, multi-monitor |

These turn a demo into something you can **daily-drive in QEMU**.

---

### Track E — Damage / present optimization (runtime, secondary)

Only after Track A/D feel solid — unless profiling proves present is the bottleneck.

| Step | Action |
|------|--------|
| E1 | Per-phase TSC in `draw_*` (you already have present TSC) |
| E2 | Dirty flags per window + cursor rect |
| E3 | Partial present copy of dirty union |
| E4 | Optional: adopt Orbital-style schedule on shell path |

Note: animated cursor forces some dirty area every frame; full 1280×960 clear is the real cost.

---

### Track F — Instrumentation + AI-assisted verification (not AI renderer)

Build what AI can actually use safely:

| Item | Purpose |
|------|---------|
| Frame phase counters | Evidence for any claim |
| Input event log ring | Reproduce hit-test bugs |
| Serial dump of shell state | LLM-friendly debug packets |
| Host screenshot + golden tests | Regression without QEMU |

**Allowed AI-native tooling (now):**

- AI Inspector: explain last N serial frames
- AI Profiler: summarize TSC histograms
- AI Memory Layer: incident notes → searchable error memory

**Not allowed as production path (speculative):**

- Generative “describe scene → pixels” at 60 FPS (breaks hit-testing determinism)
- Intent-only IPC without a concrete command schema

---

### Track G — WASM apps (use existing kernel WASM)

Kernel already has a WASM ABI path (feature-gated).

| Step | Action |
|------|--------|
| G1 | WASI 0.2-shaped **syscalls you control** for canvas/input (custom WIT ok) |
| G2 | One WASM GUI demo that blits into SHM surface |
| G3 | Revisit WASI 0.3 async later — runtime maturity on **your** interpreter matters more than upstream release date |

As of mid-2026, WASI 0.3 exists upstream; **your** VM may still only support a subset. Plan for capability you actually run.

---

### Track H — GPU (deliberately late)

VirtIO-GPU / Venus / Mesa BLOB paths are high effort on a custom OS.  
Keep software + SHM path as the research default until multi-app UI works.

---

## 4. Speculative research bin (not a schedule)

Document only — no sprint commitment:

- AI Scene Graph with Intent nodes
- AI Renderer as primary compositor
- “`ziqa create app` generates full GUI from prompt” as end-state vision
- Full Smithay-in-kernel fantasy

Promote an idea out of this bin only when:

1. Host prototype exists  
2. Determinism / hit-test story is written  
3. Failure mode is acceptable for a research OS  

---

## 5. Suggested 90-day sequence (development velocity)

```text
Weeks 1–2   Track 0 + E1 (truth + timers)
Weeks 2–5   Track D P0 (terminal I/O, resize) + host golden tests
Weeks 4–8   Track A1–A3 (one multi-process surface client)
Weeks 6–10  Track C1–C3 (Arabic on host → glyph blit path)
Weeks 8–12  Track G1–G2 (WASM surface demo)
Ongoing     Track F instrumentation
Optional    Track E2–E3 after measurements
Never first Track H GPU or speculative AI renderer
```

---

## 6. Philosophical note (AI and learning)

AI removes the need to **memorize ecosystem maps**.  
It does **not** remove the need to **verify runtime behavior** — especially in `no_std`, unsafe, and dual-stack GUI code.

For this project the winning loop is:

```text
import / sketch → host proof → kernel integrate → serial evidence → document truth
```

That is how you test whether AI expands human limits: not by generating architecture fiction, but by shipping verifiable layers faster.

---

## 7. Doc maintenance

- Update this file when a track lands or is rejected with evidence.
- Keep `GUI_REPORT.md` claims aligned with the **live** feature path.
- After code changes: `graphify update .` (project rule).

---

*Corrected synthesis from code audit (you-shell-core, you_shell_checkpoint, orbital-master, GUI_REPORT) and critique of prior roadmap drafts.*
