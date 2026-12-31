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
import { execFileSync } from 'node:child_process';
import { cpSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, matchesGlob } from 'node:path';
import test from 'node:test';
import { parse } from 'yaml';
import { npmSpawnOptions } from '../npm-spawn.mjs';
import {
  artifactNames,
  buildAndPackageNightly,
  compileDistributionBinaries,
  createMacDmg,
  distributionBinaries,
  macDmgSizeMiB,
  packageNightly,
  packagePrebuiltDistribution,
  v8FeaturesSuffix,
  packNightlyNpmLaunchers,
  packNightlyNpmPlatform,
  publishNightlyNpm,
  releaseBuildEnv,
  renderInnoSetupScript,
  renderInstallScript,
  signMacReleaseArtifacts,
  tarballIntegrity,
  windowsTarExecutable,
} from './package-nightly.mjs';

test('Linux release jobs publish disjoint archives and unblock compatibility on x64 desktop alone', async (t) => {
  const github = async (path) =>
    parse(await readFile(new URL('../../.github/' + path, import.meta.url), 'utf8'));
  const { jobs } = await github('workflows/build-release-artifacts.yml');
  const gate = jobs['compat-gate'];
  const [desktop] = gate.needs;
  assert.equal(gate.needs.length, 1);
  const action = './.github/actions/build-distribution-target';
  const inputs = (job) => job.steps.find((step) => step.uses === action).with;
  assert.equal(inputs(jobs[desktop]).target, 'linux-x64-gnu');
  assert.equal(inputs(jobs[desktop]).variant, 'desktop');
  assert.equal(jobs[desktop].needs, undefined);
  assert.equal(jobs.build.needs, undefined);
  const arm = jobs['build-linux-arm64'];
  assert.deepEqual(arm.needs, ['v8-linux-arm64']);
  assert.equal(inputs(arm).save_v8_cache, 'false');
  assert.equal(inputs(jobs.build).target, '${{ matrix.target }}');
  for (const job of [jobs.build, arm]) assert.equal(inputs(job).variant, '${{ matrix.variant }}');
  const builds = [
    inputs(jobs[desktop]),
    ...jobs.build.strategy.matrix.include,
    ...arm.strategy.matrix.variant.map((variant) => ({ target: inputs(arm).target, variant })),
  ];
  const macBuild = jobs['build-macos-arm64'];
  const macPackage = jobs['package-macos-arm64'];
  assert.equal(macBuild['runs-on'], 'ubuntu-26.04-arm');
  assert.deepEqual(macBuild.needs, ['v8-darwin-arm64', 'v8-linux-arm64']);
  assert.ok(
    macBuild.steps.some((step) => step.with?.name === 'v8-linux-arm64-staged'),
    'build-macos-arm64 should stage host Linux ARM64 V8 when unpinned',
  );
  const swapStep = macBuild.steps.find((step) => step.name === 'Configure swap space for LTO');
  assert.ok(swapStep && !swapStep.run.includes('/usr/share/swift'));
  assert.ok(
    !swapStep.run.includes('/swapfile') && swapStep.run.includes('/maka-lto-swapfile'),
    'swap step must use a dedicated swapfile path rather than colliding with runner /swapfile',
  );
  assert.equal(macBuild.env.CARGO_PROFILE_DIST_LTO, undefined);
  assert.equal(macBuild.env.CARGO_PROFILE_DIST_CODEGEN_UNITS, undefined);
  assert.ok(
    macBuild.steps.some((step) => step.uses === './.github/actions/install-cargo-portable'),
    'build-macos-arm64 should reuse install-cargo-portable action',
  );
  const forgeStep = macBuild.steps.find((step) => step.uses === './.github/actions/setup-forge');
  assert.ok(forgeStep, 'build-macos-arm64 must use setup-forge for macOS cross-compilation');
  assert.equal(forgeStep.with?.targets, 'aarch64-apple-darwin,wasm32-unknown-unknown');
  assert.equal(macPackage['runs-on'], 'macos-latest');
  assert.deepEqual(macPackage.needs, ['build-macos-arm64']);
  assert.equal(
    macPackage.if,
    "${{ !cancelled() && needs.build-macos-arm64.result == 'success' }}",
    'package-macos-arm64 must explicitly guard on build-macos-arm64 so skipped v8 ancestors never skip packaging',
  );
  const macPkgStep = macPackage.steps.find((step) => step.id === 'package');
  const macPkgUpload = macPackage.steps.find((step) => step.with?.path === 'dist-out/*');
  assert.equal(macPkgUpload.with.name, '${{ inputs.channel }}-pkg-darwin-arm64');

  assert.ok(
    !jobs.build.strategy.matrix.include.some((entry) => entry.target === 'win32-x64'),
    'win32-x64 must be built via cross-compile jobs rather than the generic build matrix',
  );
  const winBuild = jobs['build-windows-x64'];
  const winPackage = jobs['package-windows-x64'];
  assert.equal(winBuild['runs-on'], 'ubuntu-26.04-arm');
  assert.deepEqual(winBuild.needs, ['v8-win32-x64', 'v8-linux-arm64']);
  assert.equal(winBuild.env.FORGE_EXPERIMENTAL_WINDOWS, '1');
  assert.equal(winBuild.env.FORGE_NO_LLVM_FALLBACK, undefined);
  assert.ok(
    winBuild.steps.some((step) => step.with?.name === 'v8-linux-arm64-staged'),
    'build-windows-x64 should stage host Linux ARM64 V8 when unpinned',
  );
  const winSwapStep = winBuild.steps.find((step) => step.name === 'Configure swap space for LTO');
  assert.ok(
    winSwapStep &&
      !winSwapStep.run.includes('/swapfile') &&
      winSwapStep.run.includes('/maka-lto-swapfile'),
    'Windows cross-compile swap step must use /maka-lto-swapfile rather than runner /swapfile',
  );
  assert.ok(
    winBuild.steps.some((step) => step.uses === './.github/actions/install-cargo-portable'),
    'build-windows-x64 should reuse install-cargo-portable action',
  );
  const winForgeStep = winBuild.steps.find((step) => step.uses === './.github/actions/setup-forge');
  assert.ok(winForgeStep, 'build-windows-x64 must use setup-forge');
  assert.equal(winForgeStep.with?.targets, 'x86_64-pc-windows-msvc,wasm32-unknown-unknown');
  const winDepsStep = winBuild.steps.find(
    (step) => step.name === 'Install Linux host and Windows cross-compile dependencies',
  );
  assert.ok(
    winDepsStep && winDepsStep.run.includes('llvm') && winDepsStep.run.includes('nasm'),
    'build-windows-x64 must install llvm (llvm-rc) and nasm (aws-lc-sys)',
  );
  const winSdkStep = winBuild.steps.find((step) => step.name === 'Fetch Windows MSVC SDK');
  assert.ok(
    winSdkStep && winSdkStep.run.includes('fetch-msvc-sdk --accept-license --arch x86_64'),
    'build-windows-x64 must fetch the x86_64 MSVC SDK via cargo-portable',
  );
  assert.equal(winPackage['runs-on'], 'windows-latest');
  assert.deepEqual(winPackage.needs, ['build-windows-x64']);
  assert.equal(
    winPackage.if,
    "${{ !cancelled() && needs.build-windows-x64.result == 'success' }}",
    'package-windows-x64 must explicitly guard on build-windows-x64 so skipped v8 ancestors never skip packaging',
  );
  assert.ok(
    !winPackage.steps.some((step) => step.uses === './.github/actions/setup-forge'),
    'package-windows-x64 must not install Forge or compile Rust',
  );
  const winPkgStep = winPackage.steps.find((step) => step.id === 'package');
  const winPkgUpload = winPackage.steps.find((step) => step.with?.path === 'dist-out/*');
  assert.equal(winPkgUpload.with.name, '${{ inputs.channel }}-pkg-win32-x64');

  const { runs } = await github('actions/build-distribution-target/action.yml');
  assert.ok(
    runs.steps.some((step) => step.uses === './.github/actions/install-cargo-portable'),
    'build-distribution-target should reuse install-cargo-portable action',
  );
  const build = runs.steps.find((step) => step.id === 'build');
  assert.doesNotMatch(build.run, /CARGO_PROFILE_DIST_LTO=off|FORGE_LTO=0/u);
  assert.equal(build.env.VARIANT, '${{ inputs.variant }}');
  assert.equal(
    runs.steps.find((step) => step.with?.path === 'dist-out/*').with.name,
    '${{ steps.build.outputs.artifact }}',
  );
  const dir = await mkdtemp(join(tmpdir(), 'maka-distribution-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  for (const channel of ['nightly', 'release']) {
    const caller = await github('workflows/' + channel + '.yml');
    const collector = Object.values(caller.jobs)
      .flatMap((job) => job.steps ?? [])
      .find((step) => step.with?.path === 'dist' && step.with.pattern);
    assert.equal(collector.with['merge-multiple'], true);
    const artifacts = [];
    const packNpm = channel === 'nightly';
    for (const { target, variant } of builds) {
      const output = join(dir, channel + '-' + target + '-' + variant);
      const stdout = execFileSync(
        'bash',
        ['-ec', 'node() { printf "%s\\n" "$@"; }\n' + build.run],
        {
          encoding: 'utf8',
          env: {
            PATH: process.env.PATH,
            GITHUB_OUTPUT: output,
            RELEASE_CHANNEL: channel,
            RELEASE_TARGET: target,
            RELEASE_VERSION: '1.2.3',
            VARIANT: variant,
            PACK_NPM: String(packNpm),
          },
        },
      );
      const args = stdout.trim().split('\n');
      const name = (await readFile(output, 'utf8')).match(/^artifact=(.+)$/mu)[1];
      assert.ok(matchesGlob(name, collector.with.pattern), name);
      assert.equal(args[args.indexOf('--target') + 1], target);
      assert.equal(args[args.indexOf('--variant') + 1], variant);
      assert.equal(args.includes('--npm-output'), packNpm && variant === 'desktop');
      assert.equal(args.includes('--v8-output'), variant === 'desktop');
      artifacts.push(name);
    }
    const macStdout = execFileSync(
      'bash',
      ['-ec', 'node() { printf "%s\\n" "$@"; }\n' + macPkgStep.run],
      {
        encoding: 'utf8',
        env: {
          PATH: process.env.PATH,
          RELEASE_CHANNEL: channel,
          RELEASE_VERSION: '1.2.3',
          PACK_NPM: String(packNpm),
        },
      },
    );
    const macArgs = macStdout.trim().split('\n');
    assert.equal(macArgs[1], 'package');
    assert.equal(macArgs[macArgs.indexOf('--target') + 1], 'darwin-arm64');
    assert.equal(macArgs[macArgs.indexOf('--prebuilt-dir') + 1], 'macos-bins');
    assert.equal(macArgs.includes('--npm-output'), packNpm);
    const macArtifact = macPkgUpload.with.name.replace('${{ inputs.channel }}', channel);
    assert.ok(matchesGlob(macArtifact, collector.with.pattern), macArtifact);
    artifacts.push(macArtifact);

    const winStdout = execFileSync(
      'bash',
      ['-ec', 'node() { printf "%s\\n" "$@"; }\n' + winPkgStep.run],
      {
        encoding: 'utf8',
        env: {
          PATH: process.env.PATH,
          RELEASE_CHANNEL: channel,
          RELEASE_VERSION: '1.2.3',
          PACK_NPM: String(packNpm),
        },
      },
    );
    const winArgs = winStdout.trim().split('\n');
    assert.equal(winArgs[1], 'package');
    assert.equal(winArgs[winArgs.indexOf('--target') + 1], 'win32-x64');
    assert.equal(winArgs[winArgs.indexOf('--prebuilt-dir') + 1], 'win-bins');
    assert.equal(winArgs.includes('--npm-output'), packNpm);
    const winArtifact = winPkgUpload.with.name.replace('${{ inputs.channel }}', channel);
    assert.ok(matchesGlob(winArtifact, collector.with.pattern), winArtifact);
    artifacts.push(winArtifact);

    const download = gate.steps.find((step) => step.with?.path === 'compat-pkg');
    assert.equal(artifacts[0], download.with.name.replace('${{ inputs.channel }}', channel));
    assert.deepEqual(
      artifacts.sort(),
      [
        'darwin-arm64',
        'linux-arm64-gnu',
        'linux-arm64-gnu-headless',
        'linux-x64-gnu',
        'linux-x64-gnu-headless',
        'win32-x64',
      ].map((suffix) => channel + '-pkg-' + suffix),
    );
  }
});

test('packagePrebuiltDistribution validates staged binaries, restores executable bits, and delegates packaging', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-prebuilt-dist-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const prebuiltDir = join(root, 'bins');
  await mkdir(prebuiltDir, { recursive: true });
  await assert.rejects(
    packagePrebuiltDistribution({
      target: 'darwin-arm64',
      version: '1.2.3',
      channel: 'release',
      prebuiltDir,
      output: join(root, 'out'),
    }),
    /Missing prebuilt distribution file/u,
  );
  for (const name of distributionBinaries('darwin-arm64')) {
    const file = join(prebuiltDir, name);
    await writeFile(file, 'bin:' + name);
    await chmod(file, 0o644);
  }
  await writeFile(join(prebuiltDir, 'THIRD_PARTY_NOTICES.txt'), 'notices');

  const calls = [];
  const result = await packagePrebuiltDistribution({
    target: 'darwin-arm64',
    version: '1.2.3',
    channel: 'release',
    prebuiltDir,
    output: join(root, 'out'),
    npmOutput: join(root, 'npm-out'),
    packageFn: async (opts) => {
      calls.push({ kind: 'package', opts });
      return ['Maka-1.2.3-macos-arm64.dmg', 'Maka-1.2.3-macos-arm64.tar.gz'];
    },
    packNpmFn: async (opts) => {
      calls.push({ kind: 'npm', opts });
      return { name: '@maka-agent/cli-darwin-arm64' };
    },
  });
  assert.equal(result.produced.length, 2);
  assert.equal(result.npmPackage.name, '@maka-agent/cli-darwin-arm64');
  assert.equal(calls.length, 2);
  assert.equal(calls[0].opts.binary, join(prebuiltDir, 'maka'));
  assert.equal(calls[0].opts.notices, join(prebuiltDir, 'THIRD_PARTY_NOTICES.txt'));
  assert.equal(calls[0].opts.smoke, true);
  if (process.platform !== 'win32') {
    for (const name of distributionBinaries('darwin-arm64')) {
      assert.equal((await stat(join(prebuiltDir, name))).mode & 0o777, 0o755);
    }
  }
});

