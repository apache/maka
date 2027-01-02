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
import { createRelayJournal } from '../app/floating/relayJournal.ts';
import {
  createRelay,
  createRelayInput,
  steerSelection,
  stopRelay,
} from '../app/floating/voiceRelay.ts';
import {
  buildChoiceRespondInput,
  createChoiceDraft,
  setChoiceNote,
} from '../app/bakaChoicesCore.ts';

function setup(
  t,
  prepare = async (raw) => raw,
  overrides = {},
  delivery = { kind: 'started', runId: 'run-a', messageId: 'reply-a', sessionId: 'a' },
) {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  let current,
    stored = '';
  const messages = [],
    stopped = [];
  const relay = createRelay({
    change(next) {
      current = next;
    },
    prepare,
    journal: {
      async clear() {
        stored = '';
      },
      async save(text) {
        stored = text;
      },
      async send() {
        messages.push(stored);
        stored = '';
        return delivery;
      },
    },
    async stop(delivery) {
      stopped.push(delivery.runId);
    },
    ...overrides,
  });
  return {
    relay,
    messages,
    stopped,
    read: () => current,
    draft: () => stored,
    tick: async (ms) => {
      t.mock.timers.tick(ms);
      await Promise.resolve();
    },
  };
}

test('only the last complete instruction is submitted, once, after 1500 ms of silence', async (t) => {
  const { relay, messages, read, tick } = setup(t);
  await relay.preview('检查测试结果');
  await tick(1200);
  await relay.preview('总结本周测试结果');
  await tick(1499);
  assert.deepEqual(messages, []);
  await tick(1);
  assert.deepEqual(messages, ['总结本周测试结果']);
  await tick(1999);
  assert.equal(read().kind, 'sent');
  await tick(1);
  assert.equal(read().kind, 'idle');
  await relay.stop();
  assert.equal(messages.length, 1);
});

test('cancelling or closing invalidates the countdown, including late transcription results', async (t) => {
  const { relay, messages, draft, tick } = setup(t);
  await relay.preview('Review failing tests');
  await tick(1499);
  await relay.cancel();
  assert.equal(draft(), '');
  const pending = relay.preview('检查测试结果');
  await relay.cancel();
  await pending;
  assert.equal(draft(), '');
  await relay.preview('总结本周测试结果');
  relay.dispose();
  await tick(5000);
  assert.deepEqual(messages, []);
});

test('both the original and cleaned instruction must be complete and low risk', async (t) => {
  const { relay, messages, read, tick } = setup(t, async (raw) =>
    raw === '检查日志' ? '检查日志然后删除备份' : '总结本周工作',
  );
  for (const raw of [
    '检查日志',
    '也许总结一下',
    '帮我整理那个',
    '删除生产库',
    'Summarize files and push',
    'Please review',
    '总结一下',
    '总结本周工作？',
  ]) {
    await relay.preview(raw);
    assert.equal(read().deadline, null, raw);
    await tick(5000);
  }
  assert.deepEqual(messages, []);
  await relay.preview('确认发送', true);
  assert.deepEqual(messages, ['总结本周工作']);
});

test('editing stops the clock, Enter settles once and stop acts on the exact receipt', async (t) => {
  const { relay, messages, stopped, tick } = setup(t);
  await relay.preview('检查构建结果');
  relay.pause();
  await tick(2000);
  assert.deepEqual(messages, []);
  await Promise.all([relay.confirm('检查构建日志'), relay.confirm()]);
  await relay.stop();
  await relay.stop();
  await tick(3000);
  assert.deepEqual(messages, ['检查构建日志']);
  assert.deepEqual(stopped, ['run-a']);
});

test('Steer binds corrections to the observed run, retaining the session model for a new turn', () => {
  const backend = { kind: 'model', modelId: 'test', connectionId: 'local' };
  const session = { backend };
  assert.deepEqual(steerSelection({ session, run: { backend: 'model', runId: 'live' } }), {
    delivery: 'steer',
    expectedRunId: 'live',
  });
  assert.deepEqual(steerSelection({ session }), {
    delivery: 'steer',
    expectedRunId: undefined,
    backend,
  });
});

