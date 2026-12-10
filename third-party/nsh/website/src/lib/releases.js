// The data of the release notes and upgrade guide pages: the GitHub
// releases, read when the site is built. `scripts/versions.js` also digests them, so an edited note
// rebuilds the root.
import { createHash } from 'node:crypto';

export const RELEASE_REPO = 'longbridge/nsh';
export const MAX_RELEASES = 20;

/** Non-draft releases, newest first, at most `MAX_RELEASES`. */
export function latestReleases(items) {
  return items
    .filter((item) => !item.draft)
    .sort((a, b) => Date.parse(b.published_at) - Date.parse(a.published_at))
    .slice(0, MAX_RELEASES);
}

/**
 * Every release on GitHub, newest first by the API, fetched once per build
 * for all the pages that show them. A build that publishes the site sets
 * `NSH_REQUIRE_RELEASES`: it fails here instead of publishing an empty page.
 */
let allReleases;
export function fetchAllReleases() {
  allReleases ??= (async () => {
    const headers = { Accept: 'application/vnd.github+json' };
    if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
    try {
      const response = await fetch(`https://api.github.com/repos/${RELEASE_REPO}/releases?per_page=100`, { headers });
      const items = await response.json();
      if (!response.ok || !Array.isArray(items)) throw new Error(`GitHub API returned ${response.status}`);
      return items;
    } catch (error) {
      if (process.env.NSH_REQUIRE_RELEASES) throw error;
      console.warn(`[releases] ${error}`);
      return [];
    }
  })();
  return allReleases;
}

/** The newest releases from GitHub, as the release notes page lists them. */
export async function fetchReleases() {
  return latestReleases(await fetchAllReleases());
}

/** Changes whenever the page's content does. */
export function releasesDigest(items) {
  const content = items.map((item) => [item.tag_name, item.name, item.published_at, item.prerelease, item.body]);
  return createHash('sha256').update(JSON.stringify(content)).digest('hex').slice(0, 16);
}

// GitHub links `#123` and `@login` when it shows a release; the API returns
// them as typed. Only bare references are linked, and fenced code stays as it is.
export function linkReferences(markdown) {
  return markdown
    .split(/(^```[\s\S]*?^```$)/m)
    .map((part, index) =>
      index % 2
        ? part
        : part
            .replace(/(^|[\s(])#(\d+)(?=[\s.,;:)]|$)/gm, `$1[#$2](https://github.com/${RELEASE_REPO}/issues/$2)`)
            .replace(/(^|[\s(])@([A-Za-z\d](?:[A-Za-z\d-]{0,37}[A-Za-z\d])?)(?=[\s.,;:)]|$)/gm, '$1[@$2](https://github.com/$2)'),
    )
    .join('');
}

// Notes repeat their headings across versions, so their ids take the tag, as
// do the links to them inside a note. They also sit below the version heading.
export function scopeHeadings(html, tag) {
  return html
    .replace(/<h([1-6])\s+id="([^"]*)"/g, `<h$1 id="${tag}-$2"`)
    .replace(/href="#([^"]+)"/g, `href="#${tag}-$1"`)
    .replace(/<(\/?)h([1-6])(?=[\s>])/g, (_, slash, level) => `<${slash}h${Math.min(Number(level) + 2, 6)}`);
}

// What breaks between versions, from the same notes: a note's "Breaking
// Changes" and "Upgrading from …" / "Migrating from …" sections, of every
// stable release (not only the newest the notes page lists). A section
// ends at the next heading of its level or above, or where the note's
// collapsed lists (`<details>`) begin.
const UPGRADE_HEADING = /^(breaking changes|upgrading from|migrating from)\b/i;

/** The upgrade sections of one note, joined; empty when it has none. */
export function upgradeSections(markdown) {
  const out = [];
  let level = 0;
  let fence = false;
  for (const line of markdown.replace(/\r\n/g, '\n').split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) fence = !fence;
    const heading = fence ? null : line.match(/^(#{1,6})\s+(.*)$/);
    if (heading && level && heading[1].length <= level) level = 0;
    if (!fence && level && /^<details[\s>]/.test(line)) level = 0;
    if (heading && !level && UPGRADE_HEADING.test(heading[2])) {
      level = heading[1].length;
      if (out.length) out.push('');
    }
    if (level) out.push(line);
  }
  return out.join('\n').trim();
}

/** Stable releases, newest first, with only their upgrade sections. */
export function upgradeReleases(items) {
  return items
    .filter((item) => !item.draft && !item.prerelease)
    .sort((a, b) => Date.parse(b.published_at) - Date.parse(a.published_at))
    .map((item) => ({ ...item, body: upgradeSections(item.body ?? '') }))
    .filter((item) => item.body);
}

/** The releases as the page shows them: notes rendered like the docs' code. */
export async function loadReleases({ upgrade = false } = {}) {
  const all = await fetchAllReleases();
  const items = upgrade ? upgradeReleases(all) : latestReleases(all);
  if (items.length === 0) return [];
  const { createMarkdownProcessor } = await import('@astrojs/markdown-remark');
  const { shikiConfig } = await import('./markdown.js');
  const processor = await createMarkdownProcessor({ shikiConfig, defaultHighlightLang: 'sh' });
  const latestStable = latestReleases(all).find((item) => !item.prerelease);
  return Promise.all(
    items.map(async (item) => ({
      tag: item.tag_name,
      name: item.name || item.tag_name,
      date: item.published_at.slice(0, 10),
      url: item.html_url,
      prerelease: item.prerelease,
      latest: item.tag_name === latestStable?.tag_name,
      html: scopeHeadings((await processor.render(linkReferences((item.body ?? '').replace(/\r\n/g, '\n')))).code, item.tag_name),
    })),
  );
}
