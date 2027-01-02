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
import { test } from 'node:test';
import { execFile, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { promisify } from 'node:util';
import { gzipSync } from 'node:zlib';
import { plan as planCi } from './ci.mjs';
import { executor, runSuites } from './ci/run.mjs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { checkResults, createPlan, documentation } from './ci/plan.mjs';
import { iosValidation, suites, workers } from './ci/suites.mjs';

test('manual worker validation runs its suites without claiming full CI coverage', () => {
  const plan = createPlan({ root, revision: 'head', worker: 'native-windows' });
  assert.equal(plan.full, false);
  assert.deepEqual(
    plan.workers.map(({ id }) => id),
    ['native-windows'],
  );
  assert.equal(plan.workers[0].runner, 'windows-latest');
  assert.equal(plan.suites['windows-shell'].filter, suites['windows-shell'].filter);
  assert.equal(plan.suites.desktop.filter, suites.desktop.filter);
  assert.equal(plan.suites['windows-nsh'], undefined);
  assert.equal(plan.suites.root, undefined);
  assert.equal(plan.suites['macos-nsh'], undefined);
  assert.throws(
    () => createPlan({ root, revision: 'head', worker: 'missing' }),
    /Unknown CI worker/,
  );
});

test('worker suites all execute and preserve every failure', async () => {
  const attempted = [];
  const errors = [new Error('native compile failed'), new Error('pixel assertion failed')];
  await assert.rejects(
    runSuites(['native', 'desktop', 'pixels'], async (id) => {
      attempted.push(id);
      if (id === 'native') throw errors[0];
      if (id === 'pixels') throw errors[1];
    }),
    (error) => {
      assert.ok(error instanceof AggregateError);
      assert.deepEqual(
        error.errors.map((failure) => failure.cause),
        errors,
      );
      return true;
    },
  );
  assert.deepEqual(attempted, ['native', 'desktop', 'pixels']);
  await runSuites(['desktop'], async () => {});
});

const root = fileURLToPath(new URL('../', import.meta.url));
const full = () =>
  createPlan({ root, changes: null, metadata: {}, revision: 'test-revision', baseline: null });
const successful = () =>
  Object.fromEntries(
    ['plan', 'tooling', 'suites', 'root-build', 'root-tests'].map((id) => [
      id,
      { result: 'success' },
    ]),
  );

test('every job selected by a full plan must report success, not merely admission or build', () => {
  const plan = full();
  assert.ok(plan.suites.root);
  assert.ok(plan.suites.desktop);
  assert.ok(plan.workers.some((worker) => worker.id === 'native-windows'));
  assert.ok(plan.workers.some((worker) => worker.id === 'native-macos'));
  assert.doesNotThrow(() => checkResults(plan, successful(), true));
  for (const id of Object.keys(successful())) {
    for (const result of ['skipped', 'cancelled', 'failure', undefined]) {
      const results = successful();
      if (result === undefined) delete results[id];
      else results[id] = { result };
      assert.throws(
        () => checkResults(plan, results, true),
        /Required CI jobs did not succeed/,
        id + ': ' + result,
      );
    }
  }
});

test('a planned Root cannot go green on missing or zero test-selection evidence', () => {
  for (const filter of ['all()', 'package(=maka-cli)']) {
    const plan = full();
    plan.suites.root.filter = filter;
    for (const reported of [undefined, false]) {
      assert.throws(
        () => checkResults(plan, successful(), reported),
        /Root producer did not report|unexpectedly empty/,
      );
    }
    const missingRunner = successful();
    delete missingRunner['root-tests'];
    assert.throws(() => checkResults(plan, missingRunner, true), /root-tests/);
    const failedProducer = successful();
    failedProducer['root-build'].result = 'failure';
    assert.throws(
      () => checkResults(plan, failedProducer, undefined),
      /Required CI jobs did not succeed: root-build/,
    );
  }
});

test('an embedded product Markdown change selects its actual runtime consumers', () => {
  for (const path of [
    'skills/maka-generative-ui/SKILL.md',
    'skills/maka-plugin-authoring/SKILL.md',
    'skills/maka-theme/SKILL.md',
  ]) {
    assert.equal(documentation(path), false);
    const plan = createPlan({
      root,
      changes: [path],
      metadata: {},
      revision: 'test',
      baseline: 'base',
    });
    assert.equal(plan.full, false);
    assert.ok(plan.suites.root);
    assert.ok(plan.suites.desktop);
    assert.match(plan.suites.root.filter, /package\(=maka-cli\)/);
    assert.match(plan.suites.root.filter, /package\(=maka-skills\)/);
    assert.match(plan.suites.root.filter, /package\(=maka-skills-native\)/);
    assert.doesNotMatch(plan.suites.root.filter, /package\(=maka-agent-native\)/);
    assert.match(plan.suites.root.reason, /runtime inputs/);
  }
});

test('helper process changes reach integration consumers outside the Cargo dependency edges', () => {
  const packages = [
    ['maka-python-runtime', 'platform/python-runtime'],
    ['maka-cli', 'products/maka/cli'],
    ['maka-agent-native', 'plugins/agent/native'],
    ['maka-computer-native', 'plugins/computer/native'],
    ['maka-eval', 'products/eval'],
  ].map(([name, path]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, path, 'Cargo.toml'),
  }));
  const metadata = {
    root: {
      packages,
      workspace_members: packages.map((pkg) => pkg.id),
      resolve: { nodes: packages.map((pkg) => ({ id: pkg.id, deps: [] })) },
    },
  };
  const plan = createPlan({
    root,
    changes: ['platform/python-runtime/src/worker.rs'],
    metadata,
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, false);
  for (const name of packages.map((pkg) => pkg.name)) {
    assert.ok(plan.suites.root.filter.includes('package(=' + name + ')'), plan.suites.root.filter);
  }
});

test('the embedded external protocol fixture cannot be classified as documentation', () => {
  const path = 'products/maka/cli/tests/support/external_codex_cli.mjs';
  assert.equal(documentation(path), false);
  const plan = createPlan({
    root,
    changes: [path],
    metadata: {},
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, false);
  assert.equal(plan.suites.root.filter, 'package(=maka-cli)');
  assert.ok(plan.suites.desktop);
  assert.ok(plan.suites['agent-execution']);
  assert.match(plan.suites.root.reason, /external_codex_cli/);
});

test('a shared input plans the maintained platform jobs rather than silently narrowing the matrix', () => {
  const plan = createPlan({
    root,
    changes: ['scripts/ci/suites.mjs'],
    metadata: {},
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, true);
  for (const id of [
    'linux-checks',
    'nsh',
    'macos-nsh',
    'windows-nsh',
    'native-macos',
    'native-windows',
  ]) {
    assert.ok(
      plan.workers.some((worker) => worker.id === id),
      id,
    );
  }
});

test('distribution changes select native builds and the packaging contract suite', () => {
  for (const path of [
    '.github/workflows/build-release-artifacts.yml',
    '.github/actions/build-distribution-target/action.yml',
    '.github/actions/install-cargo-portable/action.yml',
    'scripts/rust/build-cli.mjs',
    'scripts/rust/package-nightly.mjs',
  ]) {
    const { suites } = createPlan({
      root,
      changes: [path],
      metadata: {},
      revision: 'test',
      baseline: 'base',
    });
    assert.ok(suites.tooling && suites['native-build'] && suites['macos-host'], path);
  }
});

test('external_jobs run on both native workers and the Linux workspace suite', () => {
  const plan = full();
  assert.equal(
    plan.workers.find((worker) => worker.id === 'native-macos-agent'),
    undefined,
  );
  const worker = plan.workers.find((worker) => worker.id === 'native-macos');
  assert.ok(worker.suites.includes('agent-execution'));
  assert.ok(
    plan.workers
      .find((worker) => worker.id === 'native-windows')
      .suites.includes('agent-execution'),
  );
  assert.ok(plan.suites.root);
  assert.ok(!worker.suites.includes('macos-nsh'));
  assert.ok(!suites['agent-execution'].cargoArgs.includes('--workspace'));
  assert.equal(
    plan.suites['agent-execution'].filter,
    '(binary_id(=maka-cli::blackbox) & test(external_jobs::))',
  );
});

test('Node tooling tests under scripts/ map to tooling instead of triggering full CI', () => {
  const plan = createPlan({
    root,
    changes: ['scripts/rust/build-v8.test.mjs', iosValidation.scriptTest],
    metadata: {},
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, false);
  assert.ok(plan.suites.tooling);
  assert.equal(plan.suites.root, undefined);
  assert.deepEqual(plan.workers, []);
});

test('locales.manifest.json triggers a full CI plan including contracts, product, and native builds', () => {
  const plan = createPlan({
    root,
    changes: ['locales.manifest.json'],
    metadata: {},
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, true);
  for (const id of ['tooling', 'contracts', 'product', 'root', 'native-build']) {
    assert.ok(plan.suites[id], `expected suite ${id}`);
  }
});

test('skill and product inputs still select the native Windows skills consumer', () => {
  for (const path of [
    'skills/maka-generative-ui/SKILL.md',
    'skills/maka-plugin-authoring/SKILL.md',
    'skills/maka-theme/SKILL.md',
  ]) {
    const plan = createPlan({
      root,
      changes: [path],
      metadata: {},
      revision: 'test',
      baseline: 'base',
    });
    assert.ok(plan.suites['windows-skills']);
    const worker = plan.workers.find((worker) => worker.id === 'native-windows');
    assert.ok(worker.suites.includes('windows-skills'));
  }
});

test('Windows process, sandbox and account-guard regressions are selected from their actual consumers', () => {
  const packages = [
    ['maka-host-runtime', 'platform/host-runtime'],
    ['maka-process', 'platform/process'],
    ['maka-cli', 'products/maka/cli'],
    ['maka-agent-native', 'plugins/agent/native'],
    ['maka-sandbox', 'platform/sandbox'],
  ].map(([name, path]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, path, 'Cargo.toml'),
  }));
  const metadata = {
    root: {
      packages,
      workspace_members: packages.map((pkg) => pkg.id),
      resolve: {
        nodes: packages.map((pkg) => ({
          id: pkg.id,
          deps: pkg.id === 'maka-cli' ? [{ pkg: 'maka-agent-native' }] : [],
        })),
      },
    },
  };
  for (const path of [
    'platform/host-runtime/src/sandbox/windows/guards.rs',
    'platform/host-runtime/src/ipc/windows.rs',
    'platform/process/tests/integration/conpty.rs',
    'products/maka/cli/tests/integration/sandbox/windows/isolated.rs',
    'plugins/agent/native/src/executor/external/claude/interactive.rs',
    'platform/sandbox/src/lib.rs',
  ]) {
    const plan = createPlan({
      root,
      changes: [path],
      metadata,
      revision: 'test',
      baseline: 'base',
    });
    assert.equal(plan.full, false);
    const worker = plan.workers.find((entry) => entry.id === 'native-windows');
    assert.ok(worker.suites.includes('windows-shell'));
    assert.match(plan.suites['windows-shell'].filter, /binary_id\(=maka-process::integration\)/);
    assert.match(plan.suites['windows-shell'].filter, /sandbox::windows::guards::tests::/);
    assert.match(
      plan.suites['windows-shell'].filter,
      /native_task_namespace_can_be_denied_by_policy/,
    );
    assert.match(plan.suites['windows-shell'].filter, /sandbox::windows::policy::tests::/);
    assert.match(plan.suites['windows-shell'].filter, /ipc::windows::tests::/);
    assert.ok(
      plan.suites['windows-shell'].filter.includes(
        '(package(=maka-agent-native) & kind(lib) & test(executor::external::candidates::tests::))',
      ),
    );
    assert.ok(
      plan.suites['windows-shell'].filter.includes(
        '(binary_id(=maka-cli::blackbox) & test(sandbox::isolated::))',
      ),
    );
    assert.ok(!suites['windows-shell'].cargoArgs.includes('--workspace'));
    assert.deepEqual(suites['windows-shell'].targetArgs, [
      '--lib',
      '--test',
      'blackbox',
      '--test',
      'integration',
    ]);
    for (const pkg of [
      'maka-process',
      'maka-cli',
      'maka-agent-native',
      'maka-settings-native',
      'maka-host-runtime',
      'maka-sandbox',
    ]) {
      assert.ok(suites['windows-shell'].cargoArgs.includes(pkg));
      assert.ok(worker.cargoScope.includes(pkg));
    }
  }
});

test('Windows Host policy path regressions run for their actual consumers', () => {
  const packages = [
    [
      'maka-processes-native',
      'plugins/workspace/workspace-processes/native/src/execute.rs',
      'managed_worktree_shell_keeps_writes_inside_its_workspace',
    ],
    ['maka-sandbox', 'platform/sandbox/src/path.rs', 'resolved_path_projection'],
  ].map(([name, path, filter]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, dirname(dirname(path)), 'Cargo.toml'),
    path,
    filter,
  }));
  const metadata = {
    root: {
      packages,
      workspace_members: packages.map(({ id }) => id),
      resolve: { nodes: packages.map(({ id }) => ({ id, deps: [] })) },
    },
  };
  for (const pkg of packages) {
    const plan = createPlan({
      root,
      changes: [pkg.path],
      metadata,
      revision: 'test',
      baseline: 'base',
    });
    const worker = plan.workers.find(({ id }) => id === 'native-windows');
    assert.ok(worker.suites.includes('windows-shell'));
    assert.ok(worker.cargoScope.includes(pkg.name));
    assert.ok(suites['windows-shell'].cargoArgs.includes(pkg.name));
    assert.ok(plan.suites['windows-shell'].filter.includes(pkg.filter));
  }
});

