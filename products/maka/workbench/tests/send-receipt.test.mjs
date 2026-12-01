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
import {
  appendDistinctDraftQuotes,
  appendDraftQuote,
  updateDraftQuoteNote,
  upsertDraftQuote,
  confirmAfterProjectMcp,
  mergeRestoredIntoHeldDraft,
  sendReceiptFailure,
  shouldHideAcceptedQueuedStatus,
  shouldProjectPendingSend,
  unsettledSends,
  workingRowActive,
} from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import { acceptedSend } from '../app/history.ts';

const recorded = (outcome) => ({ kind: 'recorded', outcome, cleanup: { kind: 'confirmed' } });

test('a deleted workspace during project MCP preflight abandons the unconfirmed send', async () => {
  const unavailable = new Error('agent_workspace_unavailable');
  let abandoned = false;
  await assert.rejects(
    confirmAfterProjectMcp(
      async () => {
        throw unavailable;
      },
      async () => {
        abandoned = true;
      },
      async () => assert.fail('a failed preflight must not confirm the send'),
    ),
    (reason) => reason === unavailable,
  );
  assert.equal(abandoned, true);
});

test('a failure after send confirmation starts does not abandon the original', async () => {
  const transport = new Error('lost confirmation response');
  await assert.rejects(
    confirmAfterProjectMcp(
      async () => true,
      async () => assert.fail('the original may already have been delivered'),
      async () => {
        throw transport;
      },
    ),
    (reason) => reason === transport,
  );
});

test('a Host handler failure displays its reason without offering an unsafe retry', () => {
  const result = { kind: 'failure', diagnostic: 'agent_execution_unavailable' };
  assert.deepEqual(sendReceiptFailure(recorded({ kind: 'returned', result })), {
    detail: { key: 'Send failed: {reason}', values: { reason: 'agent_execution_unavailable' } },
    retryable: false,
  });
});

test('a rejected send keeps its reason and can be retried', () => {
  const result = {
    kind: 'success',
    value: { kind: 'rejected', sessionId: 'conversation', reason: 'model_unavailable' },
  };
  assert.deepEqual(sendReceiptFailure(recorded({ kind: 'returned', result })), {
    detail: {
      key: 'The selected model is unavailable. Try again or choose another model.',
      values: undefined,
    },
    retryable: true,
  });
});

test('a missing workspace is a definitive non-delivery and can be retried', () => {
  const result = sendReceiptFailure(
    recorded({
      kind: 'returned',
      result: {
        kind: 'success',
        value: { kind: 'rejected', sessionId: 'conversation', reason: 'workspace_unavailable' },
      },
    }),
  );
  assert.equal(result?.retryable, true);
  assert.equal(result?.detail.key, 'Not sent. Choose a workspace, then retry.');
});

test('a run that is still unsettled produces a definitive send failure', () => {
  const result = {
    kind: 'success',
    value: { kind: 'rejected', sessionId: 'conversation', reason: 'original_operation_unsettled' },
  };
  assert.deepEqual(sendReceiptFailure(recorded({ kind: 'returned', result })), {
    detail: {
      key: 'Message was not sent because the previous run is unsettled. Your message is kept.',
      values: undefined,
    },
    retryable: true,
  });
});

test('an unknown outcome supplies no definitive send failure', () => {
  assert.equal(
    sendReceiptFailure(recorded({ kind: 'unknown', diagnostic: 'connection lost' })),
    null,
  );
});

test('idle queued sends project immediately at history tail while followups and anchored windows stay in the dock', () => {
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'queued' },
      { immediate: true, activeRunId: null, atHistoryTail: true },
    ),
    true,
  );
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'queued' },
      { immediate: true, activeRunId: null, atHistoryTail: false },
    ),
    false,
  );
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'queued' },
      { immediate: false, activeRunId: 'run-1', atHistoryTail: true },
    ),
    false,
  );
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'queued' },
      { immediate: true, activeRunId: 'run-1', atHistoryTail: true },
    ),
    false,
  );
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'started' },
      { immediate: false, activeRunId: 'run-1', atHistoryTail: true },
    ),
    true,
  );
  assert.equal(
    shouldProjectPendingSend(
      { kind: 'started' },
      { immediate: false, activeRunId: 'run-1', atHistoryTail: false },
    ),
    false,
  );
});

