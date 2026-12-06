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
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { loadScenario, materializeWorkspace, verifyWorkspace } from './fixtures.mjs';
import { MockAdminClient, startMockAi } from './mock-client.mjs';
import { ClusterMonitor, runMonitoredProcess } from './proc-monitor.mjs';
import { prepareSharedServerBatch } from './shared-servers.mjs';

test('OpenCode batches two sessions and reports their SSE outcomes independently', async (t) => {
  const cwd = await mkdtemp(join(tmpdir(), 'hb-shared-test-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  await Promise.all(['a', 'b'].map((lane) => mkdir(join(cwd, lane))));
  // Node runs "serve" as the fixture entry point.
  await writeFile(
    join(cwd, 'serve'),
    String.raw`
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { json } from 'node:stream/consumers';
import { basename } from 'node:path';

const config = JSON.parse(await readFile(process.env.OPENCODE_CONFIG, 'utf8'));
assert.equal(config.providers['bench-0'].settings.baseURL, 'http://127.0.0.1:9001/s/test/a/v1');
assert.equal(config.providers['bench-1'].settings.baseURL, 'http://127.0.0.1:9001/s/test/b/v1');
assert.equal(config.providers['bench-0'].settings.apiKey, 'key-a');
assert.equal(config.providers['bench-1'].settings.apiKey, 'key-b');

let stream;
const prompts = new Set();
const send = (type, data = {}) => {
  stream.write('event: message\r\ndata: ' + JSON.stringify({ type, data }) + '\r\n\r\n');
};
const server = createServer(async (req, res) => {
  assert.equal(req.headers.authorization, 'Basic ' + Buffer.from('opencode:' + process.env.OPENCODE_PASSWORD).toString('base64'));
  if (req.url === '/api/event') {
    stream = res;
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    send('server.connected');
    return;
  }
  const body = await json(req);
  res.setHeader('content-type', 'application/json');
  if (req.url === '/api/session') {
    const name = basename(body.location.directory);
    const model = name === 'a' ? { id: 'default-model', providerID: 'bench-0' } : { id: 'other-model', providerID: 'bench-1' };
    assert.deepEqual(body.model, model);
    res.end(JSON.stringify({ data: { id: name, model, location: body.location } }));
    return;
  }
  const [, name] = /^\/api\/session\/([ab])\/prompt$/.exec(req.url);
  assert.deepEqual(body, { text: 'prompt-' + name });
  prompts.add(name);
  if (prompts.size === 2) {
    send('session.text.ended', { sessionID: 'b', assistantMessageID: 'failed', text: 'Wrong lane' });
    send('session.text.ended', { sessionID: 'a', assistantMessageID: 'prelude', text: 'Working' });
    send('session.text.ended', { sessionID: 'a', assistantMessageID: 'final', text: 'Lane A ' });
    send('session.execution.failed', { sessionID: 'b', error: 'fixture rejected' });
    send('session.text.ended', { sessionID: 'a', assistantMessageID: 'final', text: 'done' });
    send('session.execution.succeeded', { sessionID: 'a' });
  }
  res.end('{"data":{}}');
});
server.listen(0, '127.0.0.1', () => console.log('server listening on http://127.0.0.1:' + server.address().port));
`,
  );
  const rows = new Map();
  let resources;
  const monitor = new ClusterMonitor({ sampleIntervalMs: 10 });
  const result = await runMonitoredProcess({
    cwd,
    monitor,
    timeoutMs: 5_000,
    ...prepareSharedServerBatch(
      'opencode-serve-api',
      { command: process.execPath, isolatedDir: cwd, model: 'default-model' },
      ['a', 'b'].map((name) => ({
        logicalLane: name,
        workspace: join(cwd, name),
        scopedOrigin: 'http://127.0.0.1:9001',
        runId: 'test',
        sessionId: name,
        apiKey: 'key-' + name,
        prompt: 'prompt-' + name,
        model: name === 'b' ? 'other-model' : undefined,
      })),
    ),
    onStdoutLine(line) {
      const { logicalLane, wallMs, ...row } = JSON.parse(line);
      assert.ok(Number.isFinite(wallMs) && wallMs >= 0);
      assert.ok(!rows.has(logicalLane));
      rows.set(logicalLane, row);
    },
  }).finally(async () => {
    resources = await monitor.close();
  });
  assert.equal(result.termination, null, result.stderr);
  assert.equal(result.code, 0, result.stderr);
  assert.ok(result.daemonProcess.peakRssKib > 0);
  const parentSamples = new Map(result.samples.map((row) => [row.atNs, row]));
  for (const daemon of result.daemonProcess.samples.filter((row) => row.processCount > 0)) {
    const parent = parentSamples.get(daemon.atNs);
    assert.ok(parent.processCount > daemon.processCount && parent.rssKib > daemon.rssKib);
    assert.ok(parent.cpuPercent >= daemon.cpuPercent);
  }
  assert.deepEqual(
    resources.clusterSamples.filter((row) => row.processCount > 0),
    result.samples.filter((row) => row.processCount > 0),
    'the driver tree already includes its daemon',
  );
  assert.deepEqual(
    rows,
    new Map([
      ['a', { answer: 'Lane A done', error: null }],
      [
        'b',
        {
          answer: null,
          error: 'OpenCode session.execution.failed: {"sessionID":"b","error":"fixture rejected"}',
        },
      ],
    ]),
  );
});

const liveBin = process.env.HARNESS_BENCH_SHARED_BIN;
const liveProducts = {
  'opencode-serve-api': 'opencode',
  'dim-acp': 'dim',
  'dsh-acp': 'dsh',
  'kimi-acp': 'kimi',
  'zcode-app-server': 'zcode',
};

for (const [id, binary] of Object.entries(liveProducts)) {
  if (
    !liveBin ||
    (process.env.HARNESS_BENCH_SHARED_PRODUCT && id !== process.env.HARNESS_BENCH_SHARED_PRODUCT)
  )
    continue;
  test(id + ' runs both smoke-edit lanes against scoped mock routes', async (t) => {
    const root = await mkdtemp(join(tmpdir(), 'hb-shared-'));
    t.after(() => rm(root, { recursive: true, force: true }));
    const isolatedDir = join(root, 'shared-state');
    const home = join(isolatedDir, 'home');
    await mkdir(home, { recursive: true });
    const env = {
      HOME: home,
      USERPROFILE: home,
      XDG_CONFIG_HOME: join(home, 'config'),
      XDG_DATA_HOME: join(home, 'data'),
      XDG_CACHE_HOME: join(home, 'cache'),
      XDG_STATE_HOME: join(home, 'state'),
      TMPDIR: isolatedDir,
      PATH: process.env.PATH,
      CI: '1',
      TERM: 'dumb',
      GIT_CONFIG_NOSYSTEM: '1',
    };
    const scenarioPath = fileURLToPath(new URL('./scenarios/smoke-edit.json', import.meta.url));
    const spec = await loadScenario(scenarioPath);
    const mock = await startMockAi({
      binary: resolve(process.env.HARNESS_BENCH_SHARED_MOCK ?? 'target/release/maka-mock-ai'),
      scenarioPath,
      latencyProfile: 'frontier',
    });
    t.after(() => mock.stop());
    const admin = new MockAdminClient(mock.baseUrl);
    const runId = randomUUID();
    const lanes = await Promise.all(
      [0, 1].map(async (index) => {
        const sessionId = randomUUID();
        const logicalLane = 'lane-' + index;
        const workspace = join(root, logicalLane);
        const apiKey = 'maka-benchmark-' + randomUUID();
        const initialManifest = await materializeWorkspace(spec, workspace);
        await admin.registerSession({
          runId,
          sessionId,
          logicalLane,
          workspace,
          harness: id,
          scenario: spec.scenario,
          launchMode: 'shared-daemon',
        });
        return {
          runId,
          sessionId,
          logicalLane,
          workspace,
          apiKey,
          initialManifest,
          scopedOrigin: mock.baseUrl,
          prompt:
            'Complete the benchmark task in this workspace. Use the supplied tools to inspect, edit, and verify files as directed, then return the final answer with its requested markers. Benchmark lane ' +
            index +
            '.',
        };
      }),
    );
    const rows = new Map();
    const result = await runMonitoredProcess({
      ...prepareSharedServerBatch(
        id,
        { command: join(liveBin, binary), isolatedDir, model: 'gpt-4.1' },
        lanes,
      ),
      cwd: isolatedDir,
      env,
      timeoutMs: 22_000,
      sampleIntervalMs: 30,
      onStdoutLine(line) {
        const row = JSON.parse(line);
        assert(!rows.has(row.logicalLane), 'duplicate lane result');
        rows.set(row.logicalLane, row);
      },
    });
    const reports = await Promise.all(
      lanes.map(async (lane) => {
        const row = rows.get(lane.logicalLane);
        const detail = await admin.getSessionDetailAll(lane.sessionId);
        const proof = await verifyWorkspace(spec, {
          workspaceDir: lane.workspace,
          initialManifest: lane.initialManifest,
          agentOutputText: row?.answer ?? '',
        });
        return { lane, row, detail, proof };
      }),
    );
    const violations = await admin.violations();
    const mainAttempts = reports.map(({ detail }) =>
      detail.items.filter((item) => item.purpose === 'main'),
    );
    const first = mainAttempts.map((items) => items[0]);
    const overlapNs = first.every((item) => item?.lastFrameConsumedNs != null)
      ? Math.min(...first.map((item) => item.lastFrameConsumedNs)) -
        Math.max(...first.map((item) => item.headersReceivedNs))
      : null;
    t.diagnostic(
      JSON.stringify({
        batchMs: Math.round(result.wallMs),
        peakProcessesIncludingDriver: result.peakProcessCount,
        firstRequestOverlapMs: overlapNs === null ? null : Math.round(overlapNs / 1e6),
        exit: result.code,
        termination: result.termination,
        watchdog: violations.totalViolations,
        stderr: result.stderr.slice(-2_000),
        lanes: reports.map(({ row, detail, proof }) => ({
          row,
          attempts: detail.items.map((item) => [item.stepId, item.purpose, item.outcome]),
          errors: proof.errors,
        })),
      }),
    );
    assert.equal(result.termination, null);
    assert.equal(result.code, 0, result.stderr);
    assert.deepEqual(
      [...rows.keys()].sort(),
      lanes.map((lane) => lane.logicalLane),
    );
    assert.equal(violations.totalViolations, 0);
    assert.ok(overlapNs > 0, 'the first main model requests must overlap');
    for (const attempts of mainAttempts) {
      assert.deepEqual(
        attempts.map((item) => [item.stepId, item.outcome]),
        [
          ['read', 'completed'],
          ['edit', 'completed'],
          ['check', 'completed'],
          ['done', 'completed'],
        ],
      );
    }
    for (const { lane, row, detail, proof } of reports) {
      assert.equal(row.error, null);
      assert.equal(proof.passed, true, proof.errors.join('\n'));
      const completed = detail.items.find(
        (item) => item.stepId === 'done' && item.purpose === 'main' && item.outcome === 'completed',
      );
      assert.ok(
        completed?.responseId,
        'mock must have completed the scenario for ' + lane.logicalLane,
      );
      assert.equal(
        (
          await admin.finalizeSession(lane.sessionId, {
            responseId: completed.responseId,
            observedMarkers: ['SMOKE_EDIT_OK'],
          })
        ).scenarioCompleted,
        true,
      );
    }
  });
}
