// Redirects for the patches a newer patch of the same minor replaced: each of
// their pages opens the same page of the newest patch, so links to them keep
// working while their own pages, players and search indexes stay out of the
// deployment, which has a size limit. GitHub Pages has no redirect rules, so
// every address gets a small file that does it.
import { existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

/** `SITE_URL` in `src/lib/site.ts`, which only loads in an Astro build. */
const SITE_URL = 'https://nsh.dev';

/** Each replaced patch and the newest of its minor. `releases`: tags, newest first. */
export function supersededBy(releases) {
  const newest = new Map();
  const superseded = new Map();
  for (const tag of releases) {
    const minor = tag.split('.').slice(0, 2).join('.');
    if (newest.has(minor)) superseded.set(tag, newest.get(minor));
    else newest.set(minor, tag);
  }
  return superseded;
}

/**
 * The files a tag's Markdown (`docs/ios.md`, `zh-CN/docs/index.md`) was built
 * into: a page and its Markdown address, a section's own being `/docs.md`.
 */
export function builtFiles(source) {
  const route = source.replace(/(\/index)?\.md$/, '');
  return [`${route}/index.html`, `${route}.md`];
}

/**
 * The pages and text addresses of a built version. The root also holds what
 * only the latest has (`rootOnly`: other versions, App Stories, the release
 * notes, machine translations), which no other version's address had.
 */
export function pagesOf(dir, rootOnly = []) {
  const skip = new Set(['404.html', 'robots.txt', ...rootOnly]);
  const pages = [];
  const visit = (parent) => {
    for (const name of readdirSync(join(dir, parent))) {
      const path = parent ? `${parent}/${name}` : name;
      if (skip.has(path)) continue;
      if (statSync(join(dir, path)).isDirectory()) visit(path);
      else if (/\.(html|md)$/.test(name) || /^llms.*\.txt$/.test(name)) pages.push(path);
    }
  };
  visit('');
  return pages;
}

/** The same file in `target`, else the nearest page above it that it has. */
function destination(page, target) {
  if (existsSync(join(target, page))) return page;
  const text = page.endsWith('.md');
  for (let route = dirname(page.replace(/(\/index\.html|\.md)$/, '')); route !== '.'; route = dirname(route)) {
    const above = text ? `${route}.md` : `${route}/index.html`;
    if (existsSync(join(target, above))) return above;
  }
  return 'index.html';
}

/**
 * The script keeps the query and the hash (a heading, a demo's name, a
 * playground's code), which a refresh drops; the refresh is for a reader
 * without JavaScript.
 */
function redirectPage(path) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Native Shell</title><meta name="robots" content="noindex"><meta name="color-scheme" content="light dark"><script>location.replace(${JSON.stringify(path)}+location.search+location.hash)</script><noscript><meta http-equiv="refresh" content="0;url=${path}"></noscript></head><body><p>This page moved to <a href="${path}">${path}</a>.</p></body></html>\n`;
}

/**
 * Writes a replaced patch's `pages` into `out`, each leading to the newest
 * patch, built in `target` and served at `base` (`/` or `/versions/<tag>/`).
 */
export function writeRedirects({ out, pages, target, base }) {
  for (const page of new Set(pages)) {
    const path = base + destination(page, target).replace(/(^|\/)index\.html$/, '$1');
    mkdirSync(dirname(join(out, page)), { recursive: true });
    // A `.md` or `.txt` address is served as text, which can't redirect: it
    // says where the text is, for the tools that read it.
    writeFileSync(join(out, page), page.endsWith('.html') ? redirectPage(path) : `This page moved to ${SITE_URL}${path}\n`);
  }
}
