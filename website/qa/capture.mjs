#!/usr/bin/env node
// Headless screenshot + audit rig for the ZiqaKernel website.
// Usage: node capture.mjs [url] [output-dir]
// Requires playwright-core. By default it is loaded from /tmp/ziqa-qa.

import path from 'node:path';
import fs from 'node:fs/promises';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const playwrightCorePath =
  process.env.PLAYWRIGHT_CORE || '/tmp/ziqa-qa/node_modules/playwright-core';
const { chromium } = require(playwrightCorePath);

const URL_ARG = process.argv[2] || 'http://127.0.0.1:4173/';
const OUT_DIR = path.resolve(process.argv[3] || 'qa-out');
const CHROMIUM_PATH = process.env.CHROMIUM_PATH || '/usr/bin/chromium';
const STRICT = process.env.STRICT === '1';
const MAX_FULL_HEIGHT = 24000;

const VIEWPORTS = [
  { name: 'desktop', width: 1440, height: 1000 },
  { name: 'tablet', width: 834, height: 1112 },
  { name: 'mobile', width: 390, height: 844 },
];

const shots = [];
const notes = [];

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function ensureDir(dir) {
  await fs.mkdir(dir, { recursive: true });
}

async function newPage(browser, viewport, options = {}) {
  const context = await browser.newContext({
    viewport: { width: viewport.width, height: viewport.height },
    deviceScaleFactor: 1,
    colorScheme: options.colorScheme || 'light',
    reducedMotion: options.reducedMotion || 'no-preference',
    ignoreHTTPSErrors: true,
  });

  const consoleErrors = [];
  const consoleWarnings = [];
  const pageErrors = [];
  const failedRequests = [];
  const badResponses = [];

  if (options.forceDark) {
    await context.addInitScript(() => {
      try {
        localStorage.setItem('theme', 'dark');
      } catch {
        /* storage may be unavailable */
      }
    });
  }

  const page = await context.newPage();
  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push(message.text());
    if (message.type() === 'warning') consoleWarnings.push(message.text());
  });
  page.on('pageerror', (error) => pageErrors.push(String(error)));
  page.on('requestfailed', (request) => {
    failedRequests.push({
      url: request.url(),
      method: request.method(),
      type: request.resourceType(),
      error: request.failure()?.errorText || 'unknown',
    });
  });
  page.on('response', (response) => {
    if (response.status() >= 400) {
      badResponses.push({
        url: response.url(),
        status: response.status(),
        type: response.request().resourceType(),
      });
    }
  });

  return {
    context,
    page,
    logs: { consoleErrors, consoleWarnings, pageErrors, failedRequests, badResponses },
  };
}

async function loadPage(page) {
  let loaded = false;
  for (let attempt = 1; attempt <= 3 && !loaded; attempt += 1) {
    try {
      await page.goto(URL_ARG, { waitUntil: 'networkidle', timeout: 60000 });
    } catch {
      await page.goto(URL_ARG, { waitUntil: 'domcontentloaded', timeout: 30000 });
      notes.push('Page did not reach networkidle; fell back to domcontentloaded.');
    }
    await page.waitForLoadState('load').catch(() => {});
    const title = await page.title().catch(() => '');
    if (/directory listing for/i.test(title)) {
      notes.push(`Attempt ${attempt}: server returned a directory listing; retrying.`);
      await sleep(600);
      continue;
    }
    loaded = true;
  }
  if (!loaded) {
    throw new Error(
      'Server returned a directory listing instead of index.html. Check the served directory and filenames.'
    );
  }
  await page.evaluate(async () => {
    try {
      await document.fonts?.ready;
    } catch {
      /* fonts API unavailable */
    }
  });
  await page.waitForTimeout(900);
}

async function settlePage(page) {
  // Walk the page once so IntersectionObserver-driven content is revealed,
  // then return to the top for the screenshot.
  await page.evaluate(async () => {
    const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    const doc = document.documentElement;
    const step = Math.max(420, Math.floor(window.innerHeight * 0.7));
    const height = Math.max(doc.scrollHeight, document.body?.scrollHeight || 0);
    for (let y = 0; y < height; y += step) {
      window.scrollTo(0, y);
      await delay(70);
    }
    window.scrollTo(0, 0);
    await delay(500);
  });
}

