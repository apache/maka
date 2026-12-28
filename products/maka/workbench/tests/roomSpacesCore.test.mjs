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
  CHAT_PACKAGE,
  CHAT_SPACE_ID,
  buildInitialRoomLayout,
  createRoomMediaDispatcher,
  createRoomSpaceViewEvents,
  decodeBase64Bytes,
  defaultChatLayout,
  encodeBase64Bytes,
  flattenInstalledRoomSpaces,
  hasChatSpace,
  installCommunityRoomPlugin,
  isChatPrimary,
  isLocalSpaceMessage,
  isRoomModelShareRequest,
  mountSpaceInLayout,
  planRoomMessageReveal,
  shouldClearRoomAtEndForJump,
  switchPrimarySpace,
  toggleCompanionChatInLayout,
  unmountSpaceFromLayout,
} from '../app/roomSpacesCore.ts';

test('poker → arena → poker only accepts events and send failures from the mounted view', async () => {
  let token = 'poker-1';
  const sent = [];
  const delivered = [];
  const errors = [];
  const ready = [];
  const pending = Promise.withResolvers();
  const mount = () =>
    createRoomSpaceViewEvents(token, {
      currentToken: () => token,
      send(input) {
        sent.push(input);
        return input.token === 'poker-1' ? pending.promise : Promise.resolve();
      },
      deliverMessage: (message) => delivered.push(message),
      setReady: (value) => ready.push(value),
      onError(message) {
        errors.push(message);
        token = null;
      },
    });

  const poker = mount();
  poker.onMessage({ type: 'action', requestId: 'bet' });
  token = null;
  poker.onMessage({ type: 'ready' });
  token = 'arena';
  const arena = mount();
  poker.onError('cancelled');
  arena.onReady();
  token = 'poker-2';
  const current = mount();
  for (const stale of [poker, arena]) {
    stale.onLoadStart();
    stale.onReady();
    stale.onMessage({ type: 'action', requestId: 'late' });
    stale.onBinary(new Uint8Array([42]));
    stale.onError('old navigation');
  }
  pending.reject(new Error('old send'));
  await Promise.resolve();
  current.onLoadStart();
  current.onReady();
  current.onBinary(new Uint8Array([1, 2]));
  assert.deepEqual(ready, [true, false, true]);
  assert.deepEqual(sent, [
    { kind: 'message', token: 'poker-1', payload: { type: 'action', requestId: 'bet' } },
    { kind: 'message', token: 'arena', payload: { type: 'ready' } },
    { kind: 'message', token: 'poker-2', payload: { type: 'ready' } },
    { kind: 'binary', token: 'poker-2', data: 'AQI=' },
  ]);
  current.onError('page failed');
  assert.deepEqual(errors, ['page failed']);
  assert.deepEqual(delivered, []);
});

test('a reliable send failure reaches the current guest and ends its session', async () => {
  const events = [];
  const view = createRoomSpaceViewEvents('arena', {
    currentToken: () => 'arena',
    send: async () => {
      throw new Error('connection closed');
    },
    deliverMessage: (message) => events.push(message),
    onError: (message) => events.push(message),
  });
  view.onMessage({ type: 'action', requestId: 'move' });
  await Promise.resolve();
  assert.deepEqual(events, [
    { type: 'action_result', requestId: 'move', ok: false, error: 'connection closed' },
    'connection closed',
  ]);
});

test('only the parent can authorize media capture and select the shared microphone', async () => {
  const dispatchRoomMedia = createRoomMediaDispatcher();
  const calls = [];
  const send = async (command) => {
    if (command.op === 'listMicrophones') return [{ id: 'desk', name: 'Desk microphone' }];
    calls.push(command);
  };
  const prompts = [];
  const deny = async ({ kind }) => {
    prompts.push(kind);
    return null;
  };
  for (const command of [
    { op: 'publishTrack', kind: 'audio', approved: true },
    { op: 'publishTrack', kind: 'video', approved: true },
  ]) {
    await assert.rejects(dispatchRoomMedia(command, send, deny), /denied/);
  }
  assert.deepEqual(prompts, ['audio', 'video']);
  assert.deepEqual(calls, []);
  await dispatchRoomMedia(
    { op: 'publishTrack', kind: 'audio', deviceId: 'guest-choice' },
    send,
    async ({ devices }) => devices[0].id,
  );
  assert.deepEqual(calls, [{ op: 'publishTrack', kind: 'audio', deviceId: 'desk' }]);
});

