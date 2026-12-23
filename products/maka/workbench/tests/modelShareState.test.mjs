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
import { setImmediate as settle, setTimeout as delay } from 'node:timers/promises';
import { drainCleanups } from './settingsTestHost.mjs';

const { createModelShareSettings } = await import('../app/modelShareState.ts');
const { ActionPending } = await import('../app/text.ts');

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeSummary(overrides = {}) {
  return {
    shareId: 'sh-1',
    status: 'pending',
    scope: {
      models: { mode: 'all' },
      externalAgents: { mode: 'none' },
    },
    scopeSummary: {
      modelsMode: 'all',
      connectionCount: 0,
      modelCount: 0,
      externalMode: 'none',
      externalCount: 0,
    },
    note: 'Laptop',
    inviteExpiresAtMs: Date.now() + 3_600_000,
    grantExpiresAtMs: null,
    createdAtMs: 1000,
    updatedAtMs: 1000,
    consumerName: '',
    connected: false,
    ...overrides,
  };
}

function recordedReply(value) {
  return {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: { kind: 'success', value },
      },
    },
  };
}

function createWatchQueue() {
  const pending = [];
  const waiters = [];
  let closed = false;
  return {
    get closed() {
      return closed;
    },
    push(snapshot) {
      if (closed) return;
      if (waiters.length > 0) waiters.shift()(snapshot);
      else pending.push(snapshot);
    },
    stream: {
      next() {
        if (pending.length > 0) return Promise.resolve(pending.shift());
        if (closed) return Promise.resolve(null);
        return new Promise((resolve) => waiters.push(resolve));
      },
      close() {
        closed = true;
        while (waiters.length > 0) waiters.shift()(null);
        return Promise.resolve();
      },
    },
  };
}

function createTestHarness(t, overrides = {}) {
  const queues = [];
  let isPageActive = false;
  let busy = false;
  let pendingKnown = true;
  let pendingOps = [];
  let onConnectedCalls = 0;
  const reportedErrors = [];
  const mutateCalls = [];
  const previewCalls = [];

  const host = {
    async subscribe(endpoint, method) {
      assert.equal(endpoint, 'settings');
      assert.equal(method, 'watchModelShares');
      const q = createWatchQueue();
      queues.push(q);
      return q.stream;
    },
    async query(endpoint, method, input) {
      if (endpoint === 'settings' && method === 'previewModelShare') {
        previewCalls.push(input.uri);
        if (overrides.onPreview) return overrides.onPreview(input.uri);
        return {
          shareId: 'sh-remote',
          providerName: 'Alice Mac',
          providerRootId: 'root-a',
          providerPeerId: 'peer-a',
          note: null,
          scopeSummary: {
            modelsMode: 'all',
            connectionCount: 0,
            modelCount: 0,
            externalMode: 'none',
            externalCount: 0,
          },
          inviteExpiresAtMs: Date.now() + 60_000,
          grantExpiresAtMs: null,
          expired: false,
          isSelf: false,
          existingSourceId: null,
          alsoInSameServer: false,
        };
      }
      assert.fail('Unexpected query ' + endpoint + '.' + method);
    },
    async beginSetting(endpoint, method, input) {
      assert.equal(endpoint, 'settings');
      if (overrides.onBeginSetting) return overrides.onBeginSetting(method, input);
      assert.fail('Unexpected beginSetting ' + method);
    },
  };

  const operations = {
    busy: () => busy,
    pendingKnown: () => pendingKnown,
    pending: () => pendingOps,
    report: (err) => reportedErrors.push(err),
    run: async (action) => {
      if (overrides.skipRun?.() || busy || !pendingKnown || pendingOps.length > 0) return;
      busy = true;
      try {
        await action();
      } catch (err) {
        reportedErrors.push(err);
      } finally {
        busy = false;
      }
    },
    mutate: async (endpoint, method, input, secret) => {
      mutateCalls.push({ endpoint, method, input, secret });
      if (overrides.onMutate) return overrides.onMutate(endpoint, method, input, secret);
      return {};
    },
  };

  const owner = createModelShareSettings(
    host,
    operations,
    () => isPageActive,
    () => {
      onConnectedCalls += 1;
    },
  );

  t.after(() => {
    isPageActive = false;
    owner.deactivate();
    drainCleanups();
  });

  return {
    owner,
    queues,
    mutateCalls,
    previewCalls,
    reportedErrors,
    get onConnectedCalls() {
      return onConnectedCalls;
    },
    setActive(next) {
      isPageActive = next;
      if (next) owner.activate();
      else owner.deactivate();
    },
    setBusy(next) {
      busy = next;
    },
    setPending(ops, known = true) {
      pendingOps = ops;
      pendingKnown = known;
    },
  };
}