async function screenshot(page, filename, options = {}) {
  const file = path.join(OUT_DIR, filename);
  await page.screenshot({
    path: file,
    animations: 'disabled',
    timeout: 120000,
    ...options,
  });
  shots.push(path.basename(file));
  return file;
}

async function audit(page, viewportName) {
  return page.evaluate((name) => {
    const root = document.documentElement;

    function selectorFor(element) {
      if (!element || element.nodeType !== 1) return '';
      if (element.id) return `#${CSS.escape(element.id)}`;
      const parts = [];
      let node = element;
      while (node && node.nodeType === 1 && parts.length < 4) {
        let part = node.tagName.toLowerCase();
        const className =
          typeof node.className === 'string'
            ? node.className.trim().split(/\s+/).filter(Boolean).slice(0, 2)
            : [];
        if (className.length) part += `.${className.map((c) => CSS.escape(c)).join('.')}`;
        const parent = node.parentElement;
        if (parent) {
          const siblings = [...parent.children].filter(
            (child) => child.tagName === node.tagName
          );
          if (siblings.length > 1) part += `:nth-of-type(${siblings.indexOf(node) + 1})`;
        }
        parts.unshift(part);
        node = parent;
      }
      return parts.join(' > ');
    }

    function isVisible(element) {
      if (!element) return false;
      const style = getComputedStyle(element);
      if (style.display === 'none' || style.visibility === 'hidden') return false;
      if (Number(style.opacity) === 0) return false;
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    }

    function accessibleName(element) {
      const ariaLabel = element.getAttribute('aria-label');
      if (ariaLabel && ariaLabel.trim()) return ariaLabel.trim();
      const labelledBy = element.getAttribute('aria-labelledby');
      if (labelledBy) {
        const name = labelledBy
          .split(/\s+/)
          .map((id) => document.getElementById(id)?.textContent || '')
          .join(' ')
          .trim();
        if (name) return name;
      }
      const title = element.getAttribute('title');
      if (title && title.trim()) return title.trim();
      const tag = element.tagName.toLowerCase();
      if (tag === 'input') {
        if (['submit', 'button', 'reset'].includes(element.type)) {
          if (element.value && element.value.trim()) return element.value.trim();
        }
        if (element.id) {
          const label = document.querySelector(
            `label[for="${CSS.escape(element.id)}"]`
          );
          if (label && label.textContent.trim()) return label.textContent.trim();
        }
        if (element.closest('label')) {
          return element.closest('label').textContent.trim();
        }
      }
      const text = (element.innerText || element.textContent || '').trim();
      if (text) return text;
      if (element.querySelector('img[alt]')) {
        const alt = [...element.querySelectorAll('img[alt]')]
          .map((img) => img.alt.trim())
          .filter(Boolean)
          .join(' ');
        if (alt) return alt;
      }
      const svgTitle = element.querySelector('svg title');
      if (svgTitle && svgTitle.textContent.trim()) return svgTitle.textContent.trim();
      return '';
    }

    const allIds = [...document.querySelectorAll('[id]')];
    const idMap = new Map();
    for (const element of allIds) {
      const id = element.id;
      idMap.set(id, (idMap.get(id) || 0) + 1);
    }
    const duplicateIds = [...idMap.entries()]
      .filter(([, count]) => count > 1)
      .map(([id, count]) => ({ id, count }));

    const imagesMissingAlt = [...document.querySelectorAll('img')]
      .filter((img) => !img.hasAttribute('alt'))
      .filter(isVisible)
      .slice(0, 30)
      .map((img) => ({
        selector: selectorFor(img),
        src: img.currentSrc || img.src,
      }));

    const headings = [...document.querySelectorAll('h1,h2,h3,h4,h5,h6')].filter(
      isVisible
    );
    const headingOrder = headings.map((heading) => ({
      level: Number(heading.tagName[1]),
      text: (heading.innerText || heading.textContent || '').trim().slice(0, 120),
      selector: selectorFor(heading),
    }));
    const headingJumps = [];
    for (let index = 1; index < headingOrder.length; index += 1) {
      const previous = headingOrder[index - 1];
      const current = headingOrder[index];
      if (current.level > previous.level + 1) {
        headingJumps.push({ from: previous, to: current });
      }
    }

    const interactiveSelector =
      'a[href],button,input:not([type="hidden"]),select,textarea,[role="button"],[tabindex="0"]';
    const interactive = [...document.querySelectorAll(interactiveSelector)].filter(
      isVisible
    );
    const unnamedInteractive = interactive
      .filter((element) => !accessibleName(element))
      .slice(0, 40)
      .map((element) => ({
        tag: element.tagName.toLowerCase(),
        selector: selectorFor(element),
        role: element.getAttribute('role') || '',
      }));

    const undersizedTargets =
      name === 'mobile'
        ? interactive
            .filter((element) => {
              const style = getComputedStyle(element);
              if (
                element.tagName === 'A' &&
                style.display === 'inline' &&
                element.closest('p, li')
              ) {
                return false;
              }
              const rect = element.getBoundingClientRect();
              return rect.width < 40 || rect.height < 40;
            })
            .slice(0, 50)
            .map((element) => {
              const rect = element.getBoundingClientRect();
              return {
                tag: element.tagName.toLowerCase(),
                selector: selectorFor(element),
                width: Math.round(rect.width),
                height: Math.round(rect.height),
                text: (element.innerText || element.textContent || '')
                  .trim()
                  .replace(/\s+/g, ' ')
                  .slice(0, 60),
              };
            })
        : [];

    const viewportWidth = window.innerWidth;
    const documentWidth = root.scrollWidth;
    const bodyWidth = document.body?.scrollWidth || 0;
    const isOverflowing =
      documentWidth > viewportWidth + 1 || bodyWidth > viewportWidth + 1;
    const overflowElements = isOverflowing
      ? [...document.querySelectorAll('body *')]
          .filter(isVisible)
          .map((element) => {
            const rect = element.getBoundingClientRect();
            return {
              selector: selectorFor(element),
              left: Math.round(rect.left),
              right: Math.round(rect.right),
              width: Math.round(rect.width),
            };
          })
          .filter((item) => item.right > viewportWidth + 1 || item.left < -1)
          .slice(0, 20)
      : [];

    return {
      viewport: {
        name,
        width: viewportWidth,
        height: window.innerHeight,
        devicePixelRatio: window.devicePixelRatio,
      },
      title: document.title,
      lang: root.getAttribute('lang') || '',
      theme: root.dataset.theme || '(unset)',
      metaDescription: document.querySelector('meta[name="description"]')?.content || '',
      h1Count: document.querySelectorAll('h1').length,
      h1Text: [...document.querySelectorAll('h1')]
        .map((heading) => heading.innerText.trim())
        .join(' | '),
      duplicateIds,
      imagesMissingAlt,
      headingJumps,
      unnamedInteractive,
      undersizedTargets,
      horizontalOverflow: {
        viewportWidth,
        documentWidth,
        bodyWidth,
        isOverflowing,
        elements: overflowElements,
      },
      counts: {
        images: document.querySelectorAll('img').length,
        headings: headings.length,
        interactive: interactive.length,
        sections: document.querySelectorAll('section').length,
      },
    };
  }, viewportName);
}