test('only an explicit editor requests keyboard focus and note cancellation keeps the previous answer', async () => {
  let editor = null;
  const input = createRelayInput(
    () => editor,
    (next) => {
      editor = next;
    },
  );
  assert.equal(editor, null);
  input.edit();
  assert.equal(editor.kind, 'quick');
  input.release();
  assert.equal(editor, null);
  const note = input.editNote('');
  input.release('Hold until Monday');
  const draft = setChoiceNote(createChoiceDraft(), await note);
  const changed = input.editNote(draft.note);
  assert.equal(editor.initial, 'Hold until Monday');
  input.release();
  assert.equal(await changed, null);
  assert.equal(editor, null);
  const prompt = {
    id: 'release',
    allowOther: true,
    mode: 'single',
    options: [{ id: 'go', label: 'Go' }],
  };
  assert.equal(buildChoiceRespondInput('a', 1, prompt, draft).note, 'Hold until Monday');
  assert.equal(buildChoiceRespondInput('a', 1, { ...prompt, allowOther: false }, draft), null);
});

test('read-only requests must match in full, before and after polish', async (t) => {
  const { relay, read, messages, tick } = setup(t);
  for (const text of [
    '检查日志后关掉生产服务器',
    '总结会议纪要并发给客户',
    '检查日志再格式化硬盘',
    '检查日志吧我还没想好',
    '查看日志然后通知客户',
    '查看日志顺便检查错误',
    '检查日志\n总结工作',
    'Review failing tests and then email the owner',
    'Summarize notes maybe',
    '总结工作？',
  ]) {
    await relay.preview(text);
    assert.equal(read().deadline, null, text);
    await tick(2000);
    assert.deepEqual(messages, []);
  }
  for (const text of [
    '检查日志',
    '总结会议纪要',
    '请帮我总结本周测试结果。',
    'Review failing tests',
    'Summarize the release notes',
  ]) {
    await relay.preview(text);
    assert.equal(read().deadline, Date.now() + 1500, text);
    await tick(1500);
    assert.equal(messages.at(-1), text);
  }
});

test('logical collapse disarms an expiring timer and any in-flight polish before unmount', async (t) => {
  const late = Promise.withResolvers();
  const { relay, read, messages, tick } = setup(t, async (raw) =>
    raw === '检查日志' ? raw : late.promise,
  );
  await relay.preview('检查日志');
  await tick(1499);
  relay.pause();
  await tick(1);
  assert.deepEqual(messages, []);
  const task = relay.preview('检查测试结果');
  relay.pause();
  late.resolve('检查测试结果');
  await task;
  assert.equal(read().deadline, null);
  await tick(2500);
  assert.deepEqual(messages, []);
  await relay.confirm();
  assert.deepEqual(messages, ['检查测试结果']);
});

test('moving focus from quick reply to successive notes never releases the window', async () => {
  let editor = null;
  const transitions = [];
  const input = createRelayInput(
    () => editor,
    (next) => {
      if (Boolean(editor) !== Boolean(next)) transitions.push(Boolean(next));
      editor = next;
    },
  );
  input.edit();
  const first = input.editNote('one', 'message:s1:10');
  assert.equal(editor.targetKey, 'message:s1:10');
  const second = input.editNote('two', 'message:s1:11');
  assert.equal(await first, null);
  assert.equal(editor.initial, 'two');
  assert.equal(editor.targetKey, 'message:s1:11');
  assert.deepEqual(transitions, [true]);
  input.release('approved');
  assert.equal(await second, 'approved');
  assert.deepEqual(transitions, [true, false]);
});

