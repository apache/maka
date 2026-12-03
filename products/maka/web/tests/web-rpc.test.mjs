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
  encodeFrame,
  FrameDecoder,
  HostOfflineError,
  MakaWebRpcClient,
  MutationUnsettledError,
  parseWebControl,
  RESOURCE_CHUNK_LIMIT,
  splitUtf8Chunks,
} from '../src/lib/webRpc.ts';

class MockWebSocket {
  binaryType = 'arraybuffer';
  readyState = 0;
  listeners = new Map();
  sent = [];
  closed = false;

  constructor(url, onSend) {
    this.url = url;
    this.onSend = onSend;
    queueMicrotask(() => {
      if (this.closed) return;
      this.readyState = 1;
      this.emit('open', {});
    });
  }

  addEventListener(type, fn) {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }

  emit(type, event) {
    for (const fn of this.listeners.get(type) ?? []) fn(event);
  }

  send(data) {
    this.sent.push(data);
    this.onSend?.(this, data);
  }

  serverSendBinary(bytes) {
    const copy = bytes.slice().buffer;
    this.emit('message', { data: copy });
  }

  serverSendText(text) {
    this.emit('message', { data: text });
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.readyState = 3;
    this.emit('close', {});
  }
}

test('FrameDecoder handles split chunks, coalesced frames, and multibyte UTF-8', () => {
  const f1 = encodeFrame({ kind: 'hello', text: '你好世界 🚀' });
  const f2 = encodeFrame({ kind: 'second', count: 42 });
  const combined = new Uint8Array(f1.byteLength + f2.byteLength);
  combined.set(f1, 0);
  combined.set(f2, f1.byteLength);

  const decoder = new FrameDecoder();
  const decoded = [];
  // Feed 3 bytes at a time to stress-test arbitrary split boundaries.
  for (let i = 0; i < combined.byteLength; i += 3) {
    decoded.push(...decoder.push(combined.subarray(i, Math.min(i + 3, combined.byteLength))));
  }
  assert.deepEqual(decoded, [
    { kind: 'hello', text: '你好世界 🚀' },
    { kind: 'second', count: 42 },
  ]);
});

test('parseWebControl validates structured host_offline/host_revoked/stream_closed frames', () => {
  assert.deepEqual(
    parseWebControl('{"code":"host_offline","mirrorPath":"/api/v1/mirror/sessions?root_id=aaa"}'),
    { code: 'host_offline', mirrorPath: '/api/v1/mirror/sessions?root_id=aaa' },
  );
  assert.equal(parseWebControl('not json'), null);
  assert.equal(parseWebControl('{"code":"other","mirrorPath":"/x"}'), null);
});