test('Desktop regressions compile only the native-desktop CLI test target with default features', () => {
  const plan = full();
  assert.equal(
    plan.suites.desktop.filter,
    'binary_id(=maka-cli::native-desktop) & test(terminal::desktop_new_session)',
  );
  assert.ok(!suites.desktop.cargoArgs.includes('--workspace'));
  assert.ok(!suites.desktop.cargoArgs.includes('--no-default-features'));
  assert.ok(suites.desktop.cargoArgs.includes('maka-cli'));
  assert.ok(suites.desktop.cargoArgs.includes('native-desktop'));
  assert.equal(
    suites.desktop.cargoArgs[suites.desktop.cargoArgs.indexOf('--features') + 1],
    'desktop-tests',
  );
});

test('native pixel and desktop regressions run only on their native OS workers', () => {
  const plan = createPlan({ root, revision: 'head' });
  for (const id of ['desktop', 'pixels']) {
    assert.deepEqual(
      [
        ...new Set(
          plan.workers
            .filter((worker) => worker.suites.includes(id))
            .map((worker) => worker.runner),
        ),
      ],
      ['macos-latest', 'windows-latest'],
    );
  }
  const winDesktopWorkers = plan.workers.filter(
    (worker) => worker.runner === 'windows-latest' && worker.suites.includes('desktop'),
  );
  assert.deepEqual(
    winDesktopWorkers.map((worker) => worker.id),
    ['native-windows'],
  );
  assert.deepEqual(
    plan.workers
      .filter((worker) => worker.suites.includes('linux-nsh'))
      .map((worker) => worker.runner),
    ['ubuntu-latest'],
  );
  assert.equal(plan.suites.gpui, undefined);
});

test('NSH shader, GPU and AppKit changes reach the macOS rendering suite', () => {
  const packages = ['nsh-gpu', 'nsh-engine', 'nsh-platform-macos'].map((name) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, 'third-party/nsh/crates', name, 'Cargo.toml'),
  }));
  const metadata = {
    root: { packages: [], workspace_members: [], resolve: { nodes: [] } },
    nsh: {
      packages,
      workspace_members: packages.map(({ id }) => id),
      resolve: {
        nodes: packages.map(({ id }, i) => ({
          id,
          deps: i === 0 ? [] : [{ pkg: packages[i - 1].id }],
        })),
      },
    },
  };
  for (const [pkg, file] of [
    ['nsh-gpu', 'src/lib.rs'],
    ['nsh-engine', 'src/shader.rs'],
    ['nsh-platform-macos', 'tests/native/shader_content.rs'],
  ]) {
    const plan = createPlan({
      root,
      changes: [`third-party/nsh/crates/${pkg}/${file}`],
      metadata,
      revision: 'head',
      baseline: 'base',
    });
    assert.equal(plan.full, false);
    const worker = plan.workers.find(({ id }) => id === 'macos-nsh');
    assert.ok(worker?.suites.includes('macos-nsh'), pkg);
    assert.match(worker.runner, /^macos-/);
    assert.match(plan.suites['macos-nsh'].reason, /nsh-platform-macos/);
  }
});

test('non-archived native regressions fail empty selections and GTK runs under Xvfb', async () => {
  const calls = [];
  const appKitModes = [];
  const nativeTarget = join(root, 'native-nsh-target');
  const exec = executor(
    root,
    {},
    {
      run: async (exe, args, { env }) => {
        calls.push({ exe, args });
        if (args.includes('native') && args.includes('--ignored'))
          appKitModes.push([
            env.NSH_MENU_LABELS_CHECK_ONLY,
            env.NSH_SHADER_CONTENT_CHECK_ONLY,
            env.NSH_INPUT_QUEUE_CHECK_ONLY,
          ]);
        return args[0] === 'metadata' ? JSON.stringify({ target_directory: nativeTarget }) : '';
      },
    },
  );
  for (const id of [
    'pixels',
    'linux-nsh',
    'linux-desktop',
    'macos-nsh',
    'macos-surface',
    'windows-nsh',
  ])
    await exec.verify(id);
  for (const call of calls.filter(({ args }) => args.includes('nextest'))) {
    assert(call.args.includes('--no-tests=fail'));
    assert(call.args.includes('--no-fail-fast'));
  }
  assert(calls.some(({ args }) => args.includes('native-pixels')));
  assert(calls.some(({ args }) => args.includes('terminal_native') && !args.includes('--lib')));
  assert.deepEqual(appKitModes, [
    ['1', undefined, undefined],
    [undefined, 'resize', undefined],
    [undefined, undefined, '1'],
  ]);
  const macUnits = calls.find(
    ({ args }) => args.includes('nextest') && args.includes('nsh-platform-macos'),
  );
  assert.ok(macUnits.args.includes('nsh-engine'));
  assert.ok(macUnits.args.includes('--lib'));
  assert.ok(
    macUnits.args[macUnits.args.indexOf('--features') + 1].split(',').includes('nsh-engine/shader'),
  );
  assert(
    calls.some(({ args }) => args.includes('crates/nsh-platform-macos/tests/host/Undo.test.tsx')),
  );
  assert.equal(
    calls.find(({ args }) => args.includes('crates/nsh-platform-macos/tests/host/Undo.test.tsx'))
      .exe,
    join(nativeTarget, 'debug/nsh'),
  );
  assert(calls.some(({ exe, args }) => exe === 'xvfb-run' && args[0] === '-a'));
  const gtk = calls.find(({ args }) => args.includes('maka-desktop-shell'));
  assert.deepEqual(gtk, {
    exe: 'xvfb-run',
    args: [
      '-a',
      'dbus-run-session',
      '--',
      'cargo',
      'nextest',
      'run',
      '--locked',
      '--workspace',
      '--bin',
      'maka-desktop-shell',
      '--test',
      'open_directly',
      '-E',
      'package(=maka-desktop-shell)',
      '--no-tests=fail',
      '--no-fail-fast',
      '--run-ignored=all',
      '-j',
      '1',
    ],
  });
  await exec.prepare('linux-desktop');
  assert.deepEqual(calls.at(-1), {
    exe: 'cargo',
    args: [
      'nextest',
      'run',
      '--locked',
      '--workspace',
      '--bin',
      'maka-desktop-shell',
      '--test',
      'open_directly',
      '-E',
      'package(=maka-desktop-shell)',
      '--no-run',
    ],
  });
  const beforeMac = calls.length;
  await exec.prepare('macos-nsh');
  const macCalls = calls.slice(beforeMac);
  const nativeCheck = macCalls.find(({ args }) => args[0] === 'check');
  assert.equal(nativeCheck.exe, 'cargo');
  assert(nativeCheck.args.includes('--all-targets'));
  assert.ok(
    nativeCheck.args[nativeCheck.args.indexOf('--features') + 1]
      .split(',')
      .includes('nsh-platform-macos/terminal'),
  );
  assert(!nativeCheck.args.includes('--lib'));
  const hostBuild = macCalls.find(({ args }) => args[0] === 'build');
  assert.equal(hostBuild.exe, 'cargo');
  assert(hostBuild.args.includes('nsh-cli'));
  assert(hostBuild.args.includes('nsh-macos-host'));
  assert(hostBuild.args.includes('--bins'));
});

test('macOS host permits the CUA runtime but rejects shell dependencies and other QuickJS callers', async () => {
  const tree = [
    '0 maka-cli v1',
    '1 nsh-updater v1',
    '1 cua-driver-core v1',
    '2 quickjs-jit v1',
    '3 quickjs-jit-core v1',
    '4 quickjs-jit-sys v1',
  ];
  const verify = (...extra) =>
    executor(
      root,
      {},
      {
        run: async (_exe, args) => (args[0] === 'tree' ? [...tree, ...extra].join('\n') : ''),
      },
    ).verify('macos-host');
  await verify();
  await assert.rejects(verify('1 quickjs-jit v1 (*)'), /maka-cli -> quickjs-jit/);
  await assert.rejects(verify('2 nsh-js v1'), /cua-driver-core -> nsh-js/);
});

test('NSH native failures do not mask browser compilation or independent checks', async () => {
  const calls = [];
  const exec = executor(
    root,
    {},
    {
      run: async (exe, args, options) => {
        calls.push({ exe, args, cwd: options.cwd });
        if (calls.length === 1) throw new Error('native tests failed');
        return '';
      },
    },
  );
  await assert.rejects(exec.prepare('nsh'), /CI suites failed/);
  assert(
    calls.some(
      ({ exe, args }) => exe === 'rustup' && args.join(' ') === 'target add wasm32-unknown-unknown',
    ),
  );
  assert.deepEqual(calls.at(-1), {
    exe: 'cargo',
    args: [
      'check',
      '--locked',
      '-p',
      'nsh-platform-web',
      '--target',
      'wasm32-unknown-unknown',
      '--no-default-features',
      '--features',
      'browser,linkable,dev,compiler,browser-tests',
    ],
    cwd: join(root, 'third-party/nsh'),
  });
  calls.length = 0;
  await assert.rejects(exec.verify('nsh'), /CI suites failed/);
  assert.equal(calls.length, 6);
  assert(calls.some(({ args }) => args.includes('--doc') && args.includes('--no-fail-fast')));
  assert(calls.some(({ args }) => args.includes('text') && args.includes('--no-fail-fast')));
  assert(calls.some(({ args }) => args.includes('browser_bootstrap')));
  const web = 'third-party/nsh/crates/nsh-platform-web/web';
  assert.deepEqual(calls.at(-2).args, [
    '--test',
    `${web}/nsh.test.mjs`,
    `${web}/browser/dom.test.mjs`,
    `${web}/mouse.test.mjs`,
    `${web}/local-time.test.mjs`,
    `${web}/touch-browser.test.mjs`,
  ]);
  assert.deepEqual(calls.at(-1).args, ['--test', `${web}/mouse-browser.test.mjs`]);
});

