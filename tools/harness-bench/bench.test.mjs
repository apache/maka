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
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { ClusterMonitor, runMonitoredProcess } from './proc-monitor.mjs';
import {
  access,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rm,
  symlink,
  writeFile,
} from 'node:fs/promises';
import { tmpdir, userInfo } from 'node:os';
import { getAdapter } from './adapters.mjs';
import { delimiter, join, resolve } from 'node:path';
import { before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { aggregateComparison, reconcileLaneResult, renderCliffLeaderboard } from './report.mjs';
import { climbCliff, generateStressScenario } from './stress.mjs';
import { resolveMockAiBinary } from './mock-client.mjs';

const cli = fileURLToPath(new URL('run.mjs', import.meta.url));
const adapterCli = fileURLToPath(new URL('adapters.mjs', import.meta.url));
const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
const exec = promisify(execFile);
const readJson = async (path) => JSON.parse(await readFile(path, 'utf8'));
const readySource = 'pub fn status() -> &\'static str {\n    "ready"\n}\n';

let mockBinary;
before(async () => {
  const name = process.platform === 'win32' ? 'maka-mock-ai.exe' : 'maka-mock-ai';
  const debug = resolve(repoRoot, process.env.CARGO_TARGET_DIR ?? 'target', 'debug', name);
  try {
    await access(debug);
    mockBinary = resolveMockAiBinary(repoRoot, debug);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    mockBinary = resolveMockAiBinary(repoRoot);
  }
});

async function scratch(t) {
  const dir = await mkdtemp(join(tmpdir(), 'harness-bench-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

async function invoke(args, { env = process.env, expectedCode = 0 } = {}) {
  let result;
  try {
    result = {
      ...(await exec(process.execPath, [cli, ...args], { env, timeout: 30_000 })),
      code: 0,
    };
  } catch (error) {
    result = error;
  }
  assert.equal(
    result.code,
    expectedCode,
    [result.message, result.stdout, result.stderr].filter(Boolean).join('\n'),
  );
  return result;
}

async function runScenario(t, scenario, args = []) {
  const output = join(await scratch(t), 'output');
  const result = await invoke([
    'run',
    '--scenario',
    scenario,
    '--harnesses',
    'ref-agent',
    '--mock-bin',
    mockBinary,
    '--output',
    output,
    ...args,
  ]);
  return { output, result, results: await readJson(join(output, 'results.json')) };
}

async function assertCleanServer(results) {
  assert.deepEqual(results.errors, []);
  assert.deepEqual(results.server.sessionsAfterCleanup, { items: [], nextCursor: null });
  assert.deepEqual(results.server.exit, { code: 0, signal: null });
  await assert.rejects(
    fetch(results.server.origin + '/admin/health', {
      signal: AbortSignal.timeout(1000),
    }),
    (error) => error.cause?.code === 'ECONNREFUSED',
  );
}

async function laneEvidence(output, lane, markers) {
  const dir = join(output, lane.artifacts);
  const evidence = await readJson(join(dir, 'lane.json'));
  const detail = await readJson(join(dir, 'mock-session.json'));
  assert.equal(lane.mockCompleted, true);
  assert.equal(lane.sessionDeleted, true);
  assert.equal(evidence.workspaceProof.passed, true, JSON.stringify(evidence.workspaceProof));
  assert.deepEqual(evidence.observedMarkers, markers);
  assert.deepEqual(detail.completionProof.observedMarkers, markers);
  assert.equal(detail.scenarioCompleted, true);
  assert.equal(detail.summary.finalized, true);
  assert.equal(detail.summary.sessionId, lane.sessionId);
  assert.equal(detail.summary.runId, lane.runId);
  assert.equal(detail.summary.dropped, 0);
  assert.equal(detail.nextCursor, detail.summary.attempts);
  const final = detail.items.find(
    (item) =>
      item.responseId === detail.completionProof.responseId &&
      item.stepId === 'done' &&
      item.outcome === 'completed',
  );
  assert.equal(final?.purpose, 'main');
  return { dir, evidence, detail };
}

test('preflight reports all adapters and runs the version probe in isolated HOME', async (t) => {
  const dir = await scratch(t);
  const home = join(dir, 'home');
  const bin = join(dir, 'bin');
  await Promise.all([mkdir(home), mkdir(bin)]);
  await writeFile(join(home, 'sentinel'), 'user config\n');
  await writeFile(
    join(bin, 'claude'),
    '#!/bin/sh\nprintf "isolated\\n" > "$HOME/probe-write"\nprintf "test-cli 1.0\\n"\n',
    { mode: 0o700 },
  );
  const env = { ...process.env, HOME: home, USERPROFILE: home, PATH: bin };
  const { stdout } = await invoke(['preflight', '--json'], { env });
  const probes = JSON.parse(stdout);
  assert.deepEqual(
    probes.map((probe) => probe.id),
    [
      'ref-agent',
      'maka-direct',
      'maka-codemode',
      'maka-codemode-python',
      'claude',
      'codex-ws',
      'codex-http',
      'codex-app-server-ws',
      'codex-app-server-http',
      'codex-app-server-codemode-ws',
      'codex-app-server-codemode-http',
      'opencode-cold',
      'opencode-attach',
      'pi',
      'pi-responses',
      'pi-responses-ws',
      'pi-anthropic',
      'pi-durable',
      'dim',
      'dsh',
      'zcode',
      'kimi-openai',
      'kimi-responses',
      'kimi-anthropic',
      'maka-host-direct',
      'maka-host-direct-responses-ws',
      'maka-host-direct-anthropic',
      'maka-host-codemode',
      'maka-host-codemode-responses-ws',
      'maka-host-codemode-anthropic',
      'maka-host-codemode-python',
      'maka-host-codemode-python-responses-ws',
      'maka-host-codemode-python-anthropic',
      'maka-acp-direct',
      'maka-acp-codemode',
      'maka-acp-codemode-python',
      'opencode-serve',
      'pi-durable-shared',
      'pi-durable-shared-responses',
      'pi-durable-shared-responses-ws',
      'pi-durable-shared-anthropic',
      'opencode-serve-api',
      'opencode-serve-api-responses',
      'opencode-serve-api-anthropic',
      'dim-acp',
      'dim-acp-responses',
      'dim-acp-anthropic',
      'dsh-acp',
      'dsh-acp-responses',
      'dsh-acp-anthropic',
      'kimi-acp',
      'kimi-acp-responses',
      'kimi-acp-anthropic',
      'zcode-app-server',
      'zcode-app-server-responses',
      'zcode-app-server-anthropic',
    ],
  );
  const sharedServers = [
    'opencode-serve-api',
    'dim-acp',
    'dsh-acp',
    'kimi-acp',
    'zcode-app-server',
  ];
  assert.deepEqual(
    probes
      .filter((probe) => sharedServers.includes(probe.id))
      .map(
        ({
          id,
          supportedTracks,
          sharedTracks,
          launchMode,
          daemonOwner,
          persistenceMode,
          configuredContextWindow,
        }) => [
          id,
          supportedTracks,
          sharedTracks,
          launchMode,
          daemonOwner,
          persistenceMode,
          configuredContextWindow,
        ],
      ),
    [
      [
        'opencode-serve-api',
        ['native'],
        ['native'],
        'shared-daemon',
        'driver',
        'host-store',
        1_047_576,
      ],
      ['dim-acp', ['native'], ['native'], 'shared-daemon', 'driver', 'host-store', 'default'],
      ['dsh-acp', ['native'], ['native'], 'shared-daemon', 'driver', 'host-store', 1_000_000],
      ['kimi-acp', ['native'], ['native'], 'shared-daemon', 'driver', 'host-store', 1_047_576],
      [
        'zcode-app-server',
        ['native'],
        ['native'],
        'shared-daemon',
        'driver',
        'host-store',
        1_047_576,
      ],
    ],
  );
  const claude = probes.find((probe) => probe.id === 'claude');
  assert.equal(claude.binaryPath, join(bin, 'claude'));
  assert.equal(claude.version, 'test-cli 1.0');
  assert.equal(claude.available, true);
  assert.deepEqual(claude.supportedTracks, ['native', 'sharedMcp']);
  for (const id of ['codex-http', 'codex-ws', 'dim']) {
    assert.deepEqual(probes.find((probe) => probe.id === id).supportedTracks, [
      'native',
      'sharedMcp',
    ]);
  }
  const opencode = probes.find((probe) => probe.id === 'opencode-cold');
  assert.equal(opencode.available, false);
  assert.match(opencode.installHint, /Install OpenCode/);
  assert.deepEqual(await readdir(home), ['sentinel']);
  assert.equal(await readFile(join(home, 'sentinel'), 'utf8'), 'user config\n');
});

test('Maka shared Host setup and serving both use the benchmark locale', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = await scratch(t);
  const stub = join(dir, 'maka-stub.cjs');
  await writeFile(
    stub,
    '#!' +
      process.execPath +
      '\n' +
      `
    require('node:assert/strict').equal(process.env.MAKA_LOCALE, 'en');
    if (process.argv[3] === 'init') process.stdin.resume();
    else if (process.argv[3] === 'serve') {
      console.log(JSON.stringify({ kind: 'ready', root: process.argv.at(-1) }));
      setInterval(() => {}, 60_000);
    } else process.exit(1);
  `,
    { mode: 0o700 },
  );
  const adapter = getAdapter('maka-host-direct');
  const ctx = {
    env: {
      ...process.env,
      HARNESS_BENCH_MAKA_ACCOUNT_HOME: userInfo().homedir,
      MAKA_BENCH_BINARY: stub,
      MAKA_LOCALE: 'zh-CN',
    },
    track: 'native',
    isolatedDir: dir,
    workspace: dir,
    runId: 'run',
    sessionId: 'one',
    logicalLane: 'one',
    scopedOrigin: 'http://127.0.0.1',
    apiKey: 'mock',
  };
  const host = await adapter.startDaemon(ctx, [
    ctx,
    { ...ctx, sessionId: 'two', logicalLane: 'two' },
  ]);
  t.after(() => adapter.stopDaemon(host));
});

test('smoke-edit runs four concurrent lanes per repeat and exports proof before cleanup', async (t) => {
  const { output, result, results } = await runScenario(t, 'smoke-edit', [
    '--lanes',
    '4',
    '--runs',
    '2',
  ]);
  assert.match(result.stdout, /\| smoke-edit \| native \| ref-agent \| 8\/8 passed \|/);
  const manifest = await readJson(join(output, 'manifest.json'));
  assert.equal(manifest.runId, results.runId);
  assert.equal(manifest.mockBinary, mockBinary);
  assert.equal(
    manifest.gitHead,
    (await exec('git', ['rev-parse', 'HEAD'], { cwd: repoRoot })).stdout.trim(),
  );
  assert.deepEqual(
    manifest.candidates.map(({ id, launchMode, cliVersion, configuredContextWindow }) => [
      id,
      launchMode,
      cliVersion,
      configuredContextWindow,
    ]),
    [['ref-agent', 'cold-cli', process.version, 'default']],
  );
  assert.equal(results.lanes.length, 8);
  assert.equal(new Set(results.lanes.map((lane) => lane.sessionId)).size, 8);
  assert.equal(results.summary[0].verifiedWorkRate, 1);
  assert.equal(results.summary[0].watchdogViolationsTotal, 0);
  assert.equal(results.server.watchdog.totalViolations, 0);
  const report = await readFile(join(output, 'report.md'), 'utf8');
  assert.match(report, /\| smoke-edit \| native \| ref-agent \| 8 \| 100\.0% \| 100\.0% \|/);
  for (const repeat of [1, 2]) {
    const times = [];
    const laneCpu = new Map();
    const batch = results.batches.find((batch) => batch.repeat === repeat);
    assert.equal(batch.daemonProcess, undefined);
    assert.equal(batch.sharedProcess, undefined);
    const lanes = results.lanes.filter((lane) =>
      lane.artifacts.startsWith('repeat-' + repeat + '/'),
    );
    assert.deepEqual(
      lanes.map((lane) => lane.logicalLane),
      ['lane-1', 'lane-2', 'lane-3', 'lane-4'],
    );
    for (const lane of lanes) {
      const { dir, detail, evidence } = await laneEvidence(output, lane, ['SMOKE_EDIT_OK']);
      assert.equal(await readFile(join(dir, 'workspace', 'src', 'lib.rs'), 'utf8'), readySource);
      assert.equal(lane.completedToolRounds, 3);
      assert.equal(lane.outsideMockWallMs, lane.laneWallMs - lane.mockUnionMs);
      assert.deepEqual(detail.violations, []);
      const [segment] = evidence.process;
      assert.equal(segment.code, 0);
      for (const { atNs, cpuPercent } of segment.samples) {
        laneCpu.set(atNs, (laneCpu.get(atNs) ?? 0) + cpuPercent);
      }
      assert.match(await readFile(join(dir, segment.stdoutLog), 'utf8'), /SMOKE_EDIT_OK/);
      times.push([BigInt(segment.startNs), BigInt(segment.endNs)]);
    }
    assert.ok(laneCpu.size > 0);
    for (const { atNs, cpuPercent } of batch.clusterSamples) {
      assert.ok(Math.abs(cpuPercent - (laneCpu.get(atNs) ?? 0)) < 1e-8);
    }
    assert.equal(
      batch.peakClusterCpuPercent,
      Math.max(...batch.clusterSamples.map((row) => row.cpuPercent)),
    );
    times.sort(([a], [b]) => (a < b ? -1 : 1));
    assert.ok(
      times.some(([, end], index) => index + 1 < times.length && end > times[index + 1][0]),
      'Expected CLI process windows to overlap',
    );
  }
  await assertCleanServer(results);
});

test('Shared MCP reconciles actual audit calls, workspace hash and mock tool receipts', async (t) => {
  const { output, results } = await runScenario(t, 'mcp-smoke-edit', ['--lanes', '2']);
  assert.equal(results.lanes.length, 2);
  for (const lane of results.lanes) {
    const { dir, detail, evidence } = await laneEvidence(output, lane, ['SMOKE_EDIT_OK']);
    const audit = (await readFile(join(dir, 'mcp-audit.jsonl'), 'utf8'))
      .trimEnd()
      .split('\n')
      .map((line) => JSON.parse(line))
      .sort((a, b) => a.seq - b.seq);
    assert.deepEqual(
      audit.map((row) => row.seq),
      [1, 2, 3, 4],
    );
    assert.deepEqual(
      audit.slice(0, 2).map((row) => row.tool),
      ['bench_read_file', 'bench_edit_file'],
    );
    assert.deepEqual(
      audit
        .slice(2)
        .map((row) => row.tool)
        .sort(),
      ['bench_exec_shell', 'bench_read_file'],
    );
    assert.ok(audit.every((row) => row.ok));
    const workspace = await readFile(join(dir, 'workspace', 'src', 'lib.rs'), 'utf8');
    assert.equal(workspace, readySource);
    const hash = createHash('sha256').update(workspace).digest('hex');
    assert.deepEqual(
      evidence.workspaceProof.files.find((file) => file.path === 'src/lib.rs'),
      { path: 'src/lib.rs', expectedSha256: hash, actualSha256: hash },
    );
    const receipts = new Set(detail.items.flatMap((attempt) => attempt.confirmedCallIds));
    assert.equal(receipts.size, audit.length);
    assert.equal(evidence.workspaceProof.mcpAudit.calls, receipts.size);
  }
  await assertCleanServer(results);
});

test('chaos-recovery retries real injected HTTP failures and stream disconnect', async (t) => {
  const { output, results } = await runScenario(t, 'chaos-recovery');
  const [lane] = results.lanes;
  const { dir, detail } = await laneEvidence(output, lane, ['CHAOS_RECOVERY_OK']);
  assert.equal(
    await readFile(join(dir, 'workspace', 'artifacts', 'recovery.txt'), 'utf8'),
    'state=recovered\n',
  );
  assert.deepEqual(
    detail.items.filter((item) => item.faultId).map((item) => item.faultId),
    ['read/1:Http429', 'write/1:Http503', 'interrupted-check/1:Disconnect'],
  );
  assert.deepEqual(
    detail.items
      .filter((item) => item.retryReason === 'scenario_replay' && item.outcome === 'completed')
      .map((item) => item.stepId),
    ['read', 'write', 'interrupted-check'],
  );
  assert.equal(lane.retries, 3);
  await assertCleanServer(results);
});

test('long-compaction adopts the returned checkpoint and reduces request context', async (t) => {
  const { output, results } = await runScenario(t, 'long-compaction');
  const [lane] = results.lanes;
  const { dir, detail } = await laneEvidence(output, lane, [
    'COMPACTION_OK',
    'handoff-ticket-6f32',
  ]);
  assert.equal(
    await readFile(join(dir, 'workspace', 'state', 'handoff.txt'), 'utf8'),
    'fact=handoff-ticket-6f32\nstate=recovered\n',
  );
  const [issued, adopted] = detail.compactions;
  assert.equal(issued.purpose, 'compact');
  assert.match(issued.checkpointId, /^cmp_/);
  assert.equal(adopted.adoptedCheckpointId, issued.checkpointId);
  assert.equal(adopted.purpose, 'main');
  assert.ok(lane.promptBytesPeak >= 131072 && lane.lastRequestEffectiveBytes < 65536);
  assert.equal(results.server.metrics.contextOverflowsEmitted, 1);
  await assertCleanServer(results);
});

test('run and stress fail fast before creating output when a requested harness is unavailable', async (t) => {
  const dir = await scratch(t);
  const bin = join(dir, 'bin');
  await mkdir(bin);
  const env = { ...process.env, PATH: [bin, '/usr/bin', '/bin'].join(delimiter) };
  for (const args of [
    [
      'run',
      '--scenario',
      'smoke-edit',
      '--harnesses',
      'pi,ref-agent',
      '--mock-bin',
      mockBinary,
      '--output',
      join(dir, 'run-out'),
    ],
    [
      'stress',
      '--suite',
      'deep-grind',
      '--harnesses',
      'pi,ref-agent',
      '--mock-bin',
      mockBinary,
      '--output',
      join(dir, 'stress-out'),
    ],
  ]) {
    const outDir = args[args.length - 1];
    const { stderr } = await invoke(args, { env, expectedCode: 1 });
    assert.match(stderr, /Preflight failed: 1\/2 requested harness\(es\) unavailable/);
    assert.match(stderr, /- pi:.*could not locate pi/);
    assert.match(stderr, /--allow-unavailable/);
    await assert.rejects(readdir(outDir), { code: 'ENOENT' });
  }
});

test('matrix rotates candidates and distinguishes an unavailable compatible adapter from an unsupported track', async (t) => {
  const dir = await scratch(t);
  const output = join(dir, 'output');
  const bin = join(dir, 'bin');
  await mkdir(bin);
  await symlink('/bin/ps', join(bin, 'ps'));
  const { stdout } = await invoke(
    [
      'matrix',
      '--scenarios',
      'smoke-edit,mcp-smoke-edit,multi-message',
      '--harnesses',
      'pi,ref-agent',
      '--runs',
      '2',
      '--allow-unavailable',
      '--mock-bin',
      mockBinary,
      '--output',
      output,
    ],
    { env: { ...process.env, PATH: [bin, '/usr/bin', '/bin'].join(delimiter) }, expectedCode: 1 },
  );
  assert.match(stdout, /\| mcp-smoke-edit \| sharedMcp \| pi \| N\/A \(unsupported track\) \|/);
  const report = await readFile(join(output, 'matrix-report.md'), 'utf8');
  assert.match(report, /\| smoke-edit \| native \| pi \| 0\/2 passed \|/);
  assert.match(report, /\| mcp-smoke-edit \| sharedMcp \| pi \| N\/A \(unsupported track\) \|/);
  assert.match(report, /\| mcp-smoke-edit \| sharedMcp \| ref-agent \| 2\/2 passed \|/);
  assert.match(report, /\| multi-message \| native \| pi \| N\/A \(single message only\) \|/);
  assert.match(report, /\| multi-message \| native \| ref-agent \| 2\/2 passed \|/);
  for (const lane of (await readJson(join(output, 'scenario-3', 'results.json'))).lanes) {
    const messages = lane.turnLatencyCurve.byMessage;
    assert.deepEqual(
      messages.map(({ message, intervalsMs }) => [message, intervalsMs.length]),
      [
        [1, 1],
        [2, 2],
        [3, 1],
      ],
    );
    assert.ok(messages.slice(1).every(({ openingMs }) => openingMs >= 0));
  }
  for (const scenario of ['smoke-edit | native', 'mcp-smoke-edit | sharedMcp']) {
    assert.deepEqual(
      report
        .split('\n')
        .filter((line) => line.startsWith('| ' + scenario + ' |'))
        .map((line) => line.split(' | ')[2]),
      ['ref-agent', 'pi'],
    );
  }
  const native = await readJson(join(output, 'scenario-1', 'results.json'));
  const stageReport = await readFile(join(output, 'scenario-1', 'report.md'), 'utf8');
  const batchHarnesses = stageReport
    .split('\n')
    .filter((line) => /^\| (ref-agent|pi) \|/.test(line))
    .map((line) => line.slice(2).split(' | ')[0]);
  assert.deepEqual(batchHarnesses, [
    'ref-agent',
    'ref-agent',
    'pi',
    'pi',
    'ref-agent',
    'ref-agent',
    'pi',
    'pi',
  ]);
  assert.deepEqual(
    native.lanes.map((lane) => [lane.harness, lane.success]),
    [
      ['pi', false],
      ['ref-agent', true],
      ['ref-agent', true],
      ['pi', false],
    ],
  );
  for (const lane of native.lanes.filter((lane) => !lane.success)) {
    assert.match(lane.failures.join('\n'), /could not locate pi/);
    assert.equal(lane.sessionDeleted, true);
  }
  const mcp = await readJson(join(output, 'scenario-2', 'results.json'));
  assert.deepEqual(
    mcp.lanes.map((lane) => [lane.harness, lane.success]),
    [
      ['ref-agent', true],
      ['ref-agent', true],
    ],
  );
  await assertCleanServer(native);
  await assertCleanServer(mcp);
});

test('SIGKILL restarts the reference client with one workspace, session and MCP audit', async (t) => {
  const scratchDir = await scratch(t);
  const output = join(scratchDir, 'output');
  const scenarioPath = join(scratchDir, 'restart.json');
  const scenario = await readJson(new URL('scenarios/mcp-smoke-edit.json', import.meta.url));
  // Four 429s hold the second step in exponential backoff after the first tool receipt.
  scenario.faults = [1, 2, 3, 4].map((attempt) => ({ step: 'edit', attempt, emit: 'http429' }));
  await writeFile(scenarioPath, JSON.stringify(scenario));
  await invoke([
    'run',
    '--scenario',
    scenarioPath,
    '--harnesses',
    'ref-agent',
    '--mock-bin',
    mockBinary,
    '--output',
    output,
    '--sigkill-after-ms',
    '600',
    '--resume-after-kill',
  ]);
  const results = await readJson(join(output, 'results.json'));
  assert.equal(results.lanes.length, 1);
  const [lane] = results.lanes;
  const { dir, evidence, detail } = await laneEvidence(output, lane, ['SMOKE_EDIT_OK']);
  assert.deepEqual(
    evidence.process.map(({ signal, termination, code }) => [signal, termination, code]),
    [
      ['SIGKILL', 'sigkill', null],
      [null, null, 0],
    ],
  );
  assert.equal(await readFile(join(dir, 'workspace', 'src', 'lib.rs'), 'utf8'), readySource);
  assert.equal(evidence.workspaceProof.mcpAudit.calls, 4);
  assert.deepEqual(lane.watchdogViolations, []);
  assert.deepEqual(
    detail.items.filter((item) => item.faultId).map((item) => item.faultId),
    ['edit/1:Http429', 'edit/2:Http429', 'edit/3:Http429', 'edit/4:Http429'],
  );
  await assertCleanServer(results);
});

async function runStress(t, suite, args, { harnesses = 'ref-agent', ...options } = {}) {
  const output = join(await scratch(t), 'output');
  const result = await invoke(
    [
      'stress',
      '--suite',
      suite,
      '--harnesses',
      harnesses,
      '--mock-bin',
      mockBinary,
      '--output',
      output,
      ...args,
    ],
    options,
  );
  return { output: join(output, suite), result };
}

test('default stress suites schedule high-separation workloads', () => {
  const deep = generateStressScenario('deep-grind').steps.slice(0, -1);
  assert.equal(deep.length, 1000);
  assert.deepEqual(
    deep.filter((step) => step.largeOutput).map((step) => step.largeOutput.bytes),
    Array(200).fill(524_288),
  );
  const burst = generateStressScenario('burst-flood').steps.slice(0, -1);
  assert.equal(burst.length, 20);
  assert.equal(burst[0].parallelBatch.length, 64);
  assert.equal(burst[0].parallelBatch.filter((action) => action.largeOutput).length, 4);
  assert.ok(
    burst[0].parallelBatch.every(
      (action) => !action.shell || !String(action.shell.commandId).includes('sleep'),
    ),
  );
  const cliff = generateStressScenario('cliff-ramp').steps.slice(0, -1);
  assert.equal(cliff.length, 24);
  assert.deepEqual(
    cliff.filter((step) => step.largeOutput).map((step) => step.largeOutput.bytes),
    Array(4).fill(131_072),
  );
  const chaos = generateStressScenario('chaos-storm');
  assert.equal(chaos.steps.length - 1, 48);
  assert.equal(chaos.faults.length, 18);
  const firehose = generateStressScenario('firehose').steps.slice(0, -1);
  assert.equal(firehose.length, 80);
});

test('deep-grind generates real filesystem work and measures history growth', async (t) => {
  const { output } = await runStress(t, 'deep-grind', [
    '--lanes',
    '1',
    '--turns',
    '10',
    '--output-bytes',
    '16384',
  ]);
  const { version, fixture, steps } = await readJson(join(output, 'scenario.json'));
  assert.equal(version, 1);
  assert.equal(fixture, 'deep-grind-v1');
  assert.deepEqual(
    steps.filter((step) => step.largeOutput).map((step) => step.id),
    ['turn-5', 'turn-10'],
  );
  const results = await readJson(join(output, 'results.json'));
  const [lane] = results.lanes;
  const { dir, detail } = await laneEvidence(output, lane, ['DEEP_GRIND_OK']);
  const { stress } = await readJson(join(output, 'manifest.json'));
  assert.deepEqual(stress, {
    suite: 'deep-grind',
    turns: 10,
    parallel: 16,
    outputBytes: 16384,
    messages: 1,
    timeoutMs: 240000,
    rssRailGiB: 16,
    tiers: [4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096],
  });
  assert.deepEqual([lane.largeOutputTurns.completed, lane.largeOutputTurns.total], [2, 10]);
  const lastMain = detail.attribution.promptBytesTrajectory.findLast(
    (item) => item.purpose === 'main',
  );
  assert.equal(
    lane.lastRequestWireBytes,
    detail.last_main_request_wire_bytes ?? lastMain.requestWireBytes,
  );
  assert.equal(
    lane.lastRequestEffectiveBytes,
    detail.last_main_request_effective_bytes ?? lastMain.effectiveContextBytes,
  );
  assert.match(
    await readFile(join(output, 'report.md'), 'utf8'),
    /2\/10 \(2 large-output rounds planned\)/,
  );
  assert.equal(await readFile(join(dir, 'workspace', 'state-6.txt'), 'utf8'), 'state=edited-8\n');
  assert.equal(lane.completedToolRounds, 10);
  assert.ok(lane.lastRequestEffectiveBytes > 32_768);
  const { intervalsMs, headMedianMs, tailMedianMs, degradationRatio } = lane.turnLatencyCurve;
  assert.equal(intervalsMs.length, 10);
  assert.equal(degradationRatio, tailMedianMs / headMedianMs);
  await assertCleanServer(results);
});

test('burst-flood verifies parallel tool receipts and multi-MiB output with the watchdog active', async (t) => {
  const { output } = await runStress(t, 'burst-flood', [
    '--lanes',
    '1',
    '--turns',
    '4',
    '--parallel',
    '32',
    '--output-bytes',
    '1048576',
  ]);
  const manifest = await readJson(join(output, 'manifest.json'));
  assert.equal(manifest.timeoutMs, 240_000);
  assert.equal(manifest.maxSessionPromptBytes, 32 * 1024 ** 2);
  const results = await readJson(join(output, 'results.json'));
  const [batch] = results.batches;
  assert.equal(batch.completedToolRounds, 4);
  assert.equal(batch.effectiveTurnsPerSec, 4_000 / batch.batchMakespanMs);
  assert.ok(batch.batchMakespanMs >= batch.p95LaneWallMs);
  assert.equal(batch.daemonStartupMs, null);
  assert.ok(batch.peakClusterRssMib > 0);
  assert.ok(batch.peakClusterProcessCount >= 1);
  assert.deepEqual(Object.keys(batch.diskStateMib), ['lane-1']);
  const [lane] = results.lanes;
  const { dir, detail } = await laneEvidence(output, lane, ['BURST_FLOOD_OK']);
  assert.equal(new Set(detail.items.flatMap((item) => item.confirmedCallIds)).size, 128);
  assert.ok(lane.lastRequestEffectiveBytes > 16 * 1024 ** 2);
  assert.equal(lane.turnLatencyCurve.intervalsMs.length, 4);
  assert.equal(
    await readFile(join(dir, 'workspace', 'burst-output-4-30.txt'), 'utf8'),
    'burst-result=4-30\n',
  );
  assert.equal(results.server.watchdog.totalViolations, 0);
  await assertCleanServer(results);
});

test('one Maka ACP connection multiplexes lane prompts and isolates their answers and MCP settings', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = await scratch(t);
  const stub = join(dir, 'acp-stub');
  const lanes = [1, 2].map((n) => ({
    logicalLane: 'lane-' + n,
    prompt: 'prompt-' + n,
    workspace: join(dir, 'workspace-' + n),
    mcp: { command: 'bench-mcp', args: ['--audit-log', join(dir, 'audit-' + n)] },
  }));
  await writeFile(
    stub,
    '#!' +
      process.execPath +
      '\n' +
      String.raw`
const assert = require('node:assert/strict');
const readline = require('node:readline');
const lanes = ${JSON.stringify(lanes)};
const prompts = [];
const send = message => console.log(JSON.stringify({ jsonrpc: '2.0', ...message }));
const reply = (id, result) => send({ id, result });
let initialized = false;
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  if (method === 'initialize') {
    assert.equal(initialized, false);
    initialized = true;
    reply(id, { protocolVersion: 1 });
  } else if (method === 'session/new') {
    assert.equal(initialized, true);
    const lane = lanes.find(lane => lane.workspace === params.cwd);
    assert.deepEqual(params.mcpServers, [{ name: 'bench', ...lane.mcp, env: [] }]);
    reply(id, {
      sessionId: lane.logicalLane,
      configOptions: [{ id: 'model', options: lanes.map(lane => ({
        name: 'Mock (' + lane.logicalLane + ')', value: 'model-' + lane.logicalLane,
      })) }],
    });
  } else if (method === 'session/set_config_option') {
    assert.equal(params.value, 'model-' + params.sessionId);
    reply(id, {});
  } else {
    assert.equal(method, 'session/prompt');
    assert.deepEqual(params.prompt, [{ type: 'text', text: lanes.find(lane => lane.logicalLane === params.sessionId).prompt }]);
    prompts.push({ id, sessionId: params.sessionId });
    if (prompts.length !== 2) return;
    for (const suffix of ['-first', '-second']) {
      for (const { sessionId } of prompts) {
        send({ method: 'session/update', params: { sessionId, update: {
          sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: sessionId + suffix },
        } } });
      }
    }
    for (const { id } of prompts.reverse()) reply(id, { stopReason: 'end_turn' });
  }
});
`,
    { mode: 0o700 },
  );
  const result = await runMonitoredProcess({
    command: process.execPath,
    args: [adapterCli, '--maka-acp'],
    cwd: dir,
    timeoutMs: 5_000,
    stdinText: JSON.stringify({ command: stub, root: dir, batch: true, lanes }),
  });
  assert.equal(result.code, 0, result.stderr);
  assert.deepEqual(
    result.stdout
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line))
      .map(({ logicalLane, answer }) => [logicalLane, answer])
      .sort(),
    [
      ['lane-1', 'lane-1-firstlane-1-second'],
      ['lane-2', 'lane-2-firstlane-2-second'],
    ],
  );
});