test('publication approvals are FIFO while mute and unmute bypass the prompt', async () => {
  const dispatch = createRoomMediaDispatcher();
  const mic = Promise.withResolvers();
  const camera = Promise.withResolvers();
  const prompts = [];
  const calls = [];
  const send = async (command) => {
    if (command.op === 'listMicrophones') return [];
    calls.push(command);
  };
  const confirm = ({ kind }) => {
    prompts.push(kind);
    return kind === 'audio' ? mic.promise : camera.promise;
  };
  const audio = dispatch({ op: 'publishTrack', kind: 'audio' }, send, confirm);
  const video = dispatch({ op: 'publishTrack', kind: 'video' }, send, confirm);
  for (const muted of [true, false]) {
    await dispatch({ op: 'setTrackMuted', trackId: 'live', muted }, send, confirm);
  }
  assert.deepEqual(prompts, ['audio']);
  assert.deepEqual(calls, [
    { op: 'setTrackMuted', trackId: 'live', muted: true },
    { op: 'setTrackMuted', trackId: 'live', muted: false },
  ]);
  mic.resolve(null);
  await assert.rejects(audio, /denied/);
  assert.deepEqual(prompts, ['audio', 'video']);
  camera.resolve('');
  await video;
  assert.deepEqual(calls.slice(2), [{ op: 'publishTrack', kind: 'video' }]);
});

const pokerOption = {
  packageId: 'm4n5ter.room-poker',
  packageRevision: 'sha256:0123456789abcdef',
  version: '0.1.0',
  spaceId: 'poker',
  displayName: "Texas Hold'em",
  description: 'No-limit Texas Holdem',
  defaultCompanionSpaces: [CHAT_PACKAGE],
  capabilities: ['reliable', 'datagram'],
};

test('buildInitialRoomLayout builds default chat or plugin space with optional companion chat', () => {
  const chatOnly = buildInitialRoomLayout(null, true);
  assert.equal(isChatPrimary(chatOnly), true);
  assert.equal(chatOnly.spaces.length, 1);

  const pokerWithChat = buildInitialRoomLayout(pokerOption, true);
  assert.equal(pokerWithChat.primary, 'poker');
  assert.equal(isChatPrimary(pokerWithChat), false);
  assert.equal(hasChatSpace(pokerWithChat), true);
  assert.deepEqual(
    pokerWithChat.spaces.map((s) => s.id),
    ['poker', CHAT_SPACE_ID],
  );

  const pokerSolo = buildInitialRoomLayout(pokerOption, false);
  assert.equal(pokerSolo.primary, 'poker');
  assert.equal(hasChatSpace(pokerSolo), false);
  assert.equal(pokerSolo.spaces.length, 1);
});

test('mount, switch, toggle companion chat, and unmount preserve valid room layouts', () => {
  let layout = defaultChatLayout();
  layout = mountSpaceInLayout(layout, pokerOption, true);
  assert.equal(layout.primary, 'poker');
  assert.equal(layout.spaces.length, 2);

  // Mounting the same plugin again reuses existing instance instead of duplicating
  const remounted = mountSpaceInLayout(layout, pokerOption, true);
  assert.equal(remounted.spaces.length, 2);

  // Switch primary back to chat
  layout = switchPrimarySpace(layout, CHAT_SPACE_ID);
  assert.equal(isChatPrimary(layout), true);

  // Unmount poker leaves chat intact
  layout = unmountSpaceFromLayout(layout, 'poker');
  assert.equal(layout.spaces.length, 1);
  assert.equal(layout.primary, CHAT_SPACE_ID);

  // Never unmount the last remaining space
  const untouched = unmountSpaceFromLayout(layout, CHAT_SPACE_ID);
  assert.equal(untouched.spaces.length, 1);

  // Companion chat toggle on solo plugin space
  let solo = buildInitialRoomLayout(pokerOption, false);
  assert.equal(hasChatSpace(solo), false);
  solo = toggleCompanionChatInLayout(solo, true);
  assert.equal(hasChatSpace(solo), true);
  solo = toggleCompanionChatInLayout(solo, false);
  assert.equal(hasChatSpace(solo), false);
});