test('compileDistributionBinaries stages a dual-target RUSTY_V8_MIRROR for cross-compilation without global V8 overrides', async (t) => {
  assert.equal(v8FeaturesSuffix(['simdutf', 'use_custom_libcxx']), '_simdutf');
  assert.equal(
    v8FeaturesSuffix(['simdutf', 'v8_enable_sandbox', 'v8_enable_pointer_compression']),
    '_ptrcomp_sandbox_simdutf',
  );
  const root = await mkdtemp(join(tmpdir(), 'maka-cross-v8-mirror-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const cacheDir = join(root, 'v8-cache');
  const outDir = join(root, 'bins-out');
  const compiledDir = join(root, 'target-dist');
  await mkdir(cacheDir, { recursive: true });
  await mkdir(compiledDir, { recursive: true });
  for (const name of distributionBinaries('darwin-arm64')) {
    await writeFile(join(compiledDir, name), 'macho:' + name);
  }
  const fakeV8 = {};
  for (const triple of ['aarch64-apple-darwin', 'aarch64-unknown-linux-gnu']) {
    const dir = join(cacheDir, triple);
    await mkdir(dir, { recursive: true });
    const archive = join(dir, 'librusty_v8.a');
    const binding = join(dir, 'src_binding.rs');
    await writeFile(archive, 'archive-for-' + triple);
    await writeFile(binding, 'binding-for-' + triple);
    fakeV8[triple] = {
      environment: {
        RUSTY_V8_ARCHIVE: archive,
        RUSTY_V8_SRC_BINDING_PATH: binding,
      },
      notices: 'notices-for-' + triple,
    };
  }
  const builtTargets = [];
  let noticedText = null;
  let capturedMirror = null;
  let capturedEnv = null;

  const result = await compileDistributionBinaries({
    target: 'darwin-arm64',
    version: '1.2.3',
    channel: 'release',
    output: outDir,
    repositoryRoot: root,
    hostTarget: 'aarch64-unknown-linux-gnu',
    baseEnv: {
      PATH: '/usr/bin',
      RUSTY_V8_ARCHIVE: '/stale/override.a',
      RUSTY_V8_SRC_BINDING_PATH: '/stale/override.rs',
    },
    loadMetadata: async () => ({
      packages: [{ id: 'v8-id', name: 'v8', version: '150.4.0' }],
      resolve: {
        nodes: [{ id: 'v8-id', features: ['default', 'simdutf', 'use_custom_libcxx'] }],
      },
    }),
    buildV8Fn: async ({ target }) => {
      builtTargets.push(target);
      return fakeV8[target];
    },
    assembleNoticesFn: async (_repo, text, dest) => {
      noticedText = text;
      await writeFile(dest, text);
    },
    buildCliFn: async ({ env }) => {
      capturedEnv = env;
      capturedMirror = env.RUSTY_V8_MIRROR;
      assert.ok(capturedMirror);
      assert.equal(env.RUSTY_V8_ARCHIVE, undefined);
      assert.equal(env.RUSTY_V8_SRC_BINDING_PATH, undefined);
      for (const triple of ['aarch64-apple-darwin', 'aarch64-unknown-linux-gnu']) {
        assert.equal(
          await readFile(
            join(capturedMirror, `v150.4.0/librusty_v8_simdutf_release_${triple}.a.gz`),
            'utf8',
          ),
          'archive-for-' + triple,
        );
        assert.equal(
          await readFile(
            join(capturedMirror, `v150.4.0/src_binding_simdutf_release_${triple}.rs`),
            'utf8',
          ),
          'binding-for-' + triple,
        );
      }
      return { binary: join(compiledDir, 'maka') };
    },
  });

  assert.deepEqual(builtTargets, ['aarch64-apple-darwin', 'aarch64-unknown-linux-gnu']);
  assert.equal(noticedText, 'notices-for-aarch64-apple-darwin');
  assert.equal(capturedEnv.MAKA_UPDATE_CHANNEL, 'release');
  assert.equal(result.binaries.length, 4);
  await assert.rejects(stat(capturedMirror), { code: 'ENOENT' });
});

test('compileDistributionBinaries stages Windows .lib.gz and Linux host .a.gz for win32-x64 cross-compilation', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-cross-win-v8-mirror-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const cacheDir = join(root, 'v8-cache');
  const outDir = join(root, 'bins-out');
  const compiledDir = join(root, 'target-dist');
  await mkdir(cacheDir, { recursive: true });
  await mkdir(compiledDir, { recursive: true });
  for (const name of distributionBinaries('win32-x64')) {
    await writeFile(join(compiledDir, name), 'pe:' + name);
  }
  const fakeV8 = {};
  for (const triple of ['x86_64-pc-windows-msvc', 'aarch64-unknown-linux-gnu']) {
    const dir = join(cacheDir, triple);
    await mkdir(dir, { recursive: true });
    const archive = join(dir, triple.includes('windows') ? 'rusty_v8.lib' : 'librusty_v8.a');
    const binding = join(dir, 'src_binding.rs');
    await writeFile(archive, 'archive-for-' + triple);
    await writeFile(binding, 'binding-for-' + triple);
    fakeV8[triple] = {
      environment: {
        RUSTY_V8_ARCHIVE: archive,
        RUSTY_V8_SRC_BINDING_PATH: binding,
      },
      notices: 'notices-for-' + triple,
    };
  }
  let capturedMirror = null;
  const result = await compileDistributionBinaries({
    target: 'win32-x64',
    version: '1.2.3',
    channel: 'nightly',
    output: outDir,
    repositoryRoot: root,
    hostTarget: 'aarch64-unknown-linux-gnu',
    baseEnv: { PATH: '/usr/bin' },
    loadMetadata: async () => ({
      packages: [{ id: 'v8-id', name: 'v8', version: '150.4.0' }],
      resolve: {
        nodes: [{ id: 'v8-id', features: ['default', 'simdutf', 'use_custom_libcxx'] }],
      },
    }),
    buildV8Fn: async ({ target }) => fakeV8[target],
    assembleNoticesFn: async (_repo, text, dest) => {
      await writeFile(dest, text);
    },
    buildCliFn: async ({ env }) => {
      capturedMirror = env.RUSTY_V8_MIRROR;
      assert.ok(capturedMirror);
      assert.equal(env.RUSTY_V8_ARCHIVE, undefined);
      assert.equal(
        await readFile(
          join(capturedMirror, 'v150.4.0/rusty_v8_simdutf_release_x86_64-pc-windows-msvc.lib.gz'),
          'utf8',
        ),
        'archive-for-x86_64-pc-windows-msvc',
      );
      assert.equal(
        await readFile(
          join(
            capturedMirror,
            'v150.4.0/librusty_v8_simdutf_release_aarch64-unknown-linux-gnu.a.gz',
          ),
          'utf8',
        ),
        'archive-for-aarch64-unknown-linux-gnu',
      );
      return { binary: join(compiledDir, 'maka.exe') };
    },
  });

  assert.deepEqual(
    result.binaries.map((p) => basename(p)),
    ['maka.exe', 'maka-desktop-shell.exe', 'maka-python-worker.exe', 'maka-service.exe'],
  );
  await assert.rejects(stat(capturedMirror), { code: 'ENOENT' });
});

test('headless only accepts a Linux archive destination', async () => {
  const options = { target: 'linux-x64-gnu', variant: 'headless', version: '1.2.3' };
  for (const extra of [{ target: 'win32-x64' }, { npmOutput: 'npm-out' }, { v8Output: 'v8-out' }]) {
    await assert.rejects(
      buildAndPackageNightly({ ...options, ...extra }),
      /only produce a Linux runtime archive/,
    );
  }
  await assert.rejects(
    buildAndPackageNightly({ ...options, variant: 'typo' }),
    /Unsupported distribution variant/,
  );
});

test('packageNightly packages linux-arm64-gnu with install.sh and all legal files', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-pkg-linux-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binDir = join(root, 'bin');
  const outDir = join(root, 'out');
  await mkdir(binDir, { recursive: true });
  for (const name of ['maka', 'maka-desktop-shell', 'maka-python-worker']) {
    await writeFile(join(binDir, name), '#!/bin/sh\necho ' + name + '\n');
    await chmod(join(binDir, name), 0o755);
  }
  const notices = join(root, 'THIRD_PARTY_NOTICES.txt');
  await writeFile(notices, 'Third-party notices');

  const produced = await packageNightly({
    target: 'linux-arm64-gnu',
    version: '0.2.0-nightly.20261121.1',
    binary: join(binDir, 'maka'),
    notices,
    output: outDir,
  });
  assert.equal(produced.length, 2);
  assert.match(produced[1], /THIRD_PARTY_NOTICES-linux-arm64-gnu\.txt$/);
  const listing = execFileSync('tar', ['-tzf', produced[0]], { encoding: 'utf8' });
  assert.match(listing, /^maka\/maka$/m);
  assert.match(listing, /^maka\/maka-desktop-shell$/m);
  assert.match(listing, /^maka\/maka-python-worker$/m);
  assert.match(listing, /^maka\/install\.sh$/m);
  assert.match(listing, /^maka\/DISCLAIMER$/m);
  assert.match(listing, /^maka\/THIRD_PARTY_NOTICES\.txt$/m);
});