test('Codex app-server demultiplexes turns and finalizes a finished lane before its peer', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = await scratch(t);
  const output = join(dir, 'output');
  await writeFile(
    join(dir, 'codex'),
    '#!' +
      process.execPath +
      '\n' +
      String.raw`
const { strict: assert } = require('node:assert');
const { readFileSync } = require('node:fs');
const { basename, dirname, join } = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');
if (process.argv[2] === '--version') {
  console.log('codex-test 1.0');
  process.exit(0);
}
assert.equal(process.argv[2], 'app-server');
const config = readFileSync(join(process.env.CODEX_HOME, 'config.toml'), 'utf8');
const urls = config.split('\n').filter(line => line.startsWith('base_url = '))
  .map(line => new URL(JSON.parse(line.slice('base_url = '.length))));
const threads = new Map();
const turns = [];
let initialized = false;
const send = message => console.log(JSON.stringify(message));
const reply = (id, result) => send({ id, result });
function complete(id, threadId) {
  const turn = { id: 'turn-' + threadId, status: 'completed' };
  send({ method: 'item/completed',
    params: { threadId, turnId: turn.id, item: { type: 'agentMessage', text: 'answer-' + threadId } } });
  send({ method: 'turn/completed', params: { threadId, turn } });
  reply(id, { turn });
}
async function finalized(url) {
  const session = url.pathname.split('/')[3];
  const response = await fetch(url.origin + '/admin/sessions/' + session);
  assert.equal(response.status, 200);
  return (await response.json()).summary.finalized;
}
(async () => {
  for await (const line of createInterface({ input: process.stdin })) {
    const { id, method, params } = JSON.parse(line);
    if (method === 'initialize') {
      reply(id, {});
    } else if (method === 'initialized') {
      initialized = true;
    } else if (method === 'thread/start') {
      assert.ok(initialized);
      const lane = basename(dirname(params.cwd));
      const index = Number(lane.split('-')[1]) - 1;
      assert.equal(params.modelProvider, 'bench_' + index);
      assert.equal(process.env['OPENAI_API_KEY_' + index], 'maka-benchmark-' + urls[index].pathname.split('/')[3]);
      assert.equal(params.ephemeral, true);
      assert.equal(params.approvalPolicy, 'never');
      assert.equal(params.sandbox, 'danger-full-access');
      threads.set(lane, params.modelProvider);
      reply(id, { thread: { id: lane }, cwd: params.cwd, modelProvider: threads.get(lane) });
    } else if (method === 'turn/start') {
      turns.push({ id, thread: params.threadId });
      if (turns.length !== urls.length) continue;
      turns.sort((a, b) => a.thread.localeCompare(b.thread));
      complete(turns[0].id, turns[0].thread);
      const deadline = performance.now() + 2_000;
      while (!await finalized(urls[0])) {
        assert.ok(performance.now() < deadline, 'lane-1 was still active after completing its turn');
        await delay(10);
      }
      assert.equal(await finalized(urls[1]), false);
      if (urls.length === 3) {
        // Leave a provider call live after this thread returns its final message.
        const headers = { authorization: 'Bearer ' + process.env.OPENAI_API_KEY_1 };
        const models = await fetch(urls[1] + '/models', { headers });
        assert.equal(models.status, 200);
        await models.text();
        const upload = require('node:http').request(urls[1] + '/responses', {
          method: 'POST', headers: { ...headers, expect: '100-continue', 'content-length': 2 },
        });
        const accepted = require('node:events').once(upload, 'continue');
        upload.flushHeaders();
        await accepted;
      }
      complete(turns[1].id, turns[1].thread);
      // In the deadline case the third thread remains pending.
    } else {
      throw new Error('Unexpected method: ' + method);
    }
  }
})().catch(error => { console.error(error); process.exit(1); });
`,
    { mode: 0o700 },
  );
  await invoke(
    [
      'run',
      '--scenario',
      'smoke-edit',
      '--harnesses',
      'codex-app-server-ws',
      '--lanes',
      '2',
      '--timeout-ms',
      '3000',
      '--mock-bin',
      mockBinary,
      '--output',
      output,
    ],
    { env: { ...process.env, PATH: [dir, process.env.PATH].join(delimiter) }, expectedCode: 1 },
  );
  const results = await readJson(join(output, 'results.json'));
  const [batch] = results.batches;
  assert.equal(batch.termination, null);
  assert.equal(
    batch.sharedProcess,
    undefined,
    'Codex runs directly in the runner-owned app-server',
  );
  assert.ok(batch.daemonProcess.peakProcessCount > 0);
  assert.deepEqual(
    batch.clusterSamples.filter((row) => row.processCount > 0),
    batch.daemonProcess.samples.filter((row) => row.processCount > 0),
  );
  assert.equal(batch.daemonProcess.peakCpuPercent, batch.peakClusterCpuPercent);
  assert.ok(
    batch.daemonStartupMs > 0 &&
      batch.batchMakespanMs >= batch.daemonStartupMs + batch.p95LaneWallMs,
  );
  for (const lane of results.lanes) {
    const path = join(output, lane.artifacts);
    const {
      process: [segment],
    } = await readJson(join(path, 'lane.json'));
    assert.equal(
      await readFile(join(path, segment.stdoutLog), 'utf8'),
      'answer-' + lane.logicalLane,
    );
    assert.equal(segment.codexThread.id, lane.logicalLane);
    assert.equal(lane.sessionDeleted, true);
    assert.ok(lane.failures.includes('Mock scenario completion unverified'));
  }
  await assertCleanServer(results);

  await t.test(
    'shared deadline cancels only pending turns; unsealed diagnostics never count as proof',
    async () => {
      const output = join(dir, 'deadline');
      await invoke(
        [
          'run',
          '--scenario',
          'smoke-edit',
          '--harnesses',
          'codex-app-server-ws',
          '--lanes',
          '3',
          '--timeout-ms',
          '5000',
          '--mock-bin',
          mockBinary,
          '--output',
          output,
        ],
        { env: { ...process.env, PATH: [dir, process.env.PATH].join(delimiter) }, expectedCode: 1 },
      );
      const {
        batches: [batch],
        lanes: [finished, unsealed, pending],
        server,
        errors,
      } = await readJson(join(output, 'results.json'));
      assert.equal(batch.termination, 'batch_deadline_exceeded');
      assert.equal(finished.sessionDeleted, true);
      assert.doesNotMatch(
        [...finished.failures, ...unsealed.failures].join('\n'),
        /deadline|timeout/i,
      );
      assert.ok(
        pending.failures.includes('Lane process: Cancelled by batch: batch_deadline_exceeded'),
      );
      assert.equal(pending.sessionDeleted, true);
      assert.match(unsealed.failures.join('\n'), /409.*in-flight attempts/);
      assert.equal(unsealed.success, false);
      assert.equal(unsealed.mockCompleted, false);
      assert.equal(unsealed.sessionDeleted, false);
      const path = join(output, unsealed.artifacts);
      const partial = await readJson(join(path, 'mock-session.partial.json'));
      assert.equal(partial.status, 'partial/unsealed');
      assert.equal(partial.summary.finalized, false);
      assert.equal(partial.summary.sessionId, unsealed.sessionId);
      assert.ok(partial.items.length > 0);
      assert.equal(partial.completionProof, undefined);
      await assert.rejects(access(join(path, 'mock-session.json')), { code: 'ENOENT' });
      assert.deepEqual(
        server.sessionsAfterCleanup.items.map((row) => row.sessionId),
        [unsealed.sessionId],
      );
      assert.deepEqual(errors, ['Mock still has sessions after cleanup']);
    },
  );
});