test('room spaces prefer valid SemVer, then the last installed build of that version', () => {
  const pkg = (version, revision) => ({
    package: { id: 'community.poker', revision },
    version,
    spaces: [{ id: 'poker' }],
  });
  const dev = pkg('dev', 'dev-build');
  const old = pkg('0.9.0', 'old');
  const released = pkg('1.0.0', 'fff');
  const rebuilt = pkg('1.0.0', 'aaa');
  const revisions = (...packages) =>
    flattenInstalledRoomSpaces({ packages }).map((space) => space.packageRevision);

  assert.deepEqual(revisions(old, released), ['fff']);
  assert.deepEqual(revisions(dev, released), ['fff']);
  assert.deepEqual(revisions(released, dev, old), ['fff']);
  assert.deepEqual(revisions(released, rebuilt), ['aaa']);
  assert.deepEqual(revisions(dev, pkg(null, 'unversioned')), ['unversioned']);
});

test('flattenInstalledRoomSpaces extracts safe metadata without hostEntry', () => {
  const flattened = flattenInstalledRoomSpaces({
    source: {
      stateDomain: 'root-1',
      deployment: '00000000-0000-0000-0000-000000000001',
      revision: 3,
    },
    packages: [
      {
        package: { id: 'm4n5ter.room-poker', revision: 'sha256:abc' },
        version: '0.1.0',
        presentation: { displayName: 'Poker Pack', description: 'Table games', localizations: {} },
        spaces: [
          {
            id: 'poker',
            displayName: "Texas Hold'em",
            description: 'Multiplayer poker',
            defaultCompanionSpaces: [CHAT_PACKAGE],
            capabilities: ['reliable', 'datagram'],
          },
        ],
      },
    ],
  });
  assert.equal(flattened.length, 1);
  assert.equal(flattened[0].packageId, 'm4n5ter.room-poker');
  assert.equal(flattened[0].spaceId, 'poker');
  assert.deepEqual(flattened[0].capabilities, ['reliable', 'datagram']);
  assert.equal('hostEntry' in flattened[0], false);
});

test('base64 binary helpers round-trip arbitrary non-UTF8 bytes cleanly', () => {
  const raw = new Uint8Array([0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff, 0x42, 0x13, 0x37]);
  const encoded = encodeBase64Bytes(raw);
  const decoded = decodeBase64Bytes(encoded);
  assert.deepEqual(Array.from(decoded), Array.from(raw));
  assert.deepEqual(Array.from(decodeBase64Bytes('')), []);
});

const { dispatchRoomModelShare } = await import('../app/roomModelShare.ts');
const { createSpaceClient } = await import('../../../../packages/plugin-sdk/src/space.ts');

function roomClient(host) {
  let receive;
  return createSpaceClient({
    onMessage(fn) {
      receive = fn;
    },
    onBinary() {},
    async postMessage(message) {
      assert.equal(isRoomModelShareRequest(message), true);
      const reply = await dispatchRoomModelShare(host, message, () => 'room');
      assert.equal(isLocalSpaceMessage(reply), true);
      assert.doesNotMatch(JSON.stringify(reply), /private-key|private-ticket/);
      receive(reply);
    },
  });
}

function recordedOutcome(outcome) {
  return { reply: { receipt: { kind: 'recorded', outcome } } };
}