test('accepted queued sends already visible in transcript or followups hide transient dock status', () => {
  const base = {
    failed: false,
    detail: undefined,
    delivery: 'accepted',
    messageId: 'msg-1',
    followups: new Set(),
    inTranscript: (id) => id === 'msg-1',
  };
  assert.equal(shouldHideAcceptedQueuedStatus(base), true);
  assert.equal(shouldHideAcceptedQueuedStatus({ ...base, delivery: 'unknown' }), false);
  assert.equal(shouldHideAcceptedQueuedStatus({ ...base, failed: true }), false);
  assert.equal(
    shouldHideAcceptedQueuedStatus({
      ...base,
      inTranscript: () => false,
      followups: new Set(['msg-1']),
    }),
    true,
  );
  assert.equal(shouldHideAcceptedQueuedStatus({ ...base, inTranscript: () => false }), false);
});

test('typing while restoreSend is in flight merges the restored message once onto the latest local edit', () => {
  const fileA = { id: 'att-1', name: 'sample.txt', mimeType: 'text/plain', bytes: 11 };
  const fileB = { id: 'att-2', name: 'new.txt', mimeType: 'text/plain', bytes: 5 };
  const fresh = { text: 'same passage', sourceMessageId: 'new' };
  const old = { text: 'same passage', sourceMessageId: 'original' };
  assert.deepEqual(
    mergeRestoredIntoHeldDraft(
      { text: 'next draft!', attachments: [fileB], settledUploads: ['upload-2'], quotes: [fresh] },
      { text: 'review this', attachments: [fileA, fileB], quotes: [{ ...fresh }, old] },
    ),
    {
      text: 'next draft!\n\nreview this',
      attachments: [fileB, fileA],
      quotes: [fresh, old],
      settledUploads: ['upload-2'],
    },
  );
  assert.deepEqual(
    mergeRestoredIntoHeldDraft(
      { text: '   ', attachments: [], settledUploads: [], quotes: [] },
      { text: 'review this', attachments: [fileA] },
    ),
    {
      text: 'review this',
      attachments: [fileA],
      quotes: [],
      settledUploads: [],
    },
  );
});

test('an in-flight restore reserves exactly its distinct quotes while the draft stays editable', () => {
  const original = Array.from({ length: 16 }, (_, i) => ({ text: `source ${i}` }));
  const added = { text: 'concurrent selection' };
  assert.equal(appendDraftQuote([], added, original), null);

  const current = [{ ...original[0] }];
  const fifteen = original.slice(0, 15);
  const accepted = appendDraftQuote(current, added, fifteen);
  assert.deepEqual(accepted, [...current, added]);
  assert.equal(appendDraftQuote(accepted, { text: 'one more' }, fifteen), null);
  const restored = mergeRestoredIntoHeldDraft(
    { text: 'typed during restore', attachments: [], quotes: accepted, settledUploads: [] },
    { text: 'restored text', attachments: [], quotes: fifteen },
  );
  assert.equal(restored.quotes.length, 16);
  assert.deepEqual(restored.quotes, [current[0], added, ...fifteen.slice(1)]);
  assert.equal(restored.text, 'typed during restore\n\nrestored text');
});

test('upsertDraftQuote deduplicates matching excerpts and preserves or updates notes', () => {
  const first = { text: 'selected line', sourceMessageId: 'm-1', sourceTurnId: 't-1' };
  const added = upsertDraftQuote([], first, []);
  assert.deepEqual(added, { quotes: [first], index: 0 });

  const annotated = upsertDraftQuote(added.quotes, { ...first, note: 'Fix edge case' }, []);
  assert.deepEqual(annotated, {
    quotes: [{ ...first, note: 'Fix edge case' }],
    index: 0,
  });

  // Re-quoting the same passage without a new note keeps the existing annotation.
  const repeated = upsertDraftQuote(annotated.quotes, first, []);
  assert.deepEqual(repeated, { quotes: annotated.quotes, index: 0 });

  // A different message with identical text stays distinct.
  const other = { text: 'selected line', sourceMessageId: 'm-2', sourceTurnId: 't-2' };
  const both = upsertDraftQuote(annotated.quotes, other, []);
  assert.equal(both.index, 1);
  assert.equal(both.quotes.length, 2);
});