test('activate starts watchModelShares and deactivate clears sensitive URI and blocks stale writebacks', async (t) => {
  const inviteGate = deferred();
  const h = createTestHarness(t, {
    onBeginSetting(method) {
      assert.equal(method, 'createModelShareInvite');
      let step = 0;
      return {
        operationId: 'op-1',
        async next() {
          step += 1;
          if (step === 1) {
            await inviteGate.promise;
            return {
              kind: 'progress',
              value: {
                shareId: 'sh-stale',
                uri: 'maka://model/secret-one-time-token',
                inviteExpiresAtMs: Date.now() + 60_000,
                directOnly: true,
              },
            };
          }
          return {
            kind: 'finished',
            reply: recordedReply(makeSummary({ shareId: 'sh-stale' })),
            cleanupError: null,
          };
        },
        cancel() {},
      };
    },
  });

  // Does not subscribe before activate().
  await settle();
  assert.equal(h.queues.length, 0);

  // activate() starts watchModelShares and delivers snapshots.
  h.setActive(true);
  await settle();
  assert.equal(h.queues.length, 1);
  h.queues[0].push({
    shares: [makeSummary({ shareId: 'sh-live' })],
    sources: [],
  });
  await settle();
  assert.equal(h.owner.loaded(), true);
  assert.equal(h.owner.pendingInvites().length, 1);

  // Start creating an invite, then deactivate (tab/computer switch) while in-flight.
  h.owner.openCreate(null, true);
  const submitPromise = h.owner.submitShareDialog();
  await settle();
  assert.equal(h.owner.shareDialog()?.kind, 'form');

  h.setActive(false);
  assert.equal(h.queues[0].closed, true);
  assert.equal(h.owner.shareDialog(), null);
  assert.equal(h.owner.connectDialog(), null);
  assert.equal(h.owner.removalTarget(), null);
  assert.equal(h.owner.copiedUri(), false);
  assert.equal(h.owner.loaded(), false);
  assert.deepEqual(h.owner.shares(), []);

  // Re-activate (e.g. switched to another computer) before the old invite resolves.
  h.setActive(true);
  await settle();
  assert.equal(h.queues.length, 2);

  inviteGate.resolve();
  await submitPromise;
  await settle();

  // Stale invite completion must NOT surface its sensitive URI on the new activation.
  assert.equal(h.owner.shareDialog(), null);
});

test('missing progress URI enters link-missing recovery state and reissueInvite recovers link', async (t) => {
  const created = makeSummary({ shareId: 'sh-missing' });
  const h = createTestHarness(t, {
    onBeginSetting(method) {
      if (method === 'createModelShareInvite') {
        return {
          operationId: 'op-create',
          async next() {
            return {
              kind: 'finished',
              reply: recordedReply(created),
              cleanupError: null,
            };
          },
          cancel() {},
        };
      }
      if (method === 'reissueModelShareInvite') {
        let step = 0;
        return {
          operationId: 'op-reissue',
          async next() {
            step += 1;
            if (step === 1) {
              return {
                kind: 'progress',
                value: {
                  shareId: 'sh-missing',
                  uri: 'maka://model/fresh-reissued-uri',
                  inviteExpiresAtMs: Date.now() + 60_000,
                  directOnly: true,
                },
              };
            }
            return {
              kind: 'finished',
              reply: recordedReply(created),
              cleanupError: null,
            };
          },
          cancel() {},
        };
      }
      assert.fail('Unexpected method ' + method);
    },
  });

  h.setActive(true);
  await settle();

  h.owner.openCreate(null, true);
  await h.owner.submitShareDialog();
  const missingDialog = h.owner.shareDialog();
  assert.equal(missingDialog?.kind, 'link-missing');
  assert.equal(missingDialog.summary.shareId, 'sh-missing');
  assert.equal(missingDialog.reissued, false);

  await h.owner.reissueInvite(missingDialog.summary);
  const linkDialog = h.owner.shareDialog();
  assert.equal(linkDialog?.kind, 'link');
  assert.equal(linkDialog.delivery.uri, 'maka://model/fresh-reissued-uri');
  assert.equal(linkDialog.reissued, true);
});