function recorded(value) {
  return recordedOutcome({ kind: 'returned', result: { kind: 'success', value } });
}

test('installing a community room plugin refreshes the committed package and returns its spaces', async () => {
  const calls = [];
  const installed = await installCommunityRoomPlugin(
    {
      query: () => ({ source: { reference: { revision: 7 } } }),
      settingsMutation(endpoint, method, input) {
        calls.push([endpoint, method, input]);
        return recorded({
          status: 'committed',
          value: {
            package: { id: 'm4n5ter.room-poker' },
            entries: { roomSpaces: [{ id: 'poker' }, { id: 'lobby' }] },
          },
        });
      },
      refresh: () => calls.push('refresh'),
    },
    'm4n5ter/room-poker',
  );
  assert.deepEqual(installed, { packageId: 'm4n5ter.room-poker', spaces: ['poker', 'lobby'] });
  assert.deepEqual(calls, [
    [
      'management',
      'installUrl',
      {
        expectedRevision: 7,
        url: 'https://github.com/m4n5ter/room-poker/releases/latest/download/plugin.maka-plugin',
      },
    ],
    'refresh',
  ]);
});

test('room plugin installation reports management and operation failures without refreshing', async () => {
  const failure = { kind: 'failure', diagnostic: 'Host stopped' };
  for (const [attempt, message] of [
    [
      recorded({ status: 'rejected', reason: 'download_failed', diagnostic: 'HTTP 404' }),
      'HTTP 404',
    ],
    [recorded({ status: 'rejected', reason: 'invalid_bundle' }), 'invalid_bundle'],
    [
      recorded({ status: 'conflict', currentRevision: 8 }),
      'Plugin configuration changed (current revision 8). Refresh and try again.',
    ],
    [recordedOutcome({ kind: 'returned', result: failure }), 'Host stopped'],
    [recordedOutcome({ kind: 'unknown', diagnostic: 'Lost contact' }), 'Lost contact'],
    [
      { reply: { receipt: { kind: 'unavailable', diagnostic: 'Journal offline' } } },
      'Journal offline',
    ],
  ]) {
    await assert.rejects(
      installCommunityRoomPlugin(
        {
          query: () => ({ source: { reference: { revision: 7 } } }),
          settingsMutation: () => attempt,
          refresh: () => assert.fail('unexpected refresh'),
        },
        'm4n5ter/room-poker',
      ),
      { message },
    );
  }
});