async function fullPageScreenshot(page, name, viewport) {
  const dimensions = await page.evaluate(() => ({
    width: document.documentElement.scrollWidth,
    height: Math.max(
      document.documentElement.scrollHeight,
      document.body?.scrollHeight || 0
    ),
  }));

  if (dimensions.height > MAX_FULL_HEIGHT) {
    notes.push(
      `${name}: page is ${dimensions.height}px tall; full-page capture was segmented at ${MAX_FULL_HEIGHT}px.`
    );
  }

  try {
    await page.screenshot({
      path: path.join(OUT_DIR, name),
      fullPage: true,
      animations: 'disabled',
      timeout: 120000,
    });
    shots.push(name);
    return { mode: 'full', dimensions };
  } catch (error) {
    notes.push(`${name}: fullPage failed (${error.message}); captured segments.`);
    const segmentHeight = 8000;
    const total = Math.min(dimensions.height, MAX_FULL_HEIGHT);
    let part = 1;
    for (let y = 0; y < total; y += segmentHeight) {
      const height = Math.min(segmentHeight, total - y);
      const partName = name.replace(/\.png$/, `-part${String(part).padStart(2, '0')}.png`);
      await page.screenshot({
        path: path.join(OUT_DIR, partName),
        clip: { x: 0, y, width: dimensions.width, height },
        animations: 'disabled',
        timeout: 120000,
      });
      shots.push(partName);
      part += 1;
    }
    return { mode: 'segments', dimensions, segments: part - 1 };
  }
}