test('firehose reassembles fragmented multibyte JSON and final SSE text', async (t) => {
  const { output } = await runStress(t, 'firehose', [
    '--turns',
    '2',
    '--lanes',
    '2',
    '--chunk-chars',
    '16',
    '--wire-poison',
    '--latency-profile',
    'frontier',
  ]);
  const results = await readJson(join(output, 'results.json'));
  const spec = await readJson(join(output, 'scenario.json'));
  for (const lane of results.lanes) {
    const { dir, detail } = await laneEvidence(output, lane, ['FIREHOSE_OK']);
    const { path, content } = spec.steps[0].writeFile;
    assert.equal(await readFile(join(dir, 'workspace', path), 'utf8'), content);
    assert.ok(detail.items[0].responseWireBytes > 4 * Buffer.byteLength(content));
    assert.ok(detail.items.every((item) => item.simulatedDelayNs === 0));
  }
  await assertCleanServer(results);
});

test('comparison ranks success, verified work and then wall time within a track', () => {
  const records = [
    ['fast-fail', false, false, 1],
    ['verified-fail', false, true, 10],
    ['slow-pass', true, true, 20],
    ['fast-pass', true, true, 10],
  ].map(([harness, success, verifiedWork, laneWallMs]) => ({
    scenario: 'smoke-edit',
    track: 'native',
    harness,
    success,
    verifiedWork,
    laneWallMs,
  }));
  assert.deepEqual(
    aggregateComparison(records).map((row) => row.harness),
    ['fast-pass', 'slow-pass', 'verified-fail', 'fast-fail'],
  );
});

