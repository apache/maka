/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { execFile as execFileCallback } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs, promisify } from 'node:util';

const execFile = promisify(execFileCallback);

/**
 * Conservative UTF-8 byte cap for updater manifest highlights.
 * Kept below MAX_RELEASE_NOTES_BYTES (32 KiB) in products/maka/updater/src/lib.rs.
 */
export const DEFAULT_MAX_HIGHLIGHTS_BYTES = 24 * 1024;
export const MAX_LOCALIZED_HIGHLIGHTS_ENTRIES = 16;
export const DEFAULT_TRUNCATION_NOTICE = '_...truncated; see full changelog on GitHub._';

const GITHUB_REPO_RE = /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/;
const COMMIT_SHA_RE = /^[0-9a-fA-F]{7,40}$/;
const SAFE_GIT_REF_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]*$/;
const STABLE_RELEASE_TAG_RE = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-incubating)?$/;
const CONVENTIONAL_SUBJECT_RE = /^([a-z][a-z0-9-]*)(?:\(([^)]+)\))?(!)?:\s+(.+)$/i;
const MERGE_COMMIT_RE = /^Merge (?:pull request|branch|remote-tracking branch|tag)\b/i;
const SKIP_CHANGELOG_RE = /\[skip[-\s]changelog\]/i;
const BREAKING_FOOTER_RE = /^BREAKING[ -]CHANGE:/m;
const TRAILING_PR_RE =
  /(?:\s*(?:\(\s*\[#(\d+)\]\([^)]*\)\s*\)|\[#(\d+)\]\([^)]*\)|\(#(\d+)\)))+\s*$/;
const FULL_CHANGELOG_LINE_RE = /^\*\*Full Changelog\*\*:\s+https:\/\/github\.com\/\S+$/;
const BULLET_LINE_RE = /^(?:[-*+]|\d+\.)\s+/;
const FENCE_LINE_RE = /^(?:`{3,}|~{3,})/;
const UNSAFE_CONTROL_RE = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]+/g;
const FORBIDDEN_OBJECT_KEYS = new Set(['__proto__', 'constructor', 'prototype']);
const LOCALIZED_HIGHLIGHTS_HEADINGS = {
  'zh-CN': '### 更新亮点',
};

const CATEGORY_SECTIONS = [
  { key: 'breaking', title: 'Breaking Changes' },
  { key: 'feat', title: 'Features' },
  { key: 'perf', title: 'Performance' },
  { key: 'fix', title: 'Bug Fixes' },
];
const NON_USER_BREAKING_TYPES = new Set(['ci', 'test', 'tests', 'style']);

const PAGE_SIZE = 100;
const MAX_COMPARE_PAGES = 100;
const MAX_LIST_PAGES = 10;
const GH_TIMEOUT_MS = 30_000;
const GH_MAX_BUFFER = 8 * 1024 * 1024;

function isValidGithubRepo(repo) {
  return typeof repo === 'string' && GITHUB_REPO_RE.test(repo.trim());
}

function isSafeGitRef(ref) {
  if (typeof ref !== 'string') return false;
  const trimmed = ref.trim();
  return (
    Boolean(trimmed) &&
    !trimmed.includes('..') &&
    !trimmed.endsWith('/') &&
    SAFE_GIT_REF_RE.test(trimmed)
  );
}

function shortRef(ref) {
  const trimmed = (ref ?? '').trim();
  return COMMIT_SHA_RE.test(trimmed) ? trimmed.slice(0, 12) : trimmed;
}

function parseStableReleaseTag(tag) {
  if (typeof tag !== 'string') return null;
  const trimmed = tag.trim();
  const match = STABLE_RELEASE_TAG_RE.exec(trimmed);
  if (!match) return null;
  return {
    tag: trimmed,
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
  };
}

function compareSemver(a, b) {
  return a.major - b.major || a.minor - b.minor || a.patch - b.patch;
}

function findPreviousReleaseTag(entries, currentTag, excludeTags = null) {
  if (!Array.isArray(entries) || entries.length === 0) return null;
  const currentParsed = parseStableReleaseTag(currentTag);
  const currentTrimmed = typeof currentTag === 'string' ? currentTag.trim() : '';
  const excluded = excludeTags instanceof Set ? excludeTags : new Set(excludeTags ?? []);
  const candidates = [];

  for (const entry of entries) {
    if (entry && typeof entry === 'object' && (entry.draft === true || entry.prerelease === true)) {
      continue;
    }
    const rawTag =
      typeof entry === 'string'
        ? entry
        : typeof entry?.tag_name === 'string'
          ? entry.tag_name
          : typeof entry?.name === 'string'
            ? entry.name
            : '';
    const trimmedTag = rawTag.trim();
    if (!trimmedTag || trimmedTag === currentTrimmed || excluded.has(trimmedTag)) continue;
    const parsed = parseStableReleaseTag(trimmedTag);
    if (!parsed) continue;
    if (currentParsed && compareSemver(parsed, currentParsed) >= 0) continue;
    candidates.push(parsed);
  }

  candidates.sort((a, b) => compareSemver(b, a));
  return candidates[0]?.tag ?? null;
}

function linkifyPrNumbers(text, repo) {
  if (!text || !isValidGithubRepo(repo)) return text ?? '';
  const normalizedRepo = repo.trim();
  const linkTokenRe = /\[[^\]]*\]\([^)]*\)/g;
  const prRefRe = /\(#(\d+)\)/g;
  let result = '';
  let lastIndex = 0;

  for (const match of text.matchAll(linkTokenRe)) {
    const start = match.index ?? 0;
    result += text
      .slice(lastIndex, start)
      .replace(
        prRefRe,
        (_, num) => '[#' + num + '](https://github.com/' + normalizedRepo + '/pull/' + num + ')',
      );
    result += match[0];
    lastIndex = start + match[0].length;
  }

  result += text
    .slice(lastIndex)
    .replace(
      prRefRe,
      (_, num) => '[#' + num + '](https://github.com/' + normalizedRepo + '/pull/' + num + ')',
    );
  return result;
}

function parseConventionalCommit(message) {
  if (typeof message !== 'string') return null;
  const normalized = message.replace(/\r\n/g, '\n').trim();
  if (!normalized || SKIP_CHANGELOG_RE.test(normalized)) return null;

  const newlineIdx = normalized.indexOf('\n');
  const subject = (newlineIdx === -1 ? normalized : normalized.slice(0, newlineIdx))
    .replace(/\s+/g, ' ')
    .trim();
  const body = newlineIdx === -1 ? '' : normalized.slice(newlineIdx + 1);
  if (!subject || MERGE_COMMIT_RE.test(subject)) return null;

  const match = CONVENTIONAL_SUBJECT_RE.exec(subject);
  if (!match) return null;

  const type = match[1].toLowerCase();
  const scope = (match[2] ?? '')
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean)
    .join(', ');
  const breaking = Boolean(match[3]) || BREAKING_FOOTER_RE.test(body);
  const rawDescription = match[4].replace(/\s+/g, ' ').trim();
  if (!rawDescription) return null;

  let category = null;
  if (breaking && !NON_USER_BREAKING_TYPES.has(type)) category = 'breaking';
  else if (type === 'feat' || type === 'perf' || type === 'fix') category = type;
  else return null;

  const prNumbers = [];
  const trailingMatch = TRAILING_PR_RE.exec(rawDescription);
  let description = rawDescription;
  if (trailingMatch) {
    for (const pr of trailingMatch[0].matchAll(/#(\d+)/g)) prNumbers.push(pr[1]);
    description = rawDescription.slice(0, trailingMatch.index).trim() || rawDescription;
  }

  return { category, scope, description, rawDescription, prNumbers };
}

const CATEGORY_TITLES = Object.fromEntries(CATEGORY_SECTIONS.map(({ key, title }) => [key, title]));

function collectCommitEntries(commits, repo) {
  if (!Array.isArray(commits) || commits.length === 0) return [];
  const entries = [];
  const seenPrs = new Set();
  const seenEntries = new Set();

  for (const commit of commits) {
    const msg =
      typeof commit === 'string' ? commit : (commit?.commit?.message ?? commit?.message ?? '');
    const parsed = parseConventionalCommit(msg);
    if (!parsed) continue;

    if (parsed.prNumbers.length > 0 && parsed.prNumbers.every((num) => seenPrs.has(num))) {
      continue;
    }
    const dedupeKey = (parsed.scope + '::' + parsed.description).toLowerCase();
    if (seenEntries.has(dedupeKey)) continue;

    seenEntries.add(dedupeKey);
    for (const num of parsed.prNumbers) seenPrs.add(num);

    const formattedDesc = linkifyPrNumbers(parsed.rawDescription, repo);
    const bullet = parsed.scope
      ? '- **' + parsed.scope + '**: ' + formattedDesc
      : '- ' + formattedDesc;
    entries.push({ category: parsed.category, bullet });
  }

  return entries;
}

function renderGroupedSections(grouped) {
  const sections = [];
  for (const { key, title } of CATEGORY_SECTIONS) {
    if (grouped[key].length === 0) continue;
    sections.push('### ' + title + '\n\n' + grouped[key].join('\n'));
  }
  return sections;
}

/**
 * Normalizes a BCP 47 locale tag for manifest `highlightsLocalized` keys.
 * Returns null for invalid tags or unsafe prototype property names.
 */
export function normalizeReleaseLocaleTag(raw) {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 35 || FORBIDDEN_OBJECT_KEYS.has(trimmed)) return null;
  const parts = trimmed.replaceAll('_', '-').split('-');
  const first = parts[0];
  if (!first || !/^[a-zA-Z]{2,3}$/.test(first)) return null;
  const out = [first.toLowerCase()];
  let inExtension = false;
  for (let i = 1; i < parts.length; i += 1) {
    const part = parts[i];
    if (!/^[a-zA-Z0-9]{1,8}$/.test(part)) return null;
    if (part.length === 1) {
      inExtension = true;
      out.push(part.toLowerCase());
    } else if (inExtension) {
      out.push(part.toLowerCase());
    } else if (i === 1 && /^[a-zA-Z]{4}$/.test(part)) {
      out.push(part[0].toUpperCase() + part.slice(1).toLowerCase());
    } else if (/^[a-zA-Z]{2}$/.test(part) || /^[0-9]{3}$/.test(part)) {
      out.push(part.toUpperCase());
    } else {
      out.push(part.toLowerCase());
    }
  }
  const normalized = out.join('-');
  return FORBIDDEN_OBJECT_KEYS.has(normalized) ? null : normalized;
}

function stripUnsafeControlChars(text) {
  return text.replace(UNSAFE_CONTROL_RE, '');
}

/**
 * Demotes top-level # / ## headings outside code fences to ### so user-supplied
 * notes cannot collide with RELEASE_NOTES_END_HEADINGS in products/maka/updater/src/lib.rs.
 */
export function demoteTopLevelHeadings(markdown) {
  if (typeof markdown !== 'string') return '';
  const trimmed = stripUnsafeControlChars(markdown).replace(/\r\n/g, '\n').trim();
  if (!trimmed) return '';

  let inFence = false;
  return trimmed
    .split('\n')
    .map((line) => {
      const t = line.trim();
      if (FENCE_LINE_RE.test(t)) {
        inFence = !inFence;
        return line;
      }
      if (inFence || !t) return line;
      if (/^\s*#{1,2}\s+/.test(line)) {
        return line.replace(/^(\s*)#{1,2}(\s+)/, '$1###$2');
      }
      return line;
    })
    .join('\n');
}

/**
 * Formats optional maintainer notes so they:
 * 1. Demote top-level # / ## headings outside code fences to ### (preventing
 *    collisions with RELEASE_NOTES_END_HEADINGS in products/maka/updater/src/lib.rs).
 * 2. Emit non-list paragraphs as bullets under a heading so desktop
 *    WhatsNew summarizeReleaseNotes() prioritizes maintainer highlights.
 */
function formatManualHighlights(extraNotes, defaultHeading = '### Highlights') {
  if (typeof extraNotes !== 'string') return '';
  const trimmed = stripUnsafeControlChars(extraNotes).replace(/\r\n/g, '\n').trim();
  if (!trimmed) return '';

  let inFence = false;
  const normalizedLines = trimmed.split('\n').map((line) => {
    const t = line.trim();
    if (FENCE_LINE_RE.test(t)) {
      inFence = !inFence;
      return line;
    }
    if (inFence || !t) return line;
    if (/^\s*#{1,2}\s+/.test(line)) {
      return line.replace(/^(\s*)#{1,2}(\s+)/, '$1###$2');
    }
    if (/^#{3,6}\s+/.test(t) || t === '---' || t === '***' || BULLET_LINE_RE.test(t)) {
      return line;
    }
    return '- ' + t;
  });

  const body = normalizedLines.join('\n');
  return /^#{1,6}\s+/.test(body) ? body : defaultHeading + '\n\n' + body;
}

/**
 * Formats and bounds optional maintainer localized highlights (e.g. zh-CN) within maxBytes.
 */
export function formatLocalizedHighlights(
  rawNotes,
  locale = 'zh-CN',
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
) {
  const normalizedLocale = normalizeReleaseLocaleTag(locale) ?? 'zh-CN';
  const heading = LOCALIZED_HIGHLIGHTS_HEADINGS[normalizedLocale] ?? '### Highlights';
  const formatted = formatManualHighlights(rawNotes, heading);
  return formatted ? truncateMarkdownBytes(formatted, maxBytes) : '';
}

/**
 * Sanitizes and bounds an optional highlightsLocalized map for latest.json and RELEASE_NOTES.md.
 * Returns null when no valid non-empty localized entry remains.
 */
export function sanitizeLocalizedHighlights(localized, maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES) {
  if (!localized || typeof localized !== 'object' || Array.isArray(localized)) return null;
  const entries = [];
  for (const [rawKey, rawValue] of Object.entries(localized)) {
    if (typeof rawValue !== 'string') continue;
    const key = normalizeReleaseLocaleTag(rawKey);
    if (!key) continue;
    const cleaned = truncateMarkdownBytes(
      stripUnsafeControlChars(rawValue).replace(/\r\n/g, '\n'),
      maxBytes,
    );
    if (!cleaned) continue;
    entries.push([key, cleaned]);
  }
  if (entries.length === 0) return null;
  entries.sort(([a], [b]) => a.localeCompare(b));
  const out = {};
  for (const [key, value] of entries) {
    if (Object.keys(out).length >= MAX_LOCALIZED_HIGHLIGHTS_ENTRIES && !(key in out)) break;
    out[key] = value;
  }
  return Object.keys(out).length > 0 ? out : null;
}

/**
 * Bounds Markdown to maxBytes UTF-8 on complete line boundaries while
 * preserving trailing Full Changelog links and never leaving an unclosed fence.
 */
export function truncateMarkdownBytes(markdown, maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES) {
  if (typeof markdown !== 'string' || maxBytes <= 0) return '';
  const trimmed = markdown.replace(/\r\n/g, '\n').trim();
  if (!trimmed || Buffer.byteLength(trimmed, 'utf8') <= maxBytes) return trimmed;

  const lines = trimmed.split('\n');
  let footer = '';
  if (lines.length > 1 && FULL_CHANGELOG_LINE_RE.test(lines[lines.length - 1].trim())) {
    footer = lines.pop().trim();
    while (lines.length > 0 && !lines[lines.length - 1].trim()) lines.pop();
  }

  const fullSuffix = footer
    ? '\n\n' + DEFAULT_TRUNCATION_NOTICE + '\n\n' + footer
    : '\n\n' + DEFAULT_TRUNCATION_NOTICE;
  const noticeSuffix = '\n\n' + DEFAULT_TRUNCATION_NOTICE;
  const suffix =
    Buffer.byteLength(fullSuffix, 'utf8') < maxBytes
      ? fullSuffix
      : Buffer.byteLength(noticeSuffix, 'utf8') < maxBytes
        ? noticeSuffix
        : '';
  const budget = maxBytes - Buffer.byteLength(suffix, 'utf8');

  const kept = [];
  let used = 0;
  let inFence = false;
  for (const line of lines) {
    const nextBytes = (kept.length > 0 ? 1 : 0) + Buffer.byteLength(line, 'utf8');
    if (used + nextBytes > budget) break;
    kept.push(line);
    used += nextBytes;
    if (FENCE_LINE_RE.test(line.trim())) inFence = !inFence;
  }

  if (inFence) {
    while (kept.length > 0) {
      const popped = kept.pop().trim();
      if (FENCE_LINE_RE.test(popped)) break;
    }
  }
  while (kept.length > 0) {
    const last = kept[kept.length - 1].trim();
    if (!last || /^#{1,6}\s+/.test(last)) kept.pop();
    else break;
  }

  if (kept.length > 0) {
    return kept.join('\n').trimEnd() + suffix;
  }

  let sliced = '';
  let bytes = 0;
  for (const ch of trimmed) {
    const chBytes = Buffer.byteLength(ch, 'utf8');
    if (bytes + chBytes > budget) break;
    sliced += ch;
    bytes += chBytes;
  }
  return (sliced.trimEnd() + suffix).trim();
}

/**
 * Composes manual highlights and newest-first commit entries within maxBytes
 * UTF-8: selects entries in newest-first order before grouping by category so
 * large releases retain recent Performance and Bug Fixes instead of dropping
 * entire lower sections.
 */
function composeReleaseNotes({
  extraNotes = '',
  commits = [],
  repo = 'apache/maka',
  prevRef = '',
  headRef = '',
  totalCommits = null,
  truncated = false,
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
}) {
  const highlights = formatManualHighlights(extraNotes);
  const entries = collectCommitEntries(commits, repo);

  if (entries.length === 0) {
    return highlights ? truncateMarkdownBytes(highlights, maxBytes) : '';
  }

  const compareNotice =
    truncated && typeof totalCommits === 'number' && totalCommits > commits.length
      ? '_Only ' +
        commits.length +
        ' of ' +
        totalCommits +
        ' commits were returned by GitHub; see Full Changelog for the full list._'
      : '';
  const fullChangelog =
    isValidGithubRepo(repo) && isSafeGitRef(prevRef) && isSafeGitRef(headRef)
      ? '**Full Changelog**: https://github.com/' +
        repo.trim() +
        '/compare/' +
        shortRef(prevRef) +
        '...' +
        shortRef(headRef)
      : '';

  const allGrouped = { breaking: [], feat: [], perf: [], fix: [] };
  for (const entry of entries) allGrouped[entry.category].push(entry.bullet);
  const fullParts = [
    highlights,
    ...renderGroupedSections(allGrouped),
    compareNotice,
    fullChangelog,
  ].filter(Boolean);
  const fullRendered = fullParts.join('\n\n');
  if (Buffer.byteLength(fullRendered, 'utf8') <= maxBytes) {
    return fullRendered;
  }

  const footerParts = [compareNotice, DEFAULT_TRUNCATION_NOTICE, fullChangelog].filter(Boolean);
  const footerBlock = footerParts.join('\n\n');
  const footerReserve = footerBlock ? 2 + Buffer.byteLength(footerBlock, 'utf8') : 0;
  const available = maxBytes - footerReserve;

  let used = highlights ? Buffer.byteLength(highlights, 'utf8') : 0;
  if (available <= 0 || used > available) {
    return truncateMarkdownBytes(highlights || fullRendered, maxBytes);
  }

  const selected = { breaking: [], feat: [], perf: [], fix: [] };
  let hasSection = Boolean(highlights);
  let selectedCount = 0;

  for (const { category, bullet } of entries) {
    const bulletBytes = Buffer.byteLength(bullet, 'utf8');
    let cost;
    if (selected[category].length === 0) {
      const sepBytes = hasSection ? 2 : 0;
      const headerBytes = Buffer.byteLength('### ' + CATEGORY_TITLES[category] + '\n\n', 'utf8');
      cost = sepBytes + headerBytes + bulletBytes;
    } else {
      cost = 1 + bulletBytes;
    }
    if (used + cost > available) break;
    selected[category].push(bullet);
    used += cost;
    hasSection = true;
    selectedCount += 1;
  }

  if (selectedCount === 0) {
    const fallback = [highlights, footerBlock].filter(Boolean).join('\n\n');
    return truncateMarkdownBytes(fallback || fullRendered, maxBytes);
  }

  const result = [highlights, ...renderGroupedSections(selected), footerBlock]
    .filter(Boolean)
    .join('\n\n');
  return Buffer.byteLength(result, 'utf8') <= maxBytes
    ? result
    : truncateMarkdownBytes(result, maxBytes);
}

async function defaultExecGh(args) {
  const { stdout } = await execFile('gh', args, {
    timeout: GH_TIMEOUT_MS,
    maxBuffer: GH_MAX_BUFFER,
    env: process.env,
  });
  return stdout;
}

function defaultWarn(message) {
  const clean = String(message ?? '')
    .replace(/\r?\n+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  if (!clean) return;
  const prefix =
    process.env.GITHUB_ACTIONS === 'true' ? '::warning::' : '[release-notes] warning: ';
  process.stderr.write(prefix + clean + '\n');
}

async function fetchCompareCommits({ repo, prevRef, headRef, execGh }) {
  const commits = [];
  const seenShas = new Set();
  let totalCommits = null;
  let status = '';

  for (let page = 1; page <= MAX_COMPARE_PAGES; page += 1) {
    const endpoint =
      'repos/' +
      repo +
      '/compare/' +
      encodeURIComponent(prevRef) +
      '...' +
      encodeURIComponent(headRef) +
      '?per_page=' +
      PAGE_SIZE +
      '&page=' +
      page;
    const data = JSON.parse(await execGh(['api', endpoint]));
    if (!status && typeof data?.status === 'string') status = data.status;
    if (typeof data?.total_commits === 'number') totalCommits = data.total_commits;
    if (status === 'identical' || status === 'behind') break;

    const batch = Array.isArray(data?.commits) ? data.commits : [];
    let added = 0;
    for (const item of batch) {
      const sha = typeof item?.sha === 'string' ? item.sha : '';
      if (sha && seenShas.has(sha)) continue;
      if (sha) seenShas.add(sha);
      commits.push(item);
      added += 1;
    }
    if (batch.length < PAGE_SIZE || added === 0) break;
    if (totalCommits !== null && commits.length >= totalCommits) break;
  }

  const truncated =
    status !== 'identical' &&
    status !== 'behind' &&
    totalCommits !== null &&
    totalCommits > commits.length;
  return { commits, totalCommits, status, truncated };
}

async function fetchPaginatedList({ endpointBase, execGh }) {
  const items = [];
  for (let page = 1; page <= MAX_LIST_PAGES; page += 1) {
    const batch = JSON.parse(
      await execGh(['api', endpointBase + '?per_page=' + PAGE_SIZE + '&page=' + page]),
    );
    if (!Array.isArray(batch) || batch.length === 0) break;
    items.push(...batch);
    if (batch.length < PAGE_SIZE) break;
  }
  return items;
}

async function resolvePreviousReleaseTag({ repo, currentTag, execGh, warn }) {
  const excludedTags = new Set();
  try {
    const releases = await fetchPaginatedList({
      endpointBase: 'repos/' + repo + '/releases',
      execGh,
    });
    for (const rel of releases) {
      if (rel && typeof rel === 'object' && (rel.draft === true || rel.prerelease === true)) {
        const name = typeof rel.tag_name === 'string' ? rel.tag_name.trim() : '';
        if (name) excludedTags.add(name);
      }
    }
    const found = findPreviousReleaseTag(releases, currentTag);
    if (found) return found;
  } catch (error) {
    warn('Failed to query GitHub releases for previous tag: ' + (error?.message ?? String(error)));
  }

  try {
    const tags = await fetchPaginatedList({ endpointBase: 'repos/' + repo + '/tags', execGh });
    return findPreviousReleaseTag(tags, currentTag, excludedTags);
  } catch (error) {
    warn('Failed to query GitHub tags for previous tag: ' + (error?.message ?? String(error)));
    return null;
  }
}

/**
 * Generates release or nightly changelog Markdown from GitHub compare commits
 * using Conventional Commits (newest-first). Degrades gracefully on GitHub API
 * errors so release workflows are never blocked by transient API failures.
 */
export async function generateReleaseNotes({
  channel = 'nightly',
  repo = 'apache/maka',
  prevCommit = '',
  headCommit = '',
  tag = '',
  previousTag = '',
  extraNotes = '',
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
  execGh = defaultExecGh,
  warn = defaultWarn,
}) {
  if (channel !== 'nightly' && channel !== 'release') {
    throw new Error('Unsupported channel: ' + channel);
  }

  const trimmedRepo = (repo ?? '').trim();
  if (!isValidGithubRepo(trimmedRepo)) {
    warn('Invalid GitHub repository slug: ' + trimmedRepo);
    return composeReleaseNotes({ extraNotes, maxBytes });
  }

  const trimmedHead = (headCommit ?? '').trim();
  const trimmedTag = (tag ?? '').trim();
  let prevRef = '';
  let headRef = '';
  let displayHeadRef = '';

  if (channel === 'nightly') {
    prevRef = (prevCommit ?? '').trim();
    headRef = trimmedHead;
    displayHeadRef = trimmedHead;
  } else {
    if (!trimmedTag || !isSafeGitRef(trimmedTag)) {
      warn('Missing or invalid release tag for automated release notes: ' + trimmedTag);
      return composeReleaseNotes({ extraNotes, maxBytes });
    }
    prevRef = (previousTag ?? '').trim();
    if (prevRef && !isSafeGitRef(prevRef)) {
      warn('Ignoring invalid previous release tag: ' + prevRef);
      prevRef = '';
    }
    if (!prevRef) {
      prevRef =
        (await resolvePreviousReleaseTag({
          repo: trimmedRepo,
          currentTag: trimmedTag,
          execGh,
          warn,
        })) ?? '';
    }
    headRef = trimmedHead && isSafeGitRef(trimmedHead) ? trimmedHead : trimmedTag;
    displayHeadRef = trimmedTag;
  }

  if (!prevRef || !headRef || prevRef === headRef) {
    return composeReleaseNotes({ extraNotes, maxBytes });
  }
  if (!isSafeGitRef(prevRef) || !isSafeGitRef(headRef)) {
    warn('Unsafe git ref for compare: ' + prevRef + '...' + headRef);
    return composeReleaseNotes({ extraNotes, maxBytes });
  }

  let compare;
  try {
    compare = await fetchCompareCommits({ repo: trimmedRepo, prevRef, headRef, execGh });
  } catch (error) {
    warn(
      'Failed to fetch compare commits (' +
        shortRef(prevRef) +
        '...' +
        shortRef(headRef) +
        '): ' +
        (error?.message ?? String(error)),
    );
    return composeReleaseNotes({ extraNotes, maxBytes });
  }

  if (compare.status === 'diverged') {
    warn(
      'Compare history diverged between ' +
        shortRef(prevRef) +
        ' and ' +
        shortRef(headRef) +
        '; automated changelog may be incomplete.',
    );
  } else if (compare.status === 'behind') {
    warn(
      'Target ref ' +
        shortRef(headRef) +
        ' is behind ' +
        shortRef(prevRef) +
        '; skipping automated changelog.',
    );
  }
  if (compare.truncated) {
    warn(
      'GitHub compare API returned ' +
        compare.commits.length +
        ' of ' +
        compare.totalCommits +
        ' commits for ' +
        shortRef(prevRef) +
        '...' +
        shortRef(displayHeadRef) +
        '; see Full Changelog for the full list.',
    );
  }

  // GitHub compare returns commits oldest-first; reverse so newest PRs are selected first.
  const newestFirst = [...compare.commits].reverse();
  return composeReleaseNotes({
    extraNotes,
    commits: newestFirst,
    repo: trimmedRepo,
    prevRef,
    headRef: displayHeadRef,
    totalCommits: compare.totalCommits,
    truncated: compare.truncated,
    maxBytes,
  });
}

async function runCli(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      channel: { type: 'string', default: 'nightly' },
      repo: { type: 'string', default: 'apache/maka' },
      'previous-meta': { type: 'string' },
      'head-commit': { type: 'string' },
      tag: { type: 'string' },
      'notes-env': { type: 'string' },
      output: { type: 'string' },
    },
  });

  const extraNotes = values['notes-env'] ? (process.env[values['notes-env']] ?? '') : '';
  let prevCommit = '';
  if (values['previous-meta']) {
    try {
      const meta = JSON.parse(await readFile(resolve(values['previous-meta']), 'utf8'));
      if (typeof meta?.commit === 'string') prevCommit = meta.commit;
    } catch (error) {
      defaultWarn('Failed to read --previous-meta: ' + (error?.message ?? String(error)));
    }
  }

  const rendered = await generateReleaseNotes({
    channel: (values.channel ?? 'nightly').trim(),
    repo: values.repo,
    prevCommit,
    headCommit: values['head-commit'] ?? '',
    tag: values.tag ?? '',
    extraNotes,
  });

  const payload = rendered ? rendered + '\n' : '';
  if (values.output) {
    await writeFile(resolve(values.output), payload, 'utf8');
  } else if (payload) {
    process.stdout.write(payload);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await runCli(process.argv.slice(2));
}