async function runViewport(browser, viewport, { fullPage = false } = {}) {
  const { context, page, logs } = await newPage(browser, viewport);
  await loadPage(page);
  await settlePage(page);

  await screenshot(page, `${viewport.name}-${viewport.width}-top.png`);
  const auditResult = await audit(page, viewport.name);

  let fullResult = null;
  if (fullPage) {
    fullResult = await fullPageScreenshot(
      page,
      `${viewport.name}-${viewport.width}-full.png`,
      viewport
    );
    await page.evaluate(() => window.scrollTo(0, 0));
    await sleep(300);
  }

  await context.close();
  return { audit: auditResult, logs, fullResult };
}

async function runSpecial(browser, viewport, type) {
  const options =
    type === 'dark'
      ? { colorScheme: 'dark', forceDark: true }
      : { reducedMotion: 'reduce' };
  const { context, page, logs } = await newPage(browser, viewport, options);
  await loadPage(page);

  if (type === 'dark') {
    await page.evaluate(() => {
      try {
        localStorage.setItem('theme', 'dark');
      } catch {
        /* storage may be unavailable */
      }
      document.documentElement.dataset.theme = 'dark';
      document.documentElement.style.colorScheme = 'dark';
    });
    await page.waitForTimeout(400);
  }

  await settlePage(page);
  const filename =
    type === 'dark'
      ? `desktop-${viewport.width}-dark.png`
      : `desktop-${viewport.width}-reduced-motion.png`;
  await screenshot(page, filename);
  const state = await page.evaluate(() => ({
    theme: document.documentElement.dataset.theme || '(unset)',
    reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
  }));
  await context.close();
  return { logs, state, screenshot: filename };
}