test('renderInnoSetupScript configures per-user install and user PATH without elevation', () => {
  const script = renderInnoSetupScript({
    sourceDir: 'C:\\build\\Maka',
    outputDir: 'C:\\out',
    setupBaseName: 'Maka-nightly-windows-x64-setup',
    version: '0.2.0-nightly.20261121.7',
    iconPath: 'C:\\build\\maka.ico',
    wizardSmallImagePath: 'C:\\build\\logo.png',
  });
  assert.match(script, /PrivilegesRequired=lowest/);
  assert.match(script, /DefaultDirName=\{localappdata\}\\Programs\\Maka/);
  assert.match(script, /UninstallFilesDir=\{localappdata\}\\Programs\\Maka-Uninstall/);
  assert.match(script, /WizardStyle=modern dynamic/);
  assert.match(script, /WizardSmallImageFile=C:\\build\\logo\.png/);
  assert.match(script, /WizardSmallImageFileDynamicDark=C:\\build\\logo\.png/);
  assert.match(script, /WizardSmallImageBackColor=clNone/);
  assert.match(script, /WizardSmallImageBackColorDynamicDark=clNone/);
  assert.match(script, /AppUserModelID: "org\.apache\.maka\.desktop"/);
  assert.match(script, /InitializeWizard\(\)/);
  assert.match(script, /WizardForm\.TasksList\.Offset/);
  assert.match(script, /WizardForm\.RunList\.Offset/);
  assert.match(script, /AddDirToUserPath/);
});

