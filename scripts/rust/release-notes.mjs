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
 * Kept comfortably below MAX_RELEASE_NOTES_BYTES (32 KiB) in
 * products/maka/updater/src/lib.rs so serialized payloads are never dropped.
 */
export const DEFAULT_MAX_HIGHLIGHTS_BYTES = 24 * 1024;

export const DEFAULT_TRUNCATION_NOTICE = '_...truncated; see full changelog on GitHub._';

const GITHUB_REPO_RE = /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/;
const COMMIT_SHA_RE = /^[0-9a-fA-F]{7,40}$/;
const SAFE_GIT_REF_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]*$/;
const STABLE_RELEASE_TAG_RE = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-incubating)?$/;
const CONVENTIONAL_SUBJECT_RE = /^([a-z][a-z0-9-]*)(?:\(([^)]+)\))?(!)?:\s+(.+)$/i;
const MERGE_COMMIT_RE = /^Merge (?:pull request|branch|remote-tracking branch|tag)\b/i;
const SKIP_CHANGELOG_RE = /\[skip[-\s]changelog\]/i;
const BREAKING_FOOTER_RE = /^BREAKING[ -]CHANGE:/m;
const LINKED_OR_RAW_TRAILING_PR_RE =
  /(?:\s*(?:\(\s*\[#(\d+)\]\([^)]*\)\s*\)|\[#(\d+)\]\([^)]*\)|\(#(\d+)\)))+\s*$/;

const CATEGORY_SECTIONS = [
  { key: 'breaking', title: 'Breaking Changes' },
  { key: 'feat', title: 'Features' },
  { key: 'perf', title: 'Performance' },
  { key: 'fix', title: 'Bug Fixes' },
];

const INTERNAL_NOISE_TYPES = new Set([
  'ci',
  'test',
  'tests',
  'chore',
  'build',
  'style',
  'docs',
  'doc',
  'refactor',
  'revert',
]);

const NON_USER_BREAKING_TYPES = new Set(['ci', 'test', 'tests', 'style']);

const COMPARE_PAGE_SIZE = 100;
const COMPARE_MAX_PAGES = 3;
const GH_TIMEOUT_MS = 30_000;
const GH_MAX_BUFFER = 8 * 1024 * 1024;

export function isValidGithubRepo(repo) {
  return typeof repo === 'string' && GITHUB_REPO_RE.test(repo.trim());
}

export function isCommitSha(value) {
  return typeof value === 'string' && COMMIT_SHA_RE.test(value.trim());
}

export function isSafeGitRef(ref) {
  if (typeof ref !== 'string') return false;
  const trimmed = ref.trim();
  if (!trimmed || trimmed.includes('..') || trimmed.endsWith('/')) return false;
  return SAFE_GIT_REF_RE.test(trimmed);
}

export function shortRef(ref) {
  const trimmed = (ref ?? '').trim();
  return isCommitSha(trimmed) ? trimmed.slice(0, 12) : trimmed;
}

export function parseStableReleaseTag(tag) {
  if (typeof tag !== 'string') return null;
  const trimmed = tag.trim();
  const match = STABLE_RELEASE_TAG_RE.exec(trimmed);
  if (!match) return null;
  return {
    tag: trimmed,
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    incubating: trimmed.endsWith('-incubating'),
  };
}

export function compareSemver(a, b) {
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  return a.patch - b.patch;
}

export function findPreviousReleaseTag(entries, currentTag) {
  if (!Array.isArray(entries) || entries.length === 0) return null;
  const currentParsed = parseStableReleaseTag(currentTag);
  const currentTrimmed = typeof currentTag === 'string' ? currentTag.trim() : '';
  const candidates = [];

  for (const entry of entries) {
    if (entry && typeof entry === 'object') {
      if (entry.draft === true || entry.prerelease === true) continue;
    }
    const rawTag =
      typeof entry === 'string'
        ? entry
        : typeof entry?.tag_name === 'string'
          ? entry.tag_name
          : typeof entry?.name === 'string'
            ? entry.name
            : '';
    if (!rawTag || rawTag.trim() === currentTrimmed) continue;
    const parsed = parseStableReleaseTag(rawTag);
    if (!parsed) continue;
    if (currentParsed && compareSemver(parsed, currentParsed) >= 0) continue;
    candidates.push(parsed);
  }

  candidates.sort((a, b) => compareSemver(b, a));
  return candidates[0]?.tag ?? null;
}

function normalizeScope(rawScope) {
  if (!rawScope) return '';
  return rawScope
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean)
    .join(', ');
}

function cleanWhitespace(value) {
  return value.replace(/\s+/g, ' ').trim();
}

function extractTrailingPrNumbers(text) {
  const numbers = [];
  const trailingMatch = LINKED_OR_RAW_TRAILING_PR_RE.exec(text);
  if (!trailingMatch) return { text, prNumbers: numbers };
  for (const match of trailingMatch[0].matchAll(/#(\d+)/g)) {
    numbers.push(match[1]);
  }
  const stripped = text.slice(0, trailingMatch.index).trim();
  return { text: stripped, prNumbers: numbers };
}

/**
 * Converts `(#1234)` PR references into clickable GitHub pull request links
 * without double-linking references that are already inside Markdown links.
 */
export function linkifyPrNumbers(text, repo) {
  if (!text || !isValidGithubRepo(repo)) return text ?? '';
  const normalizedRepo = repo.trim();
  const linkTokenRe = /\[[^\]]*\]\([^)]*\)/g;
  const prRefRe = /\(#(\d+)\)/g;
  let result = '';
  let lastIndex = 0;

  for (const match of text.matchAll(linkTokenRe)) {
    const start = match.index ?? 0;
    const before = text.slice(lastIndex, start);
    result += before.replace(
      prRefRe,
      (_, num) => '[#' + num + '](https://github.com/' + normalizedRepo + '/pull/' + num + ')',
    );
    result += match[0];
    lastIndex = start + match[0].length;
  }

  const tail = text.slice(lastIndex);
  result += tail.replace(
    prRefRe,
    (_, num) => '[#' + num + '](https://github.com/' + normalizedRepo + '/pull/' + num + ')',
  );
  return result;
}

export function parseConventionalCommit(message) {
  if (typeof message !== 'string') return null;
  const normalized = message.replace(/\r\n/g, '\n').trim();
  if (!normalized) return null;
  if (SKIP_CHANGELOG_RE.test(normalized)) return null;

  const newlineIdx = normalized.indexOf('\n');
  const subject = cleanWhitespace(newlineIdx === -1 ? normalized : normalized.slice(0, newlineIdx));
  const body = newlineIdx === -1 ? '' : normalized.slice(newlineIdx + 1);

  if (!subject || MERGE_COMMIT_RE.test(subject)) return null;

  const match = CONVENTIONAL_SUBJECT_RE.exec(subject);
  if (!match) return null;

  const type = match[1].toLowerCase();
  const scope = normalizeScope(match[2] ?? '');
  const breaking = Boolean(match[3]) || BREAKING_FOOTER_RE.test(body);
  const rawDescription = cleanWhitespace(match[4]);
  if (!rawDescription) return null;

  let category = null;
  if (breaking && !NON_USER_BREAKING_TYPES.has(type)) {
    category = 'breaking';
  } else if (type === 'feat') {
    category = 'feat';
  } else if (type === 'perf') {
    category = 'perf';
  } else if (type === 'fix') {
    category = 'fix';
  } else if (INTERNAL_NOISE_TYPES.has(type)) {
    return null;
  } else {
    return null;
  }

  const { text: baseDescription, prNumbers } = extractTrailingPrNumbers(rawDescription);
  const description = baseDescription || rawDescription;

  return {
    category,
    type,
    scope,
    description,
    rawDescription,
    prNumbers,
    breaking,
  };
}

function getCommitMessage(entry) {
  if (typeof entry === 'string') return entry;
  if (typeof entry?.commit?.message === 'string') return entry.commit.message;
  if (typeof entry?.message === 'string') return entry.message;
  return '';
}

/**
 * Formats parsed user-facing commits into categorized Markdown sections.
 * Returns an empty string when no user-facing changes exist.
 */
export function formatCommitsChangelog({
  commits = [],
  repo = 'apache/maka',
  prevRef = '',
  headRef = '',
}) {
  if (!Array.isArray(commits) || commits.length === 0) return '';

  const grouped = {
    breaking: [],
    feat: [],
    perf: [],
    fix: [],
  };
  const seenPrs = new Set();
  const seenEntries = new Set();

  for (const commit of commits) {
    const parsed = parseConventionalCommit(getCommitMessage(commit));
    if (!parsed) continue;

    if (parsed.prNumbers.length > 0 && parsed.prNumbers.every((num) => seenPrs.has(num))) {
      continue;
    }

    const dedupeKey = (parsed.scope + '::' + parsed.description).toLowerCase();
    if (seenEntries.has(dedupeKey)) continue;

    seenEntries.add(dedupeKey);
    for (const num of parsed.prNumbers) {
      seenPrs.add(num);
    }

    const formattedDesc = linkifyPrNumbers(parsed.rawDescription, repo);
    const bullet = parsed.scope
      ? '- **' + parsed.scope + '**: ' + formattedDesc
      : '- ' + formattedDesc;
    grouped[parsed.category].push(bullet);
  }

  const sections = [];
  for (const { key, title } of CATEGORY_SECTIONS) {
    if (grouped[key].length === 0) continue;
    sections.push('### ' + title + '\n\n' + grouped[key].join('\n'));
  }

  if (sections.length === 0) return '';

  if (isValidGithubRepo(repo) && isSafeGitRef(prevRef) && isSafeGitRef(headRef)) {
    sections.push(
      '**Full Changelog**: https://github.com/' +
        repo.trim() +
        '/compare/' +
        shortRef(prevRef) +
        '...' +
        shortRef(headRef),
    );
  }

  return sections.join('\n\n');
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/**
 * Normalizes markdown returned by GitHub's releases/generate-notes API so it
 * nests cleanly under `## Notes` and displays compact PR links in-app.
 */
export function normalizeGeneratedReleaseNotes(body, repo) {
  if (typeof body !== 'string') return '';
  let text = body.replace(/\r\n/g, '\n').trim();
  if (!text) return '';

  // Strip the redundant top-level "## What's Changed" heading when category
  // subheadings already exist so it nests cleanly under "## Notes".
  if (/^##\s+What's Changed\s*\n+/i.test(text) && /^###\s+/m.test(text)) {
    text = text.replace(/^##\s+What's Changed\s*\n+/i, '').trim();
  }

  if (isValidGithubRepo(repo)) {
    const normalizedRepo = repo.trim();
    const barePrUrlRe = new RegExp(
      '(?<!\\()https://github\\.com/' + escapeRegExp(normalizedRepo) + '/pull/(\\d+)',
      'gi',
    );
    text = text.replace(
      barePrUrlRe,
      (_, num) => '[#' + num + '](https://github.com/' + normalizedRepo + '/pull/' + num + ')',
    );
  }

  return text;
}

function sliceUtf8Boundary(text, maxBytes) {
  if (maxBytes <= 0 || !text) return '';
  if (Buffer.byteLength(text, 'utf8') <= maxBytes) return text;
  let result = '';
  let usedBytes = 0;
  for (const ch of text) {
    const chBytes = Buffer.byteLength(ch, 'utf8');
    if (usedBytes + chBytes > maxBytes) break;
    result += ch;
    usedBytes += chBytes;
  }
  return result.trimEnd();
}

function activeFenceAfterLines(lines) {
  let activeFence = null;
  for (const line of lines) {
    const trimmed = line.trim();
    if (activeFence) {
      let closeLen = 0;
      while (closeLen < trimmed.length && trimmed[closeLen] === activeFence.char) {
        closeLen += 1;
      }
      if (closeLen >= activeFence.len && trimmed.slice(closeLen).trim() === '') {
        activeFence = null;
      }
      continue;
    }
    const first = trimmed[0];
    if (first === '`' || first === '~') {
      let len = 0;
      while (len < trimmed.length && trimmed[len] === first) {
        len += 1;
      }
      if (len >= 3 && (first === '~' || !trimmed.slice(len).includes('`'))) {
        activeFence = { char: first, len };
      }
    }
  }
  return activeFence;
}

/**
 * Truncates Markdown to stay within `maxBytes` UTF-8 bytes while preserving
 * complete lines, valid UTF-8 code points, closed code fences, and an
 * ellipsis notice.
 */
export function truncateMarkdownBytes(
  markdown,
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
  truncationNotice = DEFAULT_TRUNCATION_NOTICE,
) {
  if (typeof markdown !== 'string' || maxBytes <= 0) return '';
  const trimmed = markdown.replace(/\r\n/g, '\n').trim();
  if (!trimmed) return '';
  if (Buffer.byteLength(trimmed, 'utf8') <= maxBytes) return trimmed;

  const notice = typeof truncationNotice === 'string' ? truncationNotice.trim() : '';
  const noticeSuffix = notice ? '\n\n' + notice : '';
  const noticeBytes = Buffer.byteLength(noticeSuffix, 'utf8');

  if (notice && noticeBytes >= maxBytes) {
    return sliceUtf8Boundary(trimmed, maxBytes);
  }

  const budget = maxBytes - noticeBytes;
  const lines = trimmed.split('\n');
  const kept = [];
  let usedBytes = 0;

  for (const line of lines) {
    const prefixBytes = kept.length > 0 ? 1 : 0;
    const lineBytes = Buffer.byteLength(line, 'utf8');
    if (usedBytes + prefixBytes + lineBytes > budget) {
      break;
    }
    kept.push(line);
    usedBytes += prefixBytes + lineBytes;
  }

  // Avoid leaving trailing blank lines or empty section headings before notice.
  while (kept.length > 0) {
    const last = kept[kept.length - 1].trim();
    if (!last || /^#{1,6}\s+/.test(last)) {
      kept.pop();
    } else {
      break;
    }
  }

  // Close any unclosed fenced code block so downstream Markdown renderers stay balanced.
  let openFence = activeFenceAfterLines(kept);
  if (openFence) {
    const closer = openFence.char.repeat(openFence.len);
    const closerBytes = Buffer.byteLength('\n' + closer, 'utf8');
    while (kept.length > 0 && Buffer.byteLength(kept.join('\n'), 'utf8') + closerBytes > budget) {
      kept.pop();
    }
    openFence = activeFenceAfterLines(kept);
    if (openFence) {
      kept.push(openFence.char.repeat(openFence.len));
    }
  }

  if (kept.length === 0) {
    const sliced = sliceUtf8Boundary(lines[0] ?? trimmed, budget);
    if (!sliced) return sliceUtf8Boundary(trimmed, maxBytes);
    const candidate = notice ? sliced + noticeSuffix : sliced;
    return Buffer.byteLength(candidate, 'utf8') <= maxBytes
      ? candidate
      : sliceUtf8Boundary(trimmed, maxBytes);
  }

  const body = kept.join('\n').trimEnd();
  const result = notice ? body + noticeSuffix : body;
  return Buffer.byteLength(result, 'utf8') <= maxBytes
    ? result
    : sliceUtf8Boundary(result, maxBytes);
}

/**
 * Merges optional manual notes (placed first under `### Highlights`) with
 * auto-generated notes and enforces the UTF-8 byte cap.
 */
export function composeReleaseNotes({
  extraNotes = '',
  generatedNotes = '',
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
  truncationNotice = DEFAULT_TRUNCATION_NOTICE,
}) {
  const trimmedExtra =
    typeof extraNotes === 'string' ? extraNotes.replace(/\r\n/g, '\n').trim() : '';
  const trimmedGenerated =
    typeof generatedNotes === 'string' ? generatedNotes.replace(/\r\n/g, '\n').trim() : '';

  const parts = [];
  if (trimmedExtra) {
    if (/^#{1,6}\s+/.test(trimmedExtra)) {
      parts.push(trimmedExtra);
    } else {
      parts.push('### Highlights\n\n' + trimmedExtra);
    }
  }
  if (trimmedGenerated) {
    parts.push(trimmedGenerated);
  }

  if (parts.length === 0) return '';
  return truncateMarkdownBytes(parts.join('\n\n'), maxBytes, truncationNotice);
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
  if (process.env.GITHUB_ACTIONS === 'true') {
    process.stderr.write('::warning::' + message + '\n');
  } else {
    process.stderr.write('[release-notes] warning: ' + message + '\n');
  }
}

async function fetchCompareCommits({ repo, prevRef, headRef, execGh }) {
  const commits = [];
  const seenShas = new Set();

  for (let page = 1; page <= COMPARE_MAX_PAGES; page += 1) {
    const endpoint =
      'repos/' +
      repo +
      '/compare/' +
      encodeURIComponent(prevRef) +
      '...' +
      encodeURIComponent(headRef) +
      '?per_page=' +
      COMPARE_PAGE_SIZE +
      '&page=' +
      page;
    const raw = await execGh(['api', endpoint]);
    const data = JSON.parse(raw);
    const batch = Array.isArray(data?.commits) ? data.commits : [];
    for (const item of batch) {
      const sha = typeof item?.sha === 'string' ? item.sha : '';
      if (sha && seenShas.has(sha)) continue;
      if (sha) seenShas.add(sha);
      commits.push(item);
    }
    const total = typeof data?.total_commits === 'number' ? data.total_commits : null;
    if (batch.length < COMPARE_PAGE_SIZE) break;
    if (total !== null && commits.length >= total) break;
  }

  return commits;
}

async function resolvePreviousReleaseTag({ repo, currentTag, execGh, warn }) {
  try {
    const raw = await execGh(['api', 'repos/' + repo + '/releases?per_page=100']);
    const releases = JSON.parse(raw);
    const found = findPreviousReleaseTag(releases, currentTag);
    if (found) return found;
  } catch (error) {
    warn('Failed to query GitHub releases for previous tag: ' + (error?.message ?? String(error)));
  }

  try {
    const raw = await execGh(['api', 'repos/' + repo + '/tags?per_page=100']);
    const tags = JSON.parse(raw);
    return findPreviousReleaseTag(tags, currentTag);
  } catch (error) {
    warn('Failed to query GitHub tags for previous tag: ' + (error?.message ?? String(error)));
    return null;
  }
}

export async function generateNightlyNotes({
  repo = 'apache/maka',
  prevCommit = '',
  headCommit = '',
  extraNotes = '',
  commits = null,
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
  execGh = defaultExecGh,
  warn = defaultWarn,
}) {
  const trimmedRepo = (repo ?? '').trim();
  const trimmedPrev = (prevCommit ?? '').trim();
  const trimmedHead = (headCommit ?? '').trim();

  if (Array.isArray(commits)) {
    const generated = formatCommitsChangelog({
      commits,
      repo: trimmedRepo,
      prevRef: trimmedPrev,
      headRef: trimmedHead,
    });
    return composeReleaseNotes({ extraNotes, generatedNotes: generated, maxBytes });
  }

  if (!isValidGithubRepo(trimmedRepo)) {
    warn('Invalid GitHub repository slug: ' + trimmedRepo);
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  if (!trimmedPrev || !trimmedHead) {
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  if (trimmedPrev === trimmedHead) {
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  if (!isSafeGitRef(trimmedPrev) || !isSafeGitRef(trimmedHead)) {
    warn('Unsafe git ref for compare: ' + trimmedPrev + '...' + trimmedHead);
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  try {
    const fetchedCommits = await fetchCompareCommits({
      repo: trimmedRepo,
      prevRef: trimmedPrev,
      headRef: trimmedHead,
      execGh,
    });
    const generated = formatCommitsChangelog({
      commits: fetchedCommits,
      repo: trimmedRepo,
      prevRef: trimmedPrev,
      headRef: trimmedHead,
    });
    return composeReleaseNotes({ extraNotes, generatedNotes: generated, maxBytes });
  } catch (error) {
    warn(
      'Failed to fetch nightly compare commits (' +
        shortRef(trimmedPrev) +
        '...' +
        shortRef(trimmedHead) +
        '): ' +
        (error?.message ?? String(error)),
    );
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }
}

export async function generateOfficialReleaseNotes({
  repo = 'apache/maka',
  tag = '',
  previousTag = '',
  headCommit = '',
  extraNotes = '',
  maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES,
  execGh = defaultExecGh,
  warn = defaultWarn,
}) {
  const trimmedRepo = (repo ?? '').trim();
  const trimmedTag = (tag ?? '').trim();
  const trimmedHead = (headCommit ?? '').trim();

  if (!isValidGithubRepo(trimmedRepo)) {
    warn('Invalid GitHub repository slug: ' + trimmedRepo);
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  if (!trimmedTag || !isSafeGitRef(trimmedTag)) {
    warn('Missing or invalid release tag for auto release notes: ' + trimmedTag);
    return composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  let resolvedPrevTag = (previousTag ?? '').trim();
  if (resolvedPrevTag && !isSafeGitRef(resolvedPrevTag)) {
    warn('Ignoring invalid previous release tag: ' + resolvedPrevTag);
    resolvedPrevTag = '';
  }
  if (!resolvedPrevTag) {
    resolvedPrevTag =
      (await resolvePreviousReleaseTag({
        repo: trimmedRepo,
        currentTag: trimmedTag,
        execGh,
        warn,
      })) ?? '';
  }

  let generated = '';
  try {
    const apiArgs = [
      'api',
      '-X',
      'POST',
      'repos/' + trimmedRepo + '/releases/generate-notes',
      '-f',
      'tag_name=' + trimmedTag,
    ];
    if (resolvedPrevTag) {
      apiArgs.push('-f', 'previous_tag_name=' + resolvedPrevTag);
    }
    if (trimmedHead && isSafeGitRef(trimmedHead)) {
      apiArgs.push('-f', 'target_commitish=' + trimmedHead);
    }
    const raw = await execGh(apiArgs);
    const data = JSON.parse(raw);
    generated = normalizeGeneratedReleaseNotes(data?.body ?? '', trimmedRepo);
  } catch (error) {
    warn(
      'GitHub releases/generate-notes failed for ' +
        trimmedTag +
        ', attempting compare fallback: ' +
        (error?.message ?? String(error)),
    );
  }

  if (!generated && resolvedPrevTag) {
    const headRef = trimmedHead && isSafeGitRef(trimmedHead) ? trimmedHead : trimmedTag;
    try {
      const commits = await fetchCompareCommits({
        repo: trimmedRepo,
        prevRef: resolvedPrevTag,
        headRef,
        execGh,
      });
      generated = formatCommitsChangelog({
        commits,
        repo: trimmedRepo,
        prevRef: resolvedPrevTag,
        headRef: trimmedTag,
      });
    } catch (error) {
      warn(
        'Compare fallback failed for ' +
          resolvedPrevTag +
          '...' +
          headRef +
          ': ' +
          (error?.message ?? String(error)),
      );
    }
  }

  return composeReleaseNotes({ extraNotes, generatedNotes: generated, maxBytes });
}

async function runCli(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      channel: { type: 'string', default: 'nightly' },
      repo: { type: 'string', default: 'apache/maka' },
      'prev-commit': { type: 'string' },
      'previous-meta': { type: 'string' },
      'head-commit': { type: 'string' },
      tag: { type: 'string' },
      'previous-tag': { type: 'string' },
      notes: { type: 'string' },
      'notes-env': { type: 'string' },
      'notes-file': { type: 'string' },
      'commits-file': { type: 'string' },
      'max-bytes': { type: 'string' },
      output: { type: 'string' },
    },
  });

  let extraNotes = values.notes ?? '';
  if (!extraNotes && values['notes-env']) {
    extraNotes = process.env[values['notes-env']] ?? '';
  }
  if (!extraNotes && values['notes-file']) {
    try {
      extraNotes = await readFile(resolve(values['notes-file']), 'utf8');
    } catch (error) {
      defaultWarn('Failed to read --notes-file: ' + (error?.message ?? String(error)));
    }
  }

  let prevCommit = values['prev-commit'] ?? '';
  if (!prevCommit && values['previous-meta']) {
    try {
      const meta = JSON.parse(await readFile(resolve(values['previous-meta']), 'utf8'));
      if (typeof meta?.commit === 'string') {
        prevCommit = meta.commit;
      }
    } catch (error) {
      defaultWarn('Failed to read --previous-meta: ' + (error?.message ?? String(error)));
    }
  }

  let commits = null;
  if (values['commits-file']) {
    try {
      const parsed = JSON.parse(await readFile(resolve(values['commits-file']), 'utf8'));
      commits = Array.isArray(parsed)
        ? parsed
        : Array.isArray(parsed?.commits)
          ? parsed.commits
          : null;
    } catch (error) {
      defaultWarn('Failed to read --commits-file: ' + (error?.message ?? String(error)));
    }
  }

  let maxBytes = DEFAULT_MAX_HIGHLIGHTS_BYTES;
  if (values['max-bytes']) {
    const parsedMax = Number.parseInt(values['max-bytes'], 10);
    if (Number.isFinite(parsedMax) && parsedMax > 0) {
      maxBytes = parsedMax;
    }
  }

  const channel = (values.channel ?? 'nightly').trim();
  let rendered = '';
  if (channel === 'release') {
    rendered = await generateOfficialReleaseNotes({
      repo: values.repo,
      tag: values.tag ?? '',
      previousTag: values['previous-tag'] ?? '',
      headCommit: values['head-commit'] ?? '',
      extraNotes,
      maxBytes,
    });
  } else if (channel === 'nightly') {
    rendered = await generateNightlyNotes({
      repo: values.repo,
      prevCommit,
      headCommit: values['head-commit'] ?? '',
      extraNotes,
      commits,
      maxBytes,
    });
  } else {
    defaultWarn('Unsupported channel for release-notes: ' + channel);
    rendered = composeReleaseNotes({ extraNotes, generatedNotes: '', maxBytes });
  }

  const payload = rendered ? rendered + '\n' : '';
  if (values.output) {
    await writeFile(resolve(values.output), payload, 'utf8');
  } else if (payload) {
    process.stdout.write(payload);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    await runCli(process.argv.slice(2));
  } catch (error) {
    defaultWarn(
      'Unexpected release-notes error (degrading gracefully): ' + (error?.message ?? String(error)),
    );
    process.exitCode = 0;
  }
}