test('CI setup installs release tools and stages V8 archives via GitHub API with digest checks and 504 retries', async (t) => {
  const execAsync = promisify(execFile);
  const sha256 = (bytes) => `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
  const cpu = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  const exeSuffix = process.platform === 'win32' ? '.exe' : '';
  const nextestTarget =
    process.platform === 'darwin'
      ? 'universal-apple-darwin'
      : process.platform === 'linux'
        ? `${cpu}-unknown-linux-gnu`
        : `${cpu}-pc-windows-msvc`;
  const denyTarget =
    process.platform === 'darwin'
      ? `${cpu}-apple-darwin`
      : process.platform === 'linux'
        ? `${cpu}-unknown-linux-musl`
        : `${cpu}-pc-windows-msvc`;
  const hostTarget = `${cpu}-${
    { darwin: 'apple-darwin', linux: 'unknown-linux-gnu', win32: 'pc-windows-msvc' }[
      process.platform
    ]
  }`;
  const v8AssetName =
    process.platform === 'win32'
      ? `rusty_v8_simdutf_release_${hostTarget}.lib.gz`
      : `librusty_v8_simdutf_release_${hostTarget}.a.gz`;

  const workspaceDir = mkdtempSync(join(tmpdir(), 'maka-ci-api-setup-'));
  const makeTarGz = (entries) => {
    const buildDir = mkdtempSync(join(workspaceDir, 'tar-'));
    for (const [relativePath, content] of Object.entries(entries)) {
      const full = join(buildDir, relativePath);
      mkdirSync(dirname(full), { recursive: true });
      writeFileSync(full, content);
    }
    execFileSync('tar', ['-czf', '../archive.tar.gz', '.'], { cwd: buildDir });
    const bytes = readFileSync(join(buildDir, '../archive.tar.gz'));
    rmSync(join(buildDir, '../archive.tar.gz'), { force: true });
    rmSync(buildDir, { recursive: true, force: true });
    return bytes;
  };

  const nextestTar = makeTarGz({ [`cargo-nextest${exeSuffix}`]: 'nextest-binary-payload' });
  const denyTar = makeTarGz({
    [`cargo-deny-0.20.2-${denyTarget}/cargo-deny${exeSuffix}`]: 'deny-binary-payload',
  });
  const v8Archive = Buffer.from('prebuilt-v8-static-library-payload');
  const v8Bytes = gzipSync(v8Archive);

  const forgeTar = makeTarGz({
    [`bin/forge${exeSuffix}`]: 'forge-binary-payload',
    'manifest.json': JSON.stringify({ version: 'v0.42.0', rustc_toolchain: '1.101.0' }),
  });
  let corruptForge = true;
  let corruptNextest = false;
  let transient504Remaining = 1;
  let apiHits = 0;
  let baseUrl = '';
  const server = createServer((req, res) => {
    apiHits++;
    if (req.url.startsWith('/repos/')) {
      assert.equal(req.headers.authorization, 'Bearer test-gh-token');
    }
    if (
      transient504Remaining > 0 &&
      req.url === '/repos/EmbarkStudios/cargo-deny/releases/latest'
    ) {
      transient504Remaining--;
      res.writeHead(504).end('Gateway Time-out');
      return;
    }
    if (req.url === '/repos/0xtlt/forge/releases/latest') {
      res.end(
        JSON.stringify({
          assets: [
            {
              name: `forge-v0.42.0-${hostTarget}.tar.gz`,
              url: `${baseUrl}/repos/0xtlt/forge/releases/assets/4`,
              digest: sha256(forgeTar),
            },
          ],
        }),
      );
      return;
    }
    if (req.url === '/repos/0xtlt/forge/releases/assets/4') {
      assert.equal(req.headers.accept, 'application/octet-stream');
      res.end(corruptForge ? Buffer.from('corrupted') : forgeTar);
      return;
    }
    if (req.url === '/repos/EmbarkStudios/cargo-deny/releases/latest') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          assets: [
            {
              name: `cargo-deny-0.20.2-${denyTarget}.tar.gz`,
              url: `${baseUrl}/repos/EmbarkStudios/cargo-deny/releases/assets/1`,
              digest: sha256(denyTar),
            },
          ],
        }),
      );
      return;
    }
    if (req.url === '/repos/nextest-rs/nextest/releases/tags/cargo-nextest-0.9.100') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          assets: [
            {
              name: `cargo-nextest-0.9.100-${nextestTarget}.tar.gz`,
              url: `${baseUrl}/repos/nextest-rs/nextest/releases/assets/2`,
              digest: sha256(nextestTar),
            },
          ],
        }),
      );
      return;
    }
    if (req.url === '/repos/denoland/rusty_v8/releases/tags/v150.4.0') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          assets: [
            {
              name: v8AssetName,
              url: `${baseUrl}/repos/denoland/rusty_v8/releases/assets/3`,
              digest: sha256(v8Bytes),
            },
          ],
        }),
      );
      return;
    }
    if (req.url === '/repos/EmbarkStudios/cargo-deny/releases/assets/1') {
      assert.equal(req.headers.accept, 'application/octet-stream');
      res.writeHead(302, { Location: `${baseUrl}/blob/deny` }).end();
      return;
    }
    if (req.url === '/repos/nextest-rs/nextest/releases/assets/2') {
      assert.equal(req.headers.accept, 'application/octet-stream');
      res.writeHead(302, { Location: `${baseUrl}/blob/nextest` }).end();
      return;
    }
    if (req.url === '/repos/denoland/rusty_v8/releases/assets/3') {
      assert.equal(req.headers.accept, 'application/octet-stream');
      res.writeHead(302, { Location: `${baseUrl}/blob/v8` }).end();
      return;
    }
    if (req.url === '/blob/deny') {
      res.writeHead(200).end(denyTar);
      return;
    }
    if (req.url === '/blob/nextest') {
      res.writeHead(200).end(corruptNextest ? Buffer.from('corrupted') : nextestTar);
      return;
    }
    if (req.url === '/blob/v8') {
      res.writeHead(200).end(v8Bytes);
      return;
    }
    res.writeHead(404).end();
  });

  await new Promise((resolveListen) => server.listen(0, '127.0.0.1', resolveListen));
  baseUrl = `http://127.0.0.1:${server.address().port}`;
  const cargoHome = join(workspaceDir, 'cargo-home');
  const targetDir = join(workspaceDir, 'target');
  writeFileSync(
    join(workspaceDir, 'Cargo.lock'),
    'version = 4\n\n[[package]]\nname = "v8"\nversion = "150.4.0"\n',
  );
  const setupScript = fileURLToPath(new URL('./ci/setup.mjs', import.meta.url));
  const runSetup = (action, extraEnv = {}, nodeArgs = []) =>
    execAsync(process.execPath, [...nodeArgs, setupScript, action], {
      cwd: workspaceDir,
      env: {
        ...process.env,
        CARGO_HOME: cargoHome,
        CARGO_TARGET_DIR: join(workspaceDir, 'ignored-outer-target'),
        GH_TOKEN: 'test-gh-token',
        MAKA_CI_GITHUB_API: baseUrl,
        MAKA_CI_RETRY_DELAY_MS: '5',
        ...extraEnv,
      },
    });

  try {
    await t.test(
      'Forge rejects a corrupt download and exposes the verified binary as Cargo',
      async () => {
        const env = {
          HOME: workspaceDir,
          USERPROFILE: workspaceDir,
          MAKA_FORGE_HOME: '',
          FORGE_HOME: '',
          TMPDIR: workspaceDir,
          TEMP: workspaceDir,
          TMP: workspaceDir,
          GITHUB_PATH: join(workspaceDir, 'github-path'),
          GITHUB_ENV: join(workspaceDir, 'github-env'),
          RUST_TARGETS: '',
        };
        const preload = `
          import childProcess from 'node:child_process';
          import { syncBuiltinESMExports } from 'node:module';
          import assert from 'node:assert/strict';
          const { spawn } = childProcess;
          childProcess.spawn = (cmd, args, options) => {
            if (cmd !== 'rustup') return spawn(cmd, args, options);
            if (args[0] === 'toolchain') {
              assert.deepEqual(args.slice(1, 3), ['install', '1.101.0']);
              assert.ok(!args.includes('--target'));
              return spawn(process.execPath, ['-e', ''], options);
            }
            assert.deepEqual(args, ['which', '--toolchain', '1.101.0', 'cargo']);
            return spawn(process.execPath, ['-e', 'console.log("real-cargo")'], options);
          };
          syncBuiltinESMExports();
        `;
        const install = () =>
          runSetup('forge', env, [
            '--import',
            'data:text/javascript,' + encodeURIComponent(preload),
          ]);
        await assert.rejects(install(), /Digest mismatch/);
        assert.ok(!existsSync(env.GITHUB_PATH) && !existsSync(env.GITHUB_ENV));

        corruptForge = false;
        await install();
        const bin = readFileSync(env.GITHUB_PATH, 'utf8').trim();
        const home = dirname(bin);
        const cargo = join(bin, `cargo${exeSuffix}`);
        const forge = join(bin, `forge${exeSuffix}`);
        assert.equal(home, join(workspaceDir, '.forge'));
        assert.ok(existsSync(join(home, 'store')));
        assert.ok(existsSync(join(home, 'native-cache')));
        assert.equal(readFileSync(cargo, 'utf8'), 'forge-binary-payload');
        assert.equal(
          lstatSync(cargo, { bigint: true }).ino,
          lstatSync(forge, { bigint: true }).ino,
        );
        assert.deepEqual(
          new Set(readFileSync(env.GITHUB_ENV, 'utf8').trim().split('\n')),
          new Set([
            'RUSTUP_TOOLCHAIN=1.101.0',
            `FORGE_HOME=${home}`,
            'FORGE_CARGO=real-cargo',
            'MAKA_CI_FORGE_VERSION=v0.42.0',
            'FORGE_THREADS=1',
            ...(process.platform === 'win32' ? ['FORGE_EXPERIMENTAL_WINDOWS=1'] : []),
          ]),
        );
      },
    );

    await runSetup('tools', { MAKA_CI_ROLE: 'tooling', MAKA_CI_WORKSPACE: 'root' });
    assert.equal(
      readFileSync(join(cargoHome, 'bin', `cargo-deny${exeSuffix}`), 'utf8'),
      'deny-binary-payload',
    );
    assert.equal(transient504Remaining, 0, 'transient 504 must be retried');

    corruptNextest = true;
    await assert.rejects(
      runSetup('tools', {
        MAKA_CI_ROLE: 'replay',
        MAKA_CI_WORKSPACE: 'root',
        MAKA_CI_NEXTEST: '0.9.100',
      }),
      /Digest mismatch/,
    );
    assert.equal(existsSync(join(cargoHome, 'bin', `cargo-nextest${exeSuffix}`)), false);

    corruptNextest = false;
    await runSetup('tools', {
      MAKA_CI_ROLE: 'replay',
      MAKA_CI_WORKSPACE: 'root',
      MAKA_CI_NEXTEST: '0.9.100',
    });
    assert.equal(
      readFileSync(join(cargoHome, 'bin', `cargo-nextest${exeSuffix}`), 'utf8'),
      'nextest-binary-payload',
    );

    await runSetup('v8', { MAKA_CI_ROLE: 'packaging', MAKA_CI_WORKSPACE: 'root' });
    const expectedV8Url = `https://github.com/denoland/rusty_v8/releases/download/v150.4.0/${v8AssetName}`;
    const expectedV8Path = join(
      cargoHome,
      '.rusty_v8',
      expectedV8Url.replace(/[^0-9A-Za-z]/gu, '_'),
    );
    const objDir = join(targetDir, 'debug', 'gn_out', 'obj');
    const expectedLibPath = join(
      objDir,
      process.platform === 'win32' ? 'rusty_v8.lib' : 'librusty_v8.a',
    );
    const expectedSumPath = join(
      objDir,
      process.platform === 'win32' ? 'rusty_v8.sum' : 'librusty_v8.sum',
    );
    assert.deepEqual(readFileSync(expectedV8Path), v8Bytes);
    const buildObjDir = join(targetDir, 'debug', 'build', 'gn_out', 'obj');
    const buildLibPath = join(
      buildObjDir,
      process.platform === 'win32' ? 'rusty_v8.lib' : 'librusty_v8.a',
    );
    const buildSumPath = join(
      buildObjDir,
      process.platform === 'win32' ? 'rusty_v8.sum' : 'librusty_v8.sum',
    );
    assert.deepEqual(readFileSync(expectedLibPath), v8Archive);
    assert.equal(readFileSync(expectedSumPath, 'utf8'), expectedV8Url);
    assert.deepEqual(readFileSync(buildLibPath), v8Archive);
    assert.equal(readFileSync(buildSumPath, 'utf8'), expectedV8Url);
    assert.match(
      readFileSync(join(targetDir, 'CACHEDIR.TAG'), 'utf8'),
      /^Signature: 8a477f597d28d172789f06886806bc55\n/u,
    );

    const hitsBeforeRepeat = apiHits;
    await runSetup('v8', { MAKA_CI_ROLE: 'packaging', MAKA_CI_WORKSPACE: 'root' });
    assert.equal(apiHits, hitsBeforeRepeat, 'already-staged V8 archive must not hit network');

    rmSync(objDir, { recursive: true, force: true });
    await runSetup('v8', { MAKA_CI_ROLE: 'packaging', MAKA_CI_WORKSPACE: 'root' });
    assert.equal(
      apiHits,
      hitsBeforeRepeat,
      'missing target gn_out must hydrate from cached .rusty_v8 without network',
    );
    assert.deepEqual(readFileSync(expectedLibPath), v8Archive);
    assert.equal(readFileSync(expectedSumPath, 'utf8'), expectedV8Url);
  } finally {
    await new Promise((resolveClose) => server.close(resolveClose));
    rmSync(workspaceDir, { recursive: true, force: true });
  }
});