test('cliff breaks a tie on time at the highest passing stage, not a quick failure', async () => {
  const rows = await climbCliff({
    adapters: [{ id: 'a' }, { id: 'z' }],
    steps: [4, 8],
    signal: new AbortController().signal,
    runStage: async (harness, lanes) => ({
      lanes,
      passed: lanes === 4,
      batchMakespanMs: (harness === 'z') === (lanes === 4) ? 10 : 20,
      report: 'report.md',
      errors: [],
    }),
  });
  assert.deepEqual(
    rows.map((row) => row.harness),
    ['z', 'a'],
  );
  assert.match(renderCliffLeaderboard(rows), /\| z \| 4 \| 10\.0 .*\n\| a \| 4 \| 20\.0 /);
});

test('cliff-ramp continues passing harnesses and stops at the first failed stage', async (t) => {
  const bin = await scratch(t);
  const { output } = await runStress(t, 'cliff-ramp', ['--steps', '1,2', '--allow-unavailable'], {
    harnesses: 'pi,ref-agent',
    env: { ...process.env, PATH: [bin, '/usr/bin', '/bin'].join(delimiter) },
    expectedCode: 1,
  });
  const [ref, pi] = await readJson(join(output, 'leaderboard.json'));
  assert.equal(ref.harness, 'ref-agent');
  assert.equal(ref.maxPassedLanes, 2);
  assert.equal(ref.breakingPoint, null);
  assert.equal(ref.stages[1].completedToolRounds, 48);
  assert.equal(pi.harness, 'pi');
  assert.equal(pi.breakingPoint.lanes, 1);
  assert.deepEqual(
    pi.stages.map((stage) => stage.lanes),
    [1],
  );
  assert.deepEqual(await readdir(join(output, 'lanes-2')), ['ref-agent']);
  assert.match(
    await readFile(join(output, 'leaderboard.md'), 'utf8'),
    /Breaking-Point Cliff Leaderboard/,
  );
  const manifest = await readJson(join(output, 'lanes-2', 'ref-agent', 'manifest.json'));
  assert.deepEqual(
    [manifest.maxClusterRssGib, manifest.timeoutMs, manifest.stress.tiers],
    [16, 120_000, [1, 2]],
  );
  await assertCleanServer(await readJson(join(output, 'lanes-2', 'ref-agent', 'results.json')));
});

