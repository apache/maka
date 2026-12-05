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
  base64ToBytes,
  bytesToBase64,
  contentDigest,
  decodeWorkspacePathLabel,
  preserveLineEndings,
  svgToDataUri,
} from '../src/lib/contentDigest.ts';
import { collectCapturedFile } from '../src/lib/fileCapture.ts';
import { parseMarkdownLink } from '../src/lib/markdownLink.ts';
import { SessionOperationStore, stageWebIntake } from '../src/lib/sessionOperations.ts';
import {
  encodeFrame,
  FrameDecoder,
  HostMutationRejectedError,
  jsonEqual,
  MakaWebRpcClient,
  MutationUnsettledError,
} from '../src/lib/webRpc.ts';

function fakeStream(items) {
  let index = 0;
  let closed = false;
  return {
    get closed() {
      return closed;
    },
    async next() {
      if (index >= items.length) return null;
      return items[index++];
    },
    async close() {
      closed = true;
    },
  };
}

test('collectCapturedFile assembles chunked UTF-8 text into CapturedFile contract and verifies digest', async () => {
  const original = 'first line\nsecond line\n';
  const raw = new TextEncoder().encode(original);
  const digest = contentDigest(raw);
  const version = contentDigest(new TextEncoder().encode('v1'));
  const stream = fakeStream([
    { kind: 'begin', version, digest, bytes: raw.byteLength, content: { kind: 'text' } },
    { kind: 'chunk', offset: 0, data: bytesToBase64(raw.subarray(0, 11)) },
    { kind: 'chunk', offset: 11, data: bytesToBase64(raw.subarray(11)) },
    { kind: 'end', version, digest, bytes: raw.byteLength },
  ]);

  const file = await collectCapturedFile(stream);
  assert.equal(stream.closed, true);
  assert.deepEqual(file.metadata(), {
    kind: 'text',
    version,
    digest,
    bytes: raw.byteLength,
  });
  assert.equal(file.length, 2);
  assert.deepEqual(file.at(0), { offset: 0, line: 1, text: 'first line\n' });
  assert.deepEqual(file.at(1), { offset: 11, line: 2, text: 'second line\n' });
  assert.equal(file.originalText(), original);
});

test('collectCapturedFile rejects corrupted digest and handles unavailable states', async () => {
  const raw = new TextEncoder().encode('tampered');
  const wrongDigest = contentDigest(new TextEncoder().encode('expected'));
  const version = contentDigest(new TextEncoder().encode('v1'));
  await assert.rejects(
    collectCapturedFile(
      fakeStream([
        {
          kind: 'begin',
          version,
          digest: wrongDigest,
          bytes: raw.byteLength,
          content: { kind: 'text' },
        },
        { kind: 'chunk', offset: 0, data: bytesToBase64(raw) },
        { kind: 'end', version, digest: wrongDigest, bytes: raw.byteLength },
      ]),
    ),
    /digest does not match/,
  );

  const absent = await collectCapturedFile(fakeStream([{ kind: 'absent' }]));
  assert.deepEqual(absent.metadata(), { kind: 'absent' });
  assert.equal(absent.length, 0);
});

class MockWebSocket {
  static OPEN = 1;
  readyState = 0;
  binaryType = 'arraybuffer';
  sent = [];
  listeners = new Map();

  constructor(handler) {
    this.handler = handler;
    queueMicrotask(() => {
      this.readyState = MockWebSocket.OPEN;
      this.emit('open', {});
    });
  }

  addEventListener(type, fn) {
    const set = this.listeners.get(type) ?? new Set();
    set.add(fn);
    this.listeners.set(type, set);
  }

  removeEventListener(type, fn) {
    this.listeners.get(type)?.delete(fn);
  }

  emit(type, event) {
    for (const fn of this.listeners.get(type) ?? []) fn(event);
  }

  send(data) {
    const bytes = new Uint8Array(data);
    this.sent.push(bytes);
    if (bytes.byteLength >= 4) {
      const len = new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0, false);
      const body = bytes.subarray(4, 4 + len);
      let msg;
      try {
        msg = JSON.parse(new TextDecoder().decode(body));
      } catch {
        msg = { kind: 'binary_resource', bytes: body };
      }
      this.handler(msg, this);
    }
  }

  deliver(payload) {
    const frame = encodeFrame(payload);
    this.emit('message', {
      data: frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength),
    });
  }

  drop() {
    this.readyState = 3;
    this.emit('close', { code: 1006, reason: 'network drop' });
  }

  close() {
    this.readyState = 3;
  }
}

test('MakaWebRpcClient throws MutationUnsettledError with prepared reference on post-confirm drop and HostMutationRejectedError on rejection', async () => {
  const ref = { operation_id: 'op-123', revision: 1 };
  let mode = 'drop_after_confirm';
  let socketIndex = 0;

  const wsFactory = () => {
    const idx = socketIndex++;
    return new MockWebSocket((msg, ws) => {
      if (idx === 0) {
        if (msg.request?.kind === 'connect') {
          ws.deliver({
            kind: 'connected',
            value: {
              version: 1,
              epoch: 'e-1',
              session: 's-1',
              source: { deployment: 'd-1', version: '1' },
              consumers: { agent: 'c-1', receipts: 'c-2' },
              catalogue: {
                endpoints: {
                  agent: { registration_epoch: 'r-1' },
                  receipts: { registration_epoch: 'r-2' },
                },
              },
            },
          });
        }
        return;
      }
      if (msg.request?.kind === 'call') {
        ws.deliver({ kind: 'accepted' });
      } else if (msg.method === 'send') {
        ws.deliver({ kind: 'ready' });
        ws.deliver({ kind: 'prepared', reference: ref });
      } else if (msg.kind === 'confirm') {
        if (mode === 'drop_after_confirm') {
          ws.drop();
        } else {
          ws.deliver({
            kind: 'mutation',
            reply: {
              reference: ref,
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'returned',
                  result: { kind: 'failure', diagnostic: 'invalid revision' },
                },
                cleanup: { kind: 'confirmed' },
              },
            },
            cleanup: { Ok: null },
          });
        }
      }
    });
  };

  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        return { status: 'ready', websocketPath: '/ws' };
      },
    },
    'root-1',
    {
      origin: 'http://127.0.0.1:9999',
      createWebSocket: wsFactory,
    },
  );

  let preparedSeen = null;
  await assert.rejects(
    client.mutate(
      'agent',
      'send',
      { sessionId: 's1' },
      undefined,
      undefined,
      undefined,
      'op-123',
      (r) => {
        preparedSeen = r;
      },
    ),
    (err) => err instanceof MutationUnsettledError && err.reference?.operation_id === 'op-123',
  );
  assert.deepEqual(preparedSeen, ref);

  mode = 'reject';
  await assert.rejects(
    client.mutate('agent', 'send', { sessionId: 's1' }),
    (err) => err instanceof HostMutationRejectedError && err.message === 'invalid revision',
  );
  client.close();
});