test('Linux consolidates root verification workers and reuses the root compiler cache read-only', () => {
  const plan = full();
  const worker = plan.workers.find((worker) => worker.id === 'linux-checks');
  assert.deepEqual(suites['linux-desktop'].packages, ['maka-desktop-shell']);
  assert.deepEqual(worker.suites, [
    'contracts',
    'product',
    'native-build',
    'native',
    'linux-desktop',
    'bridge',
    'harness-bench',
  ]);
  assert.equal(worker.dependencies, 'headless');
  assert.equal(worker.javascript, true);
  assert.equal(worker.cacheRole, 'root');
  assert.equal(worker.saveCache, false);
  for (const entry of plan.workers) {
    assert.equal(typeof entry.saveCache, 'boolean', entry.id);
  }
  const nshWorker = plan.workers.find((worker) => worker.id === 'nsh');
  assert.deepEqual(nshWorker.suites, ['nsh', 'linux-nsh']);
});

test('Linux platform and embedded icon inputs reach the display-backed desktop consumer', () => {
  const packages = [
    ['maka-desktop-shell', 'products/maka/desktop-shell'],
    ['nsh-platform-linux', 'third-party/nsh/crates/nsh-platform-linux'],
  ].map(([name, path]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, path, 'Cargo.toml'),
  }));
  const metadata = {
    root: {
      packages,
      workspace_members: packages.map(({ id }) => id),
      resolve: {
        nodes: [
          { id: 'maka-desktop-shell', deps: [{ pkg: 'nsh-platform-linux' }] },
          { id: 'nsh-platform-linux', deps: [] },
        ],
      },
    },
  };
  for (const path of [
    'products/maka/desktop-shell/src/linux.rs',
    'third-party/nsh/crates/nsh-platform-linux/src/app.rs',
    'third-party/nsh/crates/nsh-platform-linux/src/tray.rs',
    'products/maka/workbench/app/assets/maka.png',
  ]) {
    const plan = createPlan({
      root,
      changes: [path],
      metadata,
      revision: 'test',
      baseline: 'base',
    });
    assert.equal(plan.full, false, path);
    assert.ok(plan.suites['linux-desktop'], path);
    const worker = plan.workers.find(({ id }) => id === 'linux-checks');
    assert.ok(worker.suites.includes('linux-desktop'), path);
    assert.equal(worker.dependencies, 'headless');
    assert.equal(worker.javascript, true);
  }
});

test('frontend workbench edits stay scoped to UI/product consumers and skip unrelated backend/vendored suites', () => {
  const packages = [
    ['maka-workbench', 'products/maka/workbench'],
    ['maka-cli', 'products/maka/cli'],
    ['maka-agent-native', 'plugins/agent/native'],
    ['maka-terminal-shell', 'products/maka/terminal-shell'],
    ['maka-desktop-shell', 'products/maka/desktop-shell'],
  ].map(([name, directory]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, directory, 'Cargo.toml'),
  }));
  const plan = createPlan({
    root,
    revision: 'head',
    baseline: 'base',
    changes: ['products/maka/workbench/app/Conversation.tsx'],
    metadata: {
      root: {
        packages,
        workspace_members: packages.map((pkg) => pkg.id),
        resolve: {
          nodes: [
            { id: 'maka-workbench', deps: [] },
            { id: 'maka-cli', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-terminal-shell', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-desktop-shell', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-agent-native', deps: [] },
          ],
        },
      },
    },
  });
  assert.equal(plan.full, false);
  assert.ok(plan.suites.contracts);
  assert.ok(plan.suites.product);
  assert.ok(plan.suites.desktop);
  assert.match(plan.suites.root.filter, /package\(=maka-cli\)/);
  assert.match(plan.suites.root.filter, /package\(=maka-workbench\)/);
  assert.doesNotMatch(plan.suites.root.filter, /package\(=maka-agent-native\)/);

  const pluginUiPlan = createPlan({
    root,
    revision: 'head',
    baseline: 'base',
    changes: [
      'plugins/agent/composer/ui/Composer.tsx',
      'products/maka/workbench/app/MarkdownBody.tsx',
    ],
    metadata: {
      root: {
        packages,
        workspace_members: packages.map((pkg) => pkg.id),
        resolve: {
          nodes: [
            { id: 'maka-workbench', deps: [] },
            { id: 'maka-cli', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-terminal-shell', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-desktop-shell', deps: [{ pkg: 'maka-workbench' }] },
            { id: 'maka-agent-native', deps: [] },
          ],
        },
      },
    },
  });
  assert.equal(pluginUiPlan.full, false);
  assert.match(pluginUiPlan.suites.root.filter, /package\(=maka-workbench\)/);
  assert.doesNotMatch(pluginUiPlan.suites.root.filter, /package\(=maka-agent-native\)/);
  assert.equal(plan.suites.bridge, undefined);
  assert.equal(plan.suites['agent-execution'], undefined);
  assert.equal(plan.suites['windows-skills'], undefined);
  assert.equal(plan.suites.nsh, undefined);
  assert.equal(plan.suites.termina, undefined);
});

test('branch push with fullRoot keeps full root coverage while skipping untouched vendored workspaces', () => {
  const packages = [
    ['maka-agent-native', 'plugins/agent/native'],
    ['maka-cli', 'products/maka/cli'],
  ].map(([name, directory]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, directory, 'Cargo.toml'),
  }));
  const plan = createPlan({
    root,
    revision: 'head',
    baseline: 'base',
    fullRoot: true,
    changes: ['plugins/agent/native/src/owner.rs'],
    metadata: {
      root: {
        packages,
        workspace_members: packages.map((pkg) => pkg.id),
        resolve: {
          nodes: [
            { id: 'maka-agent-native', deps: [] },
            { id: 'maka-cli', deps: [{ pkg: 'maka-agent-native' }] },
          ],
        },
      },
    },
  });
  assert.equal(plan.full, false);
  assert.equal(plan.suites.root.filter, 'all()');
  assert.ok(plan.workers.some((w) => w.id === 'linux-checks'));
  assert.ok(plan.workers.some((w) => w.id === 'native-macos'));
  assert.ok(plan.workers.some((w) => w.id === 'native-windows'));
  assert.ok(!plan.workers.some((w) => w.id === 'nsh'));
  assert.ok(!plan.workers.some((w) => w.id === 'macos-nsh'));
  assert.ok(!plan.workers.some((w) => w.id === 'windows-nsh'));
  assert.ok(!plan.workers.some((w) => w.id === 'termina'));
});

test('scoped native workers compile once with one unified Cargo feature scope', async () => {
  const plan = full();
  const worker = plan.workers.find((entry) => entry.id === 'native-macos');
  const helperDir = mkdtempSync(join(tmpdir(), 'maka-ci-scope-helpers-'));
  try {
    const makaBin = join(helperDir, 'maka');
    const pyBin = join(helperDir, 'maka-python-worker');
    writeFileSync(makaBin, '');
    writeFileSync(pyBin, '');
    const calls = [];
    const exec = executor(root, worker, {
      run: async (exe, args) => {
        calls.push({ exe, args });
        if (args[0] === 'build' && args.includes('--message-format=json-render-diagnostics')) {
          return [
            JSON.stringify({
              reason: 'compiler-artifact',
              target: { name: 'maka', kind: ['bin'] },
              profile: { test: false },
              executable: makaBin,
            }),
            JSON.stringify({
              reason: 'compiler-artifact',
              target: { name: 'maka-python-worker', kind: ['bin'] },
              profile: { test: false },
              executable: pyBin,
            }),
          ].join('\n');
        }
        return '';
      },
    });
    await exec.prepareWorker(worker.suites, plan.suites);
    assert.equal(calls.length, 2);
    assert.deepEqual(calls[0], {
      exe: 'cargo',
      args: [
        'nextest',
        'run',
        ...worker.cargoScope,
        '--lib',
        '--bin',
        'maka',
        '--test',
        'blackbox',
        '--bin',
        'maka-desktop-shell',
        '--test',
        'open_directly',
        '--test',
        'native-desktop',
        '--test',
        'native-pixels',
        '--no-run',
      ],
    });
    assert.deepEqual(calls[1], {
      exe: 'cargo',
      args: [
        'build',
        ...worker.cargoScope,
        '--bin',
        'maka',
        '--bin',
        'maka-python-worker',
        '--message-format=json-render-diagnostics',
      ],
    });
  } finally {
    rmSync(helperDir, { recursive: true, force: true });
  }
});