test('cliff-ramp records RSS termination and cleans all registered sessions', async (t) => {
  const { output } = await runStress(
    t,
    'cliff-ramp',
    ['--steps', '2,4', '--latency-profile', 'frontier', '--max-cluster-rss-gib', '0.01'],
    { expectedCode: 1 },
  );
  const [row] = await readJson(join(output, 'leaderboard.json'));
  assert.equal(row.breakingPoint.lanes, 2);
  assert.equal(row.breakingPoint.termination, 'cluster_rss_limit_exceeded');
  assert.ok(row.breakingPoint.peakClusterRssMib > 10.24);
  assert.deepEqual(
    row.stages.map((stage) => stage.lanes),
    [2],
  );
  const results = await readJson(join(output, 'lanes-2', 'ref-agent', 'results.json'));
  assert.ok(results.lanes.every((lane) => lane.sessionDeleted && !lane.success));
  await assertCleanServer(results);
});

test('chaos-storm recovers multi-wave poisoned transport faults across concurrent lanes', async (t) => {
  const defaultChaos = generateStressScenario('chaos-storm');
  assert.equal(defaultChaos.steps.length - 1, 48);
  assert.equal(defaultChaos.faults.length, 18);
  const { output } = await runStress(t, 'chaos-storm', [
    '--lanes',
    '8',
    '--turns',
    '16',
    '--output-bytes',
    '16384',
  ]);
  const manifest = await readJson(join(output, 'manifest.json'));
  assert.deepEqual(
    [manifest.lanes, manifest.timeoutMs, manifest.wire.wirePoison],
    [8, 240_000, true],
  );
  const results = await readJson(join(output, 'results.json'));
  assert.equal(results.lanes.length, 8);
  for (const lane of results.lanes) {
    await laneEvidence(output, lane, ['CHAOS_STORM_OK']);
    assert.deepEqual(
      lane.chaos.transport.map(({ id, injected, recovered }) => [id, injected, recovered]),
      [
        ['turn-1/1:Http429', true, true],
        ['turn-2/1:Http503', true, true],
        ['turn-3/1:Disconnect', true, true],
        ['turn-9/1:Http429', true, true],
        ['turn-10/1:Http503', true, true],
        ['turn-11/1:Disconnect', true, true],
      ],
    );
    assert.equal(lane.chaos.transportRetries, 6);
    assert.equal(lane.chaos.toolErrorRecoveries, 2);
    assert.equal(lane.completedToolRounds, 16);
  }
  const [lane] = results.lanes;
  const detail = await readJson(join(output, lane.artifacts, 'mock-session.json'));
  const spec = await readJson(join(output, 'scenario.json'));
  const changedExport = {
    ...detail,
    injected_faults: spec.faults.map((fault) => ({
      ...fault,
      triggered_count: Number(fault.step !== 'turn-11'),
    })),
    transport_retries: 5,
    tool_error_recoveries: 0,
  };
  const changed = reconcileLaneResult({
    laneConfig: lane,
    spec,
    sessionDetail: changedExport,
    workspaceProof: { passed: true },
    procResult: { code: 0, signal: null, termination: null },
  });
  assert.equal(changed.success, false);
  assert.match(changed.failures.join('\n'), /turn-11\/1:Disconnect was not injected/);
  assert.match(changed.failures.join('\n'), /Insufficient transport retries: 5/);
  assert.match(changed.failures.join('\n'), /Unexpected tool error recovery count: 0/);
  // A single exec survived the disconnect. Its next turn confirmed the receipt without a retry.
  const settled = structuredClone(detail);
  const fault = settled.items.find((item) => item.faultId === 'turn-11/1:Disconnect');
  settled.items = settled.items.filter(
    (item) => !(item.revision === fault.revision && item.retryReason),
  );
  settled.summary.attempts = settled.items.length;
  settled.transport_retries = 5;
  const reconcile = () =>
    reconcileLaneResult({
      laneConfig: lane,
      spec,
      sessionDetail: settled,
      workspaceProof: { passed: true },
      procResult: { code: 0, signal: null, termination: null },
    });
  assert.equal(reconcile().success, true);
  assert.equal(reconcile().chaos.transport.at(-1).settledWithoutReplay, true);
  for (const item of settled.items) {
    item.confirmedCallIds = item.confirmedCallIds.filter(
      (id) => Number(id.split('_').at(-2)) !== fault.revision,
    );
  }
  assert.match(reconcile().failures.join('\n'), /turn-11\/1:Disconnect was not recovered/);
  await assertCleanServer(results);
});