test('SessionOperationStore preserves draft & unsettled send across drop, reconciles via readReceipt without duplicate send, and sends attachment IDs', async () => {
  const kv = new Map();
  const storage = {
    get: async (k) => kv.get(k) ?? null,
    set: async (k, v) => {
      kv.set(k, v);
    },
    remove: async (k) => {
      kv.delete(k);
    },
  };

  let sendCalls = 0;
  let lastSendPayload = null;
  let receiptQueries = 0;
  const preparedRef = { op: 'send-ref-1' };
  const rpc = {
    async mutateWithReceipt(_endpoint, method, input, options) {
      if (method === 'uploadAttachment') {
        return {
          reference: { op: 'upload-1' },
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'uploaded',
                  attachment: {
                    sessionId: 'sess-1',
                    id: 'att-42',
                    name: 'note.txt',
                    mimeType: 'text/plain',
                    bytes: 4,
                  },
                },
              },
            },
          },
        };
      }
      sendCalls += 1;
      lastSendPayload = input;
      await options?.onPrepared?.(preparedRef);
      throw new MutationUnsettledError('connection dropped after confirm', preparedRef);
    },
    async readReceipt(ref) {
      receiptQueries += 1;
      assert.deepEqual(ref, preparedRef);
      return {
        reference: preparedRef,
        receipt: {
          kind: 'recorded',
          outcome: {
            kind: 'returned',
            result: {
              kind: 'success',
              value: {
                kind: 'started',
                sessionId: 'sess-1',
                messageId: 'msg-1',
                runId: '11111111-1111-4111-8111-111111111111',
              },
            },
          },
        },
      };
    },
  };

  const store = new SessionOperationStore(storage);
  const scope = store.createSessionScope({
    authScope: 'user-a',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-1',
    getRpc: async () => rpc,
  });

  // 1. Upload file -> watchUploads receives recorded uploaded attachment & onStatus reports complete
  const watch = scope.watchUploads();
  assert.deepEqual(await watch.next(), []);
  const statuses = [];
  await scope.uploadBrowserFiles(
    [
      {
        name: 'note.txt',
        mimeType: 'text/plain',
        bytes: 4,
        dataBase64: bytesToBase64(new TextEncoder().encode('test')),
      },
    ],
    (s) => statuses.push(s.kind),
  );
  assert.deepEqual(statuses, ['reading', 'uploading', 'complete']);
  await watch.next(); // pending entry
  const uploadedOps = await watch.next(); // terminal entry
  assert.equal(uploadedOps.length, 1);
  assert.equal(uploadedOps[0].receipt.outcome.result.value.attachment.id, 'att-42');
  watch.close();

  // 2. Save draft with attachment object + enforce CAS revision
  const d1 = await scope.saveDraft(0, {
    text: 'hello with file',
    attachments: [{ id: 'att-42', name: 'note.txt', mimeType: 'text/plain', bytes: 4 }],
    quotes: [],
  });
  assert.equal(d1.revision, 1);
  await assert.rejects(scope.saveDraft(0, { text: 'stale' }), /revision conflict/);

  // 3. Reserve send & confirm -> drops after prepare -> stays unsettled in pending(), sends attachment ID string
  const opId = await scope.reserveSend(1, { mode: 'workspace_write' });
  await assert.rejects(scope.confirmSend(opId), (e) => e instanceof MutationUnsettledError);
  assert.equal(sendCalls, 1);
  assert.deepEqual(lastSendPayload.attachments, ['att-42']);

  // 4. Unknown opId must never dispatch
  await assert.rejects(scope.confirmSend('nonexistent-op'), /Unknown send operation/);
  assert.equal(sendCalls, 1);

  // 5. Reopen session from persisted storage -> pending() retains unsettled send, confirmSend reconciles via readReceipt without duplicate send!
  const storeAfterReload = new SessionOperationStore(storage);
  const reopened = storeAfterReload.createSessionScope({
    authScope: 'user-a',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-1',
    getRpc: async () => rpc,
  });
  const pending = await reopened.pending();
  assert.equal(pending.length, 1);
  assert.equal(pending[0].id, opId);
  assert.equal(pending[0].endpoint, 'agent');
  assert.equal(pending[0].method, 'send');
  assert.equal(pending[0].correlation.draft.text, 'hello with file');
  assert.deepEqual(pending[0].correlation.selection, { mode: 'workspace_write' });
  assert.deepEqual(pending[0].reference, preparedRef);

  const reconciled = await reopened.confirmSend(opId);
  assert.equal(sendCalls, 1, 'must NOT dispatch a duplicate send');
  assert.equal(receiptQueries, 1, 'must observe original receipt');
  assert.equal(
    reconciled.reply.receipt.outcome.result.value.runId,
    '11111111-1111-4111-8111-111111111111',
  );
  assert.deepEqual(await reopened.pending(), []);
});

test('FrameDecoder handles split 4-byte length headers, coalesced frames, and large 16 KiB fragmented payloads', () => {
  const decoder = new FrameDecoder();
  const largeText = 'x'.repeat(512 * 1024);
  const frame1 = encodeFrame({ kind: 'large', text: largeText });
  const frame2 = encodeFrame({ kind: 'small', ok: true });
  const combined = new Uint8Array(frame1.byteLength + frame2.byteLength);
  combined.set(frame1, 0);
  combined.set(frame2, frame1.byteLength);

  // Split right inside the 4-byte length header (2 + 2 bytes), then 16 KiB chunks.
  const out = [];
  out.push(...decoder.push(combined.subarray(0, 2)));
  out.push(...decoder.push(combined.subarray(2, 4)));
  for (let off = 4; off < combined.byteLength; off += 16 * 1024) {
    out.push(
      ...decoder.push(combined.subarray(off, Math.min(off + 16 * 1024, combined.byteLength))),
    );
  }
  assert.equal(out.length, 2);
  assert.equal(out[0].kind, 'large');
  assert.equal(out[0].text.length, largeText.length);
  assert.deepEqual(out[1], { kind: 'small', ok: true });
});

test('openSubscription enforces 1-to-1 wire pull backpressure and propagates normal finished EOF to collectCapturedFile', async () => {
  const raw = new TextEncoder().encode('alpha\nbeta\n');
  const digest = contentDigest(raw);
  const version = contentDigest(new TextEncoder().encode('v2'));
  const fileParts = [
    { kind: 'begin', version, digest, bytes: raw.byteLength, content: { kind: 'text' } },
    { kind: 'chunk', offset: 0, data: bytesToBase64(raw) },
    { kind: 'end', version, digest, bytes: raw.byteLength },
  ];
  let pullCount = 0;
  let partIdx = 0;

  const tickets = {
    async requestWebTicket() {
      return { status: 'ready', websocketPath: '/ws?ticket=sub-eof' };
    },
  };
  const client = await MakaWebRpcClient.connect(tickets, 'root-1', {
    origin: 'http://127.0.0.1:3341',
    createWebSocket: () =>
      new MockWebSocket((msg, sock) => {
        if (msg.request?.kind === 'connect') {
          sock.deliver({
            kind: 'connected',
            value: {
              version: msg.version,
              epoch: 1,
              session: 'sess-anchor',
              source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
              consumers: { agent: 'c-agent' },
              catalogue: { endpoints: { agent: { registration_epoch: 1 } } },
            },
          });
        } else if (msg.request?.kind === 'call') {
          sock.deliver({ kind: 'accepted' });
        } else if (msg.endpoint === 'agent' && msg.method === 'readFile') {
          // Wait for descriptor frame
        } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
          sock.deliver({ kind: 'ready' });
          sock.deliver({ kind: 'subscribed' });
        } else if (msg.kind === 'pull') {
          pullCount += 1;
          if (partIdx < fileParts.length) {
            sock.deliver({ kind: 'item', value: fileParts[partIdx++] });
          } else {
            sock.deliver({ kind: 'finished', result: { Ok: null } });
          }
        }
      }),
  });

  const sub = await client.openSubscription('agent', 'readFile', { path: 'a.txt' });
  // Before consumer calls next(), ZERO pull frames may be sent to Host.
  await Promise.resolve();
  assert.equal(pullCount, 0);

  const file = await collectCapturedFile(sub);
  assert.equal(file.originalText(), 'alpha\nbeta\n');
  assert.equal(pullCount, 4, 'expected 3 items + 1 EOF pull');
  client.close();
});