test('a failed load and a lost save reply do not poison subsequent writes or cancellation', async (t) => {
  let durable = { text: '', revision: 1 },
    reads = 0;
  const journal = createRelayJournal({
    async load() {
      if (++reads === 1) throw Error('offline');
      return durable;
    },
    async save(revision, text) {
      assert.equal(revision, durable.revision);
      durable = { revision: revision + 1, text };
      if (text === '检查日志') throw Error('response lost'.repeat(100));
      return durable;
    },
    async pending() {
      return [];
    },
  });
  const { relay, read } = setup(t, undefined, { journal });
  await relay.resume();
  assert.equal(read().kind, 'error');
  await relay.preview('检查日志');
  assert.equal(read().message, 'Could not save the draft.');
  assert.equal(read().text, '检查日志');
  await relay.cancel();
  assert.deepEqual(durable, { revision: 2, text: '检查日志' });
  await relay.preview('总结会议纪要');
  assert.equal(reads, 3);
  await relay.cancel();
  assert.deepEqual(durable, { revision: 4, text: '' });
  await relay.preview('总结会议纪要');
  assert.equal(read().kind, 'preview');
  assert.equal(durable.revision, 5);
  const failed = journal.save('检查日志');
  const next = journal.save('new draft');
  await assert.rejects(failed, /response lost/);
  await next;
  assert.deepEqual(durable, { revision: 7, text: 'new draft' });
});

const returned = (value) => ({
  kind: 'recorded',
  outcome: { kind: 'returned', result: { kind: 'success', value } },
});
const rejected = { kind: 'rejected', reason: 'turn_stopped', sessionId: 'a' };
function reservation() {
  let saved = { revision: 0, text: '' };
  let original;
  const calls = [];
  const io = {
    async load() {
      return saved;
    },
    async save(revision, text) {
      assert.equal(saved.revision, revision);
      saved = { revision: revision + 1, text };
      return saved;
    },
    async reserve(revision) {
      assert.equal(saved.revision, revision);
      calls.push('reserve');
      original = { id: 'op', draft: { revision }, correlation: { draft: saved }, receipt: null };
      saved = { revision, text: '' };
      return original.id;
    },
    async confirm(id) {
      assert.equal(id, original.id);
      calls.push('confirm');
      original.receipt = returned(rejected);
      return rejected;
    },
    async pending() {
      return original ? [original] : [];
    },
    async restore(id, revision) {
      assert.equal(id, original.id);
      calls.push('restore');
      const text = original.correlation.draft.text;
      original = undefined;
      return io.save(revision, text);
    },
  };
  return { io, calls };
}

test('TurnStopped restores the consumed revision atomically and waits for explicit confirmation', async (t) => {
  const { io, calls } = reservation();
  const { relay, read, tick } = setup(t, undefined, { journal: createRelayJournal(io) });
  await relay.confirm('检查日志');
  assert.deepEqual(read(), { kind: 'preview', raw: '检查日志', text: '检查日志', deadline: null });
  assert.equal((await io.load()).text, '检查日志');
  assert.deepEqual(await io.pending(), []);
  await tick(5000);
  assert.deepEqual(calls, ['reserve', 'confirm', 'restore']);
});

test('a lost confirmation remains addressable after remount and never replays the original send', async (t) => {
  const { io, calls } = reservation();
  io.confirm = async () => {
    calls.push('confirm');
    throw Error('connection lost');
  };
  io.recover = async (id) => {
    assert.equal(id, 'op');
    return { receipt: { kind: 'recorded', outcome: { kind: 'unknown' } } };
  };
  const { relay, read } = setup(t, undefined, { journal: createRelayJournal(io) });
  await relay.confirm('draft');
  assert.deepEqual(read(), { kind: 'pending', id: 'op', text: 'draft' });
  await relay.confirm('duplicate');
  relay.dispose();
  io.recover = async () => ({ receipt: returned(rejected) });
  let state;
  const next = createRelay({
    change: (s) => {
      state = s;
    },
    journal: createRelayJournal(io),
  });
  await next.resume();
  assert.equal(state.text, 'draft');
  assert.equal(state.deadline, null);
  assert.deepEqual(calls, ['reserve', 'confirm', 'restore']);
});

const queued = { kind: 'queued', sessionId: 'a', messageId: 'm', revision: 4 };
test('retract follows the exact message across queue revision changes, delivery and cancellation', async () => {
  for (const kind of ['pending', 'delivered', 'cancelled']) {
    const events = [];
    await stopRelay(queued, {
      async retract(revision) {
        events.push(revision);
        return revision === 4 ? { kind: 'revision_conflict', actual: 7 } : { kind: 'committed' };
      },
      async work() {
        return { kind, execution: { runId: 'only-this-run' } };
      },
      async stop(run) {
        events.push(run);
      },
    });
    assert.deepEqual(
      events,
      kind === 'pending' ? [4, 7] : kind === 'delivered' ? [4, 'only-this-run'] : [4],
    );
  }
});