test('room prize uses Settings progress, increases 50M to 100M, redeems privately and revokes', async () => {
  const calls = [];
  const ticket = 'maka://model/prize';
  const models = [{ connectionId: 'local', modelId: 'fast' }];
  const share = {
    shareId: 'p',
    status: 'pending',
    note: 'Prize',
    tokenLimit: 50_000_000,
    tokensUsed: 0,
    grantExpiresAtMs: 2_000_000_000_000,
    apiKey: 'private-key',
  };
  const source = {
    sourceId: 'src',
    shareId: 'p',
    state: 'active',
    connectionStatus: 'online',
    note: 'Prize',
    providerName: 'Alice',
    tokenLimit: 100_000_000,
    tokensUsed: 0,
    expiresAtMs: 2_000_000_000_000,
    credential: 'private-key',
  };
  const owner = roomClient({
    beginSetting(endpoint, method, input, attachment) {
      calls.push([endpoint, method, input, attachment]);
      const events = [
        {
          kind: 'progress',
          value: { shareId: 'p', uri: ticket, inviteExpiresAtMs: 99, directOnly: false },
        },
        { kind: 'finished', cleanupError: null, ...recorded(share) },
      ];
      return { next: () => events.shift() };
    },
    settingsMutation(endpoint, method, input) {
      calls.push([endpoint, method, input]);
      if (method === 'revokeModelShare') return recorded({ revoked: true, secret: 'private-key' });
      Object.assign(share, input);
      return recorded(share);
    },
    query(endpoint, method, input) {
      calls.push([endpoint, method, input]);
      return { shares: [{ ...share, uri: 'private-ticket' }], sources: [] };
    },
  });
  const winner = roomClient({
    settingsMutation(endpoint, method, input, attachment) {
      calls.push([endpoint, method, input, attachment]);
      Object.assign(share, { status: 'active', tokensUsed: 123 });
      return recorded({ ...source, tokenLimit: share.tokenLimit, connectionStatus: 'connecting' });
    },
    query() {
      return { shares: [], sources: [{ ...source, tokensUsed: 123 }] };
    },
  });
  const expiresAtMs = 2_000_000_000_000;
  const prize = await owner.modelShare.createInvite({
    label: 'Prize',
    models,
    tokenLimit: 50_000_000,
    expiresAtMs,
  });
  const initial = {
    shareId: 'p',
    label: 'Prize',
    status: 'pending',
    tokenLimit: 50_000_000,
    tokensUsed: 0,
    expiresAtMs,
  };
  assert.deepEqual(prize, { ...initial, inviteToken: ticket });
  const raised = await owner.modelShare.updateShareLimit({
    shareId: prize.shareId,
    tokenLimit: 100_000_000,
  });
  assert.deepEqual(raised, { ...initial, tokenLimit: 100_000_000 });
  const accepted = await winner.modelShare.acceptInvite({ inviteToken: prize.inviteToken });
  assert.deepEqual(accepted, {
    ...raised,
    status: 'active',
    sourceId: 'src',
    providerName: 'Alice',
    connectionStatus: 'connecting',
  });
  assert.deepEqual(await owner.modelShare.listShares(), {
    shares: [{ ...raised, status: 'active', tokensUsed: 123 }],
    sources: [],
  });
  assert.deepEqual(await winner.modelShare.listShares(), {
    shares: [],
    sources: [{ ...accepted, connectionStatus: 'online', tokensUsed: 123 }],
  });
  const cleared = await owner.modelShare.updateShareLimit({
    shareId: 'p',
    tokenLimit: null,
    expiresAtMs: null,
  });
  assert.deepEqual(cleared, {
    ...initial,
    status: 'active',
    tokensUsed: 123,
    tokenLimit: null,
    expiresAtMs: null,
  });
  assert.deepEqual(await owner.modelShare.revokeShare({ shareId: 'p' }), { revoked: true });
  assert.deepEqual(calls, [
    [
      'settings',
      'createModelShareInvite',
      {
        scope: { models: { mode: 'selected', models }, externalAgents: { mode: 'none' } },
        note: 'Prize',
        tokenLimit: 50_000_000,
        grantExpiresAtMs: expiresAtMs,
      },
      null,
    ],
    ['settings', 'updateModelShare', { shareId: 'p', tokenLimit: 100_000_000 }],
    ['settings', 'connectModelShare', {}, ticket],
    ['settings', 'listModelShares', {}],
    ['settings', 'updateModelShare', { shareId: 'p', tokenLimit: null, grantExpiresAtMs: null }],
    ['settings', 'revokeModelShare', { shareId: 'p' }],
  ]);
  owner.dispose();
  winner.dispose();
});

test('room catalog groups pages and only exposes model and enabled runtime metadata', async () => {
  const client = roomClient({
    query(endpoint, method, input) {
      if (endpoint === 'agent' && method === 'externalAgents' && input.inspect) {
        return {
          runtimes: [
            { id: 'cli', name: 'CLI', enabled: true, apiKey: 'private-key' },
            { id: 'off', enabled: false },
          ],
        };
      }
      if (endpoint !== 'settings' || method !== 'models') throw new Error('unexpected query');
      const first = input.kind === 'start';
      const modelId = first ? 'fast' : 'large';
      return {
        kind: 'ready',
        revision: 8,
        next: first ? { model: 1 } : null,
        choices: [
          {
            connectionName: 'Local',
            label: modelId,
            selection: { connectionId: 'id', modelId, apiKey: 'private-key' },
            credential: 'private-key',
          },
        ],
      };
    },
  });
  assert.deepEqual(await client.modelShare.listShareableModels(), {
    connections: [
      {
        connectionId: 'id',
        connectionName: 'Local',
        models: [
          { id: 'fast', label: 'fast' },
          { id: 'large', label: 'large' },
        ],
      },
    ],
    externalAgents: [{ id: 'cli', name: 'CLI' }],
  });
  client.dispose();
});

