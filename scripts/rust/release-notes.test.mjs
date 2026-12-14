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
import { generateKeypair, generateNightlyMetadata, verifyManifest } from './nightly-manifest.mjs';
import {
  composeReleaseNotes,
  DEFAULT_MAX_HIGHLIGHTS_BYTES,
  DEFAULT_TRUNCATION_NOTICE,
  findPreviousReleaseTag,
  formatCommitsChangelog,
  generateNightlyNotes,
  generateOfficialReleaseNotes,
  linkifyPrNumbers,
  normalizeGeneratedReleaseNotes,
  parseConventionalCommit,
  truncateMarkdownBytes,
} from './release-notes.mjs';

const execFile = promisify(execFileCallback);
const scriptDir = fileURLToPath(new URL('.', import.meta.url));
const releaseNotesCli = resolve(scriptDir, 'release-notes.mjs');
const nightlyManifestCli = resolve(scriptDir, 'nightly-manifest.mjs');

test('parseConventionalCommit categorizes multi-scope, breaking, and filters noise', () => {
  const multiScope = parseConventionalCommit(
    'feat(workbench,agent): add streaming diff viewer (#8101)',
  );
  assert.deepEqual(multiScope, {
    category: 'feat',
    type: 'feat',
    scope: 'workbench, agent',
    description: 'add streaming diff viewer',
    rawDescription: 'add streaming diff viewer (#8101)',
    prNumbers: ['8101'],
    breaking: false,
  });

  const breakingBang = parseConventionalCommit('feat(cli)!: remove legacy v1 flag (#8102)');
  assert.equal(breakingBang?.category, 'breaking');
  assert.equal(breakingBang?.breaking, true);
  assert.equal(breakingBang?.scope, 'cli');

  const breakingFooter = parseConventionalCommit(
    'refactor(config): unify workspace settings (#8103)\n\nBREAKING CHANGE: legacy YAML config is no longer read.',
  );
  assert.equal(breakingFooter?.category, 'breaking');
  assert.equal(breakingFooter?.breaking, true);

  const perf = parseConventionalCommit('perf(ui): enable plugin-sdk tree-shaking (#8051)');
  assert.equal(perf?.category, 'perf');

  const fix = parseConventionalCommit('fix: prevent duplicate toast on reconnect (#8099)');
  assert.equal(fix?.category, 'fix');
  assert.equal(fix?.scope, '');

  const noiseSubjects = [
    'ci: route shared Room inputs (#7982)',
    'ci(release)!: bump workflow runner (#7983)',
    'test(agent): add retry regression test (#7984)',
    'chore: fix debug and clippy warnings (#8052)',
    'build(deps): bump tokio from 1.40 to 1.41 (#8053)',
    'style: run biome format (#8054)',
    'docs(readme): update contributor guide (#8055)',
    'refactor(engine): split internal module (#8056)',
    'Merge pull request #8057 from apache/feat-branch',
    'Merge branch "main" into feature/x',
    'feat(ui): internal experiment [skip changelog] (#8058)',
    'fix(ui): internal tweak [skip-changelog] (#8059)',
    'WIP commit without conventional prefix',
    '',
  ];
  for (const msg of noiseSubjects) {
    assert.equal(parseConventionalCommit(msg), null, 'expected noise to be filtered: ' + msg);
  }
});

test('linkifyPrNumbers converts PR refs without double-linking existing links', () => {
  assert.equal(
    linkifyPrNumbers('add streaming diff (#1234)', 'apache/maka'),
    'add streaming diff [#1234](https://github.com/apache/maka/pull/1234)',
  );
  assert.equal(
    linkifyPrNumbers('combine changes (#10) (#11)', 'apache/maka'),
    'combine changes [#10](https://github.com/apache/maka/pull/10) [#11](https://github.com/apache/maka/pull/11)',
  );
  const alreadyLinked = 'add streaming diff [#1234](https://github.com/apache/maka/pull/1234)';
  assert.equal(linkifyPrNumbers(alreadyLinked, 'apache/maka'), alreadyLinked);

  const wrappedLinked = 'add streaming diff ([#1234](https://github.com/apache/maka/pull/1234))';
  assert.equal(linkifyPrNumbers(wrappedLinked, 'apache/maka'), wrappedLinked);

  assert.equal(linkifyPrNumbers('add feature (#42)', 'invalid repo/name'), 'add feature (#42)');
});