test('openMutation cancel before first next() aborts without sending confirm', async () => {
  const wireKinds = [];
  const tickets = {
    async requestWebTicket() {
      return { status: 'ready', websocketPath: '/ws?ticket=mut-cancel' };
    },
  };
  const client = await MakaWebRpcClient.connect(tickets, 'root-1', {
    origin: 'http://127.0.0.1:3341',
    createWebSocket: () =>
      new MockWebSocket((msg, sock) => {
        if (msg.request?.kind === 'connect') {
          sock.deliver({
            kind: 'connected',
            value: {
              version: msg.version,
              epoch: 1,
              session: 'sess-anchor',
              source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
              consumers: { agent: 'c-agent' },
              catalogue: { endpoints: { agent: { registration_epoch: 1 } } },
            },
          });
        } else if (msg.request?.kind === 'call') {
          sock.deliver({ kind: 'accepted' });
        } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
          sock.deliver({ kind: 'ready' });
          sock.deliver({ kind: 'prepared', reference: { op: 'prep-cancel-1' } });
        } else if (msg.kind) {
          wireKinds.push(msg.kind);
        }
      }),
  });

  const handle = await client.openMutation('agent', 'askQuickQuestion', { question: 'hi' });
  handle.cancel();
  const ev = await handle.next();
  assert.deepEqual(ev, { kind: 'not_dispatched' });
  assert.equal(wireKinds.includes('confirm'), false, 'must never confirm after pre-confirm cancel');
  assert.equal(wireKinds.includes('cancel'), true);
  client.close();
});

test('SessionOperationStore preserves Room mentions and replyTo and refuses to confirm when storage fails', async () => {
  const kv = new Map();
  let failStorage = false;
  const storage = {
    get: async (k) => kv.get(k) ?? null,
    set: async (k, v) => {
      if (failStorage) throw new Error('QuotaExceededError');
      kv.set(k, v);
    },
    remove: async (k) => {
      if (failStorage) throw new Error('StorageRemoveError');
      kv.delete(k);
    },
  };

  let sentPayload = null;
  let confirmReached = false;
  const rpc = {
    async mutateWithReceipt(_endpoint, _method, input, options) {
      sentPayload = input;
      await options?.onPrepared?.({ op: 'room-ref-1' });
      confirmReached = true;
      return {
        reference: { op: 'room-ref-1' },
        receipt: {
          kind: 'recorded',
          outcome: { kind: 'returned', result: { kind: 'success', value: { ok: true } } },
        },
      };
    },
    async readReceipt() {
      return null;
    },
  };

  const store = new SessionOperationStore(storage);
  const scope = store.createSessionScope({
    authScope: 'user-r',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'room-1',
    getRpc: async () => rpc,
  });

  const saved = await scope.saveDraft(0, {
    text: '@alice check this',
    mentions: ['session-alice'],
    replyTo: 'msg-99',
  });
  assert.deepEqual(saved.mentions, ['session-alice']);
  assert.equal(saved.replyTo, 'msg-99');

  // If storage refuses writes, saveDraft rejects without mutating revision.
  failStorage = true;
  await assert.rejects(scope.saveDraft(1, { text: 'lost' }), /QuotaExceededError/);
  assert.equal((await scope.loadDraft()).revision, 1);

  failStorage = false;
  const opId = await scope.reserveSend(1, { delivery: 'queue' });

  // If persisting prepared reference fails, confirmSend rejects BEFORE confirm is sent.
  failStorage = true;
  await assert.rejects(scope.confirmSend(opId), /QuotaExceededError/);
  assert.equal(confirmReached, false, 'must abort before sending confirm when persistence fails');

  // Once storage works again, confirmSend includes mentions & replyTo in agent:send payload.
  failStorage = false;
  await scope.confirmSend(opId);
  assert.equal(confirmReached, true);
  assert.deepEqual(sentPayload.mentions, ['session-alice']);
  assert.equal(sentPayload.replyTo, 'msg-99');
  assert.equal(sentPayload.delivery, 'queue');
});