test('chaos-storm accepts single-wave runs with explicit lane and timeout overrides', async (t) => {
  const { output } = await runStress(t, 'chaos-storm', [
    '--turns',
    '5',
    '--lanes',
    '1',
    '--timeout-ms',
    '30000',
  ]);
  const manifest = await readJson(join(output, 'manifest.json'));
  assert.equal(manifest.timeoutMs, 30_000);
  const results = await readJson(join(output, 'results.json'));
  assert.equal(results.lanes.length, 1);
  const [lane] = results.lanes;
  await laneEvidence(output, lane, ['CHAOS_STORM_OK']);
  assert.deepEqual(
    [lane.chaos.injectedFaults, lane.chaos.transportRetries, lane.chaos.toolErrorRecoveries],
    [3, 3, 2],
  );
  await assertCleanServer(results);
});

test('one cluster abort kills both process groups and their inherited children', async () => {
  const controller = new AbortController();
  const monitor = new ClusterMonitor({ signal: controller.signal });
  const descendants = [];
  try {
    const processes = [1, 2].map(() =>
      runMonitoredProcess({
        command: '/bin/sh',
        args: ['-c', '/bin/sleep 30 & printf "%s\n" "$!"; wait'],
        monitor,
        timeoutMs: 2000,
        onStdoutLine(line) {
          descendants.push(Number(line));
          if (descendants.length === 2) controller.abort(new Error('test interruption'));
        },
      }),
    );
    const results = await Promise.all(processes);
    assert.deepEqual(
      results.map((result) => result.termination),
      ['aborted', 'aborted'],
    );
    for (const pid of descendants) {
      const { stdout } = await exec('/bin/ps', ['-axo', 'pid=,stat=']);
      const row = stdout
        .split('\n')
        .map((line) => line.trim().split(/\s+/))
        .find(([id]) => Number(id) === pid);
      assert.ok(!row || row[1].startsWith('Z'), `Descendant still active: ${row}`);
    }
  } finally {
    await monitor.close();
  }
});
