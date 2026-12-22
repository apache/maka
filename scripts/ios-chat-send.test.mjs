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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { compileFunction } from 'node:vm';
import { transformSync } from 'esbuild';
import { sentQuoteSource } from '../products/maka/ios-shell/app/screens/chats/quoteSelection.ts';

function fixture({ idle = false, delivery = () => 'unknown' } = {}) {
  let owner;
  let listener;
  let batching = 0;
  let flushing = false;
  const pending = new Set();
  function flush() {
    if (batching || flushing) return;
    flushing = true;
    try {
      while (pending.size) {
        const node = pending.values().next().value;
        pending.delete(node);
        if (!node.scope?.disposed) run(node);
      }
    } finally {
      flushing = false;
    }
  }
  function track(next, read) {
    const previous = listener;
    listener = next;
    try {
      return read();
    } finally {
      listener = previous;
    }
  }
  function run(node) {
    for (const source of node.sources) source.delete(node);
    node.sources.clear();
    track(node, node.read);
  }
  function observe(read) {
    const node = { read, scope: owner, sources: new Set() };
    owner?.nodes.push(node);
    run(node);
  }
  const signal = (initial) => {
    let value = initial;
    const observers = new Set();
    const read = () => {
      if (listener) {
        observers.add(listener);
        listener.sources.add(observers);
      }
      return value;
    };
    read.set = (next) => {
      if (value === next) return;
      value = next;
      for (const node of observers) pending.add(node);
      flush();
    };
    read.update = (f) => read.set(track(undefined, () => f(value)));
    return read;
  };
  const nsh = {
    signal,
    computed(read) {
      const value = signal();
      observe(() => value.set(read()));
      return value;
    },
    effect: observe,
    cleanup(f) {
      owner?.cleanups.push(f);
    },
    batch(f) {
      batching++;
      try {
        return f();
      } finally {
        batching--;
        flush();
      }
    },
    untracked(f) {
      return track(undefined, f);
    },
  };
  const session = {
    id: 'test-session',
    kind: 'agent',
    archived: false,
    revision: 1,
    backend: { kind: 'model', connectionId: 'test', modelId: 'test' },
  };
  const sends = [];
  const queue = { revision: 0, entries: [] };
  const history = { kind: 'ready', chunks: [], before: null, through: 0 };
  let recover;
  const bridge = {
    MutationNotSubmitted: class extends Error {},
    MutationRejected: class extends Error {},
    onRecoveredSend(f) {
      recover = f;
    },
    onWatchAvailability() {},
    hostQuery: async (_endpoint, method) => {
      if (method === 'queue') return queue;
      if (method === 'queueMessage') return { kind: 'missing', reason: await delivery() };
      if (method === 'history') return history;
      if (method === 'observe')
        return { session, run: idle ? null : { runId: 'run', backend: 'model' }, through: 0 };
      throw new Error(`Unexpected query ${method}`);
    },
    hostMutate(_endpoint, _method, input, options) {
      return new Promise((resolve, reject) => sends.push({ input, options, resolve, reject }));
    },
  };
  const noop = () => {};
  const modules = {
    nsh,
    '../bridge': bridge,
    '../hostText': { trimHostWhitespace: (text) => text.trim() },
    '../locale': { tr: (text) => text },
    '../streaming': {
      LivePreviewAccumulator: class {
        publish() {
          return {};
        }
        observe() {
          return {};
        }
        history() {
          return {};
        }
      },
    },
    './hostPool': {
      activeHostInfo: () => ({ generation: 1, endpoints: [] }),
      hostById: () => null,
      showToast: noop,
    },
    './sessions': { refreshHostSessions: noop, listHostModels: async () => [] },
    './goal': { createGoalController: () => ({}) },
    './preferences': { hapticImpact: noop, hapticNotification: noop, hapticSelection: noop },
    './attachments': {
      conversationKey: (root, id) => JSON.stringify([root, id]),
      draftAttachments: () => [],
      takeAttachmentSnapshot: () => [],
      consumeAttachments: noop,
      mergeAttachments: (_, items) => items.length === 0,
    },
  };
  const code = transformSync(
    readFileSync(new URL('../products/maka/ios-shell/app/state/chat.ts', import.meta.url), 'utf8'),
    { loader: 'ts', format: 'cjs' },
  ).code;
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require'])(mod, (id) => modules[id] ?? {});
  function open() {
    const scope = { disposed: false, cleanups: [], nodes: [] };
    owner = scope;
    const ctrl = mod.exports.createConversationController('root', session, () => true, false);
    owner = undefined;
    return {
      ctrl,
      close() {
        scope.disposed = true;
        for (const node of scope.nodes) for (const source of node.sources) source.delete(node);
        for (const f of scope.cleanups) f();
      },
    };
  }
  return { ...mod.exports, open, sends, recover, queue, history, bridge };
}