test('MakaWebRpcClient connects, queries, mutates with confirmation, subscribes, and downgrades on host_revoked', async () => {
  const sockets = [];
  const connected = {
    version: 1,
    epoch: '11111111-1111-4111-8111-111111111111',
    session: '22222222-2222-4222-8222-222222222222',
    source: { state_domain: 'local', deployment: 'dep-1' },
    consumers: { agent: 'consumer-agent' },
    catalogue: {
      endpoints: {
        agent: { registration_epoch: '33333333-3333-4333-8333-333333333333' },
      },
    },
  };

  let ticketSeq = 0;
  const tickets = {
    async requestWebTicket(rootId) {
      return {
        status: 'ready',
        ticket: `t-${++ticketSeq}`,
        expiresInSecs: 60,
        websocketPath: `/api/v1/web/ws?ticket=t-${ticketSeq}&root=${rootId}`,
      };
    },
  };

  const handleSocket = (ws) => {
    const decoder = new FrameDecoder();
    let mode = 'init';
    let method = '';
    let pullCount = 0;
    return (_sock, raw) => {
      for (const msg of decoder.push(new Uint8Array(raw))) {
        if (mode === 'init') {
          if (msg.request?.kind === 'connect') {
            mode = 'anchor';
            ws.serverSendBinary(encodeFrame({ kind: 'connected', value: connected }));
          } else if (msg.request?.kind === 'call') {
            mode = 'await_open';
            ws.serverSendBinary(encodeFrame({ kind: 'accepted' }));
          }
        } else if (mode === 'await_open') {
          method = msg.method;
          mode = 'await_desc';
        } else if (mode === 'await_desc') {
          ws.serverSendBinary(encodeFrame({ kind: 'ready' }));
          if (method === 'list') {
            ws.serverSendBinary(
              encodeFrame({
                kind: 'finished',
                result: { Ok: { sessions: [{ id: 's1' }] } },
                cleanup: { Ok: null },
              }),
            );
          } else if (method === 'send') {
            mode = 'await_confirm';
            ws.serverSendBinary(encodeFrame({ kind: 'prepared', reference: { id: 'ref-1' } }));
          } else if (method === 'watch') {
            mode = 'subscribed';
            ws.serverSendBinary(encodeFrame({ kind: 'subscribed' }));
          }
        } else if (mode === 'await_confirm' && msg.kind === 'confirm') {
          ws.serverSendBinary(
            encodeFrame({
              kind: 'progress',
              value: { kind: 'message_prepared', messageId: 'm-1' },
            }),
          );
          ws.serverSendBinary(
            encodeFrame({
              kind: 'mutation',
              reply: {
                reference: { id: 'ref-1' },
                receipt: {
                  kind: 'recorded',
                  outcome: {
                    kind: 'returned',
                    result: { kind: 'success', value: { kind: 'started', runId: 'r-1' } },
                  },
                  cleanup: { kind: 'confirmed' },
                },
              },
              cleanup: { Ok: null },
            }),
          );
        } else if (mode === 'subscribed' && msg.kind === 'pull') {
          pullCount += 1;
          if (pullCount <= 2) {
            ws.serverSendBinary(encodeFrame({ kind: 'item', value: { seq: pullCount } }));
          } else {
            ws.serverSendBinary(
              encodeFrame({ kind: 'finished', result: { Ok: null }, cleanup: { Ok: null } }),
            );
          }
        }
      }
    };
  };

  let disconnectedError = null;
  const client = await MakaWebRpcClient.connect(tickets, 'root-1', {
    origin: 'https://maka.example.test',
    createWebSocket: (url) => {
      let handler;
      const ws = new MockWebSocket(url, (s, d) => handler(s, d));
      handler = handleSocket(ws);
      sockets.push(ws);
      return ws;
    },
    onDisconnect: (err) => {
      disconnectedError = err;
    },
  });

  assert.equal(client.hasEndpoint('agent'), true);
  assert.equal(client.hasEndpoint('unknown'), false);

  const listResult = await client.query('agent', 'list', { filter: 'all' });
  assert.deepEqual(listResult, { sessions: [{ id: 's1' }] });

  const progressSeen = [];
  const mutResult = await client.mutate('agent', 'send', { message: 'hi' }, (p) =>
    progressSeen.push(p),
  );
  assert.deepEqual(progressSeen, [{ kind: 'message_prepared', messageId: 'm-1' }]);
  assert.deepEqual(mutResult, { kind: 'started', runId: 'r-1' });

  const items = [];
  await new Promise((resolve, reject) => {
    client.subscribe(
      'agent',
      'watch',
      { sessionId: 's1' },
      (item) => {
        items.push(item);
        if (items.length === 2) resolve();
      },
      reject,
    );
  });
  assert.deepEqual(items, [{ seq: 1 }, { seq: 2 }]);

  // Simulate server pushing host_revoked on anchor socket -> triggers immediate downgrade callback.
  sockets[0].serverSendText(
    JSON.stringify({ code: 'host_revoked', mirrorPath: '/api/v1/mirror/sessions?root_id=root-1' }),
  );
  assert.ok(disconnectedError instanceof HostOfflineError);
  assert.equal(disconnectedError.code, 'host_revoked');
  assert.equal(disconnectedError.mirrorPath, '/api/v1/mirror/sessions?root_id=root-1');
});

test('splitUtf8Chunks splits multibyte text strictly on UTF-8 boundaries within RESOURCE_CHUNK_LIMIT', () => {
  const repeated = '你🚀'.repeat(12000); // 7 bytes * 12000 = 84000 bytes > 64 KiB
  const bytes = new TextEncoder().encode(repeated);
  const chunks = splitUtf8Chunks(bytes, RESOURCE_CHUNK_LIMIT);
  assert.ok(chunks.length >= 2);
  let rebuilt = '';
  const strictDecoder = new TextDecoder('utf-8', { fatal: true });
  for (const chunk of chunks) {
    assert.ok(chunk.byteLength > 0 && chunk.byteLength <= RESOURCE_CHUNK_LIMIT);
    rebuilt += strictDecoder.decode(chunk);
  }
  assert.equal(rebuilt, repeated);
});

