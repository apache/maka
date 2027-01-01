/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { execFileSync } from 'node:child_process';
import { access, cp, link, mkdir, mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { archiveIpa, plist } from './package-ios.mjs';

const root = fileURLToPath(new URL('../..', import.meta.url));
const source = join(root, 'products/maka/ios-shell/live-activity');
const extension = 'MakaLiveWidget.appex';
const framework = 'MakaLiveActivity.framework';
const ipaName = 'Maka-live-activities-ios-arm64.ipa';
const required = [
  `Payload/Maka.app/PlugIns/${extension}/Info.plist`,
  `Payload/Maka.app/PlugIns/${extension}/MakaLiveWidget`,
  `Payload/Maka.app/Frameworks/${framework}/Info.plist`,
  `Payload/Maka.app/Frameworks/${framework}/MakaLiveActivity`,
];

function command(bin, args) {
  return execFileSync(bin, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
}

export function widgetInfo({ bundleId, appVersion, buildNumber, platform }) {
  return {
    CFBundleIdentifier: `${bundleId}.live-activity`,
    CFBundleDevelopmentRegion: 'en',
    CFBundleLocalizations: ['en', 'zh-Hans', 'zh-Hant'],
    CFBundleName: 'Maka Live Activity',
    CFBundleExecutable: 'MakaLiveWidget',
    CFBundlePackageType: 'XPC!',
    CFBundleVersion: buildNumber,
    CFBundleShortVersionString: appVersion,
    CFBundleSupportedPlatforms: [platform],
    MinimumOSVersion: '16.1',
    NSExtension: { NSExtensionPointIdentifier: 'com.apple.widgetkit-extension' },
  };
}

function extract(info, key) {
  return command('plutil', ['-extract', key, 'raw', '-o', '-', info]).trim();
}

async function ensureAbsent(path) {
  try {
    await access(path);
  } catch (error) {
    if (error.code === 'ENOENT') return;
    throw error;
  }
  throw new Error(`Refusing to overwrite ${path}`);
}

async function buildNested(app, settings) {
  const sdkName = settings.simulator ? 'iphonesimulator' : 'iphoneos';
  const sdk = command('xcrun', ['--sdk', sdkName, '--show-sdk-path']).trim();
  const target = settings.simulator ? 'arm64-apple-ios16.1-simulator' : 'arm64-apple-ios16.1';
  const swift = (args) =>
    command('xcrun', [
      '--sdk',
      sdkName,
      'swiftc',
      '-sdk',
      sdk,
      '-target',
      target,
      '-module-name',
      'MakaLiveActivity',
      '-parse-as-library',
      ...args,
    ]);
  const library = join(app, 'Frameworks', framework);
  const widget = join(app, 'PlugIns', extension);
  await mkdir(library, { recursive: true });
  await mkdir(widget, { recursive: true });
  await writeFile(
    join(library, 'Info.plist'),
    plist({
      CFBundleIdentifier: `${settings.bundleId}.live-activity-library`,
      CFBundleExecutable: 'MakaLiveActivity',
      CFBundleName: 'MakaLiveActivity',
      CFBundlePackageType: 'FMWK',
      CFBundleVersion: settings.buildNumber,
      CFBundleShortVersionString: settings.appVersion,
      CFBundleSupportedPlatforms: [settings.platform],
      MinimumOSVersion: '16.1',
    }),
  );
  await writeFile(join(widget, 'Info.plist'), plist(widgetInfo(settings)));
  for (const locale of ['en', 'zh-Hans', 'zh-Hant']) {
    await cp(join(source, locale + '.lproj'), join(widget, locale + '.lproj'), { recursive: true });
  }
  const { stageActivityPresets } = await import('./activity-presets.mjs');
  const presets = await stageActivityPresets(widget);
  swift([
    '-emit-library',
    '-Xlinker',
    '-install_name',
    '-Xlinker',
    '@rpath/MakaLiveActivity.framework/MakaLiveActivity',
    join(source, 'Activity.swift'),
    join(source, 'Manager.swift'),
    '-o',
    join(library, 'MakaLiveActivity'),
  ]);
  // WidgetKit must bootstrap through the extension entry point, not Swift's default main.
  swift([
    '-application-extension',
    '-Xlinker',
    '-e',
    '-Xlinker',
    '_NSExtensionMain',
    join(source, 'Activity.swift'),
    join(source, 'Widget.swift'),
    '-o',
    join(widget, 'MakaLiveWidget'),
  ]);
  if (settings.simulator) {
    for (const bundle of [library, widget, app]) {
      command('codesign', ['--force', '--sign', '-', bundle]);
      command('codesign', ['--verify', '--strict', bundle]);
    }
  }
  return presets;
}

export async function packageLiveActivity(input, out, simulator = false) {
  if (process.platform !== 'darwin') throw new Error('iOS packaging requires macOS with Xcode');
  const sourceApp = resolve(input);
  const info = join(sourceApp, 'Info.plist');
  const platform = extract(info, 'CFBundleSupportedPlatforms.0');
  const expected = simulator ? 'iPhoneSimulator' : 'iPhoneOS';
  if (platform !== expected) throw new Error(`Expected a ${expected} app`);
  await ensureAbsent(join(sourceApp, 'embedded.mobileprovision'));
  if (!simulator) await ensureAbsent(join(sourceApp, '_CodeSignature'));
  await ensureAbsent(join(sourceApp, 'PlugIns', extension));
  await ensureAbsent(join(sourceApp, 'Frameworks', framework));
  const settings = {
    simulator,
    platform,
    bundleId: extract(info, 'CFBundleIdentifier'),
    appVersion: extract(info, 'CFBundleShortVersionString'),
    buildNumber: extract(info, 'CFBundleVersion'),
  };
  const output = resolve(out);
  await mkdir(output, { recursive: true });
  const destination = join(output, simulator ? 'Maka-live-activities.app' : ipaName);
  await ensureAbsent(destination);
  if (!simulator) await ensureAbsent(destination + '.sha256');
  const staging = await mkdtemp(join(output, '.maka-live-activity-'));
  try {
    const payload = join(staging, 'Payload');
    const app = join(payload, 'Maka.app');
    await mkdir(payload);
    command('ditto', [sourceApp, app]);
    command('plutil', [
      '-insert',
      'NSSupportsLiveActivities',
      '-bool',
      'YES',
      join(app, 'Info.plist'),
    ]);
    const presets = await buildNested(app, settings);
    if (simulator) {
      await rename(app, destination);
    } else {
      const ipa = join(staging, basename(destination));
      await archiveIpa(payload, ipa, [
        ...required,
        ...presets.map((name) => `Payload/Maka.app/PlugIns/${extension}/${name}`),
      ]);
      await link(ipa, destination);
      try {
        await link(ipa + '.sha256', destination + '.sha256');
      } catch (error) {
        await rm(destination);
        throw error;
      }
    }
    return destination;
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { values } = parseArgs({
    options: {
      app: { type: 'string' },
      out: { type: 'string' },
      simulator: { type: 'boolean' },
    },
  });
  if (!values.app || !values.out)
    throw new Error('Usage: --app <unsigned app> --out <directory> [--simulator]');
  console.log(await packageLiveActivity(values.app, values.out, values.simulator));
}