test('a prepared steer settles after leaving and reopening the chat', async () => {
  const f = fixture();
  const first = f.open();
  f.setDraft('root', 'test-session', '短消息');
  const result = first.ctrl.sendMessage();
  await setImmediate();
  assert.equal(f.sends.length, 1);
  assert.equal(first.ctrl.pendingSends()[0].state, 'sending');
  first.close();
  const second = f.open();
  f.sends[0].options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-1' } });
  f.sends[0].reject(new Error('connection lost after confirm'));
  assert.equal(await result, false);
  assert.equal(second.ctrl.pendingSends()[0].state, 'unknown');
  assert.equal(second.ctrl.pendingSends()[0].messageId, 'msg-1');
});

test('an uncertain message can be put back without overwriting a newer draft', async () => {
  const f = fixture();
  const { ctrl } = f.open();
  f.setDraft('root', 'test-session', 'first');
  const result = ctrl.sendMessage();
  await setImmediate();
  f.sends[0].reject(new Error('offline'));
  await result;
  const pending = ctrl.pendingSends()[0];
  assert.equal(f.canRetryPendingSend(pending), false);
  f.setDraft('root', 'test-session', 'new draft');
  assert.equal(ctrl.editPendingSend(pending.id), true);
  assert.equal(f.getDraft('root', 'test-session').input.text, 'new draft\n\nfirst');
  assert.equal(ctrl.pendingSends().length, 0);
  assert.equal(f.sends.length, 1);
});

test('a lost receipt is checked against the queue automatically without resubmitting', async () => {
  const f = fixture({ delivery: () => 'cancelled' });
  const ctrl = await loseReceipt(f);
  assert.equal(ctrl.pendingSends()[0].state, 'failed');
  assert.equal(f.sends.length, 1);
});

async function loseReceipt(f) {
  const { ctrl } = f.open();
  f.setDraft('root', 'test-session', 'first');
  const result = ctrl.sendMessage();
  await setImmediate();
  f.sends[0].options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-1' } });
  f.sends[0].reject(new Error('lost receipt'));
  await result;
  await setImmediate();
  return ctrl;
}

test('a late inconclusive delivery check cannot undo a recovered queue receipt', async () => {
  const check = Promise.withResolvers();
  const f = fixture({ delivery: () => check.promise });
  const ctrl = await loseReceipt(f);
  f.recover({
    rootId: 'root',
    sessionId: 'test-session',
    operationId: f.sends[0].options.operationId,
    value: { kind: 'queued', messageId: 'msg-1', revision: 1 },
  });
  check.resolve('unknown');
  await setImmediate();
  assert.equal(ctrl.pendingSends()[0].state, 'queued');
});

test('retry preserves an offline operation but replaces a terminal rejection', async () => {
  const f = fixture();
  const ctrl = await loseReceipt(f);
  const { id } = ctrl.pendingSends()[0];
  for (const error of [new f.bridge.MutationNotSubmitted(), new f.bridge.MutationRejected()]) {
    const retry = ctrl.retryPendingSend(id);
    await setImmediate();
    const call = f.sends.at(-1);
    assert.equal(call.options.operationId, f.sends[0].options.operationId);
    call.reject(error);
    await retry;
  }
  const retry = ctrl.retryPendingSend(id);
  await setImmediate();
  assert.notEqual(f.sends[3].options.operationId, f.sends[0].options.operationId);
  f.sends[3].resolve({ kind: 'queued', messageId: 'msg-2', revision: 1 });
  await retry;
});

