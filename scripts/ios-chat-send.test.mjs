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

function fixture() {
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
      if (method === 'queueMessage') return { kind: 'missing', reason: 'unknown' };
      if (method === 'history') return { kind: 'ready', chunks: [], before: null, through: 0 };
      if (method === 'observe')
        return { session, run: { runId: 'run', backend: 'model' }, through: 0 };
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
    './sessions': {
      isHostBotSession: () => false,
      refreshHostSessions: noop,
      listHostModels: async () => [],
    },
    './goal': { createGoalController: () => ({}) },
    './preferences': { hapticImpact: noop, hapticNotification: noop, hapticSelection: noop },
    './attachments': {
      conversationKey: (root, id) => JSON.stringify([root, id]),
      draftAttachments: () => [],
      takeAttachmentSnapshot: () => [],
      consumeAttachments: noop,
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
  return { ...mod.exports, open, sends, recover, queue };
}

test('the composer hides automated followups and holds without dropping user messages', async () => {
  const f = fixture();
  const { ctrl } = f.open();
  const origin = { kind: 'automation', automationId: 'watch', title: 'Review watcher' };
  f.queue.entries = [
    { kind: 'followup', messageId: 'trigger', origin },
    { kind: 'followup', messageId: 'mine' },
    { kind: 'held', messageId: 'held-trigger', origin },
    { kind: 'held', messageId: 'held-mine', origin: null },
  ];
  await ctrl.refreshAll();
  assert.deepEqual(
    ctrl.queuedMessages().map((entry) => entry.messageId),
    ['mine', 'held-mine'],
  );
});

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