test('SessionOperationStore preserves rejected/queued sends, tracks queued delivery via queueMessage, shares hydration, serializes per-key CAS, and consumes settledUploads', async () => {
  const kv = new Map();
  let getDelayResolve = null;
  let failSet = false;
  let failGet = false;
  const storage = {
    get: async (k) => {
      if (failGet) throw new Error('StorageReadError');
      if (getDelayResolve) {
        await new Promise((resolve) => {
          getDelayResolve = resolve;
        });
      }
      return kv.get(k) ?? null;
    },
    set: async (k, v) => {
      if (failSet) throw new Error('QuotaExceededError');
      kv.set(k, v);
    },
    remove: async (k) => {
      kv.delete(k);
    },
  };

  let sendReplyValue = { kind: 'rejected', reason: 'workspace_unavailable' };
  const queueReplies = [
    { kind: 'revision_conflict', actual: 5 },
    { kind: 'ready' },
    { kind: 'missing', reason: 'delivered' },
  ];
  const rpc = {
    async query(_endpoint, method, input) {
      assert.equal(method, 'queueMessage');
      const next = queueReplies.shift();
      assert.ok(next, `unexpected queueMessage call for revision ${input.expectedRevision}`);
      return next;
    },
    async mutateWithReceipt(_endpoint, method, _input, options) {
      if (method === 'uploadAttachment') {
        return {
          reference: { op: 'up-1' },
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'uploaded',
                  attachment: {
                    sessionId: 'sess-q',
                    id: 'att-9',
                    name: 'a.txt',
                    mimeType: 'text/plain',
                    bytes: 3,
                  },
                },
              },
            },
          },
        };
      }
      await options?.onPrepared?.({ op: 'send-q-1' });
      return {
        reference: { op: 'send-q-1' },
        receipt: {
          kind: 'recorded',
          outcome: {
            kind: 'returned',
            result: { kind: 'success', value: sendReplyValue },
          },
        },
      };
    },
    async readReceipt() {
      return null;
    },
  };

  const store = new SessionOperationStore(storage);
  const scope = store.createSessionScope({
    authScope: 'user-q',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-q',
    getRpc: async () => rpc,
  });

  // 1. Upload attachment, adopt & settle it in saveDraft, then remove it -> reopened watchUploads must NOT resurrect it.
  await scope.uploadBrowserFiles([
    {
      name: 'a.txt',
      mimeType: 'text/plain',
      bytes: 3,
      dataBase64: bytesToBase64(new TextEncoder().encode('abc')),
    },
  ]);
  const w1 = scope.watchUploads();
  const initialUploads = await w1.next();
  assert.equal(initialUploads.length, 1);
  const uploadOpId = initialUploads[0].id;
  w1.close();

  // If saveDraft storage fails, settledUploads must NOT be consumed.
  failSet = true;
  await assert.rejects(
    scope.saveDraft(0, {
      text: 'draft',
      attachments: [{ id: 'att-9', name: 'a.txt', mimeType: 'text/plain', bytes: 3 }],
      settledUploads: [uploadOpId],
    }),
    /QuotaExceededError/,
  );
  failSet = false;

  // Concurrent saveDraft with same expected revision: exactly one succeeds, one rejects with revision conflict.
  const [r1, r2] = await Promise.allSettled([
    scope.saveDraft(0, {
      text: 'first',
      attachments: [{ id: 'att-9', name: 'a.txt', mimeType: 'text/plain', bytes: 3 }],
      settledUploads: [uploadOpId],
    }),
    scope.saveDraft(0, { text: 'second' }),
  ]);
  assert.equal(r1.status, 'fulfilled');
  assert.equal(r2.status, 'rejected');
  assert.match(String(r2.reason), /revision conflict/);

  // Reopen watchUploads after settledUploads consumed -> empty!
  const w2 = scope.watchUploads();
  assert.deepEqual(await w2.next(), []);
  w2.close();

  // 2. Host returns returned/success { kind: 'rejected' } -> pending stays intact with draft & draft.revision!
  const rejOpId = await scope.reserveSend(1, { mode: 'workspace_write' });
  await scope.confirmSend(rejOpId);
  const pendingRejected = await scope.pending();
  assert.equal(pendingRejected.length, 1);
  assert.equal(pendingRejected[0].draft.revision, 1);
  assert.equal(pendingRejected[0].correlation.draft.text, 'first');

  // reserveSend MUST NOT increment revision: held edit saves against revision 1 -> advances to 2!
  const held = await scope.saveDraft(1, {
    text: 'new draft',
    attachments: [{ id: 'att-new', name: 'b.txt', mimeType: 'text/plain', bytes: 2 }],
    mentions: ['m-new'],
    replyTo: 'reply-new',
  });
  assert.equal(held.revision, 2);

  // Restore draft from rejected send MERGES old text/attachments with current held draft instead of clobbering!
  const restored = await scope.restoreSend(rejOpId, 2);
  assert.equal(restored.revision, 3);
  assert.equal(restored.text, 'new draft\n\nfirst');
  assert.deepEqual(
    restored.attachments.map((a) => (typeof a === 'string' ? a : a.id)),
    ['att-new', 'att-9'],
  );
  assert.deepEqual(restored.mentions, ['m-new']);
  assert.equal(restored.replyTo, 'reply-new');
  assert.deepEqual(await scope.pending(), []);

  // 3. Host returns returned/success { kind: 'queued' } -> stays in pending, sendDelivery queries queueMessage!
  sendReplyValue = { kind: 'queued', sessionId: 'sess-q', messageId: 'msg-q1', revision: 4 };
  const qOpId = await scope.reserveSend(3, { delivery: 'queue' });
  await scope.confirmSend(qOpId);
  assert.equal((await scope.pending()).length, 1);
  assert.equal(await scope.sendDelivery(qOpId), 'accepted');
  assert.equal((await scope.pending()).length, 1);

  // 4. Concurrent loadDraft + pending after reload share hydration (first call sees pending immediately).
  const reloadedStore = new SessionOperationStore(storage);
  const reloadedScope = reloadedStore.createSessionScope({
    authScope: 'user-q',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-q',
    getRpc: async () => rpc,
  });
  let releaseGet;
  getDelayResolve = () => {};
  const loadPromise = reloadedScope.loadDraft();
  const pendingPromise = reloadedScope.pending();
  // Release delayed storage.get
  releaseGet = getDelayResolve;
  getDelayResolve = null;
  releaseGet();
  const [, concurrentPending] = await Promise.all([loadPromise, pendingPromise]);
  assert.equal(concurrentPending.length, 1);
  assert.equal(concurrentPending[0].id, qOpId);

  // Delivered from queueMessage dismisses the queued pending send.
  assert.equal(await reloadedScope.sendDelivery(qOpId), 'delivered');
  assert.deepEqual(await reloadedScope.pending(), []);

  // 5. Storage read failure propagates instead of being swallowed as empty.
  failGet = true;
  const failingStore = new SessionOperationStore(storage);
  const failingScope = failingStore.createSessionScope({
    authScope: 'user-q',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-q',
    getRpc: async () => rpc,
  });
  await assert.rejects(failingScope.loadDraft(), /StorageReadError/);
});

test('openSubscription propagates protocol/Host errors instead of turning them into EOF null', async () => {
  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        return { status: 'ready', websocketPath: '/ws?ticket=sub-err' };
      },
    },
    'root-err',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: () =>
        new MockWebSocket((msg, sock) => {
          if (msg.request?.kind === 'connect') {
            sock.deliver({
              kind: 'connected',
              value: {
                version: msg.version,
                epoch: 1,
                session: 's-err',
                source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
                consumers: { agent: 'c-agent' },
                catalogue: { endpoints: { agent: { registration_epoch: 1 } } },
              },
            });
          } else if (msg.request?.kind === 'call') {
            sock.deliver({ kind: 'accepted' });
          } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
            sock.deliver({ kind: 'ready' });
            sock.deliver({ kind: 'subscribed' });
          } else if (msg.kind === 'pull') {
            sock.deliver({
              kind: 'finished',
              result: { Err: 'agent_observation_cancelled' },
              cleanup: { Ok: null },
            });
          }
        }),
    },
  );

  const sub = await client.openSubscription('agent', 'catalog', {});
  await assert.rejects(sub.next(), /agent_observation_cancelled/);
  client.close();
});

test('openMutation rejects on preparation abort without fabricating a receipt and forwards real cleanupError', async () => {
  let mode = 'abort_prepare';
  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        return { status: 'ready', websocketPath: '/ws?ticket=mut-cleanup' };
      },
    },
    'root-mut',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: () =>
        new MockWebSocket((msg, sock) => {
          if (msg.request?.kind === 'connect') {
            sock.deliver({
              kind: 'connected',
              value: {
                version: msg.version,
                epoch: 1,
                session: 's-mut',
                source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
                consumers: { settings: 'c-settings' },
                catalogue: { endpoints: { settings: { registration_epoch: 1 } } },
              },
            });
          } else if (msg.request?.kind === 'call') {
            sock.deliver({ kind: 'accepted' });
          } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
            sock.deliver({ kind: 'ready' });
            if (mode === 'abort_prepare') {
              sock.deliver({ kind: 'aborted', reason: 'not permitted' });
            } else {
              sock.deliver({ kind: 'prepared', reference: { op: 'mut-cleanup-1' } });
            }
          } else if (msg.kind === 'confirm') {
            sock.deliver({
              kind: 'mutation',
              reply: {
                reference: { op: 'mut-cleanup-1' },
                receipt: {
                  kind: 'recorded',
                  outcome: { kind: 'returned', result: { kind: 'success', value: { ok: true } } },
                  cleanup: { kind: 'unconfirmed' },
                },
              },
              cleanup: { Err: 'cleanup disk full' },
            });
          }
        }),
    },
  );

  await assert.rejects(
    client.openMutation('settings', 'save', {}),
    (err) => err instanceof HostMutationRejectedError && /not permitted/.test(err.message),
  );

  mode = 'cleanup_err';
  let settledCleanup = null;
  const handle = await client.openMutation(
    'settings',
    'save',
    {},
    {
      onSettled: (_reply, cleanupError) => {
        settledCleanup = cleanupError;
      },
    },
  );
  const ev = await handle.next();
  assert.equal(ev.kind, 'finished');
  assert.equal(ev.cleanupError, 'cleanup disk full');
  assert.equal(settledCleanup, 'cleanup disk full');
  assert.equal(ev.reply.receipt.cleanup.kind, 'unconfirmed');
  client.close();
});