test('a later send does not replace an uncertain steer and retry reuses its operation', async () => {
  const f = fixture();
  const first = f.open();
  f.setDraft('root', 'test-session', 'first');
  const original = first.ctrl.sendMessage();
  await setImmediate();
  first.ctrl.pendingSends();
  first.close();
  const second = f.open();
  const one = f.sends[0];
  one.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-1' } });
  one.reject(new Error('connection lost'));
  await original;
  f.setDraft('root', 'test-session', 'second');
  const later = second.ctrl.sendMessage();
  await setImmediate();
  const two = f.sends[1];
  assert.notEqual(one.options.operationId, two.options.operationId);
  assert.equal(two.input.message, 'second');
  two.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-2' } });
  two.resolve({ kind: 'queued', messageId: 'msg-2', revision: 1 });
  assert.equal(await later, true);
  const pending = second.ctrl.pendingSends();
  assert.equal(pending.find((send) => send.messageId === 'msg-1').state, 'unknown');
  assert.equal(pending.find((send) => send.messageId === 'msg-2').state, 'queued');
  f.queue.revision = 1;
  f.queue.entries = [{ kind: 'followup', messageId: 'msg-2' }];
  await second.ctrl.refreshAll();
  assert.equal(second.ctrl.queuedMessages()[0].messageId, 'msg-2');
  assert.equal(
    second.ctrl.pendingSends().some((send) => send.messageId === 'msg-2'),
    false,
  );
  assert.equal(
    second.ctrl.pendingSends().find((send) => send.messageId === 'msg-1').state,
    'unknown',
  );
  assert.equal(f.canRetryPendingSend(pending.find((send) => send.messageId === 'msg-1')), true);
  const retry = second.ctrl.retryPendingSend(pending.find((send) => send.messageId === 'msg-1').id);
  await setImmediate();
  const retried = f.sends[2];
  assert.equal(retried.options.operationId, one.options.operationId);
  assert.equal(retried.input.message, 'first');
  one.options.onProgress({ value: { kind: 'message_prepared', messageId: 'stale-id' } });
  assert.equal(
    second.ctrl.pendingSends().find((send) => send.id === pending[0].id).messageId,
    'msg-1',
  );
  f.recover({
    rootId: 'root',
    sessionId: 'test-session',
    operationId: one.options.operationId,
    value: { kind: 'queued', messageId: 'msg-1', revision: 2 },
  });
  retried.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-1' } });
  retried.reject(new Error('late lost receipt'));
  await retry;
  assert.equal(
    second.ctrl.pendingSends().find((send) => send.messageId === 'msg-1').state,
    'queued',
  );
});

test('a receipt received after leaving preserves the original queued message', async () => {
  const f = fixture();
  const first = f.open();
  f.setDraft('root', 'test-session', 'queued');
  const result = first.ctrl.sendMessage('queue');
  await setImmediate();
  first.ctrl.pendingSends();
  first.close();
  const second = f.open();
  const call = f.sends[0];
  call.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-queue' } });
  call.resolve({ kind: 'queued', messageId: 'msg-queue', revision: 4 });
  assert.equal(await result, true);
  const pending = second.ctrl.pendingSends();
  assert.equal(pending.length, 1);
  assert.equal(pending[0].messageId, 'msg-queue');
  assert.equal(pending[0].state, 'queued');
  assert.equal(pending[0].delivery, 'queue');
});

function userChunk(messageId, sequence) {
  return {
    importedTurn: null,
    role: 'user',
    field: 'body',
    tool: null,
    messageId,
    position: { kind: 'live', sequence, itemIndex: 0, fact: `fact-${sequence}` },
    order: { path: [sequence], itemIndex: 0 },
    offset: 0,
    totalBytes: 5,
    text: 'Hello',
  };
}

test('quoting an excerpt keeps the draft and resolves the exact source without sending', () => {
  const f = fixture();
  const source = { ...userChunk('original', 1), turnId: 'turn' };
  const row = { key: 'row', first: source, last: source, text: source.text };
  f.setDraft('root', 'test-session', 'unfinished');
  f.appendDraftQuotes('root', 'test-session', [
    { sourceKey: row.key, reference: f.historyQuote(row, 'ell') },
  ]);
  const draft = f.getDraft('root', 'test-session');
  assert.equal(draft.input.text, 'unfinished');
  assert.equal(draft.quotes[0].reference.text, 'ell');
  const matches = sentQuoteSource(draft.quotes[0].reference, 'test-session');
  assert.ok(matches(source));
  assert.ok(!matches({ ...source, messageId: 'other' }));
  assert.deepEqual(f.sends, []);
});