test('repeated queue changes retain the receipt, and stale stop failures cannot replace a later preview', async (t) => {
  const late = Promise.withResolvers();
  const { relay, read, draft, tick, messages } = setup(
    t,
    undefined,
    {
      stop: async (receipt) =>
        receipt.revision === 4
          ? stopRelay(receipt, {
              async retract(revision) {
                return { kind: 'revision_conflict', actual: revision + 1 };
              },
              async work() {
                return { kind: 'pending' };
              },
            })
          : late.promise,
    },
    queued,
  );
  await relay.confirm('one');
  await relay.stop();
  assert.deepEqual(read(), { kind: 'sent', delivery: { ...queued, revision: 6 }, stop: 'failed' });
  const stopping = relay.stop();
  await relay.preview('检查日志');
  late.reject(Error('old failure'));
  await stopping;
  assert.equal(read().kind, 'preview');
  assert.equal(draft(), '检查日志');
  await tick(1500);
  assert.deepEqual(messages, ['one', '检查日志']);
});

test('closing load and CAS errors never clears an unseen or concurrently updated relay draft', async (t) => {
  let durable = { revision: 3, text: 'previous draft' };
  let offline = true;
  const journal = createRelayJournal({
    async load() {
      if (offline) throw Error('offline');
      return durable;
    },
    async pending() {
      return [];
    },
    async save(revision, text) {
      if (revision !== durable.revision) throw Error('conflict');
      return (durable = { revision: revision + 1, text });
    },
  });
  const { relay, read } = setup(t, undefined, { journal });
  await relay.resume();
  assert.equal(read().kind, 'error');
  offline = false;
  await relay.cancel();
  assert.equal(read().kind, 'idle');
  assert.deepEqual(durable, { revision: 3, text: 'previous draft' });
  await relay.resume();
  durable = { revision: 4, text: 'other view' };
  await relay.preview('检查日志');
  assert.equal(read().kind, 'error');
  await relay.cancel();
  assert.equal(read().kind, 'idle');
  assert.deepEqual(durable, { revision: 4, text: 'other view' });
});

test('cancelling a pending save clears only its own committed revision before reopen', async () => {
  for (const outcome of ['saved', 'conflict', 'superseded']) {
    let durable = { revision: 1, text: 'previous' };
    const started = Promise.withResolvers();
    const finish = Promise.withResolvers();
    const io = {
      async load() {
        return durable;
      },
      async pending() {
        return [];
      },
      async save(revision, text) {
        if (text) {
          started.resolve();
          await finish.promise;
          if (outcome === 'conflict') durable = { revision: 2, text: 'another draft' };
        }
        if (revision !== durable.revision) throw Error('conflict');
        const committed = { revision: revision + 1, text };
        durable =
          text && outcome === 'superseded' ? { revision: 3, text: 'another draft' } : committed;
        return committed;
      },
    };
    const relay = createRelay({
      journal: createRelayJournal(io),
      change: () => {},
      prepare: async (raw) => raw,
    });
    const preview = relay.preview('检查日志');
    await started.promise;
    const cancel = relay.cancel();
    relay.dispose();
    finish.resolve();
    await Promise.all([preview, cancel]);
    const reopened = await createRelayJournal(io).resume();
    assert.equal(reopened.text, outcome === 'saved' ? '' : 'another draft', outcome);
  }
});

test('createRelayInput binds call and quick editor targets independently', () => {
  let current = null;
  const input = createRelayInput(
    () => current,
    (next) => {
      current = next;
    },
  );
  input.edit('call');
  assert.deepEqual(current, { kind: 'call' });
  // Opening quick while call editor is active does not overwrite the bound target.
  input.edit('quick');
  assert.deepEqual(current, { kind: 'call' });
  input.release();
  assert.equal(current, null);
  input.edit('quick');
  assert.deepEqual(current, { kind: 'quick' });
});