test('SessionOperationStore handles queued->cancelled retrySend and preparation abort without fake receipts', async () => {
  const kv = new Map();
  const storage = {
    get: async (k) => kv.get(k) ?? null,
    set: async (k, v) => {
      kv.set(k, v);
    },
    remove: async (k) => {
      kv.delete(k);
    },
  };
  let mode = 'prepare_abort';
  let queueReply = { kind: 'ready' };
  const rpc = {
    async query(_endpoint, method) {
      assert.equal(method, 'queueMessage');
      return queueReply;
    },
    async mutateWithReceipt(_endpoint, _method, _input, options) {
      if (mode === 'prepare_abort') {
        throw new HostMutationRejectedError('workspace_unavailable');
      }
      await options?.onPrepared?.({ op: 'q-ref' });
      return {
        reference: { op: 'q-ref' },
        receipt: {
          kind: 'recorded',
          outcome: {
            kind: 'returned',
            result: {
              kind: 'success',
              value: { kind: 'queued', sessionId: 's-2', messageId: 'm-2', revision: 1 },
            },
          },
        },
      };
    },
    async readReceipt() {
      return null;
    },
  };

  const store = new SessionOperationStore(storage);
  const scope = store.createSessionScope({
    authScope: 'u1',
    authEpoch: 1,
    rootId: 'r1',
    sessionId: 's-2',
    getRpc: async () => rpc,
  });

  const d1 = await scope.saveDraft(0, { text: 'important' });
  const op1 = await scope.reserveSend(d1.revision, {});
  // Preparation abort rethrows diagnostic, marks abandoned=true, leaves receipt=null (no fake Host receipt!).
  await assert.rejects(
    scope.confirmSend(op1),
    (e) => e instanceof HostMutationRejectedError && /workspace_unavailable/.test(e.message),
  );
  const afterAbort = await scope.pending();
  assert.equal(afterAbort.length, 1);
  assert.equal(afterAbort[0].abandoned, true);
  assert.equal(afterAbort[0].receipt, null);
  assert.equal(afterAbort[0].reference, null);

  // Consumed revision 1 cannot be reserved a second time after abandon, but abandoned op CAN be retried!
  await assert.rejects(scope.reserveSend(1, {}), /saved draft revision changed before sending/);
  mode = 'queued';
  const op2 = await scope.retrySend(op1, {});
  await scope.confirmSend(op2);

  // While still queued (ready), retrySend is blocked.
  await assert.rejects(scope.retrySend(op2, {}), (e) => e instanceof MutationUnsettledError);

  // Once queueMessage reports cancelled, retrySend succeeds!
  queueReply = { kind: 'missing', reason: 'cancelled' };
  const op3 = await scope.retrySend(op2, {});
  assert.notEqual(op3, op2);
  const pendingAfterRetry = await scope.pending();
  assert.equal(pendingAfterRetry.length, 1);
  assert.equal(pendingAfterRetry[0].id, op3);
});

test('openSubscription throws on finished cleanup.Err, executeMutation preserves outer cleanupError, and jsonEqual ignores key order', async () => {
  assert.equal(jsonEqual({ kind: 'uploaded', id: 'img' }, { id: 'img', kind: 'uploaded' }), true);
  assert.equal(jsonEqual({ a: [1, { x: 2, y: 3 }] }, { a: [1, { y: 3, x: 2 }] }), true);
  assert.equal(jsonEqual({ a: 1 }, { a: 2 }), false);

  let activeMethod = '';
  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        return { status: 'ready', websocketPath: '/ws?ticket=cleanup-checks' };
      },
    },
    'root-c',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: () =>
        new MockWebSocket((msg, sock) => {
          if (msg.request?.kind === 'connect') {
            sock.deliver({
              kind: 'connected',
              value: {
                version: msg.version,
                epoch: 1,
                session: 's-c',
                source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
                consumers: { agent: 'c-agent', settings: 'c-settings' },
                catalogue: {
                  endpoints: {
                    agent: { registration_epoch: 1 },
                    settings: { registration_epoch: 1 },
                  },
                },
              },
            });
          } else if (msg.request?.kind === 'call') {
            sock.deliver({ kind: 'accepted' });
          } else if ('endpoint' in msg) {
            activeMethod = msg.method;
          } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
            sock.deliver({ kind: 'ready' });
            if (activeMethod === 'catalog') {
              sock.deliver({ kind: 'subscribed' });
            } else {
              sock.deliver({ kind: 'prepared', reference: { a: 1, b: 2 } });
            }
          } else if (msg.kind === 'pull') {
            sock.deliver({
              kind: 'finished',
              result: { Ok: null },
              cleanup: { Err: 'finish failed' },
            });
          } else if (msg.kind === 'confirm') {
            sock.deliver({
              kind: 'mutation',
              reply: {
                // Reordered keys in reference must still match!
                reference: { b: 2, a: 1 },
                receipt: {
                  kind: 'recorded',
                  outcome: { kind: 'returned', result: { kind: 'success', value: { ok: true } } },
                  cleanup: { kind: 'confirmed' },
                },
              },
              cleanup: { Err: 'outer finish failed' },
            });
          }
        }),
    },
  );

  const sub = await client.openSubscription('agent', 'catalog', { sub: true });
  await assert.rejects(sub.next(), /finish failed/);

  const exec = await client.executeMutation('settings', 'save', { key: 'v' });
  assert.equal(exec.cleanupError, 'outer finish failed');
  assert.equal(exec.wireCleanupConfirmed, false);
  assert.equal(exec.reply.receipt.cleanup.kind, 'confirmed');
  client.close();
});

