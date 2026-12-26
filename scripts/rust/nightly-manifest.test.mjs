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
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  derivePublicKey,
  generateKeypair,
  generateNightlyMetadata,
  verifyManifest,
} from './nightly-manifest.mjs';

test('nightly-manifest generates SHA256SUMS, signed latest.json, and release notes with Previous Nightly section', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-nightly-manifest-'));
  t.after(() => rm(dir, { recursive: true, force: true }));

  await writeFile(join(dir, 'Maka-nightly-macos-arm64.dmg'), 'fake-dmg');
  await writeFile(join(dir, 'Maka-nightly-macos-arm64.tar.gz'), 'fake-mac-tar');
  await writeFile(join(dir, 'Maka-nightly-linux-x64.tar.gz'), 'fake-linux-x64');
  await writeFile(join(dir, 'Maka-nightly-linux-arm64.tar.gz'), 'fake-linux-arm64');
  await writeFile(join(dir, 'Maka-nightly-linux-x64-headless.tar.gz'), 'fake-headless-x64');
  await writeFile(join(dir, 'Maka-nightly-linux-arm64-headless.tar.gz'), 'fake-headless-arm64');
  await writeFile(join(dir, 'Maka-nightly-windows-x64-setup.exe'), 'fake-setup');
  await writeFile(join(dir, 'Maka-nightly-windows-x64.zip'), 'fake-win-zip');
  await writeFile(join(dir, 'Maka-nightly-ios-arm64.ipa'), 'fake-ipa');
  await writeFile(join(dir, 'Maka-nightly-android-arm64-unsigned.apk'), 'fake-apk');
  await writeFile(join(dir, 'install.sh'), '#!/bin/sh\n');

  const keys = generateKeypair();
  assert.equal(derivePublicKey(keys.secretKey), keys.publicKey);

  const otherKeys = generateKeypair();
  await assert.rejects(
    generateNightlyMetadata({
      directory: dir,
      version: '0.2.0-nightly.20261121.42',
      commit: '1234567890abcdef1234567890abcdef12345678',
      secretKey: '',
      expectedPublicKey: keys.publicKey,
      requireSignature: true,
    }),
    /MAKA_UPDATE_SIGNING_KEY is required/,
  );
  await assert.rejects(
    generateNightlyMetadata({
      directory: dir,
      version: '0.2.0-nightly.20261121.42',
      commit: '1234567890abcdef1234567890abcdef12345678',
      secretKey: keys.secretKey,
      expectedPublicKey: otherKeys.publicKey,
      requireSignature: true,
    }),
    /does not match/,
  );

  // Without npmPublished, release notes omit npm commands.
  await generateNightlyMetadata({
    directory: dir,
    version: '0.2.0-nightly.20261121.42',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-11-21T07:00:00Z',
    repo: 'apache/maka',
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
    npmPublished: false,
  });
  assert.doesNotMatch(await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8'), /npm install/);

  const result = await generateNightlyMetadata({
    directory: dir,
    version: '0.2.0-nightly.20261121.42',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-11-21T07:00:00Z',
    repo: 'apache/maka',
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
    npmPublished: true,
    previous: {
      version: '0.2.0-nightly.20261120.41',
      commit: 'abcdef1234567890abcdef1234567890abcdef12',
      buildDate: '2026-11-20T07:00:00Z',
      assets: [
        'Maka-nightly-macos-arm64.dmg',
        'Maka-nightly-windows-x64-setup.exe',
        'Maka-nightly-ios-arm64.ipa',
        'SHA256SUMS.txt',
      ],
    },
  });

  assert.equal(result.signed, true);
  const manifestBytes = await readFile(join(dir, 'latest.json'));
  const sig = await readFile(join(dir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, manifestBytes, sig), true);

  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  assert.equal(manifest.id, 'org.apache.maka.desktop');
  assert.equal(manifest.version, '0.2.0-nightly.20261121.42');
  assert.deepEqual(Object.keys(manifest.platforms).sort(), [
    'linux-aarch64',
    'linux-aarch64-headless',
    'linux-x86_64',
    'linux-x86_64-headless',
    'macos-aarch64',
    'windows-x86_64',
  ]);

  const checksums = await readFile(join(dir, 'SHA256SUMS.txt'), 'utf8');
  assert.match(checksums, /Maka-nightly-macos-arm64\.dmg/);
  assert.match(checksums, /Maka-nightly-linux-arm64\.tar\.gz/);
  for (const [arch, cpu] of [
    ['x86_64', 'x64'],
    ['aarch64', 'arm64'],
  ]) {
    const url = `Maka-nightly-linux-${cpu}-headless.tar.gz`;
    const bytes = await readFile(join(dir, url));
    const sha256 = createHash('sha256').update(bytes).digest('hex');
    assert.deepEqual(manifest.platforms[`linux-${arch}-headless`], {
      url,
      sha256,
      size: bytes.length,
    });
    assert.ok(checksums.split('\n').includes(`${sha256}  ${url}`));
    assert.ok(result.assets.includes(url));
  }
  assert.match(checksums, /Maka-nightly-ios-arm64\.ipa/);
  assert.ok(result.assets.includes('Maka-nightly-ios-arm64.ipa'));
  assert.match(checksums, /Maka-nightly-android-arm64-unsigned\.apk/);
  assert.ok(result.assets.includes('Maka-nightly-android-arm64-unsigned.apk'));

  const notes = await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8');
  assert.match(notes, /NOT AN APACHE SOFTWARE FOUNDATION RELEASE/);
  assert.doesNotMatch(notes, /\p{Script=Han}/u);
  assert.match(notes, /## Previous Nightly/);
  assert.match(notes, /releases\/download\/nightly\/Maka-nightly-ios-arm64\.ipa/);
  assert.match(
    notes,
    /releases\/download\/nightly\/Maka-nightly-android-arm64-unsigned\.apk\) \| Unsigned ARM64 Android APK \(API 26\+, 16 KB page aligned; self-sign before installing\)/,
  );
  assert.match(notes, /nightly-previous\/Maka-nightly-macos-arm64\.dmg/);
  assert.match(notes, /nightly-previous\/Maka-nightly-ios-arm64\.ipa/);
  assert.match(notes, /@maka-agent\/cli@0\.2\.0-nightly\.20261121\.42/);
  assert.match(notes, /maka-agent@0\.2\.0-nightly\.20261121\.42/);
});

