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
import { MakaServerApi, NetworkError } from '../../web-nsh/src/lib/api.ts';
import {
  directoryAfterDisconnect,
  encodeFrame,
  HostBindingRetiredError,
  HostEndpointUnavailableError,
  HostMutationRejectedError,
  HostOfflineError,
  MakaWebRpcClient,
  requireUpdateHost,
} from '../../web-nsh/src/lib/webRpc.ts';

const textDecoder = new TextDecoder();

class FakeWebSocket {
  binaryType = '';
  readyState = 1;
  listeners = new Map();

  constructor(handler) {
    this.handler = handler;
  }

  addEventListener(type, listener) {
    const listeners = this.listeners.get(type) ?? [];
    listeners.push(listener);
    this.listeners.set(type, listeners);
  }

  removeEventListener(type, listener) {
    const listeners = this.listeners.get(type) ?? [];
    this.listeners.set(
      type,
      listeners.filter((entry) => entry !== listener),
    );
  }

  send(data) {
    const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
    if (bytes.byteLength < 4) return;
    const length = new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0, false);
    if (bytes.byteLength < 4 + length) return;
    const frame = JSON.parse(textDecoder.decode(bytes.subarray(4, 4 + length)));
    this.handler(frame, this);
  }

  emit(frame) {
    const encoded = encodeFrame(frame);
    const data = encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength);
    for (const listener of this.listeners.get('message') ?? []) listener({ data });
  }

  close() {
    this.readyState = 3;
  }
}

function readyTicket() {
  return {
    status: 'ready',
    ticket: 't',
    expiresInSecs: 60,
    websocketPath: `/api/v1/web/ws?ticket=${'a'.repeat(64)}`,
  };
}

function rpcTransport({
  callReady = 'ready',
  subscriptionOpen = { kind: 'subscribed' },
  subscriptionReply = { kind: 'binding_retired' },
  endpoints = { agent: { registration_epoch: 'registration-1' } },
} = {}) {
  const sockets = [];
  const webSocket = () =>
    new FakeWebSocket((frame, socket) => {
      if (frame.request?.kind === 'connect') {
        socket.emit({
          kind: 'connected',
          value: {
            version: 1,
            epoch: 'epoch-1',
            session: 'session-1',
            source: {},
            consumers: { agent: {} },
            catalogue: { endpoints },
          },
        });
        return;
      }
      if (frame.request?.kind === 'call') {
        socket.emit({ kind: 'accepted' });
        return;
      }
      if (frame.endpoint && frame.method) {
        socket.emit(callReady === 'ready' ? { kind: 'ready' } : { ...callReady });
        socket.openedMethod = frame.method;
        return;
      }
      if (frame.kind === 'pull') {
        socket.emit({ ...subscriptionReply });
        return;
      }
      if (socket.openedMethod === 'catalog' && !socket.subscribed) {
        socket.subscribed = true;
        socket.emit({ ...subscriptionOpen });
      }
    });
  return {
    createWebSocket: () => {
      const socket = webSocket();
      sockets.push(socket);
      return socket;
    },
    sockets,
  };
}

test('a waiting Host can reconnect after going offline but not after revocation between status polls', () => {
  const host = { rootId: 'a', peerId: 'one', joinedAtMs: 1, revokedAtMs: null };
  const other = { ...host, rootId: 'b', peerId: 'two' };
  const directory = { hosts: [host, other] };
  requireUpdateHost(directory, host);
  const offline = directoryAfterDisconnect(
    directory,
    host,
    new HostOfflineError('host_offline', 'offline'),
  );
  requireUpdateHost(offline, host);
  const revoked = new HostOfflineError('host_revoked', 'revoked');
  const next = directoryAfterDisconnect(offline, host, revoked);
  assert.throws(() => requireUpdateHost(next, host), { code: 'host_revoked' });
  requireUpdateHost(next, other);
  const replacement = { ...host, joinedAtMs: 2 };
  requireUpdateHost(directoryAfterDisconnect({ hosts: [replacement] }, host, revoked), replacement);
});

