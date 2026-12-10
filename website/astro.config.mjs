import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';

/**
 * Public origin for this site.
 *
 * This is the only place the site URL is defined. Canonical links, Open Graph
 * and Twitter image URLs, hreflang alternates, the sitemap, robots.txt, and
 * JSON-LD all read `Astro.site` from this value.
 *
 * When the domain is ready, change this one line.
 */
const site = 'https://ziqa.example';

export default defineConfig({
  site,
  trailingSlash: 'never',
  integrations: [
    sitemap({
      filter: (page) => !page.includes('/404'),
    }),
  ],
  build: {
    format: 'directory',
  },
});