test('packageNightly packages self-contained Maka.app tar.gz on macOS', {
  skip: process.platform !== 'darwin',
}, async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-pkg-mac-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binDir = join(root, 'bin');
  const outDir = join(root, 'out');
  await mkdir(binDir, { recursive: true });
  for (const name of ['maka', 'maka-desktop-shell', 'maka-host-shell', 'maka-python-worker']) {
    await writeFile(join(binDir, name), '#!/bin/sh\necho ' + name + '\n');
    await chmod(join(binDir, name), 0o755);
  }
  const notices = join(root, 'THIRD_PARTY_NOTICES.txt');
  await writeFile(notices, 'Third-party notices');

  const produced = await packageNightly({
    target: 'darwin-arm64',
    version: '0.2.0-nightly.20261121.1',
    binary: join(binDir, 'maka'),
    notices,
    output: outDir,
    skipDmg: true,
  });
  assert.equal(produced.length, 2);
  assert.match(produced[1], /THIRD_PARTY_NOTICES-darwin-arm64\.txt$/);
  const listing = execFileSync('/usr/bin/tar', ['-tzf', produced[0]], { encoding: 'utf8' });
  assert.match(listing, /Maka\.app\/Contents\/MacOS\/maka-desktop-shell/);
  assert.match(listing, /Maka\.app\/Contents\/MacOS\/maka$/m);
  assert.match(listing, /Maka\.app\/Contents\/MacOS\/maka-python-worker/);
  assert.match(listing, /Maka\.app\/Contents\/Helpers\/Maka Host\.app\//);
  assert.match(
    listing,
    /Maka\.app\/Contents\/Helpers\/Maka Host\.app\/Contents\/Resources\/Maka\.icns/,
  );
  assert.match(listing, /Maka\.app\/Contents\/Resources\/THIRD_PARTY_NOTICES\.txt/);
});

