# Website QA rig

Headless Chromium capture and audit for the ZiqaKernel site. It records screenshots at desktop, tablet, and mobile widths, checks for common layout and accessibility regressions, and captures console, page, and network errors.

## One-time setup

`playwright-core` is kept outside the repository so no `node_modules` enters the site:

```sh
mkdir -p /tmp/ziqa-qa
cd /tmp/ziqa-qa
npm init -y
npm install playwright-core
```

The script uses `/usr/bin/chromium` by default. Override it when Chromium lives elsewhere:

```sh
export CHROMIUM_PATH=/path/to/chromium
```

## Run

Serve the site, then point the rig at it:

```sh
cd /home/jemo/Projects/my-os-reorganized/website
python3 -m http.server 4173 --bind 127.0.0.1
# in another shell:
node qa/capture.mjs http://127.0.0.1:4173/ qa-out
```

If `playwright-core` is not in `/tmp/ziqa-qa`, set:

```sh
export PLAYWRIGHT_CORE=/path/to/node_modules/playwright-core
```

Arguments:

```text
node qa/capture.mjs [url] [output-directory]
```

Defaults are `http://127.0.0.1:4173/` and `./qa-out`.

## What it captures

- `desktop-1440-top.png`, `tablet-834-top.png`, `mobile-390-top.png`
- `desktop-1440-full.png`, `mobile-390-full.png` (segmented with a note if the page exceeds 24,000px)
- `desktop-1440-dark.png`
- `desktop-1440-reduced-motion.png`
- `report.json` and `report.md`

The audit covers:

- page language, title, meta description, and theme state
- duplicate IDs and missing image alt text
- H1 count and heading-order jumps
- interactive controls without an accessible name
- horizontal overflow and the elements that cause it at each width
- mobile tap targets under 40px
- console errors and warnings, uncaught page errors, failed requests, and HTTP 4xx/5xx responses

The runner scrolls through the page once before capture so IntersectionObserver reveals and lazy rendering settle.

## Exit behavior

The script exits `0` even when it finds issues, so screenshots and reports are always written. For CI use:

```sh
STRICT=1 node qa/capture.mjs http://127.0.0.1:4173/ qa-out
```

`STRICT=1` exits non-zero only for console errors or uncaught page errors. Layout and accessibility findings remain in `report.md` for review.

## Notes

- Chromium full-page screenshots can fail on extremely tall pages. The script falls back to numbered 8,000px segments and records that in the report.
- Screenshots use Playwright's `animations: "disabled"` mode for stable comparisons.
- The rig does not start or stop the HTTP server. Stop it when finished.
