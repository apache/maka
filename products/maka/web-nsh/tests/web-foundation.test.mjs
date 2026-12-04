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
import { base64ToBytes, bytesToBase64, contentDigest } from '../src/lib/contentDigest.ts';
import { collectCapturedFile } from '../src/lib/fileCapture.ts';
import {
  encodeFrame,
  HostMutationRejectedError,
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
      const msg = JSON.parse(new TextDecoder().decode(bytes.subarray(4, 4 + len)));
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
              },
            },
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