test('stale SessionOperationStore scope after clearAll cannot poison hydration or erase persisted pending sends, and upload rejection throws', async () => {
  const kv = new Map();
  const storage = {
    get: async (k) => kv.get(k) ?? null,
    set: async (k, v) => {
      kv.set(k, v);
    },
    remove: async (k) => {
      kv.delete(k);
    },
  };
  const rpc = {
    async mutateWithReceipt(_endpoint, method) {
      if (method === 'uploadAttachment') {
        throw new HostMutationRejectedError('upload_not_permitted');
      }
      throw new HostMutationRejectedError('aborted');
    },
    async readReceipt() {
      return null;
    },
  };

  const store = new SessionOperationStore(storage);
  const oldScope = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-relogin',
    getRpc: async () => rpc,
  });

  await oldScope.saveDraft(0, { text: 'unsent original' });
  const opId = await oldScope.reserveSend(1, { mode: 'workspace_write' });
  assert.equal((await oldScope.pending()).length, 1);

  // Re-login with same token clears store and advances generation.
  store.clearAll();

  // Old scope must reject instead of hydrating the same storage key with stale authEpoch!
  await assert.rejects(oldScope.pending(), /Authentication session changed/);
  await assert.rejects(oldScope.loadDraft(), /Authentication session changed/);
  await assert.rejects(oldScope.saveDraft(1, { text: 'stale' }), /Authentication session changed/);

  // New scope bound to new epoch hydrates cleanly and preserves the pending send across a new saveDraft!
  const newScope = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 2,
    rootId: 'root-1',
    sessionId: 'sess-relogin',
    getRpc: async () => rpc,
  });
  const pendingAfterRelogin = await newScope.pending();
  assert.equal(pendingAfterRelogin.length, 1);
  assert.equal(pendingAfterRelogin[0].id, opId);

  await newScope.saveDraft(1, { text: 'follow-up text' });
  const stillPending = await newScope.pending();
  assert.equal(stillPending.length, 1);
  assert.equal(stillPending[0].id, opId);

  // Upload preparation rejection rejects the Promise AND marks abandoned without fabricating receipt.
  await assert.rejects(
    newScope.uploadBrowserFiles([
      {
        name: 'bad.txt',
        mimeType: 'text/plain',
        bytes: 2,
        dataBase64: bytesToBase64(new TextEncoder().encode('no')),
      },
    ]),
    (e) => e instanceof HostMutationRejectedError && /upload_not_permitted/.test(e.message),
  );
  const watch = newScope.watchUploads();
  const uploads = await watch.next();
  assert.equal(uploads.length, 1);
  assert.equal(uploads[0].abandoned, true);
  assert.equal(uploads[0].receipt, null);

  // findUpload returns the tracked record for existing IDs and null for missing IDs.
  assert.equal((await newScope.findUpload(uploads[0].id))?.abandoned, true);
  assert.equal(await newScope.findUpload('nonexistent-upload-id'), null);

  // clearAll() terminates existing upload watchers and prevents stale scopes from registering new ones.
  const nextWatchPromise = watch.next();
  store.clearAll();
  assert.equal(await nextWatchPromise, null);
  const staleWatch = newScope.watchUploads();
  assert.equal(await staleWatch.next(), null);
  await assert.rejects(newScope.findUpload('any'), /Authentication session changed/);
});

test('in-flight reserveSend and loadDraft across clearAll cannot corrupt new generation or erase persisted pending sends', async () => {
  const kv = new Map();
  let holdSet = false;
  let releaseSet = null;
  let holdGet = false;
  let releaseGet = null;
  const storage = {
    get: async (k) => {
      if (holdGet) {
        await new Promise((resolve) => {
          releaseGet = resolve;
        });
      }
      return kv.get(k) ?? null;
    },
    set: async (k, v) => {
      kv.set(k, v);
      if (holdSet) {
        await new Promise((resolve) => {
          releaseSet = resolve;
        });
      }
    },
    remove: async (k) => {
      kv.delete(k);
    },
  };
  const rpc = {
    async mutateWithReceipt() {
      throw new Error('unused');
    },
    async readReceipt() {
      return null;
    },
  };

  const store = new SessionOperationStore(storage);
  const oldScope = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-inflight',
    getRpc: async () => rpc,
  });

  await oldScope.saveDraft(0, { text: 'original unsent' });

  // Pause reserveSend right after writing to storage, then trigger clearAll() (re-login).
  holdSet = true;
  const oldReservePromise = oldScope.reserveSend(1, { delivery: 'steer' });
  for (let i = 0; i < 10 && !releaseSet; i += 1) await Promise.resolve();
  assert.ok(releaseSet, 'expected storage.set to be in flight');

  store.clearAll();

  // Start new scope pending() BEFORE old storage.set resolves -> must wait for prior I/O!
  const newScope = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 2,
    rootId: 'root-1',
    sessionId: 'sess-inflight',
    getRpc: async () => rpc,
  });
  const newPendingPromise = newScope.pending();

  // Release old storage.set -> old reserveSend must reject, newScope must see the persisted send!
  holdSet = false;
  releaseSet();
  await assert.rejects(oldReservePromise, /Authentication session changed/);
  const newPending = await newPendingPromise;
  assert.equal(newPending.length, 1);
  assert.equal(newPending[0].correlation.draft.text, 'original unsent');

  // Saving a follow-up draft on newScope must preserve the persisted pending send in storage.
  await newScope.saveDraft(1, { text: 'follow-up' });
  const persisted = JSON.parse(kv.get('maka.web.sessionOps.v1:same-user:root-1:sess-inflight'));
  assert.equal(persisted.sends.length, 1);
  assert.equal(persisted.draft.text, 'follow-up');

  // Also verify an in-flight loadDraft across clearAll cannot initialize an empty draft over disk state.
  store.clearAll();
  const scope2 = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 3,
    rootId: 'root-1',
    sessionId: 'sess-inflight',
    getRpc: async () => rpc,
  });
  holdGet = true;
  const oldLoadPromise = scope2.loadDraft();
  for (let i = 0; i < 10 && !releaseGet; i += 1) await Promise.resolve();
  store.clearAll();
  holdGet = false;
  releaseGet();
  await assert.rejects(oldLoadPromise, /Authentication session changed/);

  const scope3 = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 4,
    rootId: 'root-1',
    sessionId: 'sess-inflight',
    getRpc: async () => rpc,
  });
  assert.equal((await scope3.loadDraft()).text, 'follow-up');

  // Fast-path loadDraft (already hydrated): clearAll() firing right after hydrateScope() resolves
  // must reject the stale loadDraft and NEVER seed an empty draft into the new generation.
  const fastLoadPromise = scope3.loadDraft();
  store.clearAll();
  await assert.rejects(fastLoadPromise, /Authentication session changed/);
  const scope4 = store.createSessionScope({
    authScope: 'same-user',
    authEpoch: 5,
    rootId: 'root-1',
    sessionId: 'sess-inflight',
    getRpc: async () => rpc,
  });
  assert.equal((await scope4.loadDraft()).text, 'follow-up');
});