function uniqBy(items, keyFn) {
  const seen = new Set();
  return items.filter((item) => {
    const key = keyFn(item);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function markdownReport(report) {
  const lines = [];
  lines.push('# Website QA report');
  lines.push('');
  lines.push(`- URL: ${report.url}`);
  lines.push(`- Generated: ${report.generatedAt}`);
  lines.push(`- Browser: Chromium (${report.chromiumPath})`);
  lines.push('');
  lines.push('## Summary');
  lines.push('');
  lines.push('| Check | Result |');
  lines.push('| --- | --- |');
  lines.push(`| Console errors | ${report.console.errors.length} |`);
  lines.push(`| Console warnings | ${report.console.warnings.length} |`);
  lines.push(`| Page errors | ${report.pageErrors.length} |`);
  lines.push(`| Failed requests | ${report.failedRequests.length} |`);
  lines.push(`| HTTP 4xx/5xx responses | ${report.badResponses.length} |`);
  lines.push(
    `| Horizontal overflow | ${
      report.audits.some((audit) => audit.horizontalOverflow.isOverflowing)
        ? 'Yes'
        : 'No'
    } |`
  );
  lines.push(
    `| Duplicate IDs | ${
      uniqBy(
        report.audits.flatMap((audit) => audit.duplicateIds),
        (item) => item.id
      ).length
    } |`
  );
  lines.push(
    `| Images missing alt | ${uniqBy(
      report.audits.flatMap((audit) => audit.imagesMissingAlt),
      (item) => item.selector
    ).length} |`
  );
  lines.push(
    `| Unnamed interactive elements | ${uniqBy(
      report.audits.flatMap((audit) => audit.unnamedInteractive),
      (item) => item.selector
    ).length} |`
  );
  lines.push(
    `| Mobile targets under 40px | ${
      report.audits.find((audit) => audit.viewport.name === 'mobile')?.undersizedTargets
        .length || 0
    } |`
  );
  lines.push('');

  lines.push('## Screenshots');
  lines.push('');
  for (const shot of report.screenshots) lines.push(`- \`${shot}\``);
  lines.push('');

  if (report.notes.length) {
    lines.push('## Capture notes');
    lines.push('');
    for (const note of report.notes) lines.push(`- ${note}`);
    lines.push('');
  }

  lines.push('## Viewport audits');
  lines.push('');
  for (const audit of report.audits) {
    lines.push(
      `### ${audit.viewport.name} — ${audit.viewport.width}×${audit.viewport.height}`
    );
    lines.push('');
    lines.push(`- Title: ${audit.title}`);
    lines.push(`- Lang: ${audit.lang || 'MISSING'}`);
    lines.push(`- Theme: ${audit.theme}`);
    lines.push(`- H1 count: ${audit.h1Count}${audit.h1Count !== 1 ? ' (expected 1)' : ''}`);
    lines.push(`- Sections: ${audit.counts.sections}`);
    lines.push(`- Document width: ${audit.horizontalOverflow.documentWidth}px`);
    lines.push(
      `- Horizontal overflow: ${audit.horizontalOverflow.isOverflowing ? 'YES' : 'no'}`
    );
    if (audit.horizontalOverflow.elements.length) {
      lines.push('- Overflowing elements:');
      for (const element of audit.horizontalOverflow.elements.slice(0, 8)) {
        lines.push(
          `  - \`${element.selector}\` (left ${element.left}, right ${element.right}, width ${element.width})`
        );
      }
    }
    if (audit.duplicateIds.length) {
      lines.push(
        `- Duplicate IDs: ${audit.duplicateIds
          .map((item) => `\`${item.id}\` ×${item.count}`)
          .join(', ')}`
      );
    }
    if (audit.imagesMissingAlt.length) {
      lines.push(`- Images missing alt: ${audit.imagesMissingAlt.length}`);
      for (const image of audit.imagesMissingAlt.slice(0, 8)) {
        lines.push(`  - \`${image.selector}\` — ${image.src}`);
      }
    }
    if (audit.unnamedInteractive.length) {
      lines.push(`- Unnamed interactive elements: ${audit.unnamedInteractive.length}`);
      for (const element of audit.unnamedInteractive.slice(0, 8)) {
        lines.push(`  - \`${element.selector}\` (${element.tag})`);
      }
    }
    if (audit.headingJumps.length) {
      lines.push(`- Heading-order jumps: ${audit.headingJumps.length}`);
      for (const jump of audit.headingJumps.slice(0, 6)) {
        lines.push(
          `  - h${jump.from.level} → h${jump.to.level}: “${jump.to.text}”`
        );
      }
    }
    if (audit.undersizedTargets.length) {
      lines.push(`- Mobile targets under 40px: ${audit.undersizedTargets.length}`);
      for (const target of audit.undersizedTargets.slice(0, 12)) {
        lines.push(
          `  - \`${target.selector}\` ${target.width}×${target.height} — ${target.text}`
        );
      }
    }
    lines.push('');
  }

  lines.push('## Console and network issues');
  lines.push('');
  if (report.console.errors.length) {
    lines.push('### Errors');
    lines.push('');
    for (const error of report.console.errors) lines.push(`- ${error}`);
    lines.push('');
  }
  if (report.console.warnings.length) {
    lines.push('### Warnings');
    lines.push('');
    for (const warning of report.console.warnings) lines.push(`- ${warning}`);
    lines.push('');
  }
  if (report.pageErrors.length) {
    lines.push('### Page errors');
    lines.push('');
    for (const error of report.pageErrors) lines.push(`- ${error}`);
    lines.push('');
  }
  if (report.failedRequests.length) {
    lines.push('### Failed requests');
    lines.push('');
    for (const request of report.failedRequests) {
      lines.push(`- ${request.method} ${request.type} ${request.url} — ${request.error}`);
    }
    lines.push('');
  }
  if (report.badResponses.length) {
    lines.push('### HTTP 4xx/5xx');
    lines.push('');
    for (const response of report.badResponses) {
      lines.push(`- ${response.status} ${response.type} ${response.url}`);
    }
    lines.push('');
  }
  if (
    !report.console.errors.length &&
    !report.console.warnings.length &&
    !report.pageErrors.length &&
    !report.failedRequests.length &&
    !report.badResponses.length
  ) {
    lines.push('No console, page, or network errors recorded.');
    lines.push('');
  }

  return lines.join('\n');
}

