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
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { describe, it } from 'node:test';
import {
  buildRiveCommand,
  redactRiveText,
  redactRiveValue,
  runRiveCli,
  RiveCliError,
} from '../rive-cli.js';
import {
  buildRiveWorkflowTool,
  type RiveWorkflowToolResult,
} from '../rive-workflow-tool.js';

describe('RiveWorkflow tool and CLI bridge', { concurrency: false }, () => {
  it('builds shell-free argv for high-level workflow commands', () => {
    assert.deepEqual(buildRiveCommand({
      action: 'workflow_run',
      templateId: 'sentinel.prod-debug',
      commandId: 'cmd-1',
      params: { env: 'prd', dry_run: true, window: 30 },
      runner: 'opencode',
      workers: ['worker-a', 'worker-b'],
      maxParallel: 2,
      acceptanceMode: 'auto-reported',
      workspaceMode: 'worktree',
      trustProject: true,
      timeoutSeconds: 900,
    }), [
      'workflow', 'run', 'sentinel.prod-debug', '--command-id', 'cmd-1',
      '--param', 'env=prd', '--param', 'dry_run=true', '--param', 'window=30',
      '--runner', 'opencode', '--worker', 'worker-a', '--worker', 'worker-b',
      '--max-parallel', '2', '--acceptance-mode', 'auto-reported',
      '--workspace-mode', 'worktree', '--timeout-seconds', '900', '--trust-project',
    ]);
    assert.deepEqual(buildRiveCommand({
      action: 'work_retry',
      workNodeId: 'work_1',
      commandId: 'retry-1',
      workers: ['worker-a'],
      workspaceMode: 'worktree',
    }), [
      'work', 'retry', 'work_1', '--command-id', 'retry-1', '--worker', 'worker-a', '--workspace-mode', 'worktree',
    ]);
    assert.deepEqual(buildRiveCommand({
      action: 'scheduler_resume',
      schedulerRunId: 'sched_1',
      commandId: 'resume-1',
      runner: 'opencode',
      workers: ['worker-a'],
      failed: true,
    }), [
      'scheduler', 'resume', '--command-id', 'resume-1', '--run', 'sched_1', '--worker', 'worker-a', '--failed',
    ]);
  });

  it('runs a fake Rive CLI and returns projection ids, not stdout success', async () => {
    await withFakeRive('success', async (riveBin, cwd) => {
      const emitted: string[] = [];
      const tool = buildRiveWorkflowTool({ riveBin });
      const result = await runTool(tool, cwd, {
        action: 'workflow_run',
        templateId: 'sentinel.prod-debug',
        commandId: 'cmd-success',
        params: { slack_channel: '#alerts' },
        workers: ['worker-a'],
      }, (stream, chunk) => emitted.push(`${stream}:${chunk}`));

      assert.equal(result.ok, true);
      assert.equal(result.kind, 'rive_workflow');
      assert.equal(result.ids.workflowRunId, 'wfrun_fake');
      assert.equal(result.ids.schedulerRunId, 'sched_fake');
      assert.equal(result.ids.rootWorkNodeId, 'work_root_fake');
      assert.equal(result.state, 'completed');
      assert.equal(result.summary, 'Workflow run wfrun_fake root work_root_fake state completed');
      assert.equal('protocol' in result, false);
      assert.equal('display' in result, false);
      assert.equal(result.projection?.workflowRunId, 'wfrun_fake');
      assert.equal(result.stderrTail?.includes('super-secret'), false);
      assert.equal(emitted.join('').includes('super-secret'), false);
      assert.equal(result.command.includes('workflow'), true);
    });
  });

  it('fails closed when Rive is not installed', async () => {
    const cwd = await mkdtemp(join(tmpdir(), 'maka-rive-missing-'));
    try {
      const tool = buildRiveWorkflowTool({ riveBin: join(cwd, 'missing-rive') });
      const result = await runTool(tool, cwd, {
        action: 'workflow_status',
        workflowRunId: 'wfrun_missing',
      });
      assert.equal(result.ok, false);
      assert.equal(result.error?.reason, 'rive_not_installed');
      assert.match(result.error?.message ?? '', /not executable|not found/i);
    } finally {
      await rm(cwd, { recursive: true, force: true });
    }
  });

  it('reports timeout and abort without parsing stdout as success', async () => {
    await withFakeRive('sleep', async (riveBin, cwd) => {
      const tool = buildRiveWorkflowTool({ riveBin });
      const timedOut = await runTool(tool, cwd, {
        action: 'workflow_status',
        workflowRunId: 'wfrun_sleep',
        timeoutMs: 30,
      });
      assert.equal(timedOut.ok, false);
      assert.equal(timedOut.error?.reason, 'timeout');

      const controller = new AbortController();
      const promise = runTool(tool, cwd, {
        action: 'workflow_status',
        workflowRunId: 'wfrun_sleep',
      }, undefined, controller);
      setTimeout(() => controller.abort(), 20);
      const aborted = await promise;
      assert.equal(aborted.ok, false);
      assert.equal(aborted.error?.reason, 'aborted');
    });
  });

  it('kills and reaps an aborted Rive child, including ignored SIGTERM on POSIX', async () => {
    await withFakeRive('ignore-term', async (riveBin, cwd) => {
      const pidFile = join(cwd, 'pid');
      const controller = new AbortController();
      const promise = runRiveCli({
        action: 'workflow_status',
        workflowRunId: 'wfrun_ignore_term',
      }, {
        cwd,
        riveBin,
        env: { ...process.env, PID_FILE: pidFile },
        abortSignal: controller.signal,
      });
      await waitForFile(pidFile);
      const pid = Number((await readFile(pidFile, 'utf8')).trim());
      controller.abort();
      await assert.rejects(promise, (error) => {
        assert.equal(error instanceof RiveCliError, true);
        assert.equal((error as RiveCliError).reason, 'aborted');
        return true;
      });
      assert.throws(() => process.kill(pid, 0));
    });
  });


  it('surfaces bad JSON and Rive error envelopes as structured tool failures', async () => {
    await withFakeRive('bad-json', async (riveBin, cwd) => {
      const tool = buildRiveWorkflowTool({ riveBin });
      const result = await runTool(tool, cwd, {
        action: 'workflow_status',
        workflowRunId: 'wfrun_bad_json',
      });
      assert.equal(result.ok, false);
      assert.equal(result.error?.reason, 'bad_json');
    });

    await withFakeRive('failed-envelope', async (riveBin, cwd) => {
      const tool = buildRiveWorkflowTool({ riveBin });
      const result = await runTool(tool, cwd, {
        action: 'workflow_run',
        templateId: 'sentinel.prod-debug',
        commandId: 'cmd-failed',
        noScheduler: true,
      });
      assert.equal(result.ok, false);
      assert.equal(result.error?.reason, 'rive_failed');
      assert.equal(result.error?.code, 'workflow_param_missing');
      assert.equal(result.error?.suggestedAction, 'fix_arguments');
      assert.match(result.summary, /workflow missing param/);
    });
  });

  it('rejects invalid scheduler arguments before spawning Rive', async () => {
    await withFakeRive('success', async (riveBin, cwd) => {
      const tool = buildRiveWorkflowTool({ riveBin });
      const result = await runTool(tool, cwd, {
        action: 'workflow_run',
        templateId: 'sentinel.prod-debug',
        commandId: 'cmd-invalid',
      });
      assert.equal(result.ok, false);
      assert.equal(result.error?.reason, 'invalid_arguments');
      assert.match(result.summary, /worker is required/);
      assert.deepEqual(result.command, []);
    });
  });

  it('redacts secrets from bridge errors and output tails', async () => {
    await withFakeRive('failed-secret', async (riveBin, cwd) => {
      const emitted: string[] = [];
      await assert.rejects(
        runRiveCli({
          action: 'workflow_status',
          workflowRunId: 'wfrun_secret',
        }, { cwd, riveBin, emitOutput: (_stream, chunk) => emitted.push(chunk) }),
        (error) => {
          assert.equal(error instanceof RiveCliError, true);
          const riveError = error as RiveCliError;
          assert.equal(riveError.reason, 'rive_failed');
          assert.equal(JSON.stringify(riveError.envelope).includes('abc123-super-secret'), false);
          assert.equal((riveError.stderrTail ?? '').includes('abc123-super-secret'), false);
          for (const text of [riveError.stderrTail ?? '', emitted.join('')]) {
            assert.equal(text.includes('horse'), false);
            assert.equal(text.includes('secret words'), false);
            assert.equal(text.includes('nested phrase'), false);
            assert.ok(text.includes(`label="token='[redacted]'"`));
            assert.match(text, /password="\[redacted\]"/);
            assert.match(text, /client_secret: '\[redacted\]'/);
          }
          return true;
        },
      );
    });
  });

  it('redacts complete streams before emitting output or selecting tails', async () => {
    await withFakeRive('split-secret', async (riveBin, cwd) => {
      const emitted: Record<'stdout' | 'stderr', string[]> = { stdout: [], stderr: [] };
      const promise = runRiveCli({
        action: 'workflow_status', workflowRunId: 'wfrun_split',
      }, {
        cwd, riveBin,
        emitOutput: (stream, chunk) => emitted[stream].push(chunk),
      });
      await waitForFile(join(cwd, 'ready'));
      // Release the second write only after the first has reached the pipes.
      await writeFile(join(cwd, 'release'), 'go');
      const result = await promise;
      for (const text of [...emitted.stdout, ...emitted.stderr,
        emitted.stdout.join(''), emitted.stderr.join(''), result.stdoutTail, result.stderrTail]) {
        assert.doesNotMatch(text, /split-secret|private words|sk-live/);
      }
      assert.match(emitted.stdout.join(''), /\[redacted\]/);
      assert.equal(emitted.stderr.join(''), 'password="[redacted]" next=visible\n');
      assert.equal(result.stderrTail, 'password="[redacted]" next=visible\n');
    });
  });

  it('redacts an unfinished quoted capture when a running child is aborted', async () => {
    await withFakeRive('split-secret', async (riveBin, cwd) => {
      const emitted: string[] = [];
      const controller = new AbortController();
      const promise = runRiveCli({
        action: 'workflow_status', workflowRunId: 'wfrun_interrupted',
      }, {
        cwd, riveBin, abortSignal: controller.signal,
        emitOutput: (_stream, chunk) => emitted.push(chunk),
      });
      const rejected = assert.rejects(promise, (error) => {
        assert.ok(error instanceof RiveCliError);
        assert.equal(error.reason, 'aborted');
        assert.equal(error.stderrTail, 'password=[redacted]');
        return true;
      });
      await waitForFile(join(cwd, 'ready'));
      controller.abort();
      await rejected;
      assert.doesNotMatch(emitted.join(''), /private words/);
    });
  });

  it('uses the core redaction coverage for token forms and sensitive keys', () => {
    const text = redactRiveText(
      'ghp_12345678901234567890 AIza12345678901234567890 xoxb-1234567890 Bearer opaque-session-token',
    );
    assert.equal(text.includes('ghp_12345678901234567890'), false);
    assert.equal(text.includes('AIza12345678901234567890'), false);
    assert.equal(text.includes('xoxb-1234567890'), false);
    assert.equal(text.includes('opaque-session-token'), false);
    assert.match(text, /Bearer \[redacted\]/);

    const value = redactRiveValue({
      apiKey: 'plain-value',
      nested: [{ authorization: 'Bearer plain-value' }],
    });
    assert.deepEqual(value, {
      apiKey: '[redacted]',
      nested: [{ authorization: '[redacted]' }],
    });
  });

});

