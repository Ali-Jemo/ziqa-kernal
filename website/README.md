# ZiqaKernel website

Static single-page site for ZiqaKernel / YOU OS. No build step and no runtime dependencies beyond the Google Fonts stylesheet.

## Preview

```sh
cd website
python3 -m http.server 4173 --bind 127.0.0.1
```

Open `http://127.0.0.1:4173/`.

## Files

- `index.html` — page structure, content and the inline SVG exploded-stack figure
- `assets/site.css` — design tokens, layout, light/dark themes and responsive rules
- `assets/site.js` — navigation, theme, atlas inspector, build tabs, copy, boot replay and shell simulation
- `assets/labs-trace.js` — illustrative ABI trace
- `assets/labs-memory.js` — page-table walk and frame-map simulation
- `qa/` — headless Chromium screenshot and audit rig

## Evidence and claims

Test counts, dates, commands, subsystem statuses and limitations on the page come from `README.md`, `conductor/docs/CHANGELOG.md`, `conductor/SYSCALLS.md`, `conductor/docs/MEMORY_LAYOUT.md`, `gui/LIVE_PATH.md` and the Makefile. The latest recorded suite is 109/109 (2026-12-11); the canonical README fresh boot is 80/80 (2026-12-04). The in-page trace, memory walk and shell are labelled simulations.

## Verification

```sh
# from website/
node qa/capture.mjs http://127.0.0.1:4173/ qa-out
```

The rig checks console/page/network errors, duplicate IDs, missing accessible names, heading order, horizontal overflow and mobile tap targets. See `qa/README.md` for setup.
