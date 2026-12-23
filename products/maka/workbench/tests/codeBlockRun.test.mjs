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
import test from 'node:test';
import { setTimeout as deliver } from 'node:timers/promises';
import {
  applyCodeRunUpdate,
  codeRunActive,
  createCodeRunStore,
  createCodeRunView,
  formatCodeRunContinuation,
  isRunnableShellLanguage,
  markdownHasRunnableShellBlock,
} from '../app/codeBlockRun.ts';

function shellUpdate(overrides = {}) {
  const { result = {}, ...rest } = overrides;
  return {
    sessionId: 'session-1',
    ownership: { kind: 'local' },
    correlation: {},
    visibility: 'user',
    initiator: 'user',
    ...rest,
    result: {
      kind: 'shell_run',
      ref: 'ref-1',
      mode: 'pipes',
      status: 'running',
      cwd: '/workspace',
      cmd: 'echo hi',
      startedAt: 1,
      updatedAt: 2,
      revision: 1,
      output: {
        mode: 'pipes',
        stdout: '',
        stderr: '',
        latestStream: 'stdout',
        stdoutTruncated: false,
        stderrTruncated: false,
        redacted: false,
      },
      ...result,
    },
  };
}

function createWatch() {
  const events = [];
  const waiters = [];
  let closed = false;
  return {
    events,
    get closed() {
      return closed;
    },
    async next() {
      if (events.length) return events.shift();
      if (closed) return null;
      return await new Promise((resolve) => waiters.push(resolve));
    },
    async close() {
      closed = true;
      for (const resolve of waiters.splice(0)) resolve(null);
    },
    push(event) {
      const resolve = waiters.shift();
      if (resolve) resolve(event);
      else events.push(event);
    },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('only shell fence languages offer the Run action', () => {
  for (const language of [
    'bash',
    'BASH',
    ' sh ',
    'zsh',
    'fish',
    'shell',
    'shellscript',
    'dash',
    'ksh',
    'ash',
    'powershell',
    'pwsh',
    'cmd',
    'bat',
  ])
    assert.equal(isRunnableShellLanguage(language), true, language);

  for (const language of [null, undefined, '', 'python', 'javascript', 'json', 'text', 'bashx'])
    assert.equal(isRunnableShellLanguage(language), false, String(language));
});

test('runnable shell fence detection ignores inline code and non-shell fences', () => {
  for (const markdown of [
    '```bash\necho hi\n```',
    'Intro\n\n```sh title="run"\necho hi\n```',
    '~~~zsh\necho hi\n~~~',
    '```PowerShell\nGet-ChildItem\n```',
    '  ```sh\r\necho hi\r\n```',
    '```bash',
  ])
    assert.equal(markdownHasRunnableShellBlock(markdown), true, markdown);

  for (const markdown of [
    '',
    '`bash echo hi`',
    '```python\nprint(1)\n```',
    '```json\n{"run": true}\n```',
    '```bashx\necho hi\n```',
    'Text with bash\n```\necho hi\n```',
  ])
    assert.equal(markdownHasRunnableShellBlock(markdown), false, markdown);
});

test('shell updates project stdout, stderr, exit status and failure', () => {
  const initial = createCodeRunView('echo hi', 'bash');
  assert.equal(initial.status, 'starting');
  assert.equal(initial.ref, null);

  const running = applyCodeRunUpdate(
    initial,
    shellUpdate({
      result: {
        status: 'running',
        output: {
          mode: 'pipes',
          stdout: 'hi\n',
          stderr: 'warn\n',
          latestStream: 'stderr',
          stdoutTruncated: true,
          stderrTruncated: false,
          redacted: false,
        },
      },
    }),
  );
  assert.equal(running.status, 'running');
  assert.equal(running.ref, 'ref-1');
  assert.equal(running.stdout, 'hi\n');
  assert.equal(running.stderr, 'warn\n');
  assert.equal(running.stdoutTruncated, true);
  assert.equal(running.exitCode, null);

  const completed = applyCodeRunUpdate(
    running,
    shellUpdate({
      result: {
        status: 'completed',
        revision: 2,
        exitCode: 0,
        output: {
          mode: 'pipes',
          stdout: 'hi\n',
          stderr: '',
          latestStream: 'stdout',
          stdoutTruncated: false,
          stderrTruncated: false,
          redacted: true,
        },
      },
    }),
  );
  assert.equal(completed.status, 'completed');
  assert.equal(completed.exitCode, 0);
  assert.equal(completed.redacted, true);
  assert.equal(completed.stderr, '');
  assert.equal(codeRunActive(completed.status), false);

  const failed = applyCodeRunUpdate(
    completed,
    shellUpdate({
      result: {
        status: 'failed',
        exitCode: 2,
        failureMessage: 'command failed',
        output: {
          mode: 'pipes',
          stdout: '',
          stderr: 'boom\n',
          latestStream: 'stderr',
          stdoutTruncated: false,
          stderrTruncated: false,
          redacted: false,
        },
      },
    }),
  );
  assert.equal(failed.status, 'failed');
  assert.equal(failed.exitCode, 2);
  assert.equal(failed.failure, 'command failed');
  assert.equal(failed.stderr, 'boom\n');

  const ignored = applyCodeRunUpdate(failed, { ...shellUpdate(), result: { kind: 'other' } });
  assert.equal(ignored, failed);
});

test('a run starts once, watches to completion and can run again', async () => {
  const store = createCodeRunStore();
  const started = deferred();
  const watch = createWatch();
  const calls = { start: [], watch: [], stop: [] };
  const transport = {
    async start(command) {
      calls.start.push(command);
      return await started.promise;
    },
    async watch(ref) {
      calls.watch.push(ref);
      return watch;
    },
    async stop(ref) {
      calls.stop.push(ref);
      return shellUpdate({ result: { status: 'cancelled' } });
    },
  };
  const updates = [];
  const unsubscribe = store.subscribe('key', () => updates.push(store.get('key')));
  assert.equal(store.run('key', { command: 'echo hi', language: 'bash', transport }), true);
  assert.equal(store.get('key').status, 'starting');
  assert.equal(store.run('key', { command: 'echo hi', language: 'bash', transport }), false);
  assert.deepEqual(calls.start, ['echo hi']);

  started.resolve(
    shellUpdate({
      result: {
        output: {
          mode: 'pipes',
          stdout: 'hi\n',
          stderr: '',
          latestStream: 'stdout',
          stdoutTruncated: false,
          stderrTruncated: false,
          redacted: false,
        },
      },
    }),
  );
  await deliver(0);
  assert.deepEqual(calls.watch, ['ref-1']);
  assert.equal(store.get('key').status, 'running');
  assert.equal(store.get('key').stdout, 'hi\n');

  watch.push({
    kind: 'update',
    value: shellUpdate({ result: { status: 'completed', exitCode: 0 } }),
  });
  await deliver(0);
  assert.equal(store.get('key').status, 'completed');
  assert.equal(store.get('key').exitCode, 0);
  assert.equal(watch.closed, true);
  assert.ok(updates.some((view) => view?.status === 'running'));

  assert.equal(store.run('key', { command: 'echo again', language: 'bash', transport }), true);
  assert.equal(store.get('key').command, 'echo again');
  assert.equal(store.get('key').status, 'starting');
  unsubscribe();
});

test('stop requests the Host and records the cancelled result', async () => {
  const store = createCodeRunStore();
  const started = deferred();
  const stopped = deferred();
  const watch = createWatch();
  const calls = [];
  const transport = {
    async start(command) {
      calls.push(['start', command]);
      return await started.promise;
    },
    async watch(ref) {
      calls.push(['watch', ref]);
      return watch;
    },
    async stop(ref) {
      calls.push(['stop', ref]);
      return await stopped.promise;
    },
  };
  store.run('key', { command: 'sleep 10', language: 'sh', transport });
  started.resolve(shellUpdate());
  await deliver(0);
  store.stop('key');
  assert.equal(store.get('key').stopping, true);
  assert.deepEqual(calls, [
    ['start', 'sleep 10'],
    ['watch', 'ref-1'],
    ['stop', 'ref-1'],
  ]);
  stopped.resolve(shellUpdate({ result: { status: 'cancelled', exitCode: null } }));
  await deliver(0);
  assert.equal(store.get('key').status, 'cancelled');
  assert.equal(store.get('key').stopping, false);
  assert.equal(watch.closed, true);
});

test('transport and observation failures are exposed on the run', async () => {
  const store = createCodeRunStore();
  const transport = {
    async start() {
      throw new Error('workspace unavailable');
    },
    async watch() {
      throw new Error('unexpected watch');
    },
    async stop() {
      throw new Error('unexpected stop');
    },
  };
  store.run('bad-start', { command: 'echo hi', language: 'bash', transport });
  await deliver(0);
  assert.equal(store.get('bad-start').status, 'error');
  assert.equal(store.get('bad-start').error, 'workspace unavailable');

  const watch = createWatch();
  const started = deferred();
  const failingWatch = {
    async start() {
      return await started.promise;
    },
    async watch() {
      return watch;
    },
    async stop() {
      throw new Error('unexpected stop');
    },
  };
  store.run('bad-watch', { command: 'sleep 1', language: 'bash', transport: failingWatch });
  started.resolve(shellUpdate());
  await deliver(0);
  watch.push({ kind: 'failed', message: 'stream broke' });
  await deliver(0);
  assert.equal(store.get('bad-watch').status, 'orphaned');
  assert.equal(store.get('bad-watch').error, 'stream broke');
  assert.equal(watch.closed, true);

  const secondWatch = createWatch();
  const secondStarted = deferred();
  const endedWatch = {
    async start() {
      return await secondStarted.promise;
    },
    async watch() {
      return secondWatch;
    },
    async stop() {
      throw new Error('unexpected stop');
    },
  };
  store.run('ended-watch', {
    command: 'sleep 2',
    language: 'bash',
    transport: endedWatch,
  });
  secondStarted.resolve(shellUpdate());
  await deliver(0);
  secondWatch.push(null);
  await deliver(0);
  assert.equal(store.get('ended-watch').status, 'orphaned');
  assert.match(store.get('ended-watch').error, /closed before the result/);
});

test('continuation prompt carries the command, status and output', () => {
  const view = {
    ...createCodeRunView('cat <<EOF\nhi\nEOF', 'bash'),
    status: 'completed',
    ref: 'ref-1',
    stdout: 'hi\n```\n',
    stderr: 'warn\n',
    stdoutTruncated: true,
    stderrTruncated: false,
    redacted: true,
    exitCode: 0,
  };
  const prompt = formatCodeRunContinuation(view);
  assert.match(prompt, /^I ran this command in the workspace:/);
  assert.ok(prompt.includes('```bash\ncat <<EOF\nhi\nEOF\n```'));
  assert.ok(prompt.includes('Status: exit code 0'));
  assert.ok(prompt.includes('Standard output:\n````\nhi\n```\n\n````'));
  assert.ok(prompt.includes('Standard error:\n```\nwarn\n\n```'));
  assert.ok(prompt.includes('The recorded output was truncated.'));
  assert.ok(prompt.includes('The Host redacted parts of the recorded output.'));
  assert.ok(prompt.endsWith('Continue based on this result.'));

  const empty = formatCodeRunContinuation({
    ...createCodeRunView('true', 'sh'),
    status: 'completed',
    exitCode: 0,
  });
  assert.ok(empty.includes('Output: (none)'));

  const failed = formatCodeRunContinuation({
    ...createCodeRunView('false', 'sh'),
    status: 'failed',
    exitCode: 1,
    failure: 'exit status 1',
  });
  assert.ok(failed.includes('Status: failed with exit code 1: exit status 1'));

  const errored = formatCodeRunContinuation({
    ...createCodeRunView('echo', 'sh'),
    status: 'error',
    error: 'workspace unavailable',
  });
  assert.ok(errored.includes('The command could not be run: workspace unavailable'));
});