test('formatCommitsChangelog groups, deduplicates, links PRs, and appends Full Changelog', () => {
  const prev = 'abcdef1234567890abcdef1234567890abcdef12';
  const head = '1234567890abcdef1234567890abcdef12345678';
  const changelog = formatCommitsChangelog({
    repo: 'apache/maka',
    prevRef: prev,
    headRef: head,
    commits: [
      { commit: { message: 'fix(ios): keep pickers in visible sheet (#7984)' } },
      { commit: { message: 'ci: update cache keys (#7985)' } },
      { commit: { message: 'feat(workbench,agent): add inline diff preview (#8001)' } },
      { commit: { message: 'feat(workbench,agent): add inline diff preview (#8001)' } },
      {
        commit: {
          message:
            'feat(workbench,agent): add inline diff preview [#8001](https://github.com/apache/maka/pull/8001)',
        },
      },
      { commit: { message: 'fix: handle offline reconnect' } },
      { commit: { message: 'fix: handle   offline reconnect' } },
      { commit: { message: 'perf(config): share one SQLite writer (#8050)' } },
      { commit: { message: 'feat(cli)!: drop legacy --v1 flag (#8060)' } },
      { commit: { message: 'chore: clean warnings (#8052)' } },
    ],
  });

  const breakingIdx = changelog.indexOf('### Breaking Changes');
  const featIdx = changelog.indexOf('### Features');
  const perfIdx = changelog.indexOf('### Performance');
  const fixIdx = changelog.indexOf('### Bug Fixes');
  assert.ok(breakingIdx >= 0 && featIdx > breakingIdx && perfIdx > featIdx && fixIdx > perfIdx);

  assert.match(
    changelog,
    /- \*\*cli\*\*: drop legacy --v1 flag \[#8060\]\(https:\/\/github\.com\/apache\/maka\/pull\/8060\)/,
  );
  assert.match(
    changelog,
    /- \*\*workbench, agent\*\*: add inline diff preview \[#8001\]\(https:\/\/github\.com\/apache\/maka\/pull\/8001\)/,
  );
  assert.equal(changelog.match(/#8001/g)?.length, 1);
  assert.equal(changelog.match(/handle offline reconnect/g)?.length, 1);
  assert.match(
    changelog,
    /- \*\*config\*\*: share one SQLite writer \[#8050\]\(https:\/\/github\.com\/apache\/maka\/pull\/8050\)/,
  );
  assert.match(
    changelog,
    /- \*\*ios\*\*: keep pickers in visible sheet \[#7984\]\(https:\/\/github\.com\/apache\/maka\/pull\/7984\)/,
  );
  assert.doesNotMatch(changelog, /#7985|#8052/);
  assert.match(
    changelog,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/apache\/maka\/compare\/abcdef123456\.\.\.1234567890ab$/,
  );
});

test('formatCommitsChangelog returns empty string when only noise commits exist', () => {
  const result = formatCommitsChangelog({
    repo: 'apache/maka',
    prevRef: 'abcdef1234567890abcdef1234567890abcdef12',
    headRef: '1234567890abcdef1234567890abcdef12345678',
    commits: [
      { commit: { message: 'chore: bump lockfile (#9001)' } },
      { commit: { message: 'ci: tighten matrix timeout (#9002)' } },
      { commit: { message: 'test(cli): add unit test (#9003)' } },
      { commit: { message: 'docs: fix typo (#9004)' } },
      { commit: { message: 'Merge pull request #9005 from apache/ci' } },
    ],
  });
  assert.equal(result, '');
});

test('composeReleaseNotes places manual extraNotes under Highlights and avoids double headings', () => {
  const merged = composeReleaseNotes({
    extraNotes: 'Manual highlight for this build.',
    generatedNotes: '### Features\n\n- **ui**: add command palette',
  });
  assert.equal(
    merged,
    '### Highlights\n\nManual highlight for this build.\n\n### Features\n\n- **ui**: add command palette',
  );

  const alreadyHeaded = composeReleaseNotes({
    extraNotes: '### Highlights\n\nAlready headed note.',
    generatedNotes: '### Bug Fixes\n\n- fix crash',
  });
  assert.equal(alreadyHeaded.match(/### Highlights/g)?.length, 1);

  assert.equal(composeReleaseNotes({ extraNotes: '   ', generatedNotes: '' }), '');
});

test('truncateMarkdownBytes enforces UTF-8 byte budget without splitting lines, headings, code fences, or multibyte chars', () => {
  const manyLines = ['### Features', ''];
  for (let i = 0; i < 600; i += 1) {
    manyLines.push(
      '- **workbench**: 支持多语言高亮与增量更新日志条目 #' +
        i +
        ' 🚀 [#' +
        (1000 + i) +
        '](https://github.com/apache/maka/pull/' +
        (1000 + i) +
        ')',
    );
  }
  const bigMarkdown = manyLines.join('\n');
  assert.ok(Buffer.byteLength(bigMarkdown, 'utf8') > DEFAULT_MAX_HIGHLIGHTS_BYTES);

  const truncated = truncateMarkdownBytes(bigMarkdown, DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(Buffer.byteLength(truncated, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(truncated.endsWith(DEFAULT_TRUNCATION_NOTICE));
  const bodyLines = truncated
    .slice(0, truncated.length - DEFAULT_TRUNCATION_NOTICE.length)
    .trimEnd()
    .split('\n');
  for (const line of bodyLines) {
    if (line.startsWith('- ')) {
      assert.match(line, /\/pull\/\d+\)$/);
    }
  }
  assert.equal(
    /[\uD800-\uDFFF]/.test(truncated.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, '')),
    false,
  );

  const withTrailingHeading =
    '### Features\n\n- short item\n\n### Bug Fixes\n\n- ' + 'x'.repeat(300);
  const cut = truncateMarkdownBytes(withTrailingHeading, 120);
  assert.ok(Buffer.byteLength(cut, 'utf8') <= 120);
  assert.doesNotMatch(cut, /### Bug Fixes/);
  assert.ok(cut.endsWith(DEFAULT_TRUNCATION_NOTICE));

  const cjkLine = '中文更新说明🚀'.repeat(40);
  const tight = truncateMarkdownBytes(cjkLine, 80);
  assert.ok(Buffer.byteLength(tight, 'utf8') <= 80);
  assert.equal(Buffer.from(tight, 'utf8').toString('utf8'), tight);
  assert.equal(/[\uD800-\uDFFF]/.test(tight.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, '')), false);

  const fenced =
    '### Highlights\n\n```sh\necho line-1\necho line-2\n' + 'echo ' + 'a'.repeat(200) + '\n```';
  const fencedCut = truncateMarkdownBytes(fenced, 110);
  assert.ok(Buffer.byteLength(fencedCut, 'utf8') <= 110);
  assert.equal((fencedCut.match(/```/g) ?? []).length % 2, 0);
});

test('generateNightlyNotes paginates compare commits and degrades gracefully on missing prevCommit or API error', async () => {
  const prev = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
  const head = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

  const page1Commits = Array.from({ length: 100 }, (_, i) => ({
    sha: 'sha-p1-' + i,
    commit: { message: i === 0 ? 'feat(ui): first page feature (#100)' : 'chore: noise ' + i },
  }));
  const page2Commits = [
    { sha: 'sha-p1-0', commit: { message: 'feat(ui): first page feature (#100)' } },
    { sha: 'sha-p2-1', commit: { message: 'fix(cli): second page fix (#101)' } },
  ];
  const calls = [];
  const paginatedNotes = await generateNightlyNotes({
    repo: 'apache/maka',
    prevCommit: prev,
    headCommit: head,
    execGh: async (args) => {
      calls.push(args.join(' '));
      if (args[1].endsWith('&page=1')) {
        return JSON.stringify({ total_commits: 101, commits: page1Commits });
      }
      return JSON.stringify({ total_commits: 101, commits: page2Commits });
    },
  });
  assert.equal(calls.length, 2);
  assert.match(paginatedNotes, /first page feature \[#100\]/);
  assert.match(paginatedNotes, /second page fix \[#101\]/);

  let called = false;
  const noPrev = await generateNightlyNotes({
    repo: 'apache/maka',
    prevCommit: '',
    headCommit: head,
    execGh: async () => {
      called = true;
      return '{}';
    },
  });
  assert.equal(called, false);
  assert.equal(noPrev, '');

  const warnings = [];
  const degraded = await generateNightlyNotes({
    repo: 'apache/maka',
    prevCommit: prev,
    headCommit: head,
    extraNotes: 'Manual fallback note.',
    execGh: async () => {
      throw new Error('gh: Not Found (HTTP 404)');
    },
    warn: (msg) => warnings.push(msg),
  });
  assert.equal(warnings.length, 1);
  assert.equal(degraded, '### Highlights\n\nManual fallback note.');
});

test('findPreviousReleaseTag and generateOfficialReleaseNotes handle GitHub generate-notes and compare fallback', async () => {
  const prevTag = findPreviousReleaseTag(
    [
      { tag_name: 'nightly', prerelease: true, draft: false },
      { tag_name: 'nightly-previous', prerelease: true, draft: false },
      { tag_name: 'v0.4.0-incubating', prerelease: false, draft: false },
      { tag_name: 'v0.4.0-incubating-rc.1', prerelease: true, draft: false },
      { tag_name: 'v0.3.1-incubating', prerelease: false, draft: true },
      { tag_name: 'v0.3.0-incubating', prerelease: false, draft: false },
      { tag_name: 'v0.2.0-incubating', prerelease: false, draft: false },
      { tag_name: 'v0.2.2-dev.106.20261030', prerelease: false, draft: false },
    ],
    'v0.4.0-incubating',
  );
  assert.equal(prevTag, 'v0.3.0-incubating');

  const official = await generateOfficialReleaseNotes({
    repo: 'apache/maka',
    tag: 'v0.4.0-incubating',
    headCommit: '1234567890abcdef1234567890abcdef12345678',
    extraNotes: 'Headline release highlight.',
    execGh: async (args) => {
      if (args[1] === 'repos/apache/maka/releases?per_page=100') {
        return JSON.stringify([
          { tag_name: 'nightly', prerelease: true, draft: false },
          { tag_name: 'v0.3.0-incubating', prerelease: false, draft: false },
        ]);
      }
      if (args.includes('repos/apache/maka/releases/generate-notes')) {
        assert.ok(args.includes('tag_name=v0.4.0-incubating'));
        assert.ok(args.includes('previous_tag_name=v0.3.0-incubating'));
        return JSON.stringify({
          body: [
            "## What's Changed",
            '### Features',
            '* feat(ui): add dark themes by @alice in https://github.com/apache/maka/pull/501',
            '### Bug Fixes',
            '* fix(cli): preserve exit code by @bob in https://github.com/apache/maka/pull/502',
            '',
            '**Full Changelog**: https://github.com/apache/maka/compare/v0.3.0-incubating...v0.4.0-incubating',
          ].join('\n'),
        });
      }
      throw new Error('Unexpected call: ' + args.join(' '));
    },
  });
  assert.match(official, /^### Highlights\n\nHeadline release highlight\.\n\n### Features/);
  assert.doesNotMatch(official, /## What's Changed/);
  assert.match(official, /\[#501\]\(https:\/\/github\.com\/apache\/maka\/pull\/501\)/);
  assert.match(official, /\[#502\]\(https:\/\/github\.com\/apache\/maka\/pull\/502\)/);

  const fallbackWarnings = [];
  const fallbackNotes = await generateOfficialReleaseNotes({
    repo: 'apache/maka',
    tag: 'v0.4.0-incubating',
    previousTag: 'v0.3.0-incubating',
    headCommit: '1234567890abcdef1234567890abcdef12345678',
    execGh: async (args) => {
      if (args.includes('repos/apache/maka/releases/generate-notes')) {
        throw new Error('HTTP 502 Bad Gateway');
      }
      if (args[1]?.startsWith('repos/apache/maka/compare/v0.3.0-incubating...')) {
        return JSON.stringify({
          commits: [
            { sha: 'c1', commit: { message: 'feat(agent): fallback feature (#601)' } },
            { sha: 'c2', commit: { message: 'ci: ignore me (#602)' } },
          ],
        });
      }
      throw new Error('Unexpected call: ' + args.join(' '));
    },
    warn: (msg) => fallbackWarnings.push(msg),
  });
  assert.equal(fallbackWarnings.length, 1);
  assert.match(fallbackNotes, /### Features/);
  assert.match(fallbackNotes, /fallback feature \[#601\]/);
  assert.doesNotMatch(fallbackNotes, /#602/);
  assert.match(
    fallbackNotes,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/apache\/maka\/compare\/v0\.3\.0-incubating\.\.\.v0\.4\.0-incubating/,
  );

  const outageWarnings = [];
  const outage = await generateOfficialReleaseNotes({
    repo: 'apache/maka',
    tag: 'v0.4.0-incubating',
    execGh: async () => {
      throw new Error('network unreachable');
    },
    warn: (msg) => outageWarnings.push(msg),
  });
  assert.equal(outage, '');
  assert.ok(outageWarnings.length >= 1);
});

test('normalizeGeneratedReleaseNotes does not double-link already formatted PR links', () => {
  const input =
    "## What's Changed\n### Features\n* add foo [#99](https://github.com/apache/maka/pull/99)\n* add bar in https://github.com/apache/maka/pull/100";
  const out = normalizeGeneratedReleaseNotes(input, 'apache/maka');
  assert.match(out, /\* add foo \[#99\]\(https:\/\/github\.com\/apache\/maka\/pull\/99\)/);
  assert.match(out, /\* add bar in \[#100\]\(https:\/\/github\.com\/apache\/maka\/pull\/100\)/);
});

test('CLI and nightly-manifest.mjs end-to-end integration populates signed latest.json highlights and preserves silent fallback', async (t) => {
  const workDir = await mkdtemp(join(tmpdir(), 'maka-release-notes-e2e-'));
  t.after(() => rm(workDir, { recursive: true, force: true }));

  const distDir = join(workDir, 'dist');
  const commitsPath = join(workDir, 'commits.json');
  const prevMetaPath = join(workDir, 'prev-meta.json');
  const autoNotesPath = join(workDir, 'auto-notes.md');
  const releaseNotesOut = join(workDir, 'release-notes.md');

  await writeFile(
    prevMetaPath,
    JSON.stringify({
      version: '0.3.0-nightly.20261213.10',
      commit: 'abcdef1234567890abcdef1234567890abcdef12',
      assets: ['Maka-nightly-macos-arm64.dmg'],
    }),
  );
  await writeFile(
    commitsPath,
    JSON.stringify([
      { commit: { message: 'feat(workbench): live markdown preview (#9101)' } },
      { commit: { message: 'perf(agent): reduce idle memory (#9102)' } },
      { commit: { message: 'fix(ios): fix keyboard inset (#9103)' } },
      { commit: { message: 'chore: update CI pin (#9104)' } },
    ]),
  );

  await execFile(
    process.execPath,
    [
      releaseNotesCli,
      '--channel',
      'nightly',
      '--repo',
      'apache/maka',
      '--previous-meta',
      prevMetaPath,
      '--head-commit',
      '1234567890abcdef1234567890abcdef12345678',
      '--commits-file',
      commitsPath,
      '--notes-env',
      'TEST_NIGHTLY_NOTES',
      '--output',
      autoNotesPath,
    ],
    {
      env: {
        ...process.env,
        TEST_NIGHTLY_NOTES: 'Spotlight: faster startup on Apple Silicon.',
      },
    },
  );

  const generatedAuto = await readFile(autoNotesPath, 'utf8');
  assert.match(generatedAuto, /### Highlights/);
  assert.match(generatedAuto, /Spotlight: faster startup on Apple Silicon\./);
  assert.match(generatedAuto, /live markdown preview \[#9101\]/);
  assert.doesNotMatch(generatedAuto, /#9104/);

  await mkdir(distDir, { recursive: true });
  await writeFile(join(distDir, 'Maka-nightly-macos-arm64.tar.gz'), 'fake-mac-tar');
  await writeFile(join(distDir, 'Maka-nightly-macos-arm64.dmg'), 'fake-mac-dmg');

  const keys = generateKeypair();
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
      '--notes-file',
      autoNotesPath,
      '--notes-out',
      releaseNotesOut,
      '--previous-meta',
      prevMetaPath,
      '--require-signature',
      '--expected-public-key',
      keys.publicKey,
    ],
    {
      env: {
        ...process.env,
        MAKA_UPDATE_SIGNING_KEY: keys.secretKey,
      },
    },
  );

  const manifestBytes = await readFile(join(distDir, 'latest.json'));
  const sig = await readFile(join(distDir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, manifestBytes, sig), true);

  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  assert.ok(manifest.highlights);
  assert.ok(Buffer.byteLength(manifest.highlights, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.match(manifest.highlights, /### Highlights/);
  assert.match(manifest.highlights, /### Features/);
  assert.match(manifest.highlights, /\[#9101\]\(https:\/\/github\.com\/apache\/maka\/pull\/9101\)/);

  const fullNotes = await readFile(releaseNotesOut, 'utf8');
  assert.match(fullNotes, /UNOFFICIAL DEVELOPER NIGHTLY BUILD/);
  assert.match(fullNotes, /## Notes/);
  assert.match(fullNotes, /### Highlights/);
  assert.match(fullNotes, /## Apache Incubator Disclaimer/);

  const sums = await readFile(join(distDir, 'SHA256SUMS.txt'), 'utf8');
  assert.doesNotMatch(sums, /auto-notes\.md/);

  const noiseCommitsPath = join(workDir, 'noise-commits.json');
  const silentNotesPath = join(workDir, 'silent-notes.md');
  await writeFile(noiseCommitsPath, JSON.stringify([{ commit: { message: 'ci: noop (#9200)' } }]));
  await execFile(process.execPath, [
    releaseNotesCli,
    '--channel',
    'nightly',
    '--repo',
    'apache/maka',
    '--commits-file',
    noiseCommitsPath,
    '--output',
    silentNotesPath,
  ]);
  assert.equal(await readFile(silentNotesPath, 'utf8'), '');

  const silentResult = await generateNightlyMetadata({
    directory: distDir,
    version: '0.3.0-nightly.20261214.12',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-12-14T03:00:00Z',
    repo: 'apache/maka',
    extraNotes: '',
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
  });
  assert.equal('highlights' in silentResult.manifest, false);
  const silentReleaseNotes = await readFile(join(distDir, 'RELEASE_NOTES.md'), 'utf8');
  assert.doesNotMatch(silentReleaseNotes, /^## Notes$/m);

  const degradedOut = join(workDir, 'degraded-notes.md');
  await execFile(
    process.execPath,
    [
      releaseNotesCli,
      '--channel',
      'nightly',
      '--repo',
      'apache/maka',
      '--prev-commit',
      'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
      '--head-commit',
      'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
      '--output',
      degradedOut,
    ],
    {
      env: {
        ...process.env,
        PATH: '',
      },
    },
  );
  assert.equal(await readFile(degradedOut, 'utf8'), '');

  const oversized = Array.from(
    { length: 800 },
    (_, i) => '- item ' + i + ' ' + 'x'.repeat(40),
  ).join('\n');
  const capped = await generateNightlyMetadata({
    directory: distDir,
    version: '0.3.0-nightly.20261214.13',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-12-14T04:00:00Z',
    repo: 'apache/maka',
    extraNotes: oversized,
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
  });
  assert.ok(Buffer.byteLength(capped.manifest.highlights, 'utf8') <= DEFAULT_MAX_HIGHLIGHTS_BYTES);
  assert.ok(capped.manifest.highlights.endsWith(DEFAULT_TRUNCATION_NOTICE));
});
