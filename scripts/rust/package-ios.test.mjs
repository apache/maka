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
import { packageLiveActivity, widgetInfo } from './package-ios-live-activity.mjs';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { crc32, deflateSync } from 'node:zlib';
import {
  appEntitlements,
  appIcons,
  appInfo,
  archiveIpa,
  decodeIconPng,
  extractShortcuts,
  extractSigningLeaf,
  signSimulatorApp,
  stageApp,
  stageLocalizations,
  options,
  plist,
  validateIpa,
  validateProfileCertificate,
  validateProfileExpiry,
} from './package-ios.mjs';

test('device and simulator use their own platform and deployment target', () => {
  for (const [target, platform, profile, triple] of [
    ['ios', 'iPhoneOS', 'release', 'aarch64-apple-ios'],
    ['ios-simulator', 'iPhoneSimulator', 'dev', 'aarch64-apple-ios-sim'],
  ]) {
    const settings = options(['--target', target, '--app-version', '1.2.3'], {});
    const info = appInfo(settings);
    assert.equal(settings.profile, profile);
    assert.equal(settings.triple, triple);
    assert.deepEqual(info.CFBundleSupportedPlatforms, [platform]);
    assert.deepEqual(
      info.UIApplicationShortcutItems.map((item) => item.UIApplicationShortcutItemType),
      ['maka://new-chat', 'maka://scan', 'maka://pending'],
    );
    assert.deepEqual(info.UIBackgroundModes, ['fetch']);
    assert.deepEqual(info.BGTaskSchedulerPermittedIdentifiers, [`${settings.bundleId}.sessions`]);
    assert.equal(info.MinimumOSVersion, '15.0');
    assert.deepEqual(info.UIDeviceFamily, [1, 2]);
    assert.deepEqual(info['CFBundleIcons~ipad'].CFBundlePrimaryIcon.CFBundleIconFiles, [
      'AppIcon76',
      'AppIcon83.5',
    ]);
    assert.equal(info.CFBundleDevelopmentRegion, 'en');
    assert.deepEqual(info.CFBundleLocalizations, [
      'en',
      'zh-Hans',
      'zh-Hant',
      'zh-HK',
      'ja',
      'ko',
      'es',
      'fr',
      'de',
      'pt-BR',
      'ru',
      'it',
    ]);
    assert.equal(info.CFBundleExecutable, 'maka-ios-shell');
    assert.equal(info.CFBundleShortVersionString, '1.2.3');
    assert.deepEqual(info.CFBundleURLTypes[0].CFBundleURLSchemes, ['maka']);
    assert.equal(
      info.NSCameraUsageDescription,
      'Take photos, record videos and scan documents in chat, or scan a QR code to pair with your Maka Host.',
    );
    assert.equal(
      info.NSMicrophoneUsageDescription,
      'Dictate chat messages and record sound for videos you take in chat.',
    );
    assert.equal(
      info.NSPhotoLibraryAddUsageDescription,
      'Save photos and videos you choose to your photo library.',
    );
    assert.deepEqual(info.NSAppTransportSecurity, {
      NSAllowsLocalNetworking: true,
    });
  }
});

const iconSizes = {
  'AppIcon60@2x.png': 120,
  'AppIcon60@3x.png': 180,
  'AppIcon76@2x.png': 152,
  'AppIcon83.5@2x.png': 167,
};

function checkIcons(source, background) {
  const icons = appIcons(source);
  assert.deepEqual(icons.map(([name]) => name).sort(), Object.keys(iconSizes).sort());
  return icons.map(([name, png]) => {
    const size = iconSizes[name];
    assert.equal(png[25], 2, `${name} must be an RGB PNG`);
    const { width, height, pixels } = decodeIconPng(png);
    assert.deepEqual([width, height], [size, size], name);
    const pixel = (x, y) => {
      const i = (y * width + x) * 3;
      return [...pixels.subarray(i, i + 3)];
    };
    const edge = size - 1;
    for (const [x, y] of [
      [0, 0],
      [edge, 0],
      [0, edge],
      [edge, edge],
    ])
      assert.deepEqual(pixel(x, y), background, `${name} corner (${x}, ${y})`);
    return { size, pixel };
  });
}