async function main() {
  await ensureDir(OUT_DIR);

  const browser = await chromium.launch({
    executablePath: CHROMIUM_PATH,
    headless: true,
    args: [
      '--no-sandbox',
      '--disable-gpu',
      '--hide-scrollbars',
      '--force-color-profile=srgb',
    ],
  });

  const results = [];
  let dark = null;
  let reduced = null;
  try {
    for (const viewport of VIEWPORTS) {
      const result = await runViewport(browser, viewport, {
        fullPage: viewport.name !== 'tablet',
      });
      results.push(result);
      console.log(
        `[qa] ${viewport.name} ${viewport.width}x${viewport.height}: ${
          result.audit.horizontalOverflow.isOverflowing ? 'OVERFLOW' : 'layout ok'
        }, ${result.audit.unnamedInteractive.length} unnamed controls`
      );
    }

    const desktop = VIEWPORTS[0];
    dark = await runSpecial(browser, desktop, 'dark');
    reduced = await runSpecial(browser, desktop, 'reduced-motion');
    console.log(`[qa] dark theme: ${dark.state.theme}`);
    console.log(`[qa] reduced motion: ${reduced.state.reducedMotion}`);
  } finally {
    await browser.close();
  }

  const allLogs = [
    ...results.map((result) => result.logs),
    ...(dark ? [dark.logs] : []),
    ...(reduced ? [reduced.logs] : []),
  ];
  const report = {
    generatedAt: new Date().toISOString(),
    url: URL_ARG,
    chromiumPath: CHROMIUM_PATH,
    screenshots: shots,
    notes,
    audits: results.map((result) => result.audit),
    fullPage: results.map((result) => result.fullResult).filter(Boolean),
    special: {
      darkTheme: dark?.state || null,
      reducedMotion: reduced?.state || null,
    },
    console: {
      errors: uniqBy(allLogs.flatMap((logs) => logs.consoleErrors), (item) => item),
      warnings: uniqBy(allLogs.flatMap((logs) => logs.consoleWarnings), (item) => item),
    },
    pageErrors: uniqBy(allLogs.flatMap((logs) => logs.pageErrors), (item) => item),
    failedRequests: uniqBy(
      allLogs.flatMap((logs) => logs.failedRequests),
      (item) => `${item.method} ${item.url}`
    ),
    badResponses: uniqBy(
      allLogs.flatMap((logs) => logs.badResponses),
      (item) => `${item.status} ${item.url}`
    ),
  };

  report.summary = {
    consoleErrors: report.console.errors.length,
    consoleWarnings: report.console.warnings.length,
    pageErrors: report.pageErrors.length,
    failedRequests: report.failedRequests.length,
    badResponses: report.badResponses.length,
    duplicateIds: uniqBy(
      report.audits.flatMap((audit) => audit.duplicateIds),
      (item) => item.id
    ).length,
    imagesMissingAlt: uniqBy(
      report.audits.flatMap((audit) => audit.imagesMissingAlt),
      (item) => item.selector
    ).length,
    unnamedInteractive: uniqBy(
      report.audits.flatMap((audit) => audit.unnamedInteractive),
      (item) => item.selector
    ).length,
    horizontalOverflow: report.audits.some(
      (audit) => audit.horizontalOverflow.isOverflowing
    ),
    mobileUndersizedTargets:
      report.audits.find((audit) => audit.viewport.name === 'mobile')?.undersizedTargets
        .length || 0,
  };

  await fs.writeFile(
    path.join(OUT_DIR, 'report.json'),
    `${JSON.stringify(report, null, 2)}\n`
  );
  await fs.writeFile(path.join(OUT_DIR, 'report.md'), markdownReport(report));

  console.log(`[qa] report: ${path.join(OUT_DIR, 'report.md')}`);
  console.log(`[qa] screenshots: ${shots.length}`);

  if (STRICT && (report.summary.consoleErrors || report.summary.pageErrors)) {
    process.exitCode = 1;
  }
}

main().catch((error) => {
  console.error('[qa] fatal:', error);
  process.exitCode = 1;
});