test('release channel signs versioned latest.json, omits nightly-meta.json, and links to the release tag', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-release-manifest-'));
  t.after(() => rm(dir, { recursive: true, force: true }));

  await writeFile(join(dir, 'Maka-0.3.0-macos-arm64.tar.gz'), 'fake-mac-tar');
  await writeFile(join(dir, 'Maka-0.3.0-macos-arm64.dmg'), 'fake-mac-dmg');
  await writeFile(join(dir, 'Maka-0.3.0-linux-x64.tar.gz'), 'fake-linux-x64');
  await writeFile(join(dir, 'Maka-0.3.0-linux-arm64.tar.gz'), 'fake-linux-arm64');
  await writeFile(join(dir, 'Maka-0.3.0-windows-x64-setup.exe'), 'fake-setup');
  await writeFile(join(dir, 'Maka-0.3.0-windows-x64.zip'), 'fake-win-zip');
  await writeFile(join(dir, 'Maka-0.3.0-android-arm64.apk'), 'fake-android-apk');

  const keys = generateKeypair();
  await assert.rejects(
    generateNightlyMetadata({
      directory: dir,
      version: '0.3.0-rc.1',
      commit: '1234567890abcdef1234567890abcdef12345678',
      channel: 'release',
      secretKey: keys.secretKey,
      expectedPublicKey: keys.publicKey,
      requireSignature: true,
    }),
    /stable X\.Y\.Z/,
  );

  const options = {
    directory: dir,
    version: '0.3.0',
    commit: '1234567890abcdef1234567890abcdef12345678',
    buildDate: '2026-11-25T08:00:00Z',
    repo: 'apache/maka',
    channel: 'release',
    releaseTag: 'v0.3.0-incubating',
    secretKey: keys.secretKey,
    expectedPublicKey: keys.publicKey,
    requireSignature: true,
    npmPublished: true,
  };
  await assert.rejects(generateNightlyMetadata(options), /Missing Linux SSH runtime archive/);
  await writeFile(join(dir, 'Maka-0.3.0-linux-x64-headless.tar.gz'), 'fake-headless-x64');
  await writeFile(join(dir, 'Maka-0.3.0-linux-arm64-headless.tar.gz'), 'fake-headless-arm64');
  const result = await generateNightlyMetadata(options);

  assert.equal(result.signed, true);
  const manifestBytes = await readFile(join(dir, 'latest.json'));
  const sig = await readFile(join(dir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, manifestBytes, sig), true);

  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  assert.equal(manifest.version, '0.3.0');
  assert.equal(
    manifest.releaseUrl,
    'https://github.com/apache/maka/releases/tag/v0.3.0-incubating',
  );
  assert.equal(manifest.highlights, undefined);
  assert.equal(manifest.platforms['macos-aarch64'].url, 'Maka-0.3.0-macos-arm64.tar.gz');
  assert.equal(manifest.platforms['linux-x86_64'].url, 'Maka-0.3.0-linux-x64.tar.gz');
  assert.equal(manifest.platforms['linux-aarch64'].url, 'Maka-0.3.0-linux-arm64.tar.gz');
  assert.equal(
    manifest.platforms['linux-x86_64-headless'].url,
    'Maka-0.3.0-linux-x64-headless.tar.gz',
  );
  assert.equal(
    manifest.platforms['linux-aarch64-headless'].url,
    'Maka-0.3.0-linux-arm64-headless.tar.gz',
  );
  assert.equal(manifest.platforms['windows-x86_64'].url, 'Maka-0.3.0-windows-x64.zip');
  await assert.rejects(readFile(join(dir, 'nightly-meta.json')));

  const notes = await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8');
  assert.doesNotMatch(notes, /UNOFFICIAL DEVELOPER NIGHTLY BUILD/);
  assert.match(notes, /releases\/download\/v0\.3\.0-incubating\/Maka-0\.3\.0-macos-arm64\.dmg/);
  assert.match(
    notes,
    /releases\/download\/v0\.3\.0-incubating\/Maka-0\.3\.0-android-arm64\.apk\) \| ARM64 Android APK \(API 26\+, 16 KB page aligned\)/,
  );

  // Release unsigned APK fallback renders self-signing note when signed APK is absent.
  await rm(join(dir, 'Maka-0.3.0-android-arm64.apk'));
  await writeFile(join(dir, 'Maka-0.3.0-android-arm64-unsigned.apk'), 'fake-unsigned-apk');
  await generateNightlyMetadata(options);
  const unsignedReleaseNotes = await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8');
  assert.match(
    unsignedReleaseNotes,
    /releases\/download\/v0\.3\.0-incubating\/Maka-0\.3\.0-android-arm64-unsigned\.apk\) \| Unsigned ARM64 Android APK \(API 26\+, 16 KB page aligned; self-sign before installing\)/,
  );
  await rm(join(dir, 'Maka-0.3.0-android-arm64-unsigned.apk'));
  await writeFile(join(dir, 'Maka-0.3.0-android-arm64.apk'), 'fake-android-apk');
  assert.match(notes, /Update Channel\*\*: `release`/);
  assert.match(notes, /@maka-agent\/cli@0\.3\.0/);

  const withHighlights = await generateNightlyMetadata({
    ...options,
    extraNotes: '## Highlights\n- Faster startup\n- Improved Channels routing',
  });
  assert.equal(
    withHighlights.manifest.highlights,
    '## Highlights\n- Faster startup\n- Improved Channels routing',
  );
  assert.equal(
    withHighlights.manifest.releaseUrl,
    'https://github.com/apache/maka/releases/tag/v0.3.0-incubating',
  );
  const signedBytes = await readFile(join(dir, 'latest.json'));
  const signedSig = await readFile(join(dir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, signedBytes, signedSig), true);
  assert.equal('highlightsLocalized' in withHighlights.manifest, false);
  const englishOnlyNotes = await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8');
  assert.doesNotMatch(englishOnlyNotes, /^## Notes \(简体中文\)$/m);

  // Bilingual release: writes sanitized highlightsLocalized into signed latest.json
  // and appends a dedicated ## Notes (简体中文) block with demoted subheadings in RELEASE_NOTES.md.
  const bilingual = await generateNightlyMetadata({
    ...options,
    extraNotes: '### Highlights\n\n- Faster startup\n- Improved Channels routing',
    highlightsLocalized: {
      zh_cn: '## 更新亮点\n- 启动更快\n- 优化频道路由\u0000',
      ja: '   ',
      'invalid key!': '- ignored',
    },
  });
  assert.deepEqual(bilingual.manifest.highlightsLocalized, {
    'zh-CN': '## 更新亮点\n- 启动更快\n- 优化频道路由',
  });
  const bilingualBytes = await readFile(join(dir, 'latest.json'));
  const bilingualSig = await readFile(join(dir, 'latest.json.sig'), 'utf8');
  assert.equal(verifyManifest(keys.publicKey, bilingualBytes, bilingualSig), true);
  const bilingualNotes = await readFile(join(dir, 'RELEASE_NOTES.md'), 'utf8');
  assert.match(bilingualNotes, /## Notes\n\n### Highlights\n\n- Faster startup/);
  assert.match(bilingualNotes, /## Notes \(简体中文\)\n\n### 更新亮点\n- 启动更快\n- 优化频道路由/);
  assert.ok(bilingualNotes.indexOf('## Notes (简体中文)') < bilingualNotes.indexOf('## Downloads'));
});