test('memory resolver prompt changes reach native and product consumers', () => {
  const path = 'plugins/agent/native/src/owner/memory/resolution-prompt.md';
  assert.equal(documentation(path), false);
  const packages = [
    ['maka-agent-native', 'plugins/agent/native'],
    ['maka-cli', 'products/maka/cli'],
  ].map(([name, directory]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, directory, 'Cargo.toml'),
  }));
  const plan = createPlan({
    root,
    revision: 'head',
    baseline: 'base',
    changes: [path],
    metadata: {
      root: {
        packages,
        workspace_members: packages.map((pkg) => pkg.id),
        resolve: {
          nodes: [
            { id: 'maka-agent-native', deps: [] },
            { id: 'maka-cli', deps: [{ pkg: 'maka-agent-native' }] },
          ],
        },
      },
    },
  });
  assert.equal(plan.full, false);
  assert.match(plan.suites.root.filter, /package\(=maka-agent-native\)/);
  assert.match(plan.suites.root.filter, /package\(=maka-cli\)/);
});

test('every root suite package reference matches a real workspace crate', () => {
  const metadata = JSON.parse(
    execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
      cwd: root,
      maxBuffer: 50 * 1024 * 1024,
    }),
  );
  const actual = new Set(metadata.packages.map((pkg) => pkg.name));
  const missing = [];
  for (const [id, suite] of Object.entries(suites)) {
    if (suite.workspace !== 'root') continue;
    const refs = [
      ...(Array.isArray(suite.packages) ? suite.packages : []),
      ...(suite.extraInputPackages ?? []).flatMap((entry) => entry.packages),
    ];
    for (const pkg of refs) {
      if (!actual.has(pkg)) missing.push(`${id}:${pkg}`);
    }
  }
  for (const pkg of iosValidation.packages) {
    if (!actual.has(pkg)) missing.push(`ios:${pkg}`);
  }
  assert.deepEqual(missing, []);
});

test('fast PR check runs formatting, ASF headers, migration lock, i18n, oracle guard, comment hygiene, and zero-dep script tests without npm dependencies', async () => {
  const calls = [];
  const exec = executor(root, {}, { run: async (exe, args) => calls.push({ exe, args }) });
  await exec.check('pr');
  assert.deepEqual(calls.slice(0, 7), [
    { exe: 'cargo', args: ['fmt', '--all', '--', '--check'] },
    { exe: 'rustfmt', args: ['--check', '--edition', '2024', 'scripts/ci/archive-lock.rs'] },
    { exe: process.execPath, args: ['scripts/asf-license-headers.mjs', 'check'] },
    { exe: process.execPath, args: ['scripts/rust/migration-lock.mjs', 'check'] },
    { exe: process.execPath, args: ['scripts/i18n/check.mjs'] },
    { exe: process.execPath, args: ['scripts/ci/oracle-guard.mjs', 'check'] },
    { exe: process.execPath, args: ['scripts/ci/comment-hygiene.mjs', 'check'] },
  ]);
  assert.equal(calls.length, 8);
  assert.equal(calls[7].exe, process.execPath);
  assert.equal(calls[7].args[0], '--test');
  const testArgs = calls[7].args.map((arg) => arg.replaceAll('\\', '/'));
  assert.ok(testArgs.includes('scripts/ci/oracle-guard.test.mjs'));
  assert.ok(testArgs.includes('scripts/ci/comment-hygiene.test.mjs'));
});

test('invariants check batches shared test targets and rejects missing test binaries', async () => {
  const calls = [];
  const exec = executor(
    root,
    {},
    {
      run: async (exe, args) => {
        calls.push({ exe, args });
        const packages = args.filter((arg) => arg === '-p').length;
        return 'test result: ok. 1 passed; 0 failed\n'.repeat(packages);
      },
    },
  );
  await exec.check('invariants');
  assert.equal(calls.length, 3);
  assert.deepEqual(calls[0].args, [
    'test',
    '--locked',
    '-p',
    'maka-provider-protocol',
    '-p',
    'maka-sandbox',
    '-p',
    'apply-patch',
    '-p',
    'maka-scheduler',
    '-p',
    'maka-plugin-core',
    '--test',
    'invariants',
  ]);
  assert.deepEqual(calls[1].args, [
    'test',
    '--locked',
    '-p',
    'maka-event-log',
    '--test',
    'content_invariants',
  ]);
  assert.deepEqual(calls[2].args, [
    'test',
    '--locked',
    '-p',
    'maka-agent-engine',
    '--lib',
    'reconcile::invariants',
  ]);
  const short = executor(
    root,
    {},
    {
      run: async () => 'test result: ok. 1 passed; 0 failed\n',
    },
  );
  await assert.rejects(short.check('invariants'), /fewer than 5 test binaries/u);
});

test('pure-TS PR typecheck covers plugin-sdk, maka-ui, bundle, and workbench/UI plugins without cargo', async () => {
  const calls = [];
  const exec = executor(root, {}, { run: async (exe, args) => calls.push({ exe, args }) });
  await exec.check('typecheck-ts');
  assert.equal(calls.length, 7);
  assert.deepEqual(calls.slice(0, 2), [
    { exe: process.execPath, args: ['scripts/ui-button-imports.mjs'] },
    { exe: process.execPath, args: ['scripts/ui-design-guards.mjs'] },
  ]);
  assert.equal(calls[2].exe, process.execPath);
  assert.equal(calls[2].args[0], '--test');
  assert.ok(
    calls[2].args
      .slice(1)
      .map((entry) => entry.replaceAll('\\', '/'))
      .includes('packages/maka-ui/tests/recipes.test.mjs'),
    'PR typecheck-ts must execute packages/maka-ui/tests/*.test.mjs',
  );
  assert.deepEqual(calls.slice(3), [
    {
      exe: process.execPath,
      args: [
        'node_modules/typescript/bin/tsc',
        '-p',
        'packages/plugin-sdk/tsconfig.acceptance.json',
      ],
    },
    {
      exe: process.execPath,
      args: ['node_modules/typescript/bin/tsc', '-p', 'packages/maka-ui/tsconfig.json'],
    },
    {
      exe: process.execPath,
      args: ['node_modules/typescript/bin/tsc', '-p', 'products/maka/bundle/tsconfig.json'],
    },
    {
      exe: process.execPath,
      args: ['node_modules/typescript/bin/tsc', '-p', 'products/maka/workbench/tsconfig.json'],
    },
  ]);
});

test('packages/maka-ui changes route incrementally to UI product consumers, contracts, and product suites', () => {
  const planned = createPlan({
    root,
    changes: ['packages/maka-ui/src/tokens/look.ts'],
    metadata: {},
    revision: 'HEAD',
  });
  assert.equal(planned.full, false);
  assert.ok(planned.suites.root);
  assert.ok(planned.suites.contracts);
  assert.ok(planned.suites.product);
  assert.match(planned.suites.root.filter, /package\(=maka-workbench\)/);
  assert.match(planned.suites.root.filter, /package\(=maka-ui-build\)/);
});

test('scheduled CI events plan full validation across all maintained workers', {
  skip: !existsSync(join(root, '.git')) && 'planning reads the Git revision of a checkout',
}, async () => {
  const planned = await planCi({ event: 'schedule' });
  assert.equal(planned.full, true);
  assert.equal(planned.baseline, null);
  assert.ok(planned.suites.root);
  assert.ok(planned.suites.tooling);
  assert.deepEqual(
    planned.workers.map((worker) => worker.id),
    workers.map((worker) => worker.id),
  );
});