test('pre-ready aborted throws HostMutationRejectedError, query rejects on cleanup.Err, and mutate rejects on unconfirmed receipt cleanup', async () => {
  let activeMethod = '';
  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        return { status: 'ready', websocketPath: '/ws?ticket=r3-wire' };
      },
    },
    'root-r3',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: () =>
        new MockWebSocket((msg, sock) => {
          if (msg.request?.kind === 'connect') {
            sock.deliver({
              kind: 'connected',
              value: {
                version: msg.version,
                epoch: 1,
                session: 's-r3',
                source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
                consumers: { agent: 'c-agent' },
                catalogue: { endpoints: { agent: { registration_epoch: 1 } } },
              },
            });
          } else if (msg.request?.kind === 'call') {
            sock.deliver({ kind: 'accepted' });
          } else if ('endpoint' in msg) {
            activeMethod = msg.method;
          } else if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
            if (activeMethod === 'send') {
              // Aborted BEFORE ready (e.g. registration changed)
              sock.deliver({ kind: 'aborted', reason: 'registration_changed' });
            } else if (activeMethod === 'queueMessage') {
              sock.deliver({ kind: 'ready' });
              sock.deliver({
                kind: 'finished',
                result: { Ok: { kind: 'missing', reason: 'cancelled' } },
                cleanup: { Err: 'query cleanup failed' },
              });
            } else {
              sock.deliver({ kind: 'ready' });
              sock.deliver({ kind: 'prepared', reference: { op: 'mut-unconf' } });
            }
          } else if (msg.kind === 'confirm') {
            sock.deliver({
              kind: 'mutation',
              reply: {
                reference: { op: 'mut-unconf' },
                receipt: {
                  kind: 'recorded',
                  outcome: { kind: 'returned', result: { kind: 'success', value: { ok: true } } },
                  cleanup: { kind: 'unconfirmed' },
                },
              },
              cleanup: { Ok: null },
            });
          }
        }),
    },
  );

  await assert.rejects(
    client.executeMutation('agent', 'send', {}),
    (e) => e instanceof HostMutationRejectedError && /registration_changed/.test(e.message),
  );
  await assert.rejects(client.query('agent', 'queueMessage', {}), /query cleanup failed/);
  await assert.rejects(
    client.mutate('agent', 'changeSession', {}),
    (e) => e instanceof MutationUnsettledError && /unconfirmed/i.test(e.message),
  );
  client.close();
});

test('decodeWorkspacePathLabel decodes UTF-8 base64 WorkspacePath, sanitizes control chars, and rejects invalid inputs', () => {
  const encode = (s) => bytesToBase64(new TextEncoder().encode(s));
  assert.equal(
    decodeWorkspacePathLabel({ bytesBase64: encode('src/文档/README.md') }),
    'src/文档/README.md',
  );
  assert.equal(decodeWorkspacePathLabel({ bytesBase64: encode('a\nb\u0000c') }), 'a\uFFFDb\uFFFDc');
  assert.equal(decodeWorkspacePathLabel('plain/path.ts'), 'plain/path.ts');
  assert.throws(() => decodeWorkspacePathLabel(null), /Invalid workspace path/);
  assert.throws(() => decodeWorkspacePathLabel({}), /Invalid workspace path/);
  assert.throws(
    () => decodeWorkspacePathLabel({ bytesBase64: '!!!not-base64!!!' }),
    /Invalid workspace path/,
  );
});

test('svgToDataUri encodes UTF-8 SVG into a data URI', () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><text>图表</text></svg>';
  const uri = svgToDataUri(svg);
  assert.ok(uri.startsWith('data:image/svg+xml;base64,'));
  const decoded = new TextDecoder().decode(
    base64ToBytes(uri.slice('data:image/svg+xml;base64,'.length)),
  );
  assert.equal(decoded, svg);
});

test('beginIntake and stageWebIntake/beginStagedUpload upload pasted images and survive immediate dispose', async () => {
  const uploads = [];
  const store = new SessionOperationStore();
  const scope = store.createSessionScope({
    authScope: 'user-a',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-paste',
    getRpc: async () => ({
      async mutateWithReceipt(endpoint, method, input, options) {
        uploads.push({ endpoint, method, input, bytes: options?.binaryAttachments?.file });
        return {
          reference: { op: options?.requestId },
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'uploaded',
                  attachment: {
                    id: 'att-1',
                    sessionId: 'sess-paste',
                    name: input.name,
                    mimeType: 'image/png',
                    bytes: input.bytes,
                  },
                },
              },
            },
            cleanup: { kind: 'confirmed' },
          },
        };
      },
      async readReceipt() {
        return null;
      },
    }),
  });

  // 1. Direct paste into existing session via beginIntake
  const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2]);
  const intake = scope.beginIntake({
    kind: 'paste',
    uris: [],
    files: [{ name: 'clip.png', mime: 'image/png', data: png }],
  });
  const events = [];
  for (;;) {
    const next = await intake.next();
    if (next === null) break;
    events.push(next.kind);
  }
  assert.deepEqual(events, ['reading', 'uploading', 'complete']);
  assert.equal(uploads.length, 1);
  assert.equal(uploads[0].method, 'uploadAttachment');
  assert.equal(uploads[0].input.name, 'clip.png');
  assert.deepEqual(uploads[0].bytes, png);

  // 2. Pending-session staging + beginStagedUpload followed immediately by dispose()
  const staged = stageWebIntake({
    kind: 'paste',
    uris: [],
    files: [{ name: 'staged.png', mime: 'image/png', data: png }],
  });
  assert.equal(staged.kind, 'files');
  assert.equal(staged.files.length, 1);
  assert.ok(staged.files[0].imageUri()?.startsWith('data:image/png;base64,'));
  const stagedStream = scope.beginStagedUpload(staged.files[0]);
  staged.files[0].dispose();
  assert.equal(staged.files[0].imageUri(), null);
  const stagedEvents = [];
  for (;;) {
    const next = await stagedStream.next();
    if (next === null) break;
    stagedEvents.push(next.kind);
  }
  assert.deepEqual(stagedEvents, ['reading', 'uploading', 'complete']);
  assert.equal(uploads.length, 2);
  assert.equal(uploads[1].input.name, 'staged.png');

  // 3. URI paste emits text event
  const uriStream = scope.beginIntake({ kind: 'paste', uris: ['file:///tmp/a.txt'], files: [] });
  assert.deepEqual(await uriStream.next(), { kind: 'text', text: 'file:///tmp/a.txt' });
  assert.equal(await uriStream.next(), null);
});