test('maka-agent alias and @maka-agent/cli both invoke the native platform binary offline', {
  skip: process.platform === 'win32',
}, async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'maka-npm-alias-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binDir = join(root, 'bin');
  const npmDir = join(root, 'npm');
  const installDir = join(root, 'install');
  await mkdir(binDir, { recursive: true });
  await mkdir(installDir, { recursive: true });
  const target =
    process.platform + '-' + process.arch + (process.platform === 'linux' ? '-gnu' : '');
  const version = '0.2.0-nightly.20261121.9';

  await writeFile(join(binDir, 'maka'), '#!/bin/sh\necho "maka-native:$*"\n');
  await chmod(join(binDir, 'maka'), 0o755);
  for (const name of ['maka-desktop-shell', 'maka-host-shell', 'maka-python-worker']) {
    await writeFile(join(binDir, name), '#!/bin/sh\necho ' + name + '\n');
    await chmod(join(binDir, name), 0o755);
  }
  const notices = join(root, 'THIRD_PARTY_NOTICES.txt');
  await writeFile(notices, 'Third-party notices');

  const nativePkg = await packNightlyNpmPlatform({
    target,
    version,
    binary: join(binDir, 'maka'),
    notices,
    output: npmDir,
  });
  const [cliPkg, aliasPkg] = await packNightlyNpmLaunchers({
    version,
    output: npmDir,
    targets: [target],
  });

  // Install maka-agent (alias) + @maka-agent/cli + native platform tarball offline.
  await writeFile(join(installDir, 'package.json'), JSON.stringify({ private: true }));
  execFileSync(
    'npm',
    [
      'install',
      '--offline',
      '--no-audit',
      '--no-fund',
      '--ignore-scripts',
      nativePkg.archive,
      cliPkg.archive,
      aliasPkg.archive,
    ],
    npmSpawnOptions({ cwd: installDir, stdio: 'pipe' }),
  );
  const output = execFileSync(
    process.execPath,
    [join(installDir, 'node_modules/maka-agent/bin/maka.mjs'), '--hello', 'world'],
    { encoding: 'utf8' },
  );
  assert.equal(output.trim(), 'maka-native:--hello world');
});

test('windowsTarExecutable resolves built-in System32 bsdtar rather than PATH tar', () => {
  assert.equal(
    windowsTarExecutable({ SystemRoot: 'D:\\Windows' }),
    'D:\\Windows\\System32\\tar.exe',
  );
  assert.equal(windowsTarExecutable({ SYSTEMROOT: 'C:\\WINNT' }), 'C:\\WINNT\\System32\\tar.exe');
  assert.equal(windowsTarExecutable({}), 'C:\\Windows\\System32\\tar.exe');
});

