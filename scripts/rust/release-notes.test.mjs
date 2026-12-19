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

import assert from 'node:assert/strict';
import { execFile as execFileCallback } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { summarizeReleaseNotes } from '../../products/maka/workbench/app/whatsNewCore.ts';
import { generateKeypair, generateNightlyMetadata, verifyManifest } from './nightly-manifest.mjs';
import {
  DEFAULT_MAX_HIGHLIGHTS_BYTES,
  DEFAULT_TRUNCATION_NOTICE,
  formatLocalizedHighlights,
  generateReleaseNotes,
  sanitizeLocalizedHighlights,
  truncateMarkdownBytes,
} from './release-notes.mjs';

const execFile = promisify(execFileCallback);
const scriptDir = fileURLToPath(new URL('.', import.meta.url));
const releaseNotesCli = resolve(scriptDir, 'release-notes.mjs');
const nightlyManifestCli = resolve(scriptDir, 'nightly-manifest.mjs');

function paginatedCompareHandler(
  allCommits,
  { status = 'ahead', totalCommits = allCommits.length } = {},
) {
  return async (args) => {
    const endpoint = args[1] ?? '';
    const pageMatch = /[?&]page=(\d+)/.exec(endpoint);
    const perPageMatch = /[?&]per_page=(\d+)/.exec(endpoint);
    const page = pageMatch ? Number(pageMatch[1]) : 1;
    const perPage = perPageMatch ? Number(perPageMatch[1]) : 100;
    const start = (page - 1) * perPage;
    return JSON.stringify({
      status,
      total_commits: totalCommits,
      commits: allCommits.slice(start, start + perPage),
    });
  };
}