test('real MakaWebRpcClient ticket failure abandons upload, while post-confirm drop retains reference for recoverUpload', async () => {
  let ticketMode = 'ok';
  let activeMethod = null;
  let recoveredReceiptQueried = false;
  const client = await MakaWebRpcClient.connect(
    {
      async requestWebTicket() {
        if (ticketMode === 'host-offline') {
          return { status: 'host_offline' };
        }
        return { status: 'ready', websocketPath: '/ws?ticket=tok-upload' };
      },
    },
    'root-upload-race',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: () =>
        new MockWebSocket((msg, sock) => {
          if (msg.request?.kind === 'connect') {
            sock.deliver({
              kind: 'connected',
              value: {
                version: msg.version,
                epoch: 1,
                session: 'rpc-sess-1',
                source: { stateDomain: 'web', deployment: 'd1', revision: 1 },
                consumers: { agent: 'c-agent', receipts: 'c-receipts' },
                catalogue: {
                  endpoints: {
                    agent: { registration_epoch: 1 },
                    receipts: { registration_epoch: 1 },
                  },
                },
              },
            });
            return;
          }
          if (msg.request?.kind === 'call') {
            sock.deliver({ kind: 'accepted' });
            return;
          }
          if ('endpoint' in msg) {
            activeMethod = msg.method;
            return;
          }
          if (typeof msg === 'object' && !('kind' in msg) && !('endpoint' in msg)) {
            if (activeMethod === 'read') {
              recoveredReceiptQueried = true;
              sock.deliver({ kind: 'ready' });
              sock.deliver({
                kind: 'finished',
                result: {
                  Ok: {
                    reference: { op: 'ref-confirmed-1' },
                    receipt: {
                      kind: 'recorded',
                      outcome: {
                        kind: 'returned',
                        result: {
                          kind: 'success',
                          value: {
                            kind: 'uploaded',
                            attachment: {
                              id: 'att-recovered',
                              sessionId: 'sess-upload-race',
                              name: 'inflight.png',
                              mimeType: 'image/png',
                              bytes: 3,
                            },
                          },
                        },
                      },
                      cleanup: { kind: 'confirmed' },
                    },
                  },
                },
                cleanup: { Ok: null },
              });
              return;
            }
            sock.deliver({ kind: 'ready' });
            sock.deliver({ kind: 'prepared', reference: { op: 'ref-confirmed-1' } });
            return;
          }
          if (msg.kind === 'confirm') {
            // Simulate socket drop right after confirm was sent on the wire.
            sock.drop();
          }
        }),
    },
  );
  ticketMode = 'host-offline';

  const store = new SessionOperationStore();
  const scope = store.createSessionScope({
    authScope: 'user-a',
    authEpoch: 1,
    rootId: 'root-upload-race',
    sessionId: 'sess-upload-race',
    getRpc: async () => client,
  });

  // 1. Existing connected client, but upload call ticket fails with host_offline -> never confirmed -> abandoned=true
  const stream1 = scope.beginIntake({
    kind: 'paste',
    uris: [],
    files: [{ name: 'offline.png', mime: 'image/png', data: new Uint8Array([1, 2, 3]) }],
  });
  let failedOpId = null;
  for (;;) {
    const ev = await stream1.next();
    if (ev === null) break;
    if (ev.kind === 'failed') failedOpId = ev.operationId;
  }
  assert.ok(failedOpId);
  const op1 = await scope.findUpload(failedOpId);
  assert.equal(op1?.abandoned, true);
  assert.equal(op1?.reference, undefined);

  // 2. Upload reaches prepared -> confirm -> socket drops -> must remain unsettled with reference and recover via readReceipt
  ticketMode = 'drop-after-confirm';
  const stream2 = scope.beginIntake({
    kind: 'paste',
    uris: [],
    files: [{ name: 'inflight.png', mime: 'image/png', data: new Uint8Array([4, 5, 6]) }],
  });
  let droppedOpId = null;
  for (;;) {
    const ev = await stream2.next();
    if (ev === null) break;
    if (ev.kind === 'failed') droppedOpId = ev.operationId;
  }
  assert.ok(droppedOpId);
  const op2 = await scope.findUpload(droppedOpId);
  assert.equal(op2?.abandoned, false);
  assert.deepEqual(op2?.reference, { op: 'ref-confirmed-1' });

  ticketMode = 'recover';
  const recovered = await scope.recoverUpload(droppedOpId);
  assert.equal(recoveredReceiptQueried, true);
  assert.equal(recovered.receipt?.kind, 'recorded');
  client.close();
});

test('beginIntake mixed batch uploads readable files and emits tooLarge notice after reading', async () => {
  const store = new SessionOperationStore();
  const scope = store.createSessionScope({
    authScope: 'user-a',
    authEpoch: 1,
    rootId: 'root-1',
    sessionId: 'sess-mixed',
    getRpc: async () => ({
      async mutateWithReceipt(_ep, _m, input, options) {
        return {
          reference: { op: options?.requestId },
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: {
                kind: 'success',
                value: {
                  kind: 'uploaded',
                  attachment: {
                    id: 'att-ok',
                    sessionId: 'sess-mixed',
                    name: input.name,
                    mimeType: 'image/png',
                    bytes: input.bytes,
                  },
                },
              },
            },
            cleanup: { kind: 'confirmed' },
          },
        };
      },
      async readReceipt() {
        return null;
      },
    }),
  });

  const stream = scope.beginIntake({
    kind: 'paste',
    uris: [],
    files: [{ name: 'ok.png', mime: 'image/png', data: new Uint8Array([1, 2]) }],
    tooLarge: [{ name: 'huge.zip' }],
  });
  const events = [];
  for (;;) {
    const ev = await stream.next();
    if (ev === null) break;
    events.push(ev);
  }
  assert.deepEqual(
    events.map((e) => e.kind),
    ['reading', 'uploading', 'complete', 'notice'],
  );
  assert.match(events[3].error, /huge.zip/);

  // Standalone tooLarge without readable files emits notice immediately
  const solo = scope.beginIntake({
    kind: 'paste',
    uris: [],
    files: [],
    tooLarge: [{ name: 'only-big.bin' }],
  });
  const first = await solo.next();
  assert.equal(first?.kind, 'notice');
  assert.match(first?.error ?? '', /only-big.bin/);
  assert.equal(await solo.next(), null);
});

test('preserveLineEndings keeps CRLF intact when textarea normalizes edits to LF', () => {
  assert.equal(preserveLineEndings('a\r\nb\r\nc', 'A\nb\nc'), 'A\r\nb\r\nc');
  assert.equal(preserveLineEndings('a\r\nb\r\nc', 'a\nb\nx\nc'), 'a\r\nb\r\nx\r\nc');
  assert.equal(preserveLineEndings('a\nb\nc', 'A\nb\nc'), 'A\nb\nc');
});

test('parseMarkdownLink matches desktop link classification, anchors, and rejection rules', () => {
  const decode = (b64) => new TextDecoder().decode(base64ToBytes(b64));
  for (const [link, expectedPath, line, endLine, column] of [
    ['docs/报告%20你好.txt#L20-L35', 'docs/报告 你好.txt', 19, 34, null],
    ['file:///tmp/a%23b.png', '/tmp/a#b.png', null, null, null],
    ['file://localhost/tmp/a.png', '/tmp/a.png', null, null, null],
    ['file:///C:/Users/a%20b.png#L12', '/C:/Users/a b.png', 11, null, null],
    ['C:/Users/a.png', 'C:/Users/a.png', null, null, null],
    ['src/main.rs:12:5', 'src/main.rs', 11, null, 4],
    ['Cargo.toml:8', 'Cargo.toml', 7, null, null],
    ['Makefile:9', 'Makefile', 8, null, null],
    ['a%23b.txt#L4', 'a#b.txt', 3, null, null],
    ['a.txt?download=1#L4', 'a.txt', 3, null, null],
  ]) {
    const parsed = parseMarkdownLink(link);
    assert.equal(parsed.kind, 'disk', link);
    assert.equal(decode(parsed.pathBytes), expectedPath, link);
    assert.equal(parsed.line, line, link);
    assert.equal(parsed.endLine, endLine, link);
    assert.equal(parsed.column, column, link);
  }
  assert.deepEqual(parseMarkdownLink('maka://runtime/attachments/tool-1'), {
    kind: 'attachment',
    id: 'tool-1',
  });
  const remote = parseMarkdownLink('HTTPS://example.test/path?q=1#part');
  assert.equal(remote.kind, 'remote');
  assert.equal(remote.uri, 'https://example.test/path?q=1#part');

  for (const invalid of [
    '',
    'javascript:alert(1)',
    'javascript:1',
    'tel:12345',
    'vscode.git:clone',
    'data:text/plain,body',
    'file://example.test/a',
    'file://other-host/docs/a.txt',
    '//example.test/a',
    'a%00b',
    '#heading',
    'https://example.test/\n',
    'maka://runtime/attachments/../another',
  ]) {
    assert.throws(() => parseMarkdownLink(invalid), `expected rejection for ${invalid}`);
  }
});