test('release channel uses versioned archive names and rejects prerelease versions', async (t) => {
  assert.deepEqual(artifactNames('darwin-arm64', 'release', '0.3.0'), {
    archiveName: 'Maka-0.3.0-macos-arm64.tar.gz',
    installerName: 'Maka-0.3.0-macos-arm64.dmg',
  });
  assert.throws(
    () => artifactNames('linux-x64-gnu', 'release', '0.3.0-nightly.20261125.1'),
    /stable X\.Y\.Z/,
  );

  const root = await mkdtemp(join(tmpdir(), 'maka-pkg-release-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binDir = join(root, 'bin');
  const outDir = join(root, 'out');
  await mkdir(binDir, { recursive: true });
  for (const name of ['maka', 'maka-desktop-shell', 'maka-python-worker']) {
    await writeFile(join(binDir, name), '#!/bin/sh\necho ' + name + '\n');
    await chmod(join(binDir, name), 0o755);
  }
  const notices = join(root, 'THIRD_PARTY_NOTICES.txt');
  await writeFile(notices, 'Third-party notices');

  const produced = await packageNightly({
    target: 'linux-x64-gnu',
    version: '0.3.0',
    channel: 'release',
    binary: join(binDir, 'maka'),
    notices,
    output: outDir,
  });
  assert.match(produced[0], /Maka-0\.3\.0-linux-x64\.tar\.gz$/);
  const installScript = execFileSync('tar', ['-xOzf', produced[0], 'maka/install.sh'], {
    encoding: 'utf8',
  });
  assert.doesNotMatch(installScript, /nightly/i);
  assert.match(installScript, /Comment=Apache Maka \(incubating\)/);

  const releaseIss = renderInnoSetupScript({
    sourceDir: 'C:\\build\\Maka',
    outputDir: 'C:\\out',
    setupBaseName: 'Maka-0.3.0-windows-x64-setup',
    version: '0.3.0',
    iconPath: 'C:\\build\\maka.ico',
    channel: 'release',
  });
  assert.doesNotMatch(releaseIss, /nightly/i);
  assert.match(releaseIss, /AppVerName=Maka 0\.3\.0 \(incubating\)/);
  assert.match(releaseIss, /UninstallDisplayName=Maka$/m);
});

test('buildAndPackageNightly validates channel at entry and releaseBuildEnv populates native version identity', async () => {
  await assert.rejects(
    () =>
      buildAndPackageNightly({
        target: 'linux-x64-gnu',
        version: '0.3.0-nightly.20261125.1',
        output: '/tmp/unused',
        channel: 'release',
      }),
    /stable X\.Y\.Z/,
  );
  await assert.rejects(
    () =>
      buildAndPackageNightly({
        target: 'linux-x64-gnu',
        version: '0.3.0',
        output: '/tmp/unused',
        channel: 'bogus',
      }),
    /Unsupported distribution channel/,
  );

  const env = releaseBuildEnv({
    baseEnv: { MAKA_UPDATE_PUBLIC_KEY: 'pub-key', MAKA_UPDATE_REPO: 'apache/maka' },
    v8Env: { RUSTY_V8_ARCHIVE: '/tmp/v8.a' },
    channel: 'release',
    version: '0.3.0',
  });
  assert.equal(env.MAKA_UPDATE_CHANNEL, 'release');
  assert.equal(env.MAKA_BUILD_VERSION, '0.3.0');
  assert.equal(env.MAKA_NATIVE_PACKAGE_VERSION, '0.3.0');
  assert.equal(env.MAKA_UPDATE_PUBLIC_KEY, 'pub-key');
  assert.equal(env.MAKA_UPDATE_REPO, 'apache/maka');
  assert.equal(env.RUSTY_V8_ARCHIVE, '/tmp/v8.a');
});

test('publishNightlyNpm verifies tarball integrity and dist-tag before skipping published packages', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-publish-npm-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const version = '0.3.0';
  const platformFile = 'maka-agent-cli-linux-x64-gnu-' + version + '.tgz';
  const launcherFile = 'maka-agent-cli-' + version + '.tgz';
  const aliasFile = 'maka-agent-' + version + '.tgz';
  await writeFile(join(dir, platformFile), 'platform-bytes');
  await writeFile(join(dir, launcherFile), 'launcher-bytes');
  await writeFile(join(dir, aliasFile), 'alias-bytes');

  const platformIntegrity = await tarballIntegrity(join(dir, platformFile));

  const launcherIntegrity = await tarballIntegrity(join(dir, launcherFile));

  // Matching integrity + dist-tag skips already-published packages under both
  // npm 12 array-wrapped --json output and npm 11 scalar/object --json output,
  // and publishes unpublished packages (empty array or E404) in order.
  const publishedCalls = [];
  await publishNightlyNpm({
    directory: dir,
    version,
    tag: 'latest',
    provenance: true,
    runNpm(args) {
      if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu@0.3.0') {
        return JSON.stringify([platformIntegrity]);
      }
      if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu') {
        return JSON.stringify([{ latest: '0.3.0', nightly: '0.3.0-nightly.20261125.1' }]);
      }
      if (args[0] === 'view' && args[1] === '@maka-agent/cli@0.3.0') {
        return JSON.stringify(launcherIntegrity);
      }
      if (args[0] === 'view' && args[1] === '@maka-agent/cli') {
        return JSON.stringify({ latest: '0.3.0' });
      }
      if (args[0] === 'view') {
        const err = new Error('404');
        err.stderr = 'npm error code E404';
        throw err;
      }
      publishedCalls.push(args);
      return '';
    },
  });
  assert.equal(publishedCalls.length, 1);
  assert.match(publishedCalls[0][1], /maka-agent-0\.3\.0\.tgz$/);
  assert.ok(publishedCalls[0].includes('--provenance'));

  // Empty array from npm 12 view --json means unpublished and proceeds to publish.
  const emptyArrayPublishes = [];
  await publishNightlyNpm({
    directory: dir,
    version,
    tag: 'latest',
    runNpm(args) {
      if (args[0] === 'view') return '[]';
      emptyArrayPublishes.push(args);
      return '';
    },
  });
  assert.equal(emptyArrayPublishes.length, 3);

  // Mismatched integrity fails explicitly instead of silently skipping.
  await assert.rejects(
    () =>
      publishNightlyNpm({
        directory: dir,
        version,
        tag: 'latest',
        runNpm(args) {
          if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu@0.3.0') {
            return JSON.stringify(['sha512-different']);
          }
          throw new Error('unexpected call: ' + args.join(' '));
        },
      }),
    /refusing to skip mismatched artifact/,
  );

  // Multi-entry view response fails explicitly instead of silently picking an entry.
  await assert.rejects(
    () =>
      publishNightlyNpm({
        directory: dir,
        version,
        tag: 'latest',
        runNpm(args) {
          if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu@0.3.0') {
            return JSON.stringify([platformIntegrity, platformIntegrity]);
          }
          throw new Error('unexpected call: ' + args.join(' '));
        },
      }),
    /Unexpected multi-entry npm view response/,
  );

  // Matching integrity with wrong dist-tag fails explicitly.
  await assert.rejects(
    () =>
      publishNightlyNpm({
        directory: dir,
        version,
        tag: 'latest',
        runNpm(args) {
          if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu@0.3.0') {
            return JSON.stringify([platformIntegrity]);
          }
          if (args[0] === 'view' && args[1] === '@maka-agent/cli-linux-x64-gnu') {
            return JSON.stringify([{ nightly: '0.3.0', latest: '0.2.0' }]);
          }
          throw new Error('unexpected call: ' + args.join(' '));
        },
      }),
    /dist-tag "latest" points to "0\.2\.0"/,
  );

  // Non-404 registry failures propagate instead of falling through to npm publish.
  await assert.rejects(
    () =>
      publishNightlyNpm({
        directory: dir,
        version,
        tag: 'latest',
        runNpm() {
          const err = new Error('registry unavailable');
          err.stderr = 'npm error code E503';
          throw err;
        },
      }),
    /registry unavailable/,
  );
});