test('a fetch failure requesting a Web ticket becomes an offline disconnect with its cause', async () => {
  const failure = new TypeError('Failed to fetch');
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    throw failure;
  };
  try {
    const api = new MakaServerApi('token');
    await assert.rejects(api.requestWebTicket('root-a'), (error) => {
      assert.ok(error instanceof NetworkError);
      assert.equal(error.cause, failure);
      return true;
    });
    await assert.rejects(
      MakaWebRpcClient.connect(api, 'root-a', { origin: 'http://127.0.0.1:3341' }),
      (error) => {
        assert.ok(error instanceof HostOfflineError);
        assert.equal(error.code, 'disconnected');
        assert.equal(error.message, 'Failed to fetch');
        assert.equal(error.cause instanceof NetworkError, true);
        assert.equal(error.cause.cause, failure);
        return true;
      },
    );
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('a non-network TypeError from the ticket requester propagates unchanged', async () => {
  const failure = new TypeError('unexpected ticket shape');
  const tickets = {
    requestWebTicket: async () => {
      throw failure;
    },
  };
  await assert.rejects(
    MakaWebRpcClient.connect(tickets, 'root-a', { origin: 'http://127.0.0.1:3341' }),
    (error) => error === failure,
  );
});

test('a ticket response body network failure also becomes an offline disconnect', async () => {
  const failure = new TypeError('terminated');
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async () => ({
    ok: true,
    status: 200,
    json: async () => {
      throw failure;
    },
  });
  try {
    const api = new MakaServerApi('token');
    await assert.rejects(api.requestWebTicket('root-a'), (error) => {
      assert.ok(error instanceof NetworkError);
      assert.equal(error.cause, failure);
      return true;
    });
    await assert.rejects(
      MakaWebRpcClient.connect(api, 'root-a', { origin: 'http://127.0.0.1:3341' }),
      (error) =>
        error instanceof HostOfflineError &&
        error.code === 'disconnected' &&
        error.message === 'terminated' &&
        error.cause instanceof NetworkError,
    );
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('a temporary HTTP ticket failure keeps its status for the reconnect policy', async () => {
  const unavailable = Object.assign(new Error('503 Service Unavailable'), { status: 503 });
  const tickets = {
    requestWebTicket: async () => {
      throw unavailable;
    },
  };
  await assert.rejects(
    MakaWebRpcClient.connect(tickets, 'root-a', { origin: 'http://127.0.0.1:3341' }),
    (error) => error === unavailable,
  );
});

test('a retired binding on the initial subscription reply invalidates the Web RPC client', async () => {
  const transport = rpcTransport({
    subscriptionOpen: {
      kind: 'binding_retired',
      reason: 'original Host registration is no longer available',
    },
  });
  const retired = [];
  const client = await MakaWebRpcClient.connect(
    { requestWebTicket: async () => readyTicket() },
    'root-a',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: transport.createWebSocket,
      onInvalidate: (error) => retired.push(error),
    },
  );
  await assert.rejects(
    client.openSubscription('agent', 'catalog', {}),
    (error) => error instanceof HostBindingRetiredError && error.code === 'binding_retired',
  );
  assert.equal(retired.length, 1);
});

test('an unavailable Host endpoint invalidates the Web RPC client so retry reconnects', async () => {
  const transport = rpcTransport({ endpoints: {} });
  const invalidated = [];
  const client = await MakaWebRpcClient.connect(
    { requestWebTicket: async () => readyTicket() },
    'root-a',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: transport.createWebSocket,
      onInvalidate: (error) => invalidated.push(error),
    },
  );
  await assert.rejects(
    client.query('agent', 'list', {}),
    (error) =>
      error instanceof HostEndpointUnavailableError &&
      error.code === 'endpoint_unavailable' &&
      error.message === 'Host endpoint "agent" is unavailable.',
  );
  assert.equal(invalidated.length, 1);
  await assert.rejects(
    client.query('agent', 'list', {}),
    (error) => error instanceof HostOfflineError && error.code === 'disconnected',
  );
});

test('a retired Host binding invalidates the Web RPC client and fails as retryable', async () => {
  const transport = rpcTransport();
  const retired = [];
  const client = await MakaWebRpcClient.connect(
    { requestWebTicket: async () => readyTicket() },
    'root-a',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: transport.createWebSocket,
      onInvalidate: (error) => retired.push(error),
    },
  );
  const subscription = await client.openSubscription('agent', 'catalog', {});
  await assert.rejects(
    subscription.next(),
    (error) =>
      error instanceof HostBindingRetiredError &&
      error.code === 'binding_retired' &&
      error.message === 'original Host registration is no longer available',
  );
  assert.equal(retired.length, 1);
  assert.ok(retired[0] instanceof HostBindingRetiredError);
  await assert.rejects(
    client.query('agent', 'list', {}),
    (error) => error instanceof HostOfflineError && error.code === 'disconnected',
  );
});

test('a retired binding still reports an unexecuted mutation as rejected and invalidates once', async () => {
  const transport = rpcTransport({
    callReady: {
      kind: 'binding_retired',
      reason: 'original Host registration is no longer available',
    },
  });
  const retired = [];
  const client = await MakaWebRpcClient.connect(
    { requestWebTicket: async () => readyTicket() },
    'root-a',
    {
      origin: 'http://127.0.0.1:3341',
      createWebSocket: transport.createWebSocket,
      onInvalidate: (error) => retired.push(error),
    },
  );
  await assert.rejects(
    client.mutate('agent', 'send', {}),
    (error) =>
      error instanceof HostMutationRejectedError &&
      error.message === 'original Host registration is no longer available',
  );
  assert.equal(retired.length, 1);
});