test('interrupted invite progress stream propagates ActionPending to operations', async (t) => {
  const h = createTestHarness(t, {
    onBeginSetting() {
      return {
        operationId: 'op-drop',
        async next() {
          return null;
        },
        cancel() {},
      };
    },
  });

  h.setActive(true);
  await settle();

  h.owner.openCreate(null, true);
  await h.owner.submitShareDialog();

  assert.equal(h.owner.shareDialog(), null);
  assert.equal(h.reportedErrors.length, 1);
  assert.ok(h.reportedErrors[0] instanceof ActionPending);
});

test('skipped operations.run does not close share or connect dialog or fire onConnected', async (t) => {
  let forceSkip = false;
  const h = createTestHarness(t, { skipRun: () => forceSkip });
  h.setActive(true);
  await settle();

  // 1. Blocked by unresolved pending op.
  h.setPending([{ id: 'op-pending' }], true);
  h.owner.openCreate(null, true);
  await h.owner.submitShareDialog();
  assert.equal(h.owner.shareDialog()?.kind, 'form');
  assert.equal(h.owner.shareDialog().submitting, false);

  // 2. operations.run() skips silently even when operationBlocked() was false at entry.
  h.setPending([], true);
  forceSkip = true;
  await h.owner.submitShareDialog();
  assert.equal(h.owner.shareDialog()?.kind, 'form');
  assert.equal(h.owner.shareDialog().submitting, false);

  h.owner.openConnect(null);
  h.owner.setConnectUri('maka://model/valid-payload');
  await h.owner.submitConnect();
  assert.ok(h.owner.connectDialog() !== null);
  assert.equal(h.owner.connectDialog().connecting, false);
  assert.equal(h.onConnectedCalls, 0);
  assert.equal(h.mutateCalls.length, 0);
});

test('clearing connect URI resets previewing and submitConnect cancels debounced preview timer', async (t) => {
  const previewGate = deferred();
  const h = createTestHarness(t, {
    onPreview() {
      return previewGate.promise;
    },
    onMutate() {
      throw new Error('connect rejected by remote');
    },
  });

  h.setActive(true);
  await settle();

  // 1. In-flight preview cleared by emptying input -> previewing resets immediately, late response ignored.
  h.owner.openConnect(null);
  h.owner.setConnectUri('maka://model/in-flight-uri');
  h.owner.previewConnectNow();
  assert.equal(h.owner.connectDialog()?.previewing, true);

  h.owner.setConnectUri('');
  assert.equal(h.owner.connectDialog()?.previewing, false);
  assert.equal(h.owner.connectDialog()?.preview, null);

  previewGate.resolve({
    shareId: 'sh-late',
    providerName: 'Stale Host',
    providerRootId: 'r',
    providerPeerId: 'p',
    scopeSummary: {
      modelsMode: 'all',
      connectionCount: 0,
      modelCount: 0,
      externalMode: 'none',
      externalCount: 0,
    },
    inviteExpiresAtMs: Date.now() + 60_000,
    grantExpiresAtMs: null,
    expired: false,
    isSelf: false,
    alsoInSameServer: false,
  });
  await settle();
  assert.equal(h.owner.connectDialog()?.preview, null);
  assert.equal(h.owner.connectDialog()?.previewing, false);

  // 2. Submitting while debounce timer is pending cancels timer so late preview cannot clobber connectError.
  const callsBefore = h.previewCalls.length;
  h.owner.setConnectUri('maka://model/submit-immediately');
  await h.owner.submitConnect();
  assert.equal(h.owner.connectDialog()?.connectError, 'connect rejected by remote');

  // Wait past PREVIEW_DEBOUNCE_MS (220ms) and verify no preview fired and connectError survived.
  await delay(280);
  assert.equal(h.previewCalls.length, callsBefore);
  assert.equal(h.owner.connectDialog()?.connectError, 'connect rejected by remote');
});

test('editing preserves, replaces or clears a token cap independently of expiry', async (t) => {
  const h = createTestHarness(t);
  h.setActive(true);
  const share = makeSummary({ tokenLimit: 500_000_000, grantExpiresAtMs: 2_000_000_000_000 });
  for (const tokenPreset of ['keep', 'custom', 'unlimited']) {
    h.owner.openEdit(share);
    h.owner.updateDraft((d) => ({ ...d, tokenPreset, customTokens: '1.5B' }));
    await h.owner.submitShareDialog();
  }
  const unchanged = { shareId: 'sh-1', scope: share.scope, note: 'Laptop' };
  assert.deepEqual(
    h.mutateCalls.map((call) => call.input),
    [unchanged, { ...unchanged, tokenLimit: 1_500_000_000 }, { ...unchanged, tokenLimit: null }],
  );
});
