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
import childProcess from 'node:child_process';
import { EventEmitter } from 'node:events';
import { syncBuiltinESMExports } from 'node:module';
import { delimiter, dirname, join } from 'node:path';
import { lstat, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { PassThrough } from 'node:stream';
import test from 'node:test';
import {
  buildCli,
  cargoPortableEnv,
  cargoPortableTargetSpec,
  linuxSystemLibraryRustflags,
  parseCodesignIdentity,
  resolveCodesignIdentity,
  rustTarget,
  stageDesktopBundle,
} from './build-cli.mjs';
import { setupDevSigning } from './setup-dev-signing.mjs';

const manifest = [
  '[workspace]',
  'members = ["products/maka/cli"]',
  '',
  '[workspace.package]',
  'edition = "2024"',
  'version = "1.2.3-beta.1"',
  '',
  '[workspace.dependencies]',
  'version = "9.9.9"',
  '',
].join('\n');

// A PNG signature and IHDR are all the icon staging reads.
function logo(size = 1024) {
  const png = Buffer.alloc(33);
  Buffer.from('\x89PNG\r\n\x1a\n', 'latin1').copy(png);
  png.writeUInt32BE(13, 8);
  png.write('IHDR', 12, 'latin1');
  png.writeUInt32BE(size, 16);
  png.writeUInt32BE(size, 20);
  return png;
}

const repoLocaleManifest = await readFile(
  new URL('../../locales.manifest.json', import.meta.url),
  'utf8',
);
const expectedAppleLocalizations = JSON.parse(repoLocaleManifest).locales.map(
  (entry) => entry.appleLocalization,
);

async function repository(root) {
  await mkdir(root, { recursive: true });
  await writeFile(join(root, 'Cargo.toml'), manifest);
  await writeFile(join(root, 'locales.manifest.json'), repoLocaleManifest);
  await mkdir(join(root, 'assets'), { recursive: true });
  await writeFile(join(root, 'assets/logo.png'), logo());
}

function mockCodesign(t) {
  const execute = childProcess.execFileSync;
  const previous = process.env.MAKA_CODESIGN_IDENTITY;
  delete process.env.MAKA_CODESIGN_IDENTITY;
  const portableCalls = [];
  t.mock.method(childProcess, 'execFileSync', (command, args, options) => {
    if (command === '/usr/bin/codesign') return Buffer.alloc(0);
    if (command === '/usr/bin/security') return '';
    if (command === 'cargo-portable') {
      portableCalls.push({ args, options });
      if (args[0] === 'env') {
        const spec = args[args.indexOf('--target') + 1];
        const triple = spec.replace(/\.\d+\.\d+$/u, '');
        const upper = triple.toUpperCase().replace(/-/g, '_');
        const lower = triple.replace(/-/g, '_');
        return JSON.stringify({
          env: {
            [`CARGO_TARGET_${upper}_LINKER`]: `/portable/${spec}/cc`,
            [`AR_${lower}`]: `/portable/${spec}/ar`,
            [`CC_${lower}`]: `/portable/${spec}/cc`,
            [`CXX_${lower}`]: `/portable/${spec}/c++`,
            [`CMAKE_TOOLCHAIN_FILE_${lower}`]: `/portable/${spec}/toolchain.cmake`,
            [`BINDGEN_EXTRA_CLANG_ARGS_${lower}`]: `--target=${triple}`,
            [`PKG_CONFIG_${lower}`]: `/portable/${spec}/pkg-config`,
            [`PKG_CONFIG_LIBDIR_${lower}`]: '',
            [`PKG_CONFIG_SYSROOT_DIR_${lower}`]: `/portable/sysroot/${spec}`,
          },
          path_prepend: [`/portable/${spec}/bin`],
          path_append: [],
        });
      }
      if (args[0] === 'sysroot') {
        const spec = args[args.indexOf('--target') + 1];
        return `/portable/sysroot/${spec}\n`;
      }
      if (args[0] === 'audit') return '';
    }
    return execute(command, args, options);
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (previous === undefined) delete process.env.MAKA_CODESIGN_IDENTITY;
    else process.env.MAKA_CODESIGN_IDENTITY = previous;
  });
  return { portableCalls };
}

test('CLI builds use the requested target and artifact path', async (t) => {
  const { portableCalls } = mockCodesign(t);
  const root = await mkdtemp(join(tmpdir(), 'maka-build-cli-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const sourceRoot = join(root, 'extracted-source');
  for (const directory of [root, sourceRoot]) await repository(directory);
  const previous = process.env.CARGO_TARGET_DIR;
  process.env.CARGO_TARGET_DIR = 'target/isolated release';
  let invocation;
  let exitCode = 0;
  let executable;
  t.mock.method(childProcess, 'spawn', (command, args, options) => {
    invocation = { command, args, options };
    const child = new EventEmitter();
    child.stdout = new PassThrough();
    queueMicrotask(() => {
      if (exitCode === 0) {
        child.stdout.write(
          JSON.stringify({
            reason: 'build-script-executed',
            package_id: 'cli-source',
            out_dir: join(dirname(executable), 'build/cli-source/out'),
          }) + '\n',
        );
        child.stdout.write(
          JSON.stringify({
            reason: 'build-script-executed',
            package_id: 'other-package',
            out_dir: join(root, 'unrelated-output'),
          }) + '\n',
        );
        child.stdout.write(
          JSON.stringify({
            reason: 'compiler-artifact',
            package_id: 'cli-source',
            target: { name: 'maka', kind: ['bin'] },
            executable,
          }) + '\n',
        );
      }
      child.stdout.end();
      child.emit('exit', exitCode, null);
    });
    return child;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (previous === undefined) delete process.env.CARGO_TARGET_DIR;
    else process.env.CARGO_TARGET_DIR = previous;
  });
  for (const target of [
    undefined,
    'x86_64-unknown-linux-gnu',
    'aarch64-unknown-linux-gnu',
    'aarch64-apple-darwin',
    'x86_64-pc-windows-msvc',
  ]) {
    const triple = target ?? rustTarget();
    const linux = target !== undefined && triple.includes('-linux-');
    const directory = join(root, process.env.CARGO_TARGET_DIR);
    const binaryDirectory = join(directory, ...(linux || target ? [triple] : []), 'release');
    const macos = triple.includes('-apple-darwin');
    await mkdir(binaryDirectory, { recursive: true });
    await writeFile(join(binaryDirectory, 'maka-desktop-shell'), 'shell bytes');
    await writeFile(join(binaryDirectory, 'maka-host-shell'), 'host shell bytes');
    executable = join(binaryDirectory, triple.includes('-windows-') ? 'maka.exe' : 'maka');
    const inputManifest = join(binaryDirectory, 'build/cli-source/out/product/bundle-inputs.json');
    await mkdir(dirname(inputManifest), { recursive: true });
    await writeFile(inputManifest, JSON.stringify(['actual-input-for-' + triple]));
    const { binary: output, bundleInputs } = await buildCli({
      release: true,
      target,
      timings: true,
      repositoryRoot: root,
      ...(macos ? { platform: 'darwin', arch: 'arm64' } : {}),
    });
    assert.equal(
      bundleInputs,
      join(binaryDirectory, 'build/cli-source/out/product/bundle-inputs.json'),
    );
    assert.deepEqual(JSON.parse(await readFile(bundleInputs, 'utf8')), [
      'actual-input-for-' + triple,
    ]);
    // The workbench is compiled into the shell: nothing is staged beside it.
    await assert.rejects(lstat(join(dirname(output), 'app')), { code: 'ENOENT' });
    if (macos) {
      const contents = join(dirname(output), 'Maka.app/Contents');
      assert.equal(
        await readFile(join(contents, 'MacOS/maka-desktop-shell'), 'utf8'),
        'shell bytes',
      );
      if (process.platform !== 'win32')
        assert.equal((await lstat(join(contents, 'MacOS/maka-desktop-shell'))).mode & 0o777, 0o755);
      const plist = await readFile(join(contents, 'Info.plist'), 'utf8');
      for (const [key, value] of [
        ['CFBundleDisplayName', 'Maka'],
        [
          'NSMicrophoneUsageDescription',
          'Maka uses the microphone for dictation and to share your voice when you turn on your microphone in a room.',
        ],
        [
          'NSCameraUsageDescription',
          'Maka shares your video when you turn on your camera in a room.',
        ],
        ['CFBundleExecutable', 'maka-desktop-shell'],
        ['CFBundleIconFile', 'Maka'],
        ['CFBundleIdentifier', 'org.apache.maka.desktop'],
        ['CFBundleName', 'Maka'],
        ['CFBundleShortVersionString', '1.2.3-beta.1'],
        ['CFBundleVersion', '1.2.3'],
      ])
        assert.ok(plist.includes(`<key>${key}</key>\n  <string>${value}</string>`), key);
      assert.ok(
        plist.includes(
          [
            '  <key>CFBundleLocalizations</key>',
            '  <array>',
            ...expectedAppleLocalizations.map((loc) => `    <string>${loc}</string>`),
            '  </array>',
          ].join('\n'),
        ),
        'CFBundleLocalizations',
      );
      for (const token of [
        '<key>NSAppTransportSecurity</key>',
        '<key>NSAllowsLocalNetworking</key>',
        '<key>NSAllowsArbitraryLoadsInWebContent</key>',
        '<key>localhost</key>',
        '<key>NSIncludesSubdomains</key>',
        '<key>NSExceptionAllowsInsecureHTTPLoads</key>',
      ])
        assert.ok(plist.includes(token), token);
      if (process.platform === 'darwin') {
        childProcess.execFileSync('plutil', ['-lint', join(contents, 'Info.plist')]);
        const parsed = JSON.parse(
          childProcess.execFileSync(
            'plutil',
            ['-convert', 'json', '-o', '-', join(contents, 'Info.plist')],
            { encoding: 'utf8' },
          ),
        );
        assert.deepEqual(
          parsed.CFBundleURLTypes.map((type) => type.CFBundleURLSchemes),
          [['maka']],
        );
        assert.deepEqual(parsed.NSAppTransportSecurity, {
          NSAllowsLocalNetworking: true,
          NSAllowsArbitraryLoadsInWebContent: true,
          NSExceptionDomains: {
            localhost: {
              NSIncludesSubdomains: true,
              NSExceptionAllowsInsecureHTTPLoads: true,
            },
          },
        });
      }
      const icon = await readFile(join(contents, 'Resources/Maka.icns'));
      assert.equal(icon.toString('latin1', 0, 4), 'icns');
      assert.equal(icon.readUInt32BE(4), icon.length);
      assert.equal(icon.toString('latin1', 8, 12), 'ic10');
      assert.equal(icon.readUInt32BE(12), icon.length - 8);
      assert.deepEqual(icon.subarray(16), logo());
      assert.deepEqual(await readdir(join(contents, 'Resources')), ['Maka.icns']);
      const host = join(contents, 'Helpers/Maka Host.app/Contents');
      assert.equal(await readFile(join(host, 'MacOS/maka-host-shell'), 'utf8'), 'host shell bytes');
      if (process.platform !== 'win32')
        assert.equal((await lstat(join(host, 'MacOS/maka-host-shell'))).mode & 0o777, 0o755);
      const hostIcon = await readFile(join(host, 'Resources/Maka.icns'));
      assert.deepEqual(hostIcon, icon);
      assert.deepEqual(await readdir(join(host, 'Resources')), ['Maka.icns']);
      const hostPlist = await readFile(join(host, 'Info.plist'), 'utf8');
      assert.doesNotMatch(hostPlist, /<key>CFBundleURLTypes<\/key>/u);
      for (const [key, value] of [
        ['CFBundleExecutable', 'maka-host-shell'],
        ['CFBundleIconFile', 'Maka'],
        ['CFBundleIdentifier', 'org.apache.maka.host'],
        ['CFBundleName', 'Maka Host'],
      ])
        assert.ok(hostPlist.includes(`<key>${key}</key>\n  <string>${value}</string>`), key);
      assert.ok(hostPlist.includes('<key>LSUIElement</key>\n  <true/>'));
      assert.ok(!hostPlist.includes('NSAppTransportSecurity'));
      assert.ok(!hostPlist.includes('1.2.3'));
      if (process.platform === 'darwin')
        childProcess.execFileSync('plutil', ['-lint', join(host, 'Info.plist')]);
    }
    assert.equal(invocation.command, 'cargo');
    assert.equal(invocation.options.cwd, root);
    assert.deepEqual(invocation.args, [
      'build',
      '--locked',
      '-p',
      'maka-cli',
      '-p',
      'maka-desktop-shell',
      ...(macos ? ['-p', 'maka-host-shell'] : []),
      '-p',
      'maka-python-runtime',
      '--bin',
      'maka',
      '--bin',
      'maka-desktop-shell',
      '--bin',
      'maka-python-worker',
      ...(macos ? ['--bin', 'maka-host-shell'] : []),
      ...(triple.includes('-windows-') ? ['--bin', 'maka-service'] : []),
      '--release',
      '--timings',
      ...(target ? ['--target', target] : []),
      '--message-format=json',
    ]);
    if (linux) {
      const upper = triple.toUpperCase().replace(/-/g, '_');
      assert.equal(
        invocation.options.env[`CARGO_TARGET_${upper}_LINKER`],
        `/portable/${triple}.2.28/cc`,
      );
      assert.ok(invocation.options.env.PATH.startsWith(`/portable/${triple}.2.28/bin`));
      assert.deepEqual(
        portableCalls.slice(-2).map((call) => call.args),
        [
          ['env', '--target', `${triple}.2.28`, '--cmake', '--bindgen', '--json'],
          ['audit', '--target', `${triple}.2.28`, executable],
        ],
      );
    }
    assert.equal(
      output,
      join(
        directory,
        ...(linux || target ? [triple] : []),
        'release',
        triple.includes('-windows-') ? 'maka.exe' : 'maka',
      ),
    );
  }
  for (const target of ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']) {
    const before = portableCalls.length;
    await buildCli({ headless: true, profile: 'dist', target, repositoryRoot: root });
    assert.deepEqual(invocation.args, [
      'build',
      '--locked',
      '-p',
      'maka-cli',
      '-p',
      'maka-python-runtime',
      '--no-default-features',
      '--bin',
      'maka',
      '--bin',
      'maka-python-worker',
      '--profile',
      'dist',
      '--target',
      target,
      '--message-format=json',
    ]);
    assert.deepEqual(
      portableCalls.slice(before).map((call) => call.args),
      [
        ['env', '--target', `${target}.2.28`, '--cmake', '--bindgen', '--json'],
        ['audit', '--target', `${target}.2.28`, executable],
      ],
    );
  }
  const development = join(root, process.env.CARGO_TARGET_DIR, 'debug');
  await mkdir(development, { recursive: true });
  await writeFile(join(development, 'maka-desktop-shell'), 'shell bytes');
  await writeFile(join(development, 'maka-host-shell'), 'host shell bytes');
  executable = join(development, process.platform === 'win32' ? 'maka.exe' : 'maka');
  assert.equal(
    (
      await buildCli({
        repositoryRoot: root,
        timings: true,
        env: { ...process.env, MAKA_CUA_BUILD_MODE: 'native' },
      })
    ).binary,
    executable,
  );
  if (process.platform === 'darwin') {
    const plist = await readFile(join(development, 'Maka.app/Contents/Info.plist'), 'utf8');
    assert.match(plist, /<string>org\.apache\.maka\.desktop\.dev<\/string>/u);
  }
  assert.deepEqual(invocation.args, [
    'build',
    '--locked',
    '-p',
    'maka-cli',
    '-p',
    'maka-desktop-shell',
    ...(rustTarget().includes('-apple-darwin') ? ['-p', 'maka-host-shell'] : []),
    '-p',
    'maka-python-runtime',
    '--timings',
    '--message-format=json',
  ]);
  const sourceEnv = { MAKA_JS_DEPS: sourceRoot };
  await mkdir(join(sourceRoot, 'target/aarch64-apple-darwin/release'), { recursive: true });
  await writeFile(
    join(sourceRoot, 'target/aarch64-apple-darwin/release/maka-desktop-shell'),
    'shell bytes',
  );
  await writeFile(
    join(sourceRoot, 'target/aarch64-apple-darwin/release/maka-host-shell'),
    'host shell bytes',
  );
  executable = join(sourceRoot, 'target/aarch64-apple-darwin/release/maka');
  assert.equal(
    (
      await buildCli({
        release: true,
        target: 'aarch64-apple-darwin',
        repositoryRoot: sourceRoot,
        env: sourceEnv,
        platform: 'darwin',
        arch: 'arm64',
      })
    ).binary,
    join(sourceRoot, 'target/aarch64-apple-darwin/release/maka'),
  );
  assert.equal(invocation.options.cwd, sourceRoot);
  assert.equal(invocation.options.env, sourceEnv);
  await mkdir(join(sourceRoot, 'target/aarch64-apple-darwin/dist'), { recursive: true });
  await writeFile(
    join(sourceRoot, 'target/aarch64-apple-darwin/dist/maka-desktop-shell'),
    'shell bytes',
  );
  await writeFile(
    join(sourceRoot, 'target/aarch64-apple-darwin/dist/maka-host-shell'),
    'host shell bytes',
  );
  executable = join(sourceRoot, 'target/aarch64-apple-darwin/dist/maka');
  assert.equal(
    (
      await buildCli({
        profile: 'dist',
        target: 'aarch64-apple-darwin',
        repositoryRoot: sourceRoot,
        env: sourceEnv,
        platform: 'darwin',
        arch: 'arm64',
      })
    ).binary,
    join(sourceRoot, 'target/aarch64-apple-darwin/dist/maka'),
  );
  assert.ok(invocation.args.includes('--profile'));
  assert.equal(invocation.args[invocation.args.indexOf('--profile') + 1], 'dist');
  assert.ok(!invocation.args.includes('--release'));
  exitCode = 1;
  await assert.rejects(buildCli({ release: true, repositoryRoot: root }), /Maka build failed: 1/u);
});

test('a failed bundle staging keeps the previous Maka.app', async (t) => {
  mockCodesign(t);
  const root = await mkdtemp(join(tmpdir(), 'maka-bundle-staging-'));
  try {
    await repository(root);
    const shell = join(root, 'maka-desktop-shell');
    await writeFile(shell, 'original shell');
    await writeFile(join(root, 'maka-host-shell'), 'host shell');
    const destination = join(root, 'bin/Maka.app');
    await mkdir(dirname(destination));
    await stageDesktopBundle(root, shell, destination);
    await writeFile(shell, 'replacement shell');
    await writeFile(join(root, 'assets/logo.png'), logo(512));
    await assert.rejects(stageDesktopBundle(root, shell, destination), /1024x1024 PNG/);
    await writeFile(join(root, 'assets/logo.png'), logo());
    await writeFile(join(root, 'Cargo.toml'), '[workspace]\nversion = "1.0.0"\n');
    await assert.rejects(stageDesktopBundle(root, shell, destination), /no \[workspace.package\]/);
    assert.equal(
      await readFile(join(destination, 'Contents/MacOS/maka-desktop-shell'), 'utf8'),
      'original shell',
    );
    assert.deepEqual(await readdir(dirname(destination)), ['Maka.app']);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('bundles are signed with the configured identity', async (t) => {
  const signed = [];
  const execute = childProcess.execFileSync;
  t.mock.method(childProcess, 'execFileSync', (command, args, options) => {
    if (command === '/usr/bin/security') return '';
    if (command !== '/usr/bin/codesign') return execute(command, args, options);
    if (args[0] === '--force') signed.push(args[args.indexOf('--sign') + 1]);
    return Buffer.alloc(0);
  });
  syncBuiltinESMExports();
  const previous = process.env.MAKA_CODESIGN_IDENTITY;
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (previous === undefined) delete process.env.MAKA_CODESIGN_IDENTITY;
    else process.env.MAKA_CODESIGN_IDENTITY = previous;
  });
  const root = await mkdtemp(join(tmpdir(), 'maka-sign-identity-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const shell = join(root, 'maka-desktop-shell');
  await writeFile(shell, 'shell');
  await writeFile(join(root, 'maka-host-shell'), 'host');

  delete process.env.MAKA_CODESIGN_IDENTITY;
  await stageDesktopBundle(root, shell, join(root, 'Maka.app'));
  process.env.MAKA_CODESIGN_IDENTITY = 'Maka Dev';
  await stageDesktopBundle(root, shell, join(root, 'Maka.app'));
  assert.deepEqual(signed, ['-', '-', 'Maka Dev', 'Maka Dev']);
});

test('macOS staging auto-discovers the local dev code-signing identity when unconfigured', {
  skip: process.platform !== 'darwin',
}, async (t) => {
  const signed = [];
  const execute = childProcess.execFileSync;
  t.mock.method(childProcess, 'execFileSync', (command, args, options) => {
    if (command === '/usr/bin/security') {
      return '  1) 6B22A1FA78CEC668E01128DE032D6361BB996A06 "Maka Local Dev" (CSSMERR_TP_NOT_TRUSTED)\n';
    }
    if (command !== '/usr/bin/codesign') return execute(command, args, options);
    if (args[0] === '--force') signed.push(args[args.indexOf('--sign') + 1]);
    return Buffer.alloc(0);
  });
  syncBuiltinESMExports();
  const previous = process.env.MAKA_CODESIGN_IDENTITY;
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (previous === undefined) delete process.env.MAKA_CODESIGN_IDENTITY;
    else process.env.MAKA_CODESIGN_IDENTITY = previous;
  });
  const root = await mkdtemp(join(tmpdir(), 'maka-sign-autodiscover-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const shell = join(root, 'maka-desktop-shell');
  await writeFile(shell, 'shell');
  await writeFile(join(root, 'maka-host-shell'), 'host');

  delete process.env.MAKA_CODESIGN_IDENTITY;
  await stageDesktopBundle(root, shell, join(root, 'Maka.app'));
  assert.deepEqual(signed, [
    '6B22A1FA78CEC668E01128DE032D6361BB996A06',
    '6B22A1FA78CEC668E01128DE032D6361BB996A06',
  ]);
});

test('resolveCodesignIdentity prefers env override, then trusted Maka Local Dev, ignoring expired or unrelated certs', () => {
  const sample = [
    'Policy: Code Signing',
    '  Matching identities',
    '  1) AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA "Apple Development: Someone"',
    '  2) BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB "Maka Local Dev" (CSSMERR_TP_CERT_EXPIRED)',
    '  3) CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC "Maka Local Dev" (CSSMERR_TP_NOT_TRUSTED)',
    '  4) DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD "Maka Local Dev"',
  ].join('\n');
  assert.equal(parseCodesignIdentity(sample), 'DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD');
  assert.equal(
    parseCodesignIdentity(sample.split('\n').slice(0, 5).join('\n')),
    'CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC',
  );
  assert.equal(parseCodesignIdentity(sample.split('\n').slice(0, 4).join('\n')), null);

  let queried = 0;
  const exec = () => {
    queried += 1;
    return sample;
  };
  assert.equal(
    resolveCodesignIdentity({ env: { MAKA_CODESIGN_IDENTITY: '-' }, platform: 'darwin', exec }),
    '-',
  );
  assert.equal(queried, 0);
  assert.equal(resolveCodesignIdentity({ env: {}, platform: 'linux', exec }), '-');
  assert.equal(queried, 0);
  assert.equal(
    resolveCodesignIdentity({ env: {}, platform: 'darwin', exec }),
    'DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD',
  );
  assert.equal(queried, 1);
});

test('setupDevSigning creates a reusable code-signing identity using stock macOS openssl', {
  skip: process.platform !== 'darwin',
}, async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-setup-dev-signing-'));
  const keychain = join(root, 'test.keychain-db');
  t.after(async () => {
    try {
      childProcess.execFileSync('/usr/bin/security', ['delete-keychain', keychain], {
        stdio: 'ignore',
      });
    } catch {}
    await rm(root, { recursive: true, force: true });
  });
  childProcess.execFileSync('/usr/bin/security', ['create-keychain', '-p', 'testpass', keychain]);
  childProcess.execFileSync('/usr/bin/security', ['unlock-keychain', '-p', 'testpass', keychain]);

  const first = await setupDevSigning({
    name: 'Maka Local Dev Test',
    keychain,
    trust: false,
  });
  assert.match(first, /^[0-9A-Fa-f]{40}$/u);
  const second = await setupDevSigning({
    name: 'Maka Local Dev Test',
    keychain,
    trust: false,
  });
  assert.equal(second, first);
});

test('the Host app has a valid stable bundle signature', {
  skip: process.platform !== 'darwin',
}, async (t) => {
  const previous = process.env.MAKA_CODESIGN_IDENTITY;
  process.env.MAKA_CODESIGN_IDENTITY = '-';
  t.after(() => {
    if (previous === undefined) delete process.env.MAKA_CODESIGN_IDENTITY;
    else process.env.MAKA_CODESIGN_IDENTITY = previous;
  });
  const root = await mkdtemp(join(tmpdir(), 'maka-host-signature-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const shell = join(root, 'maka-desktop-shell');
  await writeFile(shell, await readFile('/usr/bin/true'));
  await writeFile(join(root, 'maka-host-shell'), await readFile('/usr/bin/true'));
  const destination = join(root, 'Maka.app');
  const helper = join(destination, 'Contents/Helpers/Maka Host.app');
  const identity = () => {
    const verify = childProcess.spawnSync(
      '/usr/bin/codesign',
      ['--verify', '--strict', '--test-requirement', '=identifier "org.apache.maka.host"', helper],
      { encoding: 'utf8' },
    );
    assert.equal(verify.status, 0, verify.stderr);
    const display = childProcess.spawnSync(
      '/usr/bin/codesign',
      ['--display', '--verbose=4', helper],
      { encoding: 'utf8' },
    );
    assert.equal(display.status, 0, display.stderr);
    assert.match(display.stderr, /^Identifier=org\.apache\.maka\.host$/m);
    const hash = /^CDHash=(.+)$/m.exec(display.stderr)?.[1];
    assert.ok(hash, display.stderr);
    return hash;
  };
  await stageDesktopBundle(root, shell, destination);
  const first = identity();
  const plist = join(destination, 'Contents', 'Info.plist');
  assert.match(await readFile(plist, 'utf8'), /<string>org\.apache\.maka\.desktop<\/string>/u);
  await stageDesktopBundle(root, shell, destination, [], { development: true });
  assert.match(await readFile(plist, 'utf8'), /<string>Maka Preview<\/string>/u);
  assert.equal(
    childProcess.spawnSync('/usr/bin/codesign', [
      '--verify',
      '--strict',
      '-R=identifier "org.apache.maka.desktop.dev"',
      destination,
    ]).status,
    0,
  );
  assert.equal(identity(), first);
  await writeFile(join(root, 'Cargo.toml'), manifest.replace('1.2.3-beta.1', '1.2.4'));
  await stageDesktopBundle(root, shell, destination);
  assert.equal(
    identity(),
    first,
    'an unrelated product version must not change the Host privacy identity',
  );
});

test('linuxSystemLibraryRustflags appends host system library dirs only to final link args', () => {
  const shlib = '-C link-arg=-Wl,--allow-shlib-undefined';
  const ubuntuX64 = (dir) => dir === '/usr/lib/x86_64-linux-gnu' || dir === '/usr/lib';
  const x64Flags = linuxSystemLibraryRustflags('x86_64-unknown-linux-gnu', {}, ubuntuX64);
  assert.deepEqual(x64Flags, {
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-C link-arg=-L/usr/lib/x86_64-linux-gnu -C link-arg=-L/usr/lib ${shlib}`,
  });
  assert.equal(
    x64Flags.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS.includes('-L native='),
    false,
    'must not pass -L native= ahead of crate OUT_DIRs where host static libs shadow bundled -sys crates',
  );
  assert.deepEqual(
    linuxSystemLibraryRustflags(
      'x86_64-unknown-linux-gnu',
      { CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: '-C link-arg=-s -C link-arg=-L/usr/lib' },
      ubuntuX64,
    ),
    {
      CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-C link-arg=-s -C link-arg=-L/usr/lib -C link-arg=-L/usr/lib/x86_64-linux-gnu ${shlib}`,
    },
  );
  assert.deepEqual(
    linuxSystemLibraryRustflags(
      'x86_64-unknown-linux-gnu',
      {
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: '-C link-arg=-L/usr/lib/x86_64-linux-gnu',
      },
      ubuntuX64,
    ),
    {
      CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-C link-arg=-L/usr/lib/x86_64-linux-gnu -C link-arg=-L/usr/lib ${shlib}`,
    },
  );
  const ubuntuArm64 = (dir) => dir === '/usr/lib/aarch64-linux-gnu' || dir === '/usr/lib';
  assert.deepEqual(linuxSystemLibraryRustflags('aarch64-unknown-linux-gnu', {}, ubuntuArm64), {
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-C link-arg=-L/usr/lib/aarch64-linux-gnu -C link-arg=-L/usr/lib ${shlib}`,
  });
  const fedora = (dir) => dir === '/usr/lib64' || dir === '/usr/lib';
  assert.deepEqual(linuxSystemLibraryRustflags('x86_64-unknown-linux-gnu', {}, fedora), {
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-C link-arg=-L/usr/lib64 -C link-arg=-L/usr/lib ${shlib}`,
  });
  assert.deepEqual(
    linuxSystemLibraryRustflags(
      'x86_64-unknown-linux-gnu',
      { CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: '-C link-arg=-s' },
      ubuntuX64,
      { sysroot: '/cache/glibc-2.28' },
    ),
    {
      CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: `-L native=/cache/glibc-2.28 -C link-arg=-s -C link-arg=-L/usr/lib/x86_64-linux-gnu -C link-arg=-L/usr/lib ${shlib}`,
    },
  );
});

test('cargoPortableEnv merges target env, handles native pkg-config, and pins sysroot before host libs', () => {
  const calls = [];
  const exec = (command, args, options) => {
    calls.push({ command, args, options });
    if (args[0] === 'env') {
      return JSON.stringify({
        env: {
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER: '/portable/cc',
          CC_x86_64_unknown_linux_gnu: '/portable/cc',
          CXX_x86_64_unknown_linux_gnu: '/portable/c++',
          CMAKE_TOOLCHAIN_FILE_x86_64_unknown_linux_gnu: '/portable/toolchain.cmake',
          BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu: '--target=x86_64-unknown-linux-gnu',
          PKG_CONFIG_x86_64_unknown_linux_gnu: '/portable/pkg-config',
          PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu: '',
          PKG_CONFIG_SYSROOT_DIR_x86_64_unknown_linux_gnu: '/cache/glibc-2.28',
        },
        path_prepend: ['/portable/bin'],
        path_append: ['/portable/tail'],
      });
    }
    throw new Error(`unexpected command: ${command} ${args.join(' ')}`);
  };
  const ubuntuX64 = (dir) => dir === '/usr/lib/x86_64-linux-gnu' || dir === '/usr/lib';
  const baseEnv = {
    PATH: '/usr/bin',
    LIBCLANG_PATH: '/usr/lib/llvm-19/lib',
    CARGO_PORTABLE_GXX: 'g++',
  };

  // Cross-compilation keeps cargo-portable's pkg-config isolation and skips host /usr/lib.
  const cross = cargoPortableEnv('x86_64-unknown-linux-gnu', {
    cwd: '/repo',
    env: baseEnv,
    native: false,
    exec,
    exists: ubuntuX64,
  });
  assert.deepEqual(calls[0].args, [
    'env',
    '--target',
    'x86_64-unknown-linux-gnu.2.28',
    '--cmake',
    '--bindgen',
    '--json',
  ]);
  assert.equal(cross.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER, '/portable/cc');
  assert.equal(cross.LIBCLANG_PATH, '/usr/lib/llvm-19/lib');
  assert.equal(cross.CARGO_PORTABLE_GXX, 'g++');
  assert.equal(cross.PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu, '');
  assert.equal(cross.PKG_CONFIG_SYSROOT_DIR_x86_64_unknown_linux_gnu, '/cache/glibc-2.28');
  assert.equal(cross.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS, undefined);
  assert.equal(cross.RUSTC_WRAPPER, undefined);
  assert.equal(cross.RUSTC_WORKSPACE_WRAPPER, undefined);
  assert.equal(cross.PATH, ['/portable/bin', '/usr/bin', '/portable/tail'].join(delimiter));

  // Native Linux strips stub pkg-config overrides and puts glibc 2.28 sysroot ahead of host dirs.
  const native = cargoPortableEnv('x86_64-unknown-linux-gnu', {
    cwd: '/repo',
    env: baseEnv,
    native: true,
    exec,
    exists: ubuntuX64,
  });
  assert.equal(native.PKG_CONFIG_x86_64_unknown_linux_gnu, undefined);
  assert.equal(native.PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu, undefined);
  assert.equal(native.PKG_CONFIG_SYSROOT_DIR_x86_64_unknown_linux_gnu, undefined);
  assert.equal(
    native.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS,
    '-L native=/cache/glibc-2.28 -C link-arg=-L/usr/lib/x86_64-linux-gnu -C link-arg=-L/usr/lib -C link-arg=-Wl,--allow-shlib-undefined',
  );
  assert.equal(calls.length, 2, 'reuses PKG_CONFIG_SYSROOT_DIR without an extra sysroot call');

  // When caller pre-sets PKG_CONFIG_LIBDIR, env omits PKG_CONFIG_SYSROOT_DIR; fall back to sysroot.
  const fallbackCalls = [];
  const nativeFallback = cargoPortableEnv('aarch64-unknown-linux-gnu', {
    cwd: '/repo',
    env: { PATH: '/usr/bin', PKG_CONFIG_LIBDIR: '/custom/pkgconfig' },
    native: true,
    exec: (command, args) => {
      fallbackCalls.push(args);
      if (args[0] === 'env') {
        return JSON.stringify({
          env: { CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER: '/portable/aarch64/cc' },
          path_prepend: [],
          path_append: [],
        });
      }
      if (args[0] === 'sysroot') return '/cache/aarch64-glibc-2.28\n';
      throw new Error(`unexpected: ${command} ${args.join(' ')}`);
    },
    exists: (dir) => dir === '/usr/lib/aarch64-linux-gnu' || dir === '/usr/lib',
  });
  assert.deepEqual(fallbackCalls, [
    ['env', '--target', 'aarch64-unknown-linux-gnu.2.28', '--cmake', '--bindgen', '--json'],
    ['sysroot', '--target', 'aarch64-unknown-linux-gnu.2.28'],
  ]);
  assert.equal(nativeFallback.PKG_CONFIG_LIBDIR, '/custom/pkgconfig');
  assert.equal(
    nativeFallback.CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS,
    '-L native=/cache/aarch64-glibc-2.28 -C link-arg=-L/usr/lib/aarch64-linux-gnu -C link-arg=-L/usr/lib -C link-arg=-Wl,--allow-shlib-undefined',
  );
});

test('cargoPortableEnv configures Darwin cross-compilation with SDKROOT and omits Linux flags', () => {
  assert.equal(cargoPortableTargetSpec('aarch64-apple-darwin'), 'aarch64-apple-darwin.11.0');
  assert.throws(
    () =>
      cargoPortableEnv('aarch64-apple-darwin', {
        cwd: '/repo',
        env: { PATH: '/usr/bin' },
        exec: () => {
          throw new Error('should not invoke cargo-portable without SDKROOT');
        },
      }),
    /requires SDKROOT/u,
  );
  const calls = [];
  const darwinEnv = cargoPortableEnv('aarch64-apple-darwin', {
    cwd: '/repo',
    env: { PATH: '/usr/bin', SDKROOT: '/cache/MacOSX15.sdk' },
    native: false,
    exec: (command, args, options) => {
      calls.push({ command, args, sdkroot: options.env.SDKROOT });
      return JSON.stringify({
        env: {
          AR_aarch64_apple_darwin: '/portable/darwin/ar',
          CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER: '/portable/darwin/cc',
          CC_aarch64_apple_darwin: '/portable/darwin/cc',
          CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin: '/portable/darwin/toolchain.cmake',
          MACOSX_DEPLOYMENT_TARGET: '11.0',
        },
        path_prepend: [],
        path_append: [],
      });
    },
    exists: () => true,
  });
  assert.deepEqual(calls, [
    {
      command: 'cargo-portable',
      args: ['env', '--target', 'aarch64-apple-darwin.11.0', '--cmake', '--bindgen', '--json'],
      sdkroot: '/cache/MacOSX15.sdk',
    },
  ]);
  assert.equal(darwinEnv.SDKROOT, '/cache/MacOSX15.sdk');
  assert.equal(darwinEnv.CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER, '/portable/darwin/cc');
  assert.equal(darwinEnv.MACOSX_DEPLOYMENT_TARGET, '11.0');
  assert.equal(darwinEnv.CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS, undefined);
});

test('compileCli cross-compiles macOS from Linux via cargo-portable without staging Maka.app', async (t) => {
  const { portableCalls } = mockCodesign(t);
  const root = await mkdtemp(join(tmpdir(), 'maka-cross-darwin-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const outDir = join(root, 'target/aarch64-apple-darwin/dist');
  await mkdir(outDir, { recursive: true });
  const bins = ['maka', 'maka-desktop-shell', 'maka-host-shell', 'maka-python-worker'];
  for (const name of bins) await writeFile(join(outDir, name), name);
  const inputManifest = join(outDir, 'build/cli/out/product/bundle-inputs.json');
  await mkdir(dirname(inputManifest), { recursive: true });
  await writeFile(inputManifest, '[]');

  let invocation;
  t.mock.method(childProcess, 'spawn', (command, args, options) => {
    invocation = { command, args, options };
    const child = new EventEmitter();
    child.stdout = new PassThrough();
    queueMicrotask(() => {
      child.stdout.write(
        JSON.stringify({
          reason: 'build-script-executed',
          package_id: 'cli-pkg',
          out_dir: join(outDir, 'build/cli/out'),
        }) + '\n',
      );
      for (const name of bins) {
        child.stdout.write(
          JSON.stringify({
            reason: 'compiler-artifact',
            package_id: name === 'maka' ? 'cli-pkg' : name,
            target: { name, kind: ['bin'] },
            executable: join(outDir, name),
          }) + '\n',
        );
      }
      child.stdout.end();
      child.emit('exit', 0, null);
    });
    return child;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  const { binary } = await buildCli({
    profile: 'dist',
    target: 'aarch64-apple-darwin',
    repositoryRoot: root,
    platform: 'linux',
    arch: 'arm64',
    env: { PATH: '/usr/bin', SDKROOT: '/cache/MacOSX15.sdk' },
  });
  assert.equal(binary, join(outDir, 'maka'));
  assert.equal(
    invocation.options.env.CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER,
    '/portable/aarch64-apple-darwin.11.0/cc',
  );
  assert.equal(invocation.options.env.SDKROOT, '/cache/MacOSX15.sdk');
  assert.deepEqual(
    portableCalls.map((call) => call.args),
    [
      ['env', '--target', 'aarch64-apple-darwin.11.0', '--cmake', '--bindgen', '--json'],
      ['audit', '--target', 'aarch64-apple-darwin.11.0', ...bins.map((name) => join(outDir, name))],
    ],
  );
  await assert.rejects(lstat(join(outDir, 'Maka.app')), { code: 'ENOENT' });
});

test('cargoPortableEnv configures Windows MSVC cross-compilation with clang-cl and lld-link', () => {
  assert.equal(cargoPortableTargetSpec('x86_64-pc-windows-msvc'), 'x86_64-pc-windows-msvc');
  const calls = [];
  const winEnv = cargoPortableEnv('x86_64-pc-windows-msvc', {
    cwd: '/repo',
    env: {
      PATH: '/usr/bin',
      CARGO_PORTABLE_MSVC_SDK: '/cache/msvc-sdk',
      RC: '/usr/bin/llvm-rc',
    },
    native: false,
    exec: (command, args, options) => {
      calls.push({ command, args, msvcSdk: options.env.CARGO_PORTABLE_MSVC_SDK });
      return JSON.stringify({
        env: {
          AR_x86_64_pc_windows_msvc: '/portable/msvc/llvm-lib',
          CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER: '/portable/msvc/lld-link',
          CC_x86_64_pc_windows_msvc: '/portable/msvc/clang-cl',
          CXX_x86_64_pc_windows_msvc: '/portable/msvc/clang-cl',
          CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc: '/portable/msvc/toolchain.cmake',
        },
        path_prepend: ['/portable/msvc/bin'],
        path_append: [],
      });
    },
    exists: () => true,
  });
  assert.deepEqual(calls, [
    {
      command: 'cargo-portable',
      args: ['env', '--target', 'x86_64-pc-windows-msvc', '--cmake', '--bindgen', '--json'],
      msvcSdk: '/cache/msvc-sdk',
    },
  ]);
  assert.equal(winEnv.CARGO_PORTABLE_MSVC_SDK, '/cache/msvc-sdk');
  assert.equal(winEnv.CC_x86_64_pc_windows_msvc, '/portable/msvc/clang-cl');
  assert.equal(winEnv.CXX_x86_64_pc_windows_msvc, '/portable/msvc/clang-cl');
  assert.equal(winEnv.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER, '/portable/msvc/lld-link');
  assert.equal(winEnv.RC, '/usr/bin/llvm-rc');
  assert.ok(winEnv.PATH.startsWith(`/portable/msvc/bin${delimiter}`));
  assert.equal(winEnv.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS, undefined);
});

test('compileCli cross-compiles Windows x64 from Linux via cargo-portable with maka-service', async (t) => {
  const { portableCalls } = mockCodesign(t);
  const root = await mkdtemp(join(tmpdir(), 'maka-cross-win32-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const outDir = join(root, 'target/x86_64-pc-windows-msvc/dist');
  await mkdir(outDir, { recursive: true });
  const bins = [
    ['maka', 'maka.exe'],
    ['maka-desktop-shell', 'maka-desktop-shell.exe'],
    ['maka-python-worker', 'maka-python-worker.exe'],
    ['maka-service', 'maka-service.exe'],
  ];
  for (const [, file] of bins) await writeFile(join(outDir, file), file);
  const inputManifest = join(outDir, 'build/cli/out/product/bundle-inputs.json');
  await mkdir(dirname(inputManifest), { recursive: true });
  await writeFile(inputManifest, '[]');

  let invocation;
  t.mock.method(childProcess, 'spawn', (command, args, options) => {
    invocation = { command, args, options };
    const child = new EventEmitter();
    child.stdout = new PassThrough();
    queueMicrotask(() => {
      child.stdout.write(
        JSON.stringify({
          reason: 'build-script-executed',
          package_id: 'cli-pkg',
          out_dir: join(outDir, 'build/cli/out'),
        }) + '\n',
      );
      for (const [name, file] of bins) {
        child.stdout.write(
          JSON.stringify({
            reason: 'compiler-artifact',
            package_id: name === 'maka' || name === 'maka-service' ? 'cli-pkg' : name,
            target: { name, kind: ['bin'] },
            executable: join(outDir, file),
          }) + '\n',
        );
      }
      child.stdout.end();
      child.emit('exit', 0, null);
    });
    return child;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  const { binary } = await buildCli({
    profile: 'dist',
    target: 'x86_64-pc-windows-msvc',
    repositoryRoot: root,
    platform: 'linux',
    arch: 'arm64',
    env: { PATH: '/usr/bin', CARGO_PORTABLE_MSVC_SDK: '/cache/msvc-sdk' },
  });
  assert.equal(binary, join(outDir, 'maka.exe'));
  assert.ok(invocation.args.includes('maka-service'));
  assert.equal(
    invocation.options.env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER,
    '/portable/x86_64-pc-windows-msvc/cc',
  );
  assert.equal(invocation.options.env.CARGO_PORTABLE_MSVC_SDK, '/cache/msvc-sdk');
  assert.deepEqual(
    portableCalls.map((call) => call.args),
    [
      ['env', '--target', 'x86_64-pc-windows-msvc', '--cmake', '--bindgen', '--json'],
      [
        'audit',
        '--target',
        'x86_64-pc-windows-msvc',
        ...bins.map(([, file]) => join(outDir, file)),
      ],
    ],
  );
});

test('hardened desktop signing grants audio input and camera only to the desktop shell', {
  skip: process.platform !== 'darwin',
}, async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-microphone-signature-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await repository(root);
  const names = ['maka-desktop-shell', 'maka-host-shell', 'maka', 'maka-python-worker'];
  const binary = await readFile('/usr/bin/true');
  for (const name of names) await writeFile(join(root, name), binary);
  const destination = join(root, 'Maka.app');
  const identity = 'Developer ID Application: Test';
  const execute = childProcess.execFileSync;
  const previous = process.env.MAKA_CODESIGN_IDENTITY;
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (previous === undefined) delete process.env.MAKA_CODESIGN_IDENTITY;
    else process.env.MAKA_CODESIGN_IDENTITY = previous;
  });
  // Exercise release signing with a real Mach-O and no signing key or timestamp service.
  t.mock.method(childProcess, 'execFileSync', (command, args, options) => {
    if (command === '/usr/bin/codesign' && args.includes(identity)) {
      assert.ok(args.includes('runtime') && args.includes('--timestamp'));
      args = args.map((arg) =>
        arg === identity ? '-' : arg === '--timestamp' ? '--timestamp=none' : arg,
      );
    }
    return execute(command, args, options);
  });
  syncBuiltinESMExports();
  process.env.MAKA_CODESIGN_IDENTITY = identity;
  const executables = names.slice(2).map((name) => join(root, name));
  await stageDesktopBundle(root, join(root, names[0]), destination, [], { executables });
  const macos = join(destination, 'Contents/MacOS');
  const rights = (path) => {
    const input = execute('/usr/bin/codesign', ['-d', '--entitlements', '-', '--xml', path], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return input.length
      ? JSON.parse(execute('/usr/bin/plutil', ['-convert', 'json', '-o', '-', '-'], { input }))
      : {};
  };
  const jit = 'com.apple.security.cs.allow-jit';
  const audio = 'com.apple.security.device.audio-input';
  const camera = 'com.apple.security.device.camera';
  assert.deepEqual(rights(join(macos, names[0])), { [jit]: true, [audio]: true, [camera]: true });
  assert.deepEqual(rights(join(macos, 'maka')), { [jit]: true });
  assert.deepEqual(rights(join(macos, 'maka-python-worker')), {});
  assert.deepEqual(
    rights(join(destination, 'Contents/Helpers/Maka Host.app/Contents/MacOS/maka-host-shell')),
    {},
  );
});