test('renderInstallScript emits valid shell for nightly and release channels and delegates CLI PATH setup', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-install-script-'));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const nightly = renderInstallScript({ channel: 'nightly' });
  const release = renderInstallScript({
    channel: 'release',
    version: '0.3.0',
    tag: 'v0.3.0-incubating',
  });

  assert.throws(
    () => renderInstallScript({ channel: 'release', version: '0.3.0' }),
    /requires a release tag/,
  );
  assert.doesNotMatch(release, /nightly/i);
  assert.ok(release.includes('TAG="${MAKA_TAG:-v0.3.0-incubating}"'));
  assert.ok(release.includes('Maka-0.3.0-macos-arm64.tar.gz'));
  assert.ok(release.includes('Maka-0.3.0-linux-x64.tar.gz'));
  assert.ok(release.includes('install-cli-path'));
  assert.ok(nightly.includes('TAG="${MAKA_TAG:-nightly}"'));
  assert.ok(nightly.includes('Maka-nightly-macos-arm64.tar.gz'));
  assert.ok(nightly.includes('install-cli-path'));
  for (const script of [nightly, release]) {
    assert.match(script, /maka-desktop-shell" %u\nMimeType=x-scheme-handler\/maka;/);
    assert.ok(script.includes('update-desktop-database'));
  }

  const nightlyPath = join(dir, 'nightly.sh');
  const releasePath = join(dir, 'release.sh');
  await writeFile(nightlyPath, nightly, 'utf8');
  await writeFile(releasePath, release, 'utf8');
  execFileSync('sh', ['-n', nightlyPath]);
  execFileSync('sh', ['-n', releasePath]);

  // Execute the local Linux install.sh from a packaged tarball end-to-end in an isolated HOME.
  const binDir = join(dir, 'bin');
  const outDir = join(dir, 'out');
  const extractDir = join(dir, 'extract');
  const fakeHome = join(dir, 'home');
  await mkdir(binDir, { recursive: true });
  await mkdir(extractDir, { recursive: true });
  await mkdir(fakeHome, { recursive: true });
  await writeFile(
    join(binDir, 'maka'),
    '#!/bin/sh\nprintf "%s\n" "$*" > "$HOME/maka-invoked.txt"\n',
  );
  await chmod(join(binDir, 'maka'), 0o755);
  for (const name of ['maka-desktop-shell', 'maka-python-worker']) {
    await writeFile(join(binDir, name), '#!/bin/sh\nexit 0\n');
    await chmod(join(binDir, name), 0o755);
  }
  const notices = join(dir, 'THIRD_PARTY_NOTICES.txt');
  await writeFile(notices, 'notices');

  const [tarball] = await packageNightly({
    target: 'linux-x64-gnu',
    version: '0.3.0',
    channel: 'release',
    binary: join(binDir, 'maka'),
    notices,
    output: outDir,
  });
  execFileSync('tar', ['-xzf', tarball, '-C', extractDir]);
  const installEnv = { ...process.env, HOME: fakeHome };
  delete installEnv.MAKA_INSTALL_DIR;
  execFileSync('sh', [join(extractDir, 'maka/install.sh')], {
    env: installEnv,
  });
  const invoked = execFileSync('cat', [join(fakeHome, 'maka-invoked.txt')], { encoding: 'utf8' });
  assert.equal(invoked.trim(), 'install-cli-path');
});

test('signMacReleaseArtifacts rejects non-Developer-ID identities and partial notarization credentials', async () => {
  await assert.rejects(
    () =>
      signMacReleaseArtifacts({
        directory: tmpdir(),
        version: '0.4.0',
        channel: 'release',
        platform: 'darwin',
        env: { MAKA_CODESIGN_IDENTITY: '-' },
      }),
    /Developer ID/,
  );
  await assert.rejects(
    () =>
      signMacReleaseArtifacts({
        directory: tmpdir(),
        version: '0.4.0',
        channel: 'release',
        platform: 'darwin',
        requireNotarization: true,
        env: {
          MAKA_CODESIGN_IDENTITY: 'Developer ID Application: Apache Software Foundation (TEST)',
          APPLE_API_KEY: '/tmp/key.p8',
        },
      }),
    /Notarization requires all three/,
  );
});