function parseYamlScalar(raw, lineNumber) {
  const trimmed = raw.trim();
  assert.ok(trimmed.length > 0, `Empty YAML list item at line ${lineNumber}`);
  if (trimmed.startsWith('"')) {
    let value = '';
    let closed = false;
    let index = 1;
    for (; index < trimmed.length; index += 1) {
      const ch = trimmed[index];
      if (ch === '\\') {
        assert.ok(
          index + 1 < trimmed.length,
          `Unterminated escape in double-quoted YAML item at line ${lineNumber}`,
        );
        value += trimmed[++index];
      } else if (ch === '"') {
        closed = true;
        index += 1;
        break;
      } else {
        value += ch;
      }
    }
    assert.ok(closed, `Unterminated double-quoted YAML item at line ${lineNumber}: ${trimmed}`);
    const trailing = trimmed.slice(index).trim();
    assert.ok(
      !trailing || trailing.startsWith('#'),
      `Unexpected trailing content in YAML item at line ${lineNumber}: ${trailing}`,
    );
    return value;
  }
  if (trimmed.startsWith("'")) {
    let value = '';
    let closed = false;
    let index = 1;
    for (; index < trimmed.length; index += 1) {
      if (trimmed[index] === "'") {
        if (trimmed[index + 1] === "'") {
          value += "'";
          index += 1;
        } else {
          closed = true;
          index += 1;
          break;
        }
      } else {
        value += trimmed[index];
      }
    }
    assert.ok(closed, `Unterminated single-quoted YAML item at line ${lineNumber}: ${trimmed}`);
    const trailing = trimmed.slice(index).trim();
    assert.ok(
      !trailing || trailing.startsWith('#'),
      `Unexpected trailing content in YAML item at line ${lineNumber}: ${trailing}`,
    );
    return value;
  }
  const commentIndex = trimmed.search(/\s+#/);
  const unquoted = (commentIndex === -1 ? trimmed : trimmed.slice(0, commentIndex)).trim();
  assert.ok(
    unquoted.length > 0 &&
      !unquoted.startsWith('#') &&
      !/^[\[{]/.test(unquoted) &&
      !/["']/.test(unquoted),
    `Unsupported unquoted YAML list item at line ${lineNumber}: ${trimmed}`,
  );
  return unquoted;
}

function parseYamlEventPaths(source, eventName) {
  const lines = source.split(/\r?\n/);
  const eventPattern = new RegExp(`^(\\s*)${eventName}:(?:\\s+#.*)?\\s*$`);
  const eventIndex = lines.findIndex((line) => eventPattern.test(line));
  assert.notEqual(eventIndex, -1, `Could not find event ${eventName}:`);
  const eventIndent = eventPattern.exec(lines[eventIndex])[1].length;
  let pathsIndex = -1;
  let pathsIndent = -1;
  for (let i = eventIndex + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const indent = /^(\s*)/.exec(line)[1].length;
    if (indent <= eventIndent) break;
    const match = /^(\s*)paths:(?:\s+&\S+)?(?:\s+#.*)?\s*$/.exec(line);
    if (match) {
      pathsIndex = i;
      pathsIndent = match[1].length;
      break;
    }
  }
  assert.notEqual(pathsIndex, -1, `Could not find paths: under ${eventName}:`);
  const items = [];
  for (let i = pathsIndex + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const indent = /^(\s*)/.exec(line)[1].length;
    if (indent <= pathsIndent) break;
    const match = /^\s*-\s+(.*)$/.exec(line);
    assert.ok(
      match,
      `Unrecognized YAML list entry in ${eventName}.paths at line ${i + 1}: ${line}`,
    );
    items.push(parseYamlScalar(match[1], i + 1));
  }
  assert.ok(items.length > 0, `YAML list ${eventName}.paths must not be empty`);
  return items;
}

test('shared history and Room changes select iOS without selecting it for unrelated Workbench UI', () => {
  const rootFilter = (path) => {
    const plan = createPlan({
      root,
      changes: [path],
      metadata: {},
      revision: 'test',
      baseline: 'base',
    });
    return plan.suites.root?.filter ?? '';
  };
  const selectsIos = (file) =>
    rootFilter('products/maka/workbench/app/' + file).includes('package(=maka-ios-shell)');
  assert.ok(selectsIos('agentLoader.ts'));
  assert.ok(selectsIos('bakaChoicesCore.ts'));
  assert.ok(selectsIos('history.ts'));
  assert.ok(
    rootFilter('plugins/shared/queueOrder.ts').includes('package(=maka-ios-shell)'),
    'plugins/shared/queueOrder.ts must select maka-ios-shell',
  );
  assert.ok(selectsIos('roomMessage.ts'));
  assert.ok(selectsIos('skillTokenText.ts'));
  assert.ok(selectsIos('streamPacing.ts'));
  for (const sharedPath of [
    'plugins/shared/composerCommands.ts',
    'plugins/shared/duration.ts',
    'plugins/shared/modelGroupingCore.ts',
    'plugins/shared/queueOrder.ts',
    'plugins/shared/sessionNesting.ts',
    'plugins/shared/streamPacing.ts',
    'plugins/shared/ui/agentLoader.ts',
    'plugins/shared/ui/bakaAppearance.ts',
    'plugins/shared/ui/bakaTranscriptCore.ts',
    'plugins/shared/ui/bakaWorkbenchCore.ts',
    'plugins/shared/ui/history.ts',
    'plugins/shared/ui/modelSelectionCore.ts',
    'plugins/shared/ui/roomMessage.ts',
    'plugins/shared/ui/skillTokenText.ts',
    'plugins/shared/ui/text-value.ts',
  ]) {
    assert.ok(
      rootFilter(sharedPath).includes('package(=maka-ios-shell)'),
      'expected mobile CI selection for ' + sharedPath,
    );
  }
  assert.equal(selectsIos('Conversation.tsx'), false);
  assert.deepEqual(
    parseYamlEventPaths(
      [
        '  push:',
        '    paths: # comment',
        '      - "products/maka/workbench/app/a.ts" # inline',
        "      - 'products/maka/workbench/app/b.ts' # single",
        '      - products/maka/workbench/app/c.ts # bare',
        '  pull_request:',
      ].join('\n'),
      'push',
    ),
    [
      'products/maka/workbench/app/a.ts',
      'products/maka/workbench/app/b.ts',
      'products/maka/workbench/app/c.ts',
    ],
  );
  assert.throws(() =>
    parseYamlEventPaths(
      ['  push:', '    paths:', '      not-a-list-item', '  pull_request:'].join('\n'),
      'push',
    ),
  );
  let shared;
  for (const name of ['ios-ipa', 'android-apk']) {
    const workflow = readFileSync(join(root, '.github/workflows', name + '.yml'), 'utf8');
    for (const eventName of ['push', 'pull_request']) {
      const paths = parseYamlEventPaths(workflow, eventName).filter(
        (entry) =>
          /\.tsx?$/.test(entry) &&
          (entry.startsWith('products/maka/workbench/') || entry.startsWith('plugins/')),
      );
      assert.ok(paths.length > 0, eventName);
      shared ??= new Set(paths);
      assert.deepEqual(new Set(paths), shared, name + ' ' + eventName);
    }
  }
  const suiteShared = new Set(
    suites.root.extraInputPackages
      .filter((entry) => entry.packages.includes('maka-mobile-core'))
      .flatMap((entry) => entry.inputs)
      .filter(
        (entry) =>
          /\.tsx?$/.test(entry) &&
          (entry.startsWith('products/maka/workbench/') || entry.startsWith('plugins/')),
      ),
  );
  assert.deepEqual(shared, suiteShared, 'mobile workflows and suites.mjs shared TS inputs');
  for (const file of [
    'bakaChoicesCore.ts',
    'bakaTranscriptCore.ts',
    'modelGroupingCore.ts',
    'modelSelectionCore.ts',
    'roleSettingsCore.ts',
  ]) {
    assert.ok(shared.has('products/maka/workbench/app/' + file), 'missing mobile input: ' + file);
  }
  for (const path of shared) {
    assert.ok(!path.includes('*'), 'Unexpected shared TS wildcard: ' + path);
    const filter = rootFilter(path);
    for (const pkg of ['maka-mobile-core', 'maka-ios-shell', 'maka-android-shell']) {
      assert.ok(filter.includes('package(=' + pkg + ')'), path + ' must select ' + pkg);
    }
  }
});

test('harness-bench changes stay scoped to linux-checks and run all harness-bench tests with maka-mock-ai', async () => {
  for (const input of [
    'tools/harness-bench/run.mjs',
    'tools/harness-bench/bench.test.mjs',
    'tools/harness-bench/maka-ipc.test.mjs',
  ]) {
    const plan = createPlan({
      root,
      changes: [input],
      metadata: {},
      revision: 'test',
      baseline: 'base',
    });
    assert.equal(plan.full, false, input);
    assert.deepEqual(Object.keys(plan.suites).sort(), ['harness-bench', 'tooling'], input);
    assert.deepEqual(
      plan.workers.map((worker) => ({ id: worker.id, suites: worker.suites })),
      [{ id: 'linux-checks', suites: ['harness-bench'] }],
      input,
    );
  }
  const calls = [];
  const exec = executor(root, {}, { run: async (exe, args) => calls.push({ exe, args }) });
  await exec.prepare('harness-bench');
  await exec.verify('harness-bench');
  assert.deepEqual(calls[0], {
    exe: 'cargo',
    args: ['build', '--locked', '-p', 'maka-mock-ai', '--bin', 'maka-mock-ai'],
  });
  assert.equal(calls[1].exe, process.execPath);
  assert.equal(calls[1].args[0], '--test');
  const suiteTests = calls[1].args.slice(1).map((file) => file.replaceAll('\\', '/'));
  assert.deepEqual(suiteTests, [
    'tools/harness-bench/bench.test.mjs',
    'tools/harness-bench/maka-ipc.test.mjs',
    'tools/harness-bench/shared-servers.test.mjs',
  ]);
  const toolingCalls = [];
  await executor(root, {}, { run: async (exe, args) => toolingCalls.push({ exe, args }) }).check(
    'tooling-tests',
  );
  const toolingFiles = toolingCalls[0].args.slice(1).map((file) => file.replaceAll('\\', '/'));
  assert.ok(toolingFiles.includes('tools/harness-bench/maka-ipc.test.mjs'));
  assert.ok(toolingFiles.includes('tools/harness-bench/shared-servers.test.mjs'));
  assert.equal(toolingFiles.includes('tools/harness-bench/bench.test.mjs'), false);
});

test('optional Live Activity packaging changes retain the full unmapped plan', () => {
  const plan = createPlan({
    root,
    changes: ['scripts/rust/package-ios-live-activity.mjs'],
    metadata: {},
    revision: 'test',
    baseline: 'base',
  });
  assert.equal(plan.full, true);
  assert.deepEqual(
    plan.workers.map((worker) => worker.id),
    workers.map((worker) => worker.id),
  );
  assert.ok(plan.reasons.includes('unmapped input: scripts/rust/package-ios-live-activity.mjs'));
});

test('iOS PR workflow validates optional packaging without releasing an IPA', () => {
  const workflow = readFileSync(join(root, '.github/workflows/ios-ipa.yml'), 'utf8');
  const push = workflow.split('  push:\n')[1].split('\n  pull_request:\n')[0];
  const pr = workflow.split('  pull_request:\n')[1].split('\npermissions:')[0];
  assert.match(push, /^    branches: \[main\]\n    paths:\n/);
  assert.match(pr, /^    branches: \[main\]\n    paths:\n/);
  const pushInputs = parseYamlEventPaths(workflow, 'push');
  const prInputs = parseYamlEventPaths(workflow, 'pull_request');
  for (const [, action] of workflow.matchAll(/uses: \.\/(\.github\/actions\/[^\s]+)/g)) {
    assert.ok(pushInputs.includes(`${action}/action.yml`), `push: ${action}`);
    assert.ok(prInputs.includes(`${action}/action.yml`), `pull_request: ${action}`);
  }
  for (const input of [
    'scripts/rust/package-ios-live-activity.mjs',
    'products/maka/workbench/app/roleSettingsCore.ts',
    'products/maka/workbench/app/roomMessage.ts',
    'plugins/shared/userMessagePreview.ts',
    'products/maka/workbench/app/messageExportSelectionCore.ts',
    'products/maka/workbench/app/agentLoader.ts',
    'products/maka/workbench/app/streamPacing.ts',
    '.github/workflows/ios-ipa.yml',
  ]) {
    assert.ok(pushInputs.includes(input), `push: ${input}`);
    assert.ok(prInputs.includes(input), `pull_request: ${input}`);
  }
  for (const iosNsh of [
    'third-party/nsh/crates/nsh-core/**',
    'third-party/nsh/crates/nsh-macros/**',
    'third-party/nsh/crates/nsh-platform-apple/**',
    'third-party/nsh/crates/nsh-platform-ios/**',
  ]) {
    assert.ok(prInputs.includes(iosNsh), `pull_request should keep ${iosNsh}`);
  }
  for (const mainOnly of [
    'Cargo.toml',
    'Cargo.lock',
    'package.json',
    'package-lock.json',
    'scripts/ci.mjs',
    'scripts/ci/**',
    'packages/plugin-sdk/**',
    'third-party/nsh/**',
  ]) {
    assert.ok(pushInputs.includes(mainOnly), `push should keep ${mainOnly}`);
    assert.equal(prInputs.includes(mainOnly), false, `pull_request should omit ${mainOnly}`);
  }
  assert.match(
    workflow,
    /- name: Validate iOS shell and packaging\n\s+run: node scripts\/ci\.mjs check ios/,
  );
  assert.match(
    workflow,
    /- name: Build and verify IPA\n\s+if: github\.event_name != 'pull_request'/,
  );
  assert.match(workflow, /id: upload\n\s+if: github\.event_name != 'pull_request'/);
});

test('iOS and tooling checks discover app behavior tests alongside packaging tests', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'maka-ios-validation-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const app = 'products/maka/mobile-core/tests/chat.test.ts';
  for (const file of [app, iosValidation.scriptTest]) {
    mkdirSync(dirname(join(dir, file)), { recursive: true });
    writeFileSync(join(dir, file), '');
  }
  for (const check of ['ios', 'tooling-tests']) {
    const files = [];
    await executor(
      dir,
      {},
      {
        run: async (exe, args) => {
          if (exe === process.execPath && args[0] === '--test')
            files.push(...args.slice(1).map((file) => file.replaceAll('\\', '/')));
        },
      },
    ).check(check);
    assert.deepEqual(files.sort(), [app, iosValidation.scriptTest], check);
  }
});

test('an iOS app-only change runs the TypeScript contracts suite', () => {
  const pkg = {
    id: 'ios',
    name: 'maka-ios-shell',
    manifest_path: join(root, 'products/maka/ios-shell/Cargo.toml'),
  };
  for (const input of [
    'products/maka/mobile-core/app/Entry.tsx',
    'products/maka/mobile-core/locales/en.json',
  ]) {
    const plan = createPlan({
      root,
      changes: [input],
      metadata: {
        root: {
          packages: [pkg],
          workspace_members: [pkg.id],
          resolve: { nodes: [{ id: pkg.id, deps: [] }] },
        },
      },
      revision: 'test',
      baseline: 'base',
    });
    assert.equal(plan.full, false);
    assert.ok(plan.suites.contracts, input);
  }
});

test('Android APK workflow narrows pull_request paths to Android-dependent crates and gates protected signing', () => {
  const workflow = readFileSync(join(root, '.github/workflows/android-apk.yml'), 'utf8');
  const push = workflow.split('  push:\n')[1].split('\n  pull_request:\n')[0];
  const pr = workflow.split('  pull_request:\n')[1].split('\npermissions:')[0];
  assert.match(push, /^    branches: \[main\]\n    paths:\n/);
  assert.match(pr, /^    branches: \[main\]\n    paths:\n/);
  const pushInputs = parseYamlEventPaths(workflow, 'push');
  const prInputs = parseYamlEventPaths(workflow, 'pull_request');
  for (const [, action] of workflow.matchAll(/uses: \.\/(\.github\/actions\/[^\s]+)/g)) {
    assert.ok(pushInputs.includes(`${action}/action.yml`), `push: ${action}`);
    assert.ok(prInputs.includes(`${action}/action.yml`), `pull_request: ${action}`);
  }
  for (const input of [
    'products/maka/mobile-core/**',
    'products/maka/android-shell/**',
    'platform/operation-id/**',
    'platform/plugin-core/**',
    'platform/remote-*/**',
    'plugins/shared/MirrorBrowser.tsx',
    'plugins/shared/ServerEnrollmentForm.tsx',
    'plugins/shared/makaServer.ts',
    'plugins/shared/queueOrder.ts',
    'products/maka/workbench/app/bakaChoicesCore.ts',
    'products/maka/workbench/app/roleSettingsCore.ts',
    'products/maka/workbench/app/roomSpacesCore.ts',
    'products/maka/workbench/app/workerProgress.ts',
    'scripts/rust/package-android.mjs',
    'scripts/rust/package-android.test.mjs',
    '.github/workflows/android-apk.yml',
  ]) {
    assert.ok(pushInputs.includes(input), `push: ${input}`);
    assert.ok(prInputs.includes(input), `pull_request: ${input}`);
  }
  for (const androidNsh of [
    'third-party/nsh/crates/nsh-base/**',
    'third-party/nsh/crates/nsh-core/**',
    'third-party/nsh/crates/nsh-engine/**',
    'third-party/nsh/crates/nsh-macros/**',
    'third-party/nsh/crates/nsh-platform-android/**',
    'packages/plugin-sdk/src/index.ts',
    'packages/plugin-sdk/src/message-prediction.ts',
    'packages/plugin-sdk/src/composer-view.ts',
    'packages/plugin-sdk/src/generated/runtime.ts',
    'packages/plugin-sdk/src/generated/methods.ts',
  ]) {
    assert.ok(prInputs.includes(androidNsh), `pull_request should keep ${androidNsh}`);
  }
  for (const appleOnly of [
    'third-party/nsh/crates/nsh-platform-apple/**',
    'third-party/nsh/crates/nsh-platform-ios/**',
    'products/maka/ios-shell/**',
  ]) {
    assert.equal(prInputs.includes(appleOnly), false, `pull_request should omit ${appleOnly}`);
  }
  for (const mainOnly of [
    'Cargo.toml',
    'Cargo.lock',
    'package.json',
    'package-lock.json',
    'scripts/ci.mjs',
    'scripts/ci/**',
    'packages/plugin-sdk/**',
    'third-party/nsh/**',
  ]) {
    assert.ok(pushInputs.includes(mainOnly), `push should keep ${mainOnly}`);
    assert.equal(prInputs.includes(mainOnly), false, `pull_request should omit ${mainOnly}`);
  }
  assert.match(workflow, /runs-on: ubuntu-latest/);
  assert.match(workflow, /node scripts\/ci\/setup\.mjs apt-install clang libclang-dev llvm-dev/);
  assert.match(workflow, /LIBCLANG_PATH=\$\(\/usr\/bin\/llvm-config --libdir\)/);
  assert.match(
    workflow,
    /if: github\.event_name == 'workflow_dispatch' && inputs\.sign && github\.ref == 'refs\/heads\/main' && github\.ref_protected/,
  );
  assert.match(workflow, /environment: android-release/);
  const asfYaml = readFileSync(join(root, '.asf.yaml'), 'utf8');
  const androidReleaseEnv = asfYaml.split('    android-release:\n')[1]?.split('\n    nightly:')[0];
  assert.ok(androidReleaseEnv, '.asf.yaml should declare protected android-release environment');
  assert.match(androidReleaseEnv, /prevent_self_review: true/);
  assert.match(androidReleaseEnv, /- name: main\n\s+type: branch/);
  assert.doesNotMatch(workflow, /--ks-pass|--key-pass/);
  assert.match(workflow, /- name: Remove Android signing material\n\s+if: always\(\)/);
  for (const [, uses] of workflow.matchAll(/uses:\s+([^\s]+)/g)) {
    assert.ok(
      uses.startsWith('actions/') || uses.startsWith('./.github/actions/'),
      `unexpected third-party action in android-apk.yml: ${uses}`,
    );
  }
});

test('Nightly keeps Android unsigned and release isolates Android signing with unsigned fallback', () => {
  const buildArtifacts = readFileSync(
    join(root, '.github/workflows/build-release-artifacts.yml'),
    'utf8',
  );
  const nightly = readFileSync(join(root, '.github/workflows/nightly.yml'), 'utf8');
  const release = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8');

  const androidBuildJob = buildArtifacts
    .split('  build-android:\n')[1]
    ?.split('\n  compat-gate:')[0];
  assert.ok(androidBuildJob, 'build-release-artifacts.yml should define build-android');
  assert.match(androidBuildJob, /runs-on: ubuntu-latest/);
  assert.match(
    androidBuildJob,
    /node scripts\/ci\/setup\.mjs apt-install clang libclang-dev llvm-dev/,
  );
  assert.match(androidBuildJob, /LIBCLANG_PATH=\$\(\/usr\/bin\/llvm-config --libdir\)/);
  assert.match(androidBuildJob, /--profile release/);
  assert.match(androidBuildJob, /--unsigned/);
  assert.match(androidBuildJob, /Maka-nightly-android-arm64-unsigned\.apk/);
  assert.match(androidBuildJob, /Maka-\$\{VERSION\}-android-arm64-unsigned\.apk/);
  assert.match(androidBuildJob, /name: \$\{\{ inputs\.channel \}\}-pkg-android-arm64/);
  assert.doesNotMatch(androidBuildJob, /secrets\./);

  const requiredSecrets = [
    'ANDROID_KEYSTORE_BASE64',
    'ANDROID_KEYSTORE_PASSWORD',
    'ANDROID_KEY_ALIAS',
    'ANDROID_KEY_PASSWORD',
  ];
  for (const secret of requiredSecrets) {
    assert.doesNotMatch(
      nightly,
      new RegExp(secret),
      `nightly.yml must not reference Android signing secret ${secret}`,
    );
    assert.match(
      release,
      new RegExp(`${secret}: \\$\\{\\{ secrets\\.${secret} \\}\\}`),
      `release.yml should pass ${secret} via env`,
    );
  }
  assert.doesNotMatch(nightly, /--sign-apk|--allow-debug-signing/);
  assert.match(release, /--sign-apk/);
  assert.doesNotMatch(release, /--ks-pass|--key-pass|--allow-debug-signing/);
  assert.match(
    release,
    /::notice::Android signing secrets not configured in release environment; publishing unsigned Android APK/,
  );
  assert.match(release, /rm -f "\$unsigned_apk"/);
  assert.match(release, /- name: Remove Android signing material\n\s+if: always\(\)/);
});

test('CI setup keys support standard LLVM builds without MAKA_CI_FORGE_VERSION and isolate them from Forge keys', async (t) => {
  const scratch = mkdtempSync(join(tmpdir(), 'maka-ci-keys-'));
  t.after(() => rmSync(scratch, { recursive: true, force: true }));
  const setupScript = fileURLToPath(new URL('./ci/setup.mjs', import.meta.url));
  const readOutputs = async (extraEnv) => {
    const outFile = join(scratch, `out-${Math.random().toString(16).slice(2)}`);
    const env = {
      ...process.env,
      GITHUB_OUTPUT: outFile,
      RUNNER_OS: 'Linux',
      RUNNER_ARCH: 'ARM64',
      MAKA_CI_ROLE: 'nightly-release-darwin-arm64',
      MAKA_CI_WORKSPACE: 'root',
      MAKA_CI_PROFILE: 'dist',
      ...extraEnv,
    };
    if (!('MAKA_CI_FORGE_VERSION' in extraEnv)) delete env.MAKA_CI_FORGE_VERSION;
    execFileSync(process.execPath, [setupScript, 'keys'], { cwd: root, env });
    return Object.fromEntries(
      readFileSync(outFile, 'utf8')
        .trim()
        .split('\n')
        .map((line) => {
          const idx = line.indexOf('=');
          return [line.slice(0, idx), line.slice(idx + 1)];
        }),
    );
  };
  const llvmKeys = await readOutputs({});
  const forgeKeys = await readOutputs({ MAKA_CI_FORGE_VERSION: 'v0.42.0' });
  assert.match(llvmKeys.downloads, /^cargo-sources-root-[0-9a-f]{64}$/u);
  assert.equal(llvmKeys.downloads, forgeKeys.downloads);
  assert.notEqual(llvmKeys.compiled, forgeKeys.compiled);
  assert.match(forgeKeys.forge_store, /^forge-store-Linux-ARM64-v0\.42\.0-[0-9a-f]{64}$/u);
  assert.equal(forgeKeys.forge_store_prefix, `${forgeKeys.forge_store}-`);
  assert.match(llvmKeys.forge_store, /^forge-store-Linux-ARM64-llvm-[0-9a-f]{64}$/u);
  assert.equal(forgeKeys.forge_writer, 'false');
  const rootKeys = await readOutputs({ MAKA_CI_ROLE: 'root', MAKA_CI_PROFILE: 'dev' });
  assert.equal(rootKeys.forge_writer, 'true');
  assert.match(llvmKeys.nsh_target, /^nsh-target-Linux-ARM64-[0-9a-f]{64}-/u);
  const profileKeys = await readOutputs({
    CARGO_INCREMENTAL: '1',
    CARGO_PROFILE_DEV_DEBUG: '2',
    CARGO_PROFILE_TEST_DEBUG: '2',
  });
  assert.equal(profileKeys.nsh_target, llvmKeys.nsh_target);
  const nshKeys = await readOutputs({ MAKA_CI_WORKSPACE: 'nsh' });
  assert.equal(nshKeys.nsh_target, '');
});

test('web-nsh build script isolates nested Cargo builds from outer Forge wrapper and session state', async () => {
  const { nestedCargoConfig } = await import('../products/maka/web-nsh/scripts/build.mjs');
  const posix = nestedCargoConfig(
    {
      PATH: '/tmp/maka-forge-abc/bin:/usr/bin:/bin',
      CARGO: '/tmp/maka-forge-abc/bin/cargo',
      FORGE_HOME: '/tmp/maka-forge-abc',
      FORGE_CARGO: '/home/runner/.rustup/toolchains/1.101.0/bin/cargo',
      FORGE_LTO: 'auto',
      FORGE_LAZY_LIBS: '1',
      FORGE_NO_LLVM_FALLBACK: '1',
      __FORGE_WRAPPER: '1',
      __FORGE_SESSION: '/tmp/outer-forge.session',
      __FORGE_CROSS: '1',
      RUSTC_WRAPPER: '/tmp/maka-forge-abc/bin/cargo',
      CARGO_BUILD_RUSTC_WRAPPER: '/tmp/maka-forge-abc/bin/cargo',
      RUSTC_WORKSPACE_WRAPPER: '/tmp/maka-forge-abc/bin/cargo',
      RUSTDOC: '/tmp/maka-forge-abc/bin/cargo',
      RUSTFLAGS: '-C target-cpu=native',
      CARGO_TARGET_DIR: '/repo/target',
      CARGO_BUILD_TARGET: 'aarch64-apple-darwin',
      KEEP_ME: 'ok',
    },
    { platform: 'linux', llvmDir: '/rustup/llvm/bin' },
  );
  assert.equal(posix.cargoBin, '/home/runner/.rustup/toolchains/1.101.0/bin/cargo');
  assert.equal(posix.env.CARGO, '/home/runner/.rustup/toolchains/1.101.0/bin/cargo');
  assert.equal(posix.env.PATH, '/rustup/llvm/bin:/usr/bin:/bin');
  assert.equal(posix.env.KEEP_ME, 'ok');
  for (const stripped of [
    'FORGE_HOME',
    'FORGE_CARGO',
    'FORGE_LTO',
    'FORGE_LAZY_LIBS',
    'FORGE_NO_LLVM_FALLBACK',
    '__FORGE_WRAPPER',
    '__FORGE_SESSION',
    '__FORGE_CROSS',
    'RUSTC_WRAPPER',
    'CARGO_BUILD_RUSTC_WRAPPER',
    'RUSTC_WORKSPACE_WRAPPER',
    'RUSTDOC',
    'RUSTFLAGS',
    'CARGO_TARGET_DIR',
    'CARGO_BUILD_TARGET',
  ]) {
    assert.equal(posix.env[stripped], undefined, `expected ${stripped} to be stripped`);
  }

  const win = nestedCargoConfig(
    {
      Path: 'C:\\Temp\\maka-forge-1\\bin;C:\\Windows\\System32',
      FORGE_HOME: 'C:\\Temp\\maka-forge-1\\',
      FORGE_CARGO: 'C:\\rustup\\bin\\cargo.exe',
      FORGE_EXPERIMENTAL_WINDOWS: '1',
      __FORGE_SESSION: 'C:\\Temp\\session.log',
      RUSTC_WRAPPER: 'C:\\Temp\\maka-forge-1\\bin\\cargo.exe',
    },
    { platform: 'win32', llvmDir: 'C:\\rustup\\llvm\\bin' },
  );
  assert.equal(win.cargoBin, 'C:\\rustup\\bin\\cargo.exe');
  assert.equal(win.env.CARGO, 'C:\\rustup\\bin\\cargo.exe');
  assert.equal(win.env.Path, 'C:\\rustup\\llvm\\bin;C:\\Windows\\System32');
  assert.equal(win.env.FORGE_EXPERIMENTAL_WINDOWS, undefined);
  assert.equal(win.env.__FORGE_SESSION, undefined);
  assert.equal(win.env.RUSTC_WRAPPER, undefined);

  const winMixedSlashes = nestedCargoConfig(
    {
      Path: 'C:/Forge/bin;C:\\Windows\\System32',
      FORGE_HOME: 'C:/Forge',
      CARGO: 'C:/Forge/bin/cargo.exe',
      RUSTC_WRAPPER: 'C:/Forge/bin/cargo.exe',
    },
    { platform: 'win32' },
  );
  assert.equal(winMixedSlashes.cargoBin, 'cargo');
  assert.equal(winMixedSlashes.env.CARGO, undefined);
  assert.equal(winMixedSlashes.env.Path, 'C:\\Windows\\System32');
  assert.equal(winMixedSlashes.env.RUSTC_WRAPPER, undefined);

  const plain = nestedCargoConfig(
    { PATH: '/usr/bin', CARGO: '/custom/cargo' },
    { platform: 'linux' },
  );
  assert.equal(plain.cargoBin, '/custom/cargo');
  assert.equal(plain.env.CARGO, '/custom/cargo');
  assert.equal(plain.env.PATH, '/usr/bin');
});

test('release and nightly workflows wire Linux ARM64, Darwin ARM64, and Windows x64 V8 pins and verify artifacts', () => {
  const buildArtifacts = readFileSync(
    join(root, '.github/workflows/build-release-artifacts.yml'),
    'utf8',
  );
  for (const key of [
    'v8_linux_arm64_key',
    'v8_linux_arm64_pinned',
    'v8_darwin_arm64_key',
    'v8_darwin_arm64_pinned',
    'v8_win32_x64_key',
    'v8_win32_x64_pinned',
  ]) {
    assert.ok(buildArtifacts.includes(`${key}:`), key);
    for (const caller of ['.github/workflows/release.yml', '.github/workflows/nightly.yml']) {
      const text = readFileSync(join(root, caller), 'utf8');
      assert.ok(text.includes(`${key}:`), `${caller} missing ${key}`);
    }
  }
  const nightly = readFileSync(join(root, '.github/workflows/nightly.yml'), 'utf8');
  for (const artifact of [
    'Maka-nightly-windows-x64.zip',
    'Maka-nightly-windows-x64-setup.exe',
    'THIRD_PARTY_NOTICES-win32-x64.txt',
  ]) {
    assert.ok(nightly.includes(artifact), `nightly.yml missing check for ${artifact}`);
  }
  const release = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8');
  for (const artifact of [
    'Maka-${VERSION}-windows-x64.zip',
    'Maka-${VERSION}-windows-x64-setup.exe',
    'THIRD_PARTY_NOTICES-win32-x64.txt',
  ]) {
    assert.ok(release.includes(artifact), `release.yml missing check for ${artifact}`);
  }
});

test('installUbuntuPackages isolates Ubuntu DEB822 official sources, grants _apt access, and cleans up', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { installUbuntuPackages } = await import('./ci/setup.mjs');
  const scratch = mkdtempSync(join(tmpdir(), 'maka-apt-deb822-'));
  t.after(() => rmSync(scratch, { recursive: true, force: true }));

  const aptDir = join(scratch, 'etc-apt');
  const sourcesDir = join(aptDir, 'sources.list.d');
  const tempRoot = join(scratch, 'tmp');
  mkdirSync(sourcesDir, { recursive: true });
  mkdirSync(tempRoot, { recursive: true });

  const officialSources = join(sourcesDir, 'ubuntu.sources');
  writeFileSync(officialSources, 'Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/\n');
  writeFileSync(join(aptDir, 'sources.list'), '# Ubuntu sources have moved to ubuntu.sources\n');
  writeFileSync(
    join(sourcesDir, 'third-party.sources'),
    'Types: deb\nURIs: https://example.invalid/\n',
  );
  writeFileSync(join(sourcesDir, 'third-party.list'), 'deb https://example.invalid/ stable main\n');

  const calls = [];
  let observedSourcePartsDir = null;
  await installUbuntuPackages(['clang', 'lld'], {
    aptDir,
    tempRoot,
    run: async (exe, args) => {
      calls.push({ exe, args });
      const sourcePartsFlag = args.find((arg) => arg.startsWith('Dir::Etc::sourceparts='));
      assert.ok(sourcePartsFlag, 'expected Dir::Etc::sourceparts option');
      const dir = sourcePartsFlag.slice('Dir::Etc::sourceparts='.length);
      observedSourcePartsDir = dir;
      assert.equal(statSync(dir).mode & 0o777, 0o755);
      const entries = readdirSync(dir);
      assert.deepEqual(entries, ['ubuntu.sources']);
      const linkPath = join(dir, 'ubuntu.sources');
      assert.ok(lstatSync(linkPath).isSymbolicLink());
      assert.equal(readlinkSync(linkPath), officialSources);
    },
  });

  assert.equal(calls.length, 2);
  assert.ok(observedSourcePartsDir);
  assert.equal(existsSync(observedSourcePartsDir), false);

  const [updateCall, installCall] = calls;
  assert.equal(updateCall.exe, 'sudo');
  assert.deepEqual(updateCall.args, [
    'apt-get',
    '-o',
    'Dir::Etc::sourcelist=/dev/null',
    '-o',
    `Dir::Etc::sourceparts=${observedSourcePartsDir}`,
    '-o',
    'Acquire::Retries=3',
    '-o',
    'APT::Update::Error-Mode=any',
    'update',
  ]);
  assert.equal(installCall.exe, 'sudo');
  assert.deepEqual(installCall.args, [
    'apt-get',
    '-o',
    'Dir::Etc::sourcelist=/dev/null',
    '-o',
    `Dir::Etc::sourceparts=${observedSourcePartsDir}`,
    '-o',
    'Acquire::Retries=3',
    'install',
    '-y',
    'clang',
    'lld',
  ]);

  let failedDir = null;
  await assert.rejects(
    installUbuntuPackages(['clang'], {
      aptDir,
      tempRoot,
      run: async (_exe, args) => {
        const flag = args.find((arg) => arg.startsWith('Dir::Etc::sourceparts='));
        failedDir = flag.slice('Dir::Etc::sourceparts='.length);
        throw new Error('simulated apt failure');
      },
    }),
    /simulated apt failure/,
  );
  assert.ok(failedDir);
  assert.equal(existsSync(failedDir), false);
});

test('installUbuntuPackages isolates legacy Ubuntu sources.list and rejects missing sources or empty packages', async (t) => {
  const { installUbuntuPackages } = await import('./ci/setup.mjs');
  const scratch = mkdtempSync(join(tmpdir(), 'maka-apt-legacy-'));
  t.after(() => rmSync(scratch, { recursive: true, force: true }));

  const aptDir = join(scratch, 'etc-apt');
  const sourcesDir = join(aptDir, 'sources.list.d');
  const tempRoot = join(scratch, 'tmp');
  mkdirSync(sourcesDir, { recursive: true });
  mkdirSync(tempRoot, { recursive: true });

  const legacyList = join(aptDir, 'sources.list');
  writeFileSync(legacyList, 'deb http://archive.ubuntu.com/ubuntu/ jammy main\n');
  writeFileSync(join(sourcesDir, 'third-party.list'), 'deb https://example.invalid/ jammy main\n');

  const calls = [];
  await installUbuntuPackages(['pkg-config', 'clang'], {
    aptDir,
    tempRoot,
    run: async (exe, args) => {
      calls.push({ exe, args });
    },
  });

  assert.equal(calls.length, 2);
  assert.deepEqual(readdirSync(tempRoot), []);
  assert.deepEqual(calls[0], {
    exe: 'sudo',
    args: [
      'apt-get',
      '-o',
      `Dir::Etc::sourcelist=${legacyList}`,
      '-o',
      'Dir::Etc::sourceparts=-',
      '-o',
      'Acquire::Retries=3',
      '-o',
      'APT::Update::Error-Mode=any',
      'update',
    ],
  });
  assert.deepEqual(calls[1], {
    exe: 'sudo',
    args: [
      'apt-get',
      '-o',
      `Dir::Etc::sourcelist=${legacyList}`,
      '-o',
      'Dir::Etc::sourceparts=-',
      '-o',
      'Acquire::Retries=3',
      'install',
      '-y',
      'pkg-config',
      'clang',
    ],
  });

  const emptyAptDir = join(scratch, 'empty-apt');
  mkdirSync(emptyAptDir, { recursive: true });
  await assert.rejects(
    installUbuntuPackages(['clang'], { aptDir: emptyAptDir, tempRoot, run: async () => {} }),
    /No official Ubuntu APT source file found/,
  );
  await assert.rejects(
    installUbuntuPackages([], { aptDir, tempRoot, run: async () => {} }),
    /At least one Ubuntu package name is required/,
  );
});

test('GitHub workflows and actions route Ubuntu apt installs through official-source setup helper', () => {
  const dirs = [join(root, '.github/workflows'), join(root, '.github/actions')];
  const yamlFiles = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.yml') || entry.name.endsWith('.yaml')) yamlFiles.push(full);
    }
  };
  for (const dir of dirs) walk(dir);
  for (const file of yamlFiles) {
    const content = readFileSync(file, 'utf8');
    assert.doesNotMatch(
      content,
      /\bapt(?:-get)?\s+(?:update|install)\b/,
      `${file} should use node scripts/ci/setup.mjs apt-install instead of raw apt-get update/install`,
    );
  }
});
