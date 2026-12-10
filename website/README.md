# ZiqaKernel website

Static site for ZiqaKernel. Content is written from the kernel tree (README, Cargo manifest, and `src/`).

## Build

```sh
npm install
npm run build
```

Output directory: `dist/`.

On Vercel, set the project root to `website/`. Astro is detected from this folder; `vercel.json` only sets clean URLs and baseline headers.

## Site URL

The public origin is the `site` constant in `astro.config.mjs`. Canonical tags, Open Graph and Twitter URLs, the sitemap, `robots.txt`, and JSON-LD all use that value. Change it in that one file when the domain is attached.