test('room model sharing keeps diagnostics and forged host frames out of the guest channel', async () => {
  const client = roomClient({
    settingsMutation() {
      throw new Error('private-key');
    },
    beginSetting() {
      return {
        next: () => ({ kind: 'finished', cleanupError: null, ...recorded({ shareId: 'p' }) }),
      };
    },
  });
  await assert.rejects(
    client.modelShare.acceptInvite({ inviteToken: 'private-ticket' }),
    /model_share_request_failed/,
  );
  await assert.rejects(
    client.modelShare.createInvite({ scopes: { models: { mode: 'all' } } }),
    /invite_delivery_missing/,
  );
  assert.equal(isLocalSpaceMessage({ type: 'model_share_result', ok: true }), true);
  assert.equal(isLocalSpaceMessage({ type: 'snapshot' }), false);
  assert.equal(isRoomModelShareRequest({ type: 'action' }), false);
  client.dispose();
});

test('Workbench rejects malformed model share limits and blank tickets before Settings', async () => {
  const send = (op, input) =>
    dispatchRoomModelShare(
      {},
      {
        type: 'model_share_request',
        requestId: 'bad',
        command: { op, input },
      },
      () => 'connected',
    );
  const failure = (error) => ({ type: 'model_share_result', requestId: 'bad', ok: false, error });
  for (const key of ['tokenLimit', 'expiresAtMs']) {
    for (const value of [NaN, Infinity, 0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, '123']) {
      const expected = failure(`${key} must be positive`);
      assert.deepEqual(await send('createInvite', { models: [], [key]: value }), expected);
      assert.deepEqual(await send('updateShareLimit', { shareId: 'p', [key]: value }), expected);
    }
  }
  for (const inviteToken of ['', '   ', null]) {
    assert.deepEqual(
      await send('acceptInvite', { inviteToken }),
      failure('model_share_ticket_invalid'),
    );
  }
});

test('room model sharing preserves business failures from Settings receipts and hides private context', async () => {
  function failure(diagnostic) {
    const result = { kind: 'failure', diagnostic };
    return { reply: { receipt: { kind: 'recorded', outcome: { kind: 'returned', result } } } };
  }
  const client = roomClient({
    settingsMutation(_endpoint, _method, _input, ticket) {
      return failure(ticket);
    },
    beginSetting(_endpoint, _method, input) {
      const error = input.note
        ? 'invalid pairing ticket field: note'
        : 'share scope must select at least one model or external agent';
      return { next: () => ({ kind: 'finished', cleanupError: null, ...failure(error) }) };
    },
  });
  for (const message of [
    'invalid pairing URI',
    'invalid Host pairing signature',
    'pairing ticket has expired',
    'share not found',
    'invalid share secret',
    'share has been revoked',
    'share has expired',
    'share already redeemed',
    'share already redeemed by another peer',
    'invite has expired',
    'model share source was revoked',
  ]) {
    await assert.rejects(client.modelShare.acceptInvite({ inviteToken: message }), { message });
  }
  await assert.rejects(
    client.modelShare.acceptInvite({ inviteToken: 'invalid pairing URI: private-ticket' }),
    { message: 'model_share_request_failed' },
  );
  await assert.rejects(client.modelShare.createInvite({ models: [] }), {
    message: 'share scope must select at least one model or external agent',
  });
  await assert.rejects(
    client.modelShare.createInvite({ scopes: { models: { mode: 'all' } }, label: 'bad\nlabel' }),
    { message: 'invalid pairing ticket field: note' },
  );
  client.dispose();
});