async function runTool(
  tool: ReturnType<typeof buildRiveWorkflowTool>,
  cwd: string,
  args: Parameters<typeof tool.impl>[0],
  onOutput?: (stream: 'stdout' | 'stderr', chunk: string) => void,
  controller = new AbortController(),
): Promise<RiveWorkflowToolResult> {
  return await tool.impl(args, {
    sessionId: 'session',
    turnId: 'turn',
    cwd,
    toolCallId: 'tool-call',
    abortSignal: controller.signal,
    emitOutput: onOutput ?? (() => {}),
  });
}

async function withFakeRive(
  mode: 'success' | 'sleep' | 'ignore-term' | 'bad-json' | 'failed-envelope' | 'failed-secret' | 'split-secret',
  fn: (riveBin: string, cwd: string) => Promise<void>,
): Promise<void> {
  const cwd = await mkdtemp(join(tmpdir(), 'maka-rive-tool-'));
  try {
    // Node runs the first Rive subcommand as a script, giving a shell-free child
    // on every platform; keep this list in sync with rive-cli.ts subcommands.
    for (const command of ['workflow', 'scheduler', 'work', 'branch']) {
      await writeFile(join(cwd, command), fakeRiveScript(mode), 'utf8');
    }
    await fn(process.execPath, cwd);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
}

function fakeRiveScript(mode: string): string {
  if (mode === 'split-secret') {
    return [
      'const fs = require("node:fs");',
      'process.stdout.write(\' {"protocol":{"state":"completed"},"display":{"summary":"sk-live\');',
      'process.stderr.write(\'password="\' + "private words ".repeat(1000), () => fs.writeFileSync("ready", "ready"));',
      'const timer = setInterval(() => {',
      '  if (!fs.existsSync("release")) return;',
      '  clearInterval(timer);',
      '  process.stdout.end(\'-split-secret-value"}}\');',
      '  process.stderr.end(\'split-secret" next=visible\\n\');',
      '}, 5);',
    ].join('\n');
  }
  if (mode === 'ignore-term') {
    return [
      'process.on("SIGTERM", () => {});',
      'require("node:fs").writeFileSync(process.env.PID_FILE, String(process.pid));',
      'console.log("RIVE_CHILD_READY");',
      'setTimeout(() => console.log(JSON.stringify({protocol: {state: "completed"}, display: {summary: "late"}})), 20_000);',
    ].join('\n');
  }
  if (mode === 'sleep') {
    return 'setTimeout(() => console.log(JSON.stringify({protocol: {state: "completed"}, display: {summary: "late"}})), 5_000);';
  }
  if (mode === 'bad-json') {
    return 'console.log("not json");';
  }
  if (mode === 'failed-envelope') {
    return [
      'console.log(JSON.stringify({error: {code: "workflow_param_missing", message: "workflow missing param: slack_channel", action: "fix_arguments"}}));',
      'process.exitCode = 1;',
    ].join('\n');
  }
  if (mode === 'failed-secret') {
    return [
      "console.error(\"password=\\\"correct horse battery staple\\\"\");",
      "console.error(\"client_secret: 'two secret words'\");",
      'console.error("label=\\"token=\'nested phrase\'\\"");',
      'console.error("api_key=abc123-super-secret");',
      'console.log(JSON.stringify({error: {code: "auth", message: "token=abc123-super-secret"}}));',
      'process.exitCode = 1;',
    ].join('\n');
  }
  return [
    'console.error("token=abc123-super-secret");',
    'console.log(JSON.stringify({protocol: {workflow_run_id: "wfrun_fake", scheduler_run_id: "sched_fake", root_work_node_id: "work_root_fake", state: "completed"}, display: {summary: "Workflow run wfrun_fake root work_root_fake state completed"}}));',
  ].join('\n');
}

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + 5_000;
  while (Date.now() < deadline) {
    try {
      if ((await readFile(path, 'utf8')).length > 0) return;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    await delay(10);
  }
  throw new Error(`Timed out waiting for ${path}`);
}