test('signMacReleaseArtifacts extracts, signs, rebuilds DMG, notarizes, and atomically replaces the macOS archive', {
  skip: process.platform !== 'darwin' && 'macOS tar/signing flow',
}, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-sign-macos-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const srcStage = join(dir, 'src');
  const outDir = join(dir, 'dist');
  await mkdir(join(srcStage, 'Maka.app/Contents/MacOS'), { recursive: true });
  await mkdir(outDir, { recursive: true });
  const makaBin = join(srcStage, 'Maka.app/Contents/MacOS/maka');
  await writeFile(makaBin, 'unsigned');
  await chmod(makaBin, 0o755);
  const tarPath = join(outDir, 'Maka-0.4.0-macos-arm64.tar.gz');
  const dmgPath = join(outDir, 'Maka-0.4.0-macos-arm64.dmg');
  await writeFile(dmgPath, 'unsigned-dmg');
  execFileSync('/usr/bin/tar', ['-czf', tarPath, '-C', srcStage, 'Maka.app']);

  const calls = [];
  const result = await signMacReleaseArtifacts({
    directory: outDir,
    version: '0.4.0',
    channel: 'release',
    requireNotarization: true,
    env: {
      MAKA_CODESIGN_IDENTITY: 'Developer ID Application: Apache Software Foundation (TEST)',
      APPLE_API_KEY: '/tmp/AuthKey.p8',
      APPLE_API_KEY_ID: 'KEY123',
      APPLE_API_ISSUER: 'ISSUER123',
    },
    signBundle: async (appPath, opts) => {
      calls.push(['sign', opts.identity, opts.executables]);
      await writeFile(join(appPath, 'Contents/MacOS/maka'), 'signed-only');
      await chmod(join(appPath, 'Contents/MacOS/maka'), 0o755);
    },
    createDmg: async (_appPath, stagedDmgPath, volumeName) => {
      calls.push(['dmg', volumeName]);
      await writeFile(stagedDmgPath, 'unsigned-rebuilt-dmg');
    },
    signDmg: async (stagedDmgPath, identity) => {
      calls.push(['signDmg', identity, stagedDmgPath.endsWith('Maka-0.4.0-macos-arm64.dmg')]);
      await writeFile(stagedDmgPath, 'signed-dmg-bytes');
    },
    notarize: (stagedDmgPath, appPath) => {
      calls.push([
        'notarize',
        stagedDmgPath.endsWith('Maka-0.4.0-macos-arm64.dmg'),
        appPath.endsWith('Maka.app'),
      ]);
      // Simulate stapler writing offline tickets to both DMG and Maka.app.
      execFileSync('/bin/sh', [
        '-c',
        'printf "stapled-dmg" > "$1" && printf "stapled-ticket" > "$2/Contents/CodeResources.ticket"',
        '--',
        stagedDmgPath,
        appPath,
      ]);
      return true;
    },
  });

  assert.equal(result.notarized, true);
  assert.deepEqual(calls, [
    [
      'sign',
      'Developer ID Application: Apache Software Foundation (TEST)',
      ['maka', 'maka-python-worker'],
    ],
    ['dmg', 'Maka 0.4.0'],
    ['signDmg', 'Developer ID Application: Apache Software Foundation (TEST)', true],
    ['notarize', true, true],
  ]);

  assert.equal(await readFile(result.installerPath, 'utf8'), 'stapled-dmg');
  const verifyDir = join(dir, 'verify');
  await mkdir(verifyDir, { recursive: true });
  execFileSync('/usr/bin/tar', ['-xzf', result.archivePath, '-C', verifyDir]);
  assert.equal(
    await readFile(join(verifyDir, 'Maka.app/Contents/MacOS/maka'), 'utf8'),
    'signed-only',
  );
  assert.equal(
    await readFile(join(verifyDir, 'Maka.app/Contents/CodeResources.ticket'), 'utf8'),
    'stapled-ticket',
  );
  assert.equal((await stat(join(verifyDir, 'Maka.app'))).mode & 0o777, 0o755);
  assert.equal((await stat(join(verifyDir, 'Maka.app/Contents/MacOS/maka'))).mode & 0o777, 0o755);
});

test('macDmgSizeMiB counts files without following symlink cycles and adds headroom', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-dmg-size-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await mkdir(join(dir, 'Maka.app/Contents/MacOS'), { recursive: true });
  await writeFile(join(dir, 'Maka.app/Contents/MacOS/maka'), Buffer.alloc(3 * 1024 * 1024));
  if (process.platform !== 'win32') {
    // Symlink cycle must not cause infinite recursion or inflate content size.
    await symlink(dir, join(dir, 'Maka.app/loop'));
    await symlink('/Applications', join(dir, 'Applications'));
  }

  const sizeMiB = await macDmgSizeMiB(dir);
  // ~3 MiB payload + directory/symlink blocks -> 4 MiB content + 128 MiB minimum headroom = 132 MiB.
  assert.equal(sizeMiB, 132);
});

test('createMacDmg passes explicit -size <N>m to hdiutil create with -srcfolder and UDZO', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'maka-create-dmg-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const appPath = join(dir, 'Maka.app');
  const dmgPath = join(dir, 'Maka-nightly-macos-arm64.dmg');
  await mkdir(join(appPath, 'Contents/MacOS'), { recursive: true });
  await writeFile(join(appPath, 'Contents/MacOS/maka'), Buffer.alloc(2 * 1024 * 1024));

  const calls = [];
  await createMacDmg(appPath, dmgPath, 'Maka Nightly', {
    exec: (cmd, args) => {
      calls.push({ cmd, args });
      if (cmd === '/usr/bin/ditto') {
        const [, dest] = args;
        cpSync(appPath, dest, { recursive: true });
      }
    },
  });

  assert.equal(calls.length, 2);
  assert.equal(calls[0].cmd, '/usr/bin/ditto');
  assert.equal(calls[1].cmd, '/usr/bin/hdiutil');
  const hdiArgs = calls[1].args;
  const sizeIdx = hdiArgs.indexOf('-size');
  assert.ok(sizeIdx > 0, 'expected -size flag in hdiutil args');
  assert.match(hdiArgs[sizeIdx + 1], /^\d+m$/u);
  const sizeMiB = Number.parseInt(hdiArgs[sizeIdx + 1], 10);
  assert.ok(sizeMiB >= 130, `expected at least 130m for 2 MiB app, got ${sizeMiB}m`);
  assert.equal(hdiArgs[hdiArgs.indexOf('-format') + 1], 'UDZO');
  assert.equal(hdiArgs[hdiArgs.indexOf('-volname') + 1], 'Maka Nightly');
  assert.equal(hdiArgs.at(-1), dmgPath);
});