test('sent quote seek loads through duplicate text and stops on the original page', async () => {
  const f = fixture({ idle: true });
  const quote = { text: 'Hello', sourceMessageId: 'original', truncated: false };
  f.history.chunks = [{ ...userChunk('new', 4), quotes: [quote] }];
  f.history.through = 4;
  f.history.before = 3;
  const query = f.bridge.hostQuery;
  const pages = [];
  f.bridge.hostQuery = async (endpoint, method, input, options) => {
    if (method !== 'history' || input.position.kind !== 'before')
      return query(endpoint, method, input, options);
    const n = input.position.cursor;
    pages.push(n);
    return {
      ...f.history,
      before: n > 1 ? n - 1 : null,
      chunks: [userChunk(n === 2 ? 'original' : 'other', n)],
    };
  };
  const { ctrl } = f.open();
  await ctrl.refreshAll();
  const reached = sentQuoteSource(ctrl.chunks()[0].quotes[0], 'test-session');
  assert.ok(reached);
  await ctrl.loadEarlier(false, { seek: { reached, current: () => true } });
  assert.deepEqual(pages, [3, 2]);
  assert.deepEqual(
    ctrl.chunks().map((row) => row.messageId),
    ['original', 'other', 'new'],
  );
});

test('an accepted idle send stays pending until the matching history message arrives', async () => {
  const f = fixture({ idle: true });
  const { ctrl } = f.open();
  f.setDraft('root', 'test-session', 'Hello');
  const result = ctrl.sendMessage();
  await setImmediate();
  assert.equal(f.sends.length, 1);
  const call = f.sends[0];
  call.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-idle' } });
  assert.equal(ctrl.pendingSends()[0].state, 'sending');
  call.resolve({ kind: 'started', messageId: 'msg-idle' });
  assert.equal(await result, true);
  await setImmediate();
  assert.equal(ctrl.pendingSends()[0].state, 'started');
  f.history.chunks = [userChunk('another', 1)];
  f.history.through = 1;
  await ctrl.refreshAll();
  assert.equal(ctrl.pendingSends().length, 1);
  f.history.chunks = [userChunk('msg-idle', 2)];
  f.history.through = 2;
  await ctrl.refreshAll();
  assert.equal(ctrl.pendingSends().length, 0);
  assert.equal(ctrl.chunks()[0].messageId, 'msg-idle');
});

test('history arriving before the receipt removes only its matching pending send', async () => {
  const f = fixture({ idle: true });
  const { ctrl } = f.open();
  f.setDraft('root', 'test-session', 'Hello');
  const result = ctrl.sendMessage();
  await setImmediate();
  const call = f.sends[0];
  call.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-early' } });
  f.history.chunks = [userChunk('msg-early', 1)];
  f.history.through = 1;
  await ctrl.refreshAll();
  assert.equal(ctrl.pendingSends().length, 0);
  assert.equal(ctrl.chunks()[0].messageId, 'msg-early');
  call.resolve({ kind: 'started', messageId: 'msg-early' });
  assert.equal(await result, true);
  await setImmediate();
  assert.equal(ctrl.pendingSends().length, 0);
  assert.equal(ctrl.chunks().filter((chunk) => chunk.messageId === 'msg-early').length, 1);
});

test('history that arrives before message preparation is revealed once identity is known', async () => {
  const f = fixture({ idle: true });
  const { ctrl } = f.open();
  f.setDraft('root', 'test-session', 'Hello');
  const result = ctrl.sendMessage();
  await setImmediate();
  const call = f.sends[0];
  f.history.chunks = [userChunk('msg-late-id', 1)];
  f.history.through = 1;
  await ctrl.refreshAll();
  assert.equal(ctrl.pendingSends().length, 1);
  assert.equal(ctrl.chunks().length, 0);
  call.options.onProgress({ value: { kind: 'message_prepared', messageId: 'msg-late-id' } });
  assert.equal(ctrl.pendingSends().length, 0);
  assert.equal(ctrl.chunks()[0].messageId, 'msg-late-id');
  call.resolve({ kind: 'started', messageId: 'msg-late-id' });
  assert.equal(await result, true);
  assert.equal(ctrl.pendingSends().length, 0);
});