test('bundled logo generates opaque RGB icons with blue corners at every iOS size', async () => {
  const source = await readFile(new URL('../../assets/logo.png', import.meta.url));
  checkIcons(source, [71, 163, 226]);
});

function roundedIconFixture() {
  const rows = [
    '....B...',
    '..####..',
    '.######.',
    '.##++##.',
    '.##++##.',
    '.######.',
    '..####..',
    '........',
  ];
  const colors = {
    '.': [0, 0, 0, 0],
    B: [30, 80, 180, 0],
    '#': [230, 120, 40, 255],
    '+': [230, 120, 40, 128],
  };
  const scanlines = Buffer.from(
    rows.flatMap((row) => {
      const rgba = [...row].flatMap((key) => colors[key]);
      // Use the PNG Sub filter to exercise a filtered source.
      return [1, ...rgba.map((value, i) => value - (i < 4 ? 0 : rgba[i - 4]))];
    }),
  );
  const chunk = (name, data) => {
    const tagAndData = Buffer.concat([Buffer.from(name), data]);
    const length = Buffer.alloc(4);
    const crc = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    crc.writeUInt32BE(crc32(tagAndData));
    return Buffer.concat([length, tagAndData, crc]);
  };
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', Buffer.from([0, 0, 0, 8, 0, 0, 0, 8, 8, 6, 0, 0, 0])),
    chunk('IDAT', deflateSync(scanlines)),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

test('rounded transparent icon samples top-middle RGB and composites partial alpha', () => {
  for (const { size, pixel } of checkIcons(roundedIconFixture(), [30, 80, 180])) {
    const middle = Math.floor(size / 2);
    assert.deepEqual(pixel(middle, middle), [130, 100, 110]);
    assert.deepEqual(pixel(middle, Math.floor(size / 4)), [230, 120, 40]);
  }
});

test('rejects half-configured signing without building', () => {
  assert.throws(
    () => options(['--target', 'ios', '--sign', 'Apple Development'], {}),
    /requires both/,
  );
  assert.throws(
    () =>
      options(['--target', 'ios'], {
        APPLE_IOS_PROVISIONING_PROFILE_PATH: '/tmp/profile',
      }),
    /requires both/,
  );
  const signed = options(
    ['--target', 'ios', '--sign', 'Apple Distribution', '--profile-file', '/tmp/profile'],
    {},
  );
  assert.deepEqual(signed.signing, {
    identity: 'Apple Distribution',
    provisioning: '/tmp/profile',
  });
  assert.equal(options(['--target', 'ios'], {}).signing, null);
});

test('validates target and simulator launch arguments', () => {
  assert.throws(() => options([], {}), /--target/);
  assert.throws(() => options(['--target', 'ios', '--run'], {}), /ios-simulator/);
  assert.throws(() => options(['--target', 'ios-simulator', '--device', 'phone'], {}), /--run/);
  assert.throws(
    () => options(['--target', 'ios-simulator', '--run', '--appearance', 'night'], {}),
    /light or dark/,
  );
  assert.throws(
    () => options(['--target', 'ios-simulator', '--run', '--pair-uri', 'https://other'], {}),
    /pairing URI/,
  );
  assert.throws(() => options(['--target', 'ios', '--app-version', '1.2.3-dev'], {}), /numeric/);
  assert.throws(
    () => options(['--target', 'ios', '--release', '--profile', 'dev'], {}),
    /cannot be combined/,
  );
  assert.equal(options(['--target', 'ios-simulator', '--release'], {}).profile, 'release');
});

test('uses the exact app identifier allowed by the provisioning profile', () => {
  const profile = {
    ApplicationIdentifierPrefix: ['TEAM'],
    Entitlements: {
      'application-identifier': 'TEAM.org.apache.*',
      'com.apple.developer.team-identifier': 'TEAM',
      'get-task-allow': true,
      'aps-environment': 'production',
    },
  };
  assert.deepEqual(appEntitlements(profile, 'org.apache.maka.ios'), {
    'application-identifier': 'TEAM.org.apache.maka.ios',
    'com.apple.developer.team-identifier': 'TEAM',
    'get-task-allow': true,
  });
  assert.throws(() => appEntitlements(profile, 'org.example.other'), /does not allow/);
  profile.Entitlements['beta-reports-active'] = true;
  assert.equal(appEntitlements(profile, 'org.apache.maka.ios')['beta-reports-active'], true);
  profile.Entitlements['beta-reports-active'] = false;
  assert.equal(
    Object.hasOwn(appEntitlements(profile, 'org.apache.maka.ios'), 'beta-reports-active'),
    false,
  );
});

test('ditto stages a standard Payload archive and a portable SHA-256 file', {
  skip: process.platform !== 'darwin' && 'ditto is an Apple tool',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-ios-package-test-'));
  try {
    const payload = join(dir, 'Payload');
    const app = join(payload, 'Maka.app');
    await mkdir(app, { recursive: true });
    await writeFile(join(app, 'maka-ios-shell'), 'binary fixture', {
      mode: 0o755,
    });
    const ipa = join(dir, 'Maka-ios-arm64.ipa');
    await assert.rejects(archiveIpa(payload, ipa), /IPA missing Payload\/Maka.app\/Info.plist/);
    await rm(ipa);
    await writeFile(join(app, 'Info.plist'), '<fixture />');
    await assert.rejects(archiveIpa(payload, ipa), /IPA missing Payload\/Maka.app\/LICENSE/);
    await rm(ipa);
    await writeFile(join(app, 'LICENSE'), 'license fixture');
    await writeFile(join(app, 'NOTICE'), 'notice fixture');
    await assert.rejects(
      archiveIpa(payload, ipa),
      /IPA missing Payload\/Maka\.app\/katex\.LICENSE\.txt/,
    );
    await rm(ipa);
    await writeFile(join(app, 'katex.LICENSE.txt'), 'katex license fixture');
    await archiveIpa(payload, ipa);
    validateIpa(ipa);
    const entries = execFileSync('unzip', ['-Z1', ipa], { encoding: 'utf8' }).trim().split('\n');
    assert.deepEqual(entries.sort(), [
      'Payload/',
      'Payload/Maka.app/',
      'Payload/Maka.app/Info.plist',
      'Payload/Maka.app/LICENSE',
      'Payload/Maka.app/NOTICE',
      'Payload/Maka.app/katex.LICENSE.txt',
      'Payload/Maka.app/maka-ios-shell',
    ]);
    const digest = createHash('sha256')
      .update(await readFile(ipa))
      .digest('hex');
    assert.equal(await readFile(ipa + '.sha256', 'utf8'), `${digest}  Maka-ios-arm64.ipa\n`);
  } finally {
    await rm(dir, { force: true, recursive: true });
  }
});

test('rejects expired profiles and signing identities whose leaf is absent', () => {
  const now = Date.parse('2027-01-01T00:00:00Z');
  validateProfileExpiry('2027-01-02T00:00:00Z', now);
  assert.throws(() => validateProfileExpiry('2027-01-01T00:00:00Z', now), /expired/);
  assert.throws(() => validateProfileExpiry('not a date', now), /valid expiration/);
  const leaf = Buffer.from([1, 2, 3]);
  validateProfileCertificate([Buffer.from([2]), Buffer.from([1, 2, 3])], leaf);
  assert.throws(() => validateProfileCertificate([Buffer.from([0, 1])], leaf), /not listed/);
});

test('extracts the leaf certificate from a signed macOS binary', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-signing-leaf-'));
  try {
    const leaf = await extractSigningLeaf('/usr/bin/true', join(dir, 'leaf'));
    assert.ok(leaf.length > 0);
    assert.deepEqual(leaf, await readFile(join(dir, 'leaf0')));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('ad-hoc simulator signing produces no entitlements', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-signing-sim-'));
  try {
    const binary = join(dir, 'simulator-fixture');
    await copyFile('/usr/bin/true', binary);
    signSimulatorApp(binary);
    const entitlements = execFileSync('codesign', ['-d', '--entitlements', '-', binary], {
      encoding: 'utf8',
    });
    assert.equal(entitlements.trim(), '');
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('the device launch screen resolves both canvas appearances and the Maka mark', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-ios-launch-'));
  try {
    const app = join(dir, 'Maka.app');
    await stageApp(
      app,
      '/usr/bin/true',
      options(['--target', 'ios', '--app-version', '1.2.3'], {}),
    );
    const { UIColorName, UIImageName } = JSON.parse(
      execFileSync('plutil', [
        '-extract',
        'UILaunchScreen',
        'json',
        '-o',
        '-',
        join(app, 'Info.plist'),
      ]),
    );
    const assets = JSON.parse(
      execFileSync('xcrun', ['assetutil', '--info', join(app, 'Assets.car')]),
    );
    const colors = assets.filter((asset) => asset.Name === UIColorName);
    assert.deepEqual(colors.find((c) => !c.Appearance)?.['Color components'], [1, 1, 1, 1]);
    assert.deepEqual(
      colors.find((c) => c.Appearance === 'UIAppearanceDark')?.['Color components'],
      [0, 0, 0, 1],
    );
    for (const scale of [2, 3]) {
      const mark = assets.find((asset) => asset.Name === UIImageName && asset.Scale === scale);
      assert.equal(mark.PixelWidth, 80 * scale);
      assert.equal(mark.PixelHeight, 80 * scale);
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('stages localized privacy prompts, shortcut titles and Siri phrases', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-localized-plist-'));
  try {
    await stageLocalizations(dir);
    const info = appInfo(options(['--target', 'ios', '--app-version', '1.2.3'], {}));
    const strings = (tag, table) =>
      JSON.parse(
        execFileSync('plutil', [
          '-convert',
          'json',
          '-o',
          '-',
          join(dir, tag + '.lproj', table + '.strings'),
        ]),
      );
    const english = strings('en', 'AppShortcuts');
    assert.equal(Object.keys(english).length, 3);
    for (const tag of ['zh-Hans', 'zh-Hant', 'zh-HK']) {
      const phrases = strings(tag, 'AppShortcuts');
      for (const key of Object.keys(english)) {
        assert.match(phrases[key], /\$\{applicationName\}/);
        assert.notEqual(phrases[key], key);
      }
      const shortcuts = strings(tag, 'InfoPlist');
      for (const { UIApplicationShortcutItemTitle: title } of info.UIApplicationShortcutItems) {
        assert.ok(shortcuts[title]);
        assert.notEqual(shortcuts[title], title);
      }
      const titles = strings(tag, 'Localizable');
      for (const key of [
        'New Chat',
        'Chats',
        'Ask Baka',
        'Question',
        'Session',
        'Maka Session',
        'What would you like to ask Baka?',
        'Leave empty to reuse your resident Baka session.',
      ]) {
        assert.ok(titles[key], `${tag}: missing ${key}`);
        assert.notEqual(titles[key], key, `${tag}: ${key} fell back to English`);
      }
    }
    const localizedDescription = (tag, field) =>
      execFileSync(
        'plutil',
        ['-extract', field, 'raw', '-o', '-', join(dir, tag + '.lproj', 'InfoPlist.strings')],
        { encoding: 'utf8' },
      ).trim();
    for (const field of [
      'NSLocalNetworkUsageDescription',
      'NSCameraUsageDescription',
      'NSMicrophoneUsageDescription',
      'NSSpeechRecognitionUsageDescription',
      'NSPhotoLibraryAddUsageDescription',
    ]) {
      assert.equal(localizedDescription('en', field), info[field]);
      for (const tag of info.CFBundleLocalizations.filter((tag) => tag !== 'en')) {
        const description = localizedDescription(tag, field);
        assert.ok(description, `${tag}: ${field} is empty`);
        assert.notEqual(description, info[field], `${tag}: ${field} fell back to English`);
      }
      assert.notEqual(localizedDescription('zh-HK', field), localizedDescription('zh-Hant', field));
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('extractShortcuts validates AskBakaIntent, MakaSessionEntity, and MakaSessionQuery metadata', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-extract-shortcuts-'));
  try {
    const outDir = join(dir, 'out');
    const appDir = join(dir, 'Maka.app');
    await mkdir(outDir, { recursive: true });
    await mkdir(appDir, { recursive: true });

    const srcDir = join(new URL('../..', import.meta.url).pathname, 'products/maka/ios-shell/src');
    const sources = [
      join(srcDir, 'MakaShortcuts.swift'),
      join(srcDir, 'intents/MakaAppIntents.swift'),
    ];
    const header = join(outDir, 'MakaShortcuts.h');
    await writeFile(
      header,
      [
        '#include <stdbool.h>',
        '#include <stdint.h>',
        'void maka_open_chats(bool compose);',
        'typedef void (*MakaIntentCallback)(void * _Nullable context, const char * _Nonnull json_utf8);',
        'void maka_intents_ask_baka(const char * _Nonnull request_json_utf8, uint32_t fast_timeout_ms, void * _Nullable context, MakaIntentCallback _Nonnull callback);',
        'void maka_intents_list_sessions(const char * _Nullable query_utf8, void * _Nullable context, MakaIntentCallback _Nonnull callback);',
        'void maka_intents_resolve_sessions(const char * _Nonnull ids_json_utf8, void * _Nullable context, MakaIntentCallback _Nonnull callback);',
      ].join('\n') + '\n',
    );
    const protocols = join(outDir, 'protocols.json');
    const object = join(outDir, 'MakaShortcuts.o');
    const values = join(outDir, 'MakaShortcuts.swiftconstvalues');
    await writeFile(
      protocols,
      JSON.stringify([
        'AppIntent',
        'AppEntity',
        'EntityQuery',
        'EntityStringQuery',
        'AppShortcutsProvider',
      ]),
    );
    execFileSync('xcrun', [
      '--sdk',
      'iphonesimulator',
      'swiftc',
      '-target',
      'arm64-apple-ios15.0-simulator',
      '-module-name',
      'Maka',
      '-parse-as-library',
      '-whole-module-optimization',
      '-c',
      '-import-objc-header',
      header,
      ...sources,
      '-o',
      object,
      '-Xfrontend',
      '-const-gather-protocols-file',
      '-Xfrontend',
      protocols,
      '-emit-const-values-path',
      values,
    ]);
    await writeFile(join(outDir, 'shortcuts.sources'), sources.join('\n') + '\n');
    await writeFile(join(outDir, 'shortcuts.values'), values + '\n');

    await extractShortcuts(appDir, outDir, {
      platform: 'iPhoneSimulator',
      simulator: true,
    });
    const metadata = JSON.parse(
      await readFile(join(appDir, 'Metadata.appintents', 'extract.actionsdata'), 'utf8'),
    );
    assert.ok(metadata.actions.NewChatIntent?.isDiscoverable);
    assert.ok(metadata.actions.OpenChatsIntent?.isDiscoverable);
    assert.ok(metadata.actions.AskBakaIntent?.isDiscoverable);
    assert.ok(metadata.entities.MakaSessionEntity);
    assert.ok(metadata.queries.MakaSessionQuery);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('extension uses parent-derived identifier and declares a WidgetKit extension', () => {
  assert.deepEqual(
    widgetInfo({
      bundleId: 'org.example.other',
      appVersion: '1.2.3',
      buildNumber: '4',
      platform: 'iPhoneOS',
    }),
    {
      CFBundleIdentifier: 'org.example.other.live-activity',
      CFBundleDevelopmentRegion: 'en',
      CFBundleLocalizations: ['en', 'zh-Hans', 'zh-Hant'],
      CFBundleName: 'Maka Live Activity',
      CFBundleExecutable: 'MakaLiveWidget',
      CFBundlePackageType: 'XPC!',
      CFBundleVersion: '4',
      CFBundleShortVersionString: '1.2.3',
      CFBundleSupportedPlatforms: ['iPhoneOS'],
      MinimumOSVersion: '16.1',
      NSExtension: { NSExtensionPointIdentifier: 'com.apple.widgetkit-extension' },
    },
  );
});

test('activity archive rejects a missing embedded extension', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-live-ipa-'));
  try {
    const payload = join(dir, 'Payload');
    const app = join(payload, 'Maka.app');
    await mkdir(app, { recursive: true });
    for (const name of ['Info.plist', 'maka-ios-shell', 'LICENSE', 'NOTICE', 'katex.LICENSE.txt']) {
      await writeFile(join(app, name), name);
    }
    await assert.rejects(
      archiveIpa(payload, join(dir, 'alternate.ipa'), [
        'Payload/Maka.app/PlugIns/MakaLiveWidget.appex/Info.plist',
      ]),
      /IPA missing Payload\/Maka.app\/PlugIns\/MakaLiveWidget.appex\/Info.plist/,
    );
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('optional package refuses to overwrite an existing IPA', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-live-no-overwrite-'));
  try {
    const app = join(dir, 'Maka.app');
    const out = join(dir, 'output');
    await mkdir(app);
    await mkdir(out);
    await writeFile(
      join(app, 'Info.plist'),
      `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
<key>CFBundleIdentifier</key><string>org.example.maka</string>
<key>CFBundleShortVersionString</key><string>1.2.3</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>`,
    );
    const ipa = join(out, 'Maka-live-activities-ios-arm64.ipa');
    await writeFile(ipa, 'existing');
    await assert.rejects(packageLiveActivity(app, out), /Refusing to overwrite/);
    assert.equal(await readFile(ipa, 'utf8'), 'existing');
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

async function checkActivityPresets(widget) {
  const images = new Set();
  for (let id = 1; id <= 64; id++) {
    for (const state of ['working', 'waiting']) {
      const png = await readFile(join(widget, `Baka-${id}-${state}@3x.png`));
      const { width, height, channels, pixels } = decodeIconPng(png);
      assert.deepEqual([width, height, channels], [132, 132, 4]);
      images.add(createHash('sha256').update(pixels).digest('hex'));
    }
  }
  assert.equal(images.size, 128);
}

test('Live Activity presets stage distinct 44pt @3x faces for both expressions', async () => {
  const { stageActivityPresets } = await import('./activity-presets.mjs');
  const widget = await mkdtemp(join(tmpdir(), 'maka-widget-'));
  try {
    const files = await stageActivityPresets(widget);
    assert.equal(new Set(files).size, 128);
    await checkActivityPresets(widget);
  } finally {
    await rm(widget, { recursive: true, force: true });
  }
});

test('optional Live Activity package builds a separate iOS IPA with its extension', {
  skip: process.platform !== 'darwin',
}, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-live-package-'));
  try {
    const app = join(dir, 'input.app');
    const output = join(dir, 'output');
    const unpacked = join(dir, 'unpacked');
    await mkdir(app);
    const info = plist({
      CFBundleSupportedPlatforms: ['iPhoneOS'],
      CFBundleIdentifier: 'org.example.maka',
      CFBundleExecutable: 'maka-ios-shell',
      CFBundleName: 'Maka',
      CFBundlePackageType: 'APPL',
      CFBundleShortVersionString: '1.2.3',
      CFBundleVersion: '4',
    });
    await writeFile(join(app, 'Info.plist'), info);
    for (const name of ['LICENSE', 'NOTICE', 'katex.LICENSE.txt']) {
      await writeFile(join(app, name), 'fixture');
    }
    const source = join(dir, 'main.c');
    await writeFile(source, 'int main(void) { return 0; }\n');
    const sdk = execFileSync('xcrun', ['--sdk', 'iphoneos', '--show-sdk-path'], {
      encoding: 'utf8',
    }).trim();
    execFileSync('xcrun', [
      '--sdk',
      'iphoneos',
      'clang',
      '-isysroot',
      sdk,
      '-target',
      'arm64-apple-ios15.0',
      source,
      '-o',
      join(app, 'maka-ios-shell'),
    ]);
    const executable = await readFile(join(app, 'maka-ios-shell'));
    const ipa = await packageLiveActivity(app, output);
    assert.equal(ipa, join(output, 'Maka-live-activities-ios-arm64.ipa'));
    assert.equal(await readFile(join(app, 'Info.plist'), 'utf8'), info);
    assert.deepEqual(await readFile(join(app, 'maka-ios-shell')), executable);
    const digest = createHash('sha256')
      .update(await readFile(ipa))
      .digest('hex');
    assert.equal(
      await readFile(ipa + '.sha256', 'utf8'),
      `${digest}  Maka-live-activities-ios-arm64.ipa\n`,
    );

    execFileSync('ditto', ['-x', '-k', ipa, unpacked]);
    const result = join(unpacked, 'Payload', 'Maka.app');
    const widget = join(result, 'PlugIns', 'MakaLiveWidget.appex');
    const framework = join(result, 'Frameworks', 'MakaLiveActivity.framework');
    const extract = (file, key) =>
      execFileSync('plutil', ['-extract', key, 'raw', '-o', '-', file], {
        encoding: 'utf8',
      }).trim();
    assert.equal(extract(join(result, 'Info.plist'), 'NSSupportsLiveActivities'), 'true');
    assert.equal(
      extract(join(widget, 'Info.plist'), 'CFBundleIdentifier'),
      'org.example.maka.live-activity',
    );
    assert.equal(
      extract(join(widget, 'Info.plist'), 'NSExtension.NSExtensionPointIdentifier'),
      'com.apple.widgetkit-extension',
    );
    await checkActivityPresets(widget);
    const widgetBinary = join(widget, 'MakaLiveWidget');
    const loadCommands = execFileSync('otool', ['-l', widgetBinary], { encoding: 'utf8' });
    const entryOffset = loadCommands.match(/cmd LC_MAIN\s+cmdsize \d+\s+entryoff (\d+)/);
    const textAddress = loadCommands.match(/segname __TEXT\s+vmaddr (0x[\da-f]+)/);
    assert.ok(entryOffset && textAddress, 'extension binary must have a Mach-O entry point');
    const entryAddress = (BigInt(textAddress[1]) + BigInt(entryOffset[1])).toString(16);
    const symbols = execFileSync('otool', ['-Iv', widgetBinary], { encoding: 'utf8' });
    assert.match(symbols, new RegExp(`0x0*${entryAddress}\\s+\\d+\\s+_NSExtensionMain\\b`));
    for (const locale of ['en', 'zh-Hans', 'zh-Hant']) {
      const strings = join(widget, `${locale}.lproj`, 'Localizable.strings');
      execFileSync('plutil', ['-lint', strings]);
    }
    for (const binary of [join(widget, 'MakaLiveWidget'), join(framework, 'MakaLiveActivity')]) {
      assert.equal(
        execFileSync('xcrun', ['lipo', '-archs', binary], { encoding: 'utf8' }).trim(),
        'arm64',
      );
      assert.match(
        execFileSync('xcrun', ['vtool', '-show-build', binary], { encoding: 'utf8' }),
        /platform\s+IOS\b/,
      );
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