test('paginates >300 compare commits, orders newest-first, classifies Conventional Commits, links PRs, and filters noise', async () => {
  const prev = 'abcdef1234567890abcdef1234567890abcdef12';
  const head = '1234567890abcdef1234567890abcdef12345678';

  // 320 commits in GitHub oldest-to-newest order across 4 pages (100 + 100 + 100 + 20).
  const commits = Array.from({ length: 320 }, (_, i) => ({
    sha: 'sha-' + i,
    commit: { message: 'chore: internal maintenance #' + i },
  }));
  commits[0] = {
    sha: 'sha-old-feat',
    commit: { message: 'feat(ui): older page-1 feature (#8001)' },
  };
  commits[10] = {
    sha: 'sha-dup-a',
    commit: { message: 'feat(workbench,agent): live diff preview (#8010)' },
  };
  commits[11] = {
    sha: 'sha-dup-b',
    commit: {
      message:
        'feat(workbench,agent): live diff preview [#8010](https://github.com/apache/maka/pull/8010)',
    },
  };
  commits[20] = {
    sha: 'sha-noise-merge',
    commit: { message: 'Merge pull request #8015 from apache/ci-fix' },
  };
  commits[21] = {
    sha: 'sha-noise-skip',
    commit: { message: 'feat(ui): experimental toggle [skip changelog] (#8016)' },
  };
  commits[22] = {
    sha: 'sha-noise-ci',
    commit: { message: 'ci(release)!: bump workflow runner (#8017)' },
  };
  commits[23] = {
    sha: 'sha-breaking',
    commit: {
      message: 'refactor(config): unify settings (#8020)\n\nBREAKING CHANGE: drop legacy YAML.',
    },
  };
  commits[317] = {
    sha: 'sha-perf',
    commit: { message: 'perf(config): share one SQLite writer (#8050)' },
  };
  commits[318] = {
    sha: 'sha-fix',
    commit: { message: 'fix(ios): keep pickers inside sheet (#8051)' },
  };
  commits[319] = {
    sha: 'sha-newest-feat',
    commit: { message: 'feat(settings): newest page-4 feature (#8052)' },
  };

  const warnings = [];
  const notes = await generateReleaseNotes({
    channel: 'nightly',
    repo: 'apache/maka',
    prevCommit: prev,
    headCommit: head,
    execGh: paginatedCompareHandler(commits),
    warn: (msg) => warnings.push(msg),
  });

  assert.deepEqual(warnings, []);
  assert.doesNotMatch(notes, /commits were returned by GitHub/);

  // Sections ordered: Breaking Changes -> Features -> Performance -> Bug Fixes.
  const breakingIdx = notes.indexOf('### Breaking Changes');
  const featIdx = notes.indexOf('### Features');
  const perfIdx = notes.indexOf('### Performance');
  const fixIdx = notes.indexOf('### Bug Fixes');
  assert.ok(breakingIdx >= 0 && featIdx > breakingIdx && perfIdx > featIdx && fixIdx > perfIdx);

  // Page-4 newest feature must appear BEFORE page-1 older feature.
  const newestIdx = notes.indexOf('newest page-4 feature');
  const olderIdx = notes.indexOf('older page-1 feature');
  assert.ok(newestIdx > featIdx && olderIdx > newestIdx);

  // Multi-scope formatting, PR linkification without double-linking, deduplication, noise filtering.
  assert.match(
    notes,
    /- \*\*workbench, agent\*\*: live diff preview \[#8010\]\(https:\/\/github\.com\/apache\/maka\/pull\/8010\)/,
  );
  assert.equal(notes.match(/#8010/g)?.length, 1);
  assert.match(notes, /- \*\*config\*\*: share one SQLite writer \[#8050\]/);
  assert.match(notes, /- \*\*ios\*\*: keep pickers inside sheet \[#8051\]/);
  assert.doesNotMatch(notes, /#8015|#8016|#8017|internal maintenance/);
  assert.match(
    notes,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/apache\/maka\/compare\/abcdef123456\.\.\.1234567890ab$/,
  );
});

test('maintainer highlights are prioritized by real WhatsNew summarizeReleaseNotes and headings outside fences are demoted', async () => {
  const notes = await generateReleaseNotes({
    channel: 'nightly',
    repo: 'apache/maka',
    prevCommit: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    headCommit: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
    extraNotes: [
      'Spotlight: 2x faster startup on Apple Silicon.',
      '## Downloads',
      'Mirror checksums verified.',
      '```sh',
      '# shell comment stays intact',
      '## Downloads',
      '```',
    ].join('\n'),
    execGh: paginatedCompareHandler([
      { sha: 'c1', commit: { message: 'feat(ui): automatic feature one (#9001)' } },
      { sha: 'c2', commit: { message: 'fix(cli): automatic fix two (#9002)' } },
    ]),
  });

  // Real desktop WhatsNew summary must surface the maintainer highlight first (not drop it).
  const summary = summarizeReleaseNotes(notes, 2);
  assert.equal(summary[0], 'Spotlight: 2x faster startup on Apple Silicon.');
  assert.equal(summary[1], 'Mirror checksums verified.');

  // Top-level ## Downloads outside code fence is demoted to ### Downloads; inside fence preserved.
  assert.match(notes, /^### Downloads$/m);
  assert.match(notes, /```sh\n# shell comment stays intact\n## Downloads\n```/);
});

test('official release uses unified Conventional Commits pipeline and excludes draft/prerelease tags across paginated /tags fallback', async () => {
  // /releases only has prerelease v0.3.0-incubating; /tags has >100 tags with stable v0.2.0-incubating on page 2.
  const notes = await generateReleaseNotes({
    channel: 'release',
    repo: 'apache/maka',
    tag: 'v0.4.0-incubating',
    headCommit: '1234567890abcdef1234567890abcdef12345678',
    execGh: async (args) => {
      const endpoint = args[1] ?? '';
      if (endpoint.startsWith('repos/apache/maka/releases?')) {
        return JSON.stringify([
          { tag_name: 'v0.3.0-incubating', prerelease: true, draft: false },
          { tag_name: 'v0.2.1-incubating', prerelease: false, draft: true },
        ]);
      }
      if (endpoint === 'repos/apache/maka/tags?per_page=100&page=1') {
        return JSON.stringify(
          Array.from({ length: 100 }, (_, i) => ({
            name: i === 0 ? 'v0.3.0-incubating' : i === 1 ? 'v0.2.1-incubating' : 'v0.3.0-dev.' + i,
          })),
        );
      }
      if (endpoint === 'repos/apache/maka/tags?per_page=100&page=2') {
        return JSON.stringify([{ name: 'v0.2.0-incubating' }, { name: 'v0.1.0-incubating' }]);
      }
      if (endpoint.startsWith('repos/apache/maka/compare/v0.2.0-incubating...')) {
        return JSON.stringify({
          status: 'ahead',
          total_commits: 2,
          commits: [
            { sha: 'r1', commit: { message: 'chore: release prep (#100)' } },
            { sha: 'r2', commit: { message: 'feat(cli): official release feature (#101)' } },
          ],
        });
      }
      throw new Error('Unexpected gh call: ' + endpoint);
    },
  });

  assert.match(notes, /### Features/);
  assert.match(notes, /official release feature \[#101\]/);
  assert.doesNotMatch(notes, /release prep/);
  assert.match(
    notes,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/apache\/maka\/compare\/v0\.2\.0-incubating\.\.\.v0\.4\.0-incubating$/,
  );

  // First official release (no prior stable tag) returns empty cleanly without errors.
  const firstRelease = await generateReleaseNotes({
    channel: 'release',
    repo: 'apache/maka',
    tag: 'v0.1.0-incubating',
    execGh: async () => JSON.stringify([]),
  });
  assert.equal(firstRelease, '');
});

test('truncateMarkdownBytes keeps newest entries, Full Changelog, valid UTF-8, and preserves comments inside kept code fences', () => {
  // Large changelog >24 KiB preserves top (newest) entries and Full Changelog footer.
  const lines = ['### Features', ''];
  for (let i = 0; i < 600; i += 1) {
    lines.push(
      '- **workbench**: 最新亮点条目 #' +
        i +
        ' 🚀 [#' +
        (2000 - i) +
        '](https://github.com/apache/maka/pull/' +
        (2000 - i) +
        ')',
    );
  }
  lines.push(
    '',
    '**Full Changelog**: https://github.com/apache/maka/compare/aaaa11112222...bbbb33334444',
  );
  const cut = truncateMarkdownBytes(lines.join('\n'), DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(Buffer.byteLength(cut, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.match(cut, /最新亮点条目 #0/);
  assert.ok(cut.includes(DEFAULT_TRUNCATION_NOTICE));
  assert.ok(
    cut.endsWith(
      '**Full Changelog**: https://github.com/apache/maka/compare/aaaa11112222...bbbb33334444',
    ),
  );

  // Truncating inside a second code fence drops the unclosed fence cleanly while keeping an earlier code fence and its # comment.
  const fenced = [
    '### Highlights',
    '',
    '```sh',
    '# keep this shell comment',
    'echo ok',
    '```',
    '',
    '### More',
    '',
    '```sh',
    '# truncated fence',
    'echo ' + 'x'.repeat(240),
    '```',
  ].join('\n');
  const fencedCut = truncateMarkdownBytes(fenced, 160);
  assert.ok(Buffer.byteLength(fencedCut, 'utf8') <= 160);
  assert.match(fencedCut, /# keep this shell comment/);
  assert.doesNotMatch(fencedCut, /### More/);
  assert.equal((fencedCut.match(/```/g) ?? []).length % 2, 0);

  // Single 30 KiB paragraph keeps ~24 KiB of body on valid UTF-8 boundaries.
  const singlePara = '### Highlights\n\n- ' + '中文更新说明🚀 '.repeat(2000);
  const paraCut = truncateMarkdownBytes(singlePara, DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(Buffer.byteLength(paraCut, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(Buffer.byteLength(paraCut, 'utf8') > 20 * 1024);
  assert.equal(Buffer.from(paraCut, 'utf8').toString('utf8'), paraCut);
});

test('truncation keeps the notice and changelog outside an oversized first code block', () => {
  const footer = '**Full Changelog**: https://github.com/apache/maka/compare/v1...v2';
  const body = '更新'.repeat(100);
  for (const fence of ['~~~', '```']) {
    const block = [fence + 'sh', body, fence].join('\n');
    const notes = ['### Highlights', '', block, '', footer].join('\n');
    assert.equal(truncateMarkdownBytes(notes, 180), DEFAULT_TRUNCATION_NOTICE + '\n\n' + footer);
    assert.equal(formatLocalizedHighlights(block, 'zh-CN', 180), DEFAULT_TRUNCATION_NOTICE);
    assert.equal(truncateMarkdownBytes(fence + 'x'.repeat(100), 64), DEFAULT_TRUNCATION_NOTICE);
  }
});

test('truncation rolls back to the original fence even with a language example inside', () => {
  const notes = ['- Keep me', '~~~md', 'example', '~~~js', 'x'.repeat(200), '~~~'].join('\n');
  assert.equal(truncateMarkdownBytes(notes, 100), '- Keep me\n\n' + DEFAULT_TRUNCATION_NOTICE);
});

test('degrades gracefully on API failure / silent noise / compare statuses, while CLI rejects invalid flags', async () => {
  const shaA = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
  const shaB = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

  // Noise-only range with no manual notes stays silent.
  const silent = await generateReleaseNotes({
    channel: 'nightly',
    prevCommit: shaA,
    headCommit: shaB,
    execGh: paginatedCompareHandler([{ sha: 'n1', commit: { message: 'ci: noop (#1)' } }]),
  });
  assert.equal(silent, '');

  // API failure warns and preserves manual notes as Highlights bullets.
  const warnings = [];
  const degraded = await generateReleaseNotes({
    channel: 'nightly',
    prevCommit: shaA,
    headCommit: shaB,
    extraNotes: 'Manual fallback highlight.',
    execGh: async () => {
      throw new Error('HTTP 404 Not Found');
    },
    warn: (msg) => warnings.push(msg),
  });
  assert.equal(warnings.length, 1);
  assert.equal(degraded, '### Highlights\n\n- Manual fallback highlight.');

  // Diverged / behind / identical / equal commit handling.
  const divergedWarnings = [];
  const diverged = await generateReleaseNotes({
    channel: 'nightly',
    prevCommit: shaA,
    headCommit: shaB,
    execGh: paginatedCompareHandler([{ sha: 'd1', commit: { message: 'fix: recover (#2)' } }], {
      status: 'diverged',
    }),
    warn: (msg) => divergedWarnings.push(msg),
  });
  assert.match(divergedWarnings[0] ?? '', /diverged/i);
  assert.match(diverged, /recover \[#2\]/);

  const identical = await generateReleaseNotes({
    channel: 'nightly',
    prevCommit: shaA,
    headCommit: shaA,
    execGh: async () => {
      throw new Error('should not call gh when commits are identical');
    },
  });
  assert.equal(identical, '');

  // Programming/CLI flag mistakes fail non-zero instead of being silently swallowed.
  await assert.rejects(
    execFile(process.execPath, [releaseNotesCli, '--unknown-flag']),
    (err) => typeof err.code === 'number' && err.code !== 0,
  );
});

test('end-to-end nightly-manifest integration: signed highlights, WhatsNew summary, --notes-file failure fallback to --notes-env, and silent nightly', async (t) => {
  const workDir = await mkdtemp(join(tmpdir(), 'maka-release-notes-e2e-'));
  t.after(() => rm(workDir, { recursive: true, force: true }));
  const distDir = join(workDir, 'dist');
  await mkdir(distDir, { recursive: true });
  await writeFile(join(distDir, 'Maka-nightly-macos-arm64.tar.gz'), 'fake-mac-tar');
  await writeFile(join(distDir, 'Maka-nightly-macos-arm64.dmg'), 'fake-mac-dmg');

  const keys = generateKeypair();
  const autoNotesPath = join(workDir, 'auto-notes.md');
  const releaseNotesOut = join(workDir, 'release-notes.md');

  // 1. Normal flow: generated notes file feeds nightly-manifest.mjs -> signed latest.json + WhatsNew summary.
  const generated = await generateReleaseNotes({
    channel: 'nightly',
    repo: 'apache/maka',
    prevCommit: 'abcdef1234567890abcdef1234567890abcdef12',
    headCommit: '1234567890abcdef1234567890abcdef12345678',
    extraNotes: 'Headline: faster startup on Apple Silicon.',
    execGh: paginatedCompareHandler([
      { sha: 'e1', commit: { message: 'feat(workbench): live markdown preview (#9101)' } },
    ]),
  });
  await writeFile(autoNotesPath, generated + '\n', 'utf8');

  await execFile(
    process.execPath,
    [
      nightlyManifestCli,
      'generate',
      '--channel',
      'nightly',
      '--dir',
      distDir,
      '--version',
      '0.3.0-nightly.20261214.11',
      '--commit',
      '1234567890abcdef1234567890abcdef12345678',
      '--build-date',
      '2026-12-14T02:00:00Z',
      '--repo',
      'apache/maka',
      '--notes-env',
      'NIGHTLY_NOTES',
      '--notes-file',
      autoNotesPath,
      '--notes-out',
      releaseNotesOut,
      '--require-signature',
      '--expected-public-key',
      keys.publicKey,
    ],
    {
      env: {
        ...process.env,
        MAKA_UPDATE_SIGNING_KEY: keys.secretKey,
        NIGHTLY_NOTES: 'Headline: faster startup on Apple Silicon.',
      },
    },
  );

  const manifestBytes = await readFile(join(distDir, 'latest.json'));
  const sig = await readFile(join(distDir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, manifestBytes, sig), true);
  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  assert.ok(Buffer.byteLength(manifest.highlights, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.deepEqual(summarizeReleaseNotes(manifest.highlights, 2), [
    'Headline: faster startup on Apple Silicon.',
    'workbench: live markdown preview #9101',
  ]);
  const sums = await readFile(join(distDir, 'SHA256SUMS.txt'), 'utf8');
  assert.doesNotMatch(sums, /auto-notes\.md/);

  // 2. Fallback flow: unreadable --notes-file logs a warning AND preserves manual --notes-env (even with leading "-").
  const fallbackRun = await execFile(
    process.execPath,
    [
      nightlyManifestCli,
      'generate',
      '--channel',
      'nightly',
      '--dir',
      distDir,
      '--version',
      '0.3.0-nightly.20261214.12',
      '--commit',
      '1234567890abcdef1234567890abcdef12345678',
      '--build-date',
      '2026-12-14T03:00:00Z',
      '--repo',
      'apache/maka',
      '--notes-env',
      'NIGHTLY_NOTES',
      '--notes-file',
      join(workDir, 'missing-auto-notes.md'),
      '--notes-out',
      releaseNotesOut,
      '--require-signature',
      '--expected-public-key',
      keys.publicKey,
    ],
    {
      env: {
        ...process.env,
        MAKA_UPDATE_SIGNING_KEY: keys.secretKey,
        NIGHTLY_NOTES: '- Fix startup crash\n- Improve memory footprint',
      },
    },
  );
  assert.match(fallbackRun.stderr, /failed to read --notes-file/i);
  const fallbackManifest = JSON.parse(await readFile(join(distDir, 'latest.json'), 'utf8'));
  assert.equal(fallbackManifest.highlights, '- Fix startup crash\n- Improve memory footprint');

  // 3. Silent nightly: empty extraNotes omits highlights and ## Notes.
  const silentResult = await generateNightlyMetadata({
    directory: distDir,
    version: '0.3.0-nightly.20261214.13',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-12-14T04:00:00Z',
    repo: 'apache/maka',
    extraNotes: '',
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
  });
  assert.equal('highlights' in silentResult.manifest, false);
  assert.equal('highlightsLocalized' in silentResult.manifest, false);
  assert.doesNotMatch(await readFile(join(distDir, 'RELEASE_NOTES.md'), 'utf8'), /^## Notes$/m);
  assert.doesNotMatch(
    await readFile(join(distDir, 'RELEASE_NOTES.md'), 'utf8'),
    /^## Notes \(简体中文\)$/m,
  );

  // 4. Bilingual CLI flow: --notes-zh-cn-env writes formatted zh-CN highlights into signed latest.json
  //    and ## Notes (简体中文) into release-notes.md, and falls back cleanly if --notes-zh-cn-file is missing.
  const bilingualCliRun = await execFile(
    process.execPath,
    [
      nightlyManifestCli,
      'generate',
      '--channel',
      'nightly',
      '--dir',
      distDir,
      '--version',
      '0.3.0-nightly.20261214.14',
      '--commit',
      '1234567890abcdef1234567890abcdef12345678',
      '--build-date',
      '2026-12-14T05:00:00Z',
      '--repo',
      'apache/maka',
      '--notes-file',
      autoNotesPath,
      '--notes-zh-cn-env',
      'NIGHTLY_NOTES_ZH_CN',
      '--notes-zh-cn-file',
      join(workDir, 'missing-zh-notes.md'),
      '--notes-out',
      releaseNotesOut,
      '--require-signature',
      '--expected-public-key',
      keys.publicKey,
    ],
    {
      env: {
        ...process.env,
        MAKA_UPDATE_SIGNING_KEY: keys.secretKey,
        NIGHTLY_NOTES_ZH_CN: '## 重点更新\n支持侧边栏双语更新卡片\n## Downloads\n保留在中文段内',
      },
    },
  );
  assert.match(bilingualCliRun.stderr, /failed to read --notes-zh-cn-file/i);
  const biBytes = await readFile(join(distDir, 'latest.json'));
  const biSig = await readFile(join(distDir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, biBytes, biSig), true);
  const biManifest = JSON.parse(biBytes.toString('utf8'));
  assert.deepEqual(biManifest.highlightsLocalized, {
    'zh-CN': '### 重点更新\n- 支持侧边栏双语更新卡片\n### Downloads\n- 保留在中文段内',
  });
  assert.deepEqual(summarizeReleaseNotes(biManifest.highlightsLocalized['zh-CN'], 2), [
    '支持侧边栏双语更新卡片',
    '保留在中文段内',
  ]);
  const biReleaseBody = await readFile(releaseNotesOut, 'utf8');
  assert.match(
    biReleaseBody,
    /## Notes \(简体中文\)\n\n### 重点更新\n- 支持侧边栏双语更新卡片\n### Downloads\n- 保留在中文段内/,
  );
});

test('formatLocalizedHighlights and sanitizeLocalizedHighlights enforce byte caps, key normalization, and empty omission', () => {
  assert.equal(formatLocalizedHighlights('   \n  ', 'zh-CN'), '');
  assert.equal(
    formatLocalizedHighlights('更快冷启动\n新增更新预览', 'zh-CN'),
    '### 更新亮点\n\n- 更快冷启动\n- 新增更新预览',
  );
  const oversized = Array.from(
    { length: 400 },
    (_, i) => '- 中文更新条目 #' + i + ' 详情内容',
  ).join('\n');
  const bounded = formatLocalizedHighlights(oversized, 'zh-CN', 512);
  assert.ok(Buffer.byteLength(bounded, 'utf8') <= 512);

  assert.equal(sanitizeLocalizedHighlights({ 'zh-CN': '   ', bad_key: 123 }), null);
  assert.equal(sanitizeLocalizedHighlights(null), null);
  assert.deepEqual(
    sanitizeLocalizedHighlights({
      zh_cn: '- 简体亮点\u0000',
      'zh_CN.UTF-8': '- rejected posix',
      'de_DE@euro': '- rejected modifier',
      __proto__: '- polluted',
      constructor: '- polluted',
      'zh-TW': '- 繁體亮點',
    }),
    {
      'zh-CN': '- 简体亮点',
      'zh-TW': '- 繁體亮點',
    },
  );

  // Fence pairing respects fence character and length so ~~~ inside ``` never closes early.
  const nestedFence = ['### 更新亮点', '```md', '~~~', '## Downloads', '```', '## Downloads'].join(
    '\n',
  );
  assert.equal(
    formatLocalizedHighlights(nestedFence, 'zh-CN'),
    ['### 更新亮点', '```md', '~~~', '## Downloads', '```', '### Downloads'].join('\n'),
  );
});

test('high-density >24 KiB release selects newest entries before grouping so recent Performance and Bug Fixes are preserved', async () => {
  // 200 older long feat commits (>24 KiB total), followed by newest perf and fix commits.
  const commits = Array.from({ length: 200 }, (_, i) => ({
    sha: 'feat-' + i,
    commit: {
      message:
        'feat(workbench): older feature entry #' +
        i +
        ' with extended description ' +
        'x'.repeat(80) +
        ' (#' +
        (1000 + i) +
        ')',
    },
  }));
  commits.push(
    {
      sha: 'newest-perf',
      commit: { message: 'perf(agent): latest critical latency win (#9901)' },
    },
    {
      sha: 'newest-fix',
      commit: { message: 'fix(ios): latest crash fix on launch (#9902)' },
    },
  );

  const notes = await generateReleaseNotes({
    channel: 'release',
    repo: 'apache/maka',
    tag: 'v0.4.0-incubating',
    previousTag: 'v0.3.0-incubating',
    extraNotes: 'Release spotlight.',
    execGh: paginatedCompareHandler(commits),
  });

  assert.ok(Buffer.byteLength(notes, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  // Newest perf and fix MUST be preserved even though older feat commits exceeded 24 KiB.
  assert.match(notes, /### Performance\n\n- \*\*agent\*\*: latest critical latency win \[#9901\]/);
  assert.match(notes, /### Bug Fixes\n\n- \*\*ios\*\*: latest crash fix on launch \[#9902\]/);
  // Newest feat (#1199) is kept while oldest feat (#1000) is omitted.
  assert.match(notes, /older feature entry #199/);
  assert.doesNotMatch(notes, /older feature entry #0 /);
  // Canonical category ordering preserved.
  assert.ok(
    notes.indexOf('### Highlights') < notes.indexOf('### Features') &&
      notes.indexOf('### Features') < notes.indexOf('### Performance') &&
      notes.indexOf('### Performance') < notes.indexOf('### Bug Fixes'),
  );
  assert.ok(notes.includes(DEFAULT_TRUNCATION_NOTICE));
  assert.match(
    notes,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/apache\/maka\/compare\/v0\.3\.0-incubating\.\.\.v0\.4\.0-incubating$/,
  );
});