test('disconnected and replaced rooms both settle requests without returning a stale invite', async () => {
  let token = null;
  const request = {
    type: 'model_share_request',
    requestId: 'original',
    command: { op: 'createInvite', input: { scopes: { models: { mode: 'all' } } } },
  };
  const expected = {
    type: 'model_share_result',
    requestId: 'original',
    ok: false,
    error: 'model_sharing_unavailable',
  };
  assert.deepEqual(await dispatchRoomModelShare({}, request, () => token), expected);
  token = 'first';
  const host = {
    beginSetting() {
      const events = [
        {
          kind: 'progress',
          value: { shareId: 'p', uri: 'private-ticket', inviteExpiresAtMs: 99, directOnly: false },
        },
        { kind: 'finished', cleanupError: null, ...recorded({ shareId: 'p' }) },
      ];
      return { next: () => events.shift() };
    },
  };
  const response = dispatchRoomModelShare(host, request, () => token);
  token = 'replacement';
  assert.deepEqual(await response, expected);
});

test('planRoomMessageReveal expands collapsed chat drawer or locally escapes plugin-only spaces', () => {
  const pluginWithChat = {
    primary: 'board',
    spaces: [
      { id: 'board', package: 'acme.board', entry: 'main', config: {}, authority: 'home' },
      { id: CHAT_SPACE_ID, package: CHAT_PACKAGE, entry: 'main', config: {}, authority: 'home' },
    ],
    bindings: [],
  };
  const pluginOnly = {
    primary: 'board',
    spaces: [{ id: 'board', package: 'acme.board', entry: 'main', config: {}, authority: 'home' }],
    bindings: [],
  };

  // Plugin space active with collapsed chat drawer -> open drawer.
  assert.equal(
    planRoomMessageReveal(pluginWithChat, { pluginSpaceActive: true, chatDrawerOpen: false }),
    'open-drawer',
  );
  // Drawer already open -> no layout toggle needed.
  assert.equal(
    planRoomMessageReveal(pluginWithChat, { pluginSpaceActive: true, chatDrawerOpen: true }),
    'none',
  );
  // Plugin-only room without chat companion space -> local escape to chat.
  assert.equal(
    planRoomMessageReveal(pluginOnly, { pluginSpaceActive: true, chatDrawerOpen: false }),
    'escape-to-chat',
  );
  // Normal chat view or already locally escaped -> no-op.
  assert.equal(
    planRoomMessageReveal(pluginWithChat, { pluginSpaceActive: false, chatDrawerOpen: false }),
    'none',
  );
  assert.equal(
    planRoomMessageReveal(defaultChatLayout(), { pluginSpaceActive: false, chatDrawerOpen: false }),
    'none',
  );
});

test('shouldClearRoomAtEndForJump keeps atEnd true for short rooms and bottom-message jumps', () => {
  // Short room (content fits inside viewport) -> keep atEnd true so Latest stays hidden.
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 0,
      contentHeight: 320,
      viewportHeight: 600,
      threshold: 48,
    }),
    false,
  );
  // Target message near the bottom of a tall room -> keep atEnd true.
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 1380,
      contentHeight: 2000,
      viewportHeight: 600,
      threshold: 48,
    }),
    false,
  );
  // Target message well above the bottom -> clear atEnd so subsequent reflows do not yank to end.
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 240,
      contentHeight: 2000,
      viewportHeight: 600,
      threshold: 48,
    }),
    true,
  );
  // Unmeasured viewport -> do not spuriously clear atEnd.
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 100,
      contentHeight: 2000,
      viewportHeight: 0,
      threshold: 48,
    }),
    false,
  );
  // Vertical scroll content padding counts toward total scrollable height.
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 0,
      contentHeight: 580,
      viewportHeight: 600,
      padding: 18,
      threshold: 48,
    }),
    false,
  );
  assert.equal(
    shouldClearRoomAtEndForJump({
      targetY: 0,
      contentHeight: 650,
      viewportHeight: 600,
      padding: 18,
      threshold: 48,
    }),
    true,
  );
});