test('editing a quote note during an in-flight restore respects the 16-quote union cap', () => {
  const restoring = Array.from({ length: 16 }, (_, i) => ({ text: `source ${i}` }));
  const current = [{ text: 'source 0' }];
  // Modifying note would make current[0] distinct from restoring[0], pushing union to 17.
  assert.equal(updateDraftQuoteNote(current, 0, 'New note', restoring), null);
  assert.equal(upsertDraftQuote(current, { text: 'source 0', note: 'New note' }, restoring), null);
  // With 15 restoring quotes, union becomes 16 and is allowed.
  const allowed = updateDraftQuoteNote(current, 0, 'New note', restoring.slice(0, 15));
  assert.deepEqual(allowed, [{ text: 'source 0', note: 'New note' }]);
});

test('appendDistinctDraftQuotes preserves multiple distinct comments on the same source lines', () => {
  const noteA = { text: 'len > max * 2', label: 'cache.rs#L9', note: 'Check overflow' };
  const noteB = { text: 'len > max * 2', label: 'cache.rs#L9', note: 'Document units' };
  const merged = appendDistinctDraftQuotes([], [noteA, noteB, { ...noteA }], []);
  assert.deepEqual(merged, [noteA, noteB]);
});

test('a sent message leaves its own row once its operation is accepted', () => {
  // The send is known by its draft while it is saved and by the Host's
  // operation once it is in flight; only the operation settles it.
  const send = { id: 'draft-send-1' };
  assert.deepEqual(unsettledSends(send, new Map(), new Set()), [send]);
  const inFlight = new Map([['operation-7', send]]);
  assert.deepEqual(unsettledSends(undefined, inFlight, new Set(['draft-send-1'])), [send]);
  assert.deepEqual(unsettledSends(undefined, inFlight, new Set(['operation-7'])), []);
});

test('working row bridges idle queued receipt into admitted run and clears on rejection', () => {
  const queuedReply = {
    receipt: recorded({
      kind: 'returned',
      result: {
        kind: 'success',
        value: { kind: 'queued', sessionId: 's1', messageId: 'm1', revision: 1 },
      },
    }),
  };
  const accepted = acceptedSend(queuedReply, 's1');
  const projected = shouldProjectPendingSend(accepted, {
    immediate: true,
    activeRunId: null,
    atHistoryTail: true,
  });
  assert.equal(projected, true);
  // Outgoing settled, accepted pending row keeps the working row alive until admitted.
  assert.equal(
    workingRowActive({ run: 'idle', quietWait: false, pendingCount: 1, outgoingCount: 0 }),
    true,
  );
  // Once admitted arrives and history clears pending, admitted keeps the working row alive.
  assert.equal(
    workingRowActive({ run: 'admitted', quietWait: false, pendingCount: 0, outgoingCount: 0 }),
    true,
  );

  const rejectedReply = {
    receipt: recorded({
      kind: 'returned',
      result: {
        kind: 'success',
        value: { kind: 'rejected', sessionId: 's1', reason: 'model_unavailable' },
      },
    }),
  };
  const rejected = acceptedSend(rejectedReply, 's1');
  assert.equal(
    shouldProjectPendingSend(rejected, { immediate: true, activeRunId: null, atHistoryTail: true }),
    false,
  );
  assert.equal(
    workingRowActive({ run: 'idle', quietWait: false, pendingCount: 0, outgoingCount: 0 }),
    false,
  );
  // A pending user interaction pauses the working row even while its tool call stays open.
  assert.equal(
    workingRowActive({
      run: 'running',
      quietWait: false,
      waitingForUser: true,
      pendingCount: 0,
      outgoingCount: 0,
    }),
    false,
  );
  assert.equal(
    workingRowActive({
      run: 'waiting',
      quietWait: true,
      waitingForUser: true,
      pendingCount: 0,
      outgoingCount: 0,
    }),
    false,
  );
  assert.equal(
    workingRowActive({
      run: 'running',
      quietWait: false,
      waitingForUser: true,
      pendingCount: 1,
      outgoingCount: 0,
    }),
    true,
  );
});