test('client.close() rejects in-flight query immediately and closes late tickets opened mid-close', async () => {
  const connected = {
    version: 1,
    epoch: '11111111-1111-4111-8111-111111111111',
    session: '22222222-2222-4222-8222-222222222222',
    source: { state_domain: 'local', deployment: 'dep-1' },
    consumers: { agent: 'consumer-agent' },
    catalogue: {
      endpoints: { agent: { registration_epoch: '33333333-3333-4333-8333-333333333333' } },
    },
  };
  let releaseTicket;
  let ticketCall = 0;
  const openedSockets = [];
  const tickets = {
    requestWebTicket() {
      ticketCall += 1;
      if (ticketCall === 3) {
        return new Promise((resolve) => {
          releaseTicket = () =>
            resolve({
              status: 'ready',
              ticket: 't-late',
              expiresInSecs: 60,
              websocketPath: '/api/v1/web/ws?ticket=t-late',
            });
        });
      }
      return Promise.resolve({
        status: 'ready',
        ticket: `t-${ticketCall}`,
        expiresInSecs: 60,
        websocketPath: `/api/v1/web/ws?ticket=t-${ticketCall}`,
      });
    },
  };
  const client = await MakaWebRpcClient.connect(tickets, 'root-1', {
    origin: 'https://maka.example.test',
    createWebSocket: (url) => {
      const dec = new FrameDecoder();
      const ws = new MockWebSocket(url, (_sock, raw) => {
        for (const msg of dec.push(new Uint8Array(raw))) {
          if (msg.request?.kind === 'connect') {
            ws.serverSendBinary(encodeFrame({ kind: 'connected', value: connected }));
          } else if (msg.request?.kind === 'call') {
            ws.serverSendBinary(encodeFrame({ kind: 'accepted' }));
          } else if (msg && typeof msg === 'object' && !('method' in msg)) {
            ws.serverSendBinary(encodeFrame({ kind: 'ready' }));
            // Deliberately hang without sending finished reply.
          }
        }
      });
      openedSockets.push(ws);
      return ws;
    },
  });

  const hangingQuery = client.query('agent', 'list', {});
  const lateQuery = client.query('agent', 'list', {});
  await new Promise((r) => setTimeout(r, 15));

  client.close();
  releaseTicket();

  await assert.rejects(hangingQuery, HostOfflineError);
  await assert.rejects(lateQuery, HostOfflineError);
  // Late socket opened after close must be closed immediately.
  assert.equal(openedSockets.at(-1)?.closed, true);
});

test('mutate throws MutationUnsettledError with prepared reference if socket drops after confirm', async () => {
  const connected = {
    version: 1,
    epoch: '11111111-1111-4111-8111-111111111111',
    session: '22222222-2222-4222-8222-222222222222',
    source: { state_domain: 'local', deployment: 'dep-1' },
    consumers: { agent: 'consumer-agent' },
    catalogue: {
      endpoints: { agent: { registration_epoch: '33333333-3333-4333-8333-333333333333' } },
    },
  };
  const tickets = {
    async requestWebTicket() {
      return {
        status: 'ready',
        ticket: 't-1',
        expiresInSecs: 60,
        websocketPath: '/api/v1/web/ws?ticket=t-1',
      };
    },
  };
  const ref = { operationId: 'op-999', hostEpoch: 'ep-1' };
  const client = await MakaWebRpcClient.connect(tickets, 'root-1', {
    origin: 'https://maka.example.test',
    createWebSocket: (url) => {
      const dec = new FrameDecoder();
      let step = 0;
      const ws = new MockWebSocket(url, (_sock, raw) => {
        for (const msg of dec.push(new Uint8Array(raw))) {
          if (msg.request?.kind === 'connect') {
            ws.serverSendBinary(encodeFrame({ kind: 'connected', value: connected }));
          } else if (msg.request?.kind === 'call') {
            ws.serverSendBinary(encodeFrame({ kind: 'accepted' }));
          } else if (step === 0 && msg.method === 'send') {
            step = 1;
          } else if (step === 1) {
            step = 2;
            ws.serverSendBinary(encodeFrame({ kind: 'ready' }));
            ws.serverSendBinary(encodeFrame({ kind: 'prepared', reference: ref }));
          } else if (msg.kind === 'confirm') {
            // Drop socket after confirm before receipt arrives.
            ws.close();
          }
        }
      });
      return ws;
    },
  });

  await assert.rejects(
    () => client.mutate('agent', 'send', { message: 'once' }),
    (err) => {
      assert.ok(err instanceof MutationUnsettledError);
      assert.deepEqual(err.reference, ref);
      return true;
    },
  );
});

test('MakaWebRpcClient.connect throws HostOfflineError immediately when ticket reports host_offline', async () => {
  await assert.rejects(
    () =>
      MakaWebRpcClient.connect(
        {
          async requestWebTicket() {
            return { status: 'host_offline', mirrorPath: '/api/v1/mirror/sessions?root_id=aaa' };
          },
        },
        'aaa',
      ),
    (err) => err instanceof HostOfflineError && err.code === 'host_offline',
  );
});
