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
import { createSpaceClient, createSpaceModelShareClient, defineSpace } from '../src/space.ts';

function createPokerSpace() {
  return defineSpace({
    id: 'poker',
    initialState(config) {
      return {
        pot: 0,
        community: ['Ah', 'Kd', '7c'],
        turnSeat: 'seat-alice',
        turnSeq: 1,
        blinds: Number(config.smallBlind ?? 10),
        holeCards: {
          'seat-alice': ['A♠', 'K♠'],
          'seat-bob': ['2♦', '7♣'],
        },
        bets: {},
      };
    },
    projectForSeat(state, seat) {
      const isActing = state.turnSeat === seat.seatId;
      return {
        view: {
          pot: state.pot,
          community: state.community,
          myHoleCards: state.holeCards[seat.seatId] ?? [],
          turnSeat: state.turnSeat,
        },
        legalActions: isActing
          ? [
              {
                action: 'bet',
                description: 'Place a bet',
                schema: {
                  type: 'object',
                  required: ['amount'],
                  additionalProperties: false,
                  properties: {
                    amount: { type: 'integer', minimum: 10, maximum: 500 },
                  },
                },
              },
              {
                action: 'fold',
                description: 'Fold hand',
                schema: { type: 'object', additionalProperties: false, properties: {} },
              },
            ]
          : [],
        turn: `h1:${state.turnSeq}`,
      };
    },
    actions: {
      bet: {
        description: 'Place a bet',
        schema: {
          type: 'object',
          required: ['amount'],
          additionalProperties: false,
          properties: {
            amount: { type: 'integer', minimum: 10, maximum: 500 },
          },
        },
        handle(state, seat, input, ctx) {
          state.pot += input.amount;
          state.bets[seat.seatId] = (state.bets[seat.seatId] ?? 0) + input.amount;
          state.turnSeat = seat.seatId === 'seat-alice' ? 'seat-bob' : 'seat-alice';
          state.turnSeq += 1;
          ctx.emit('turn_changed', { next: state.turnSeat, pot: state.pot });
          return { result: { pot: state.pot } };
        },
      },
      fold: {
        description: 'Fold hand',
        schema: { type: 'object', additionalProperties: false },
        handle(state, seat, _input, ctx) {
          state.turnSeat = seat.seatId === 'seat-alice' ? 'seat-bob' : 'seat-alice';
          state.turnSeq += 1;
          ctx.emit('folded', { seatId: seat.seatId });
        },
      },
    },
    onDatagram(_state, seat, bytes, ctx) {
      const tagged = new Uint8Array(bytes.length + 1);
      tagged[0] = seat.seatId === 'seat-alice' ? 1 : 2;
      tagged.set(bytes, 1);
      ctx.sendDatagram('all', tagged);
    },
    agent: {
      wakeupOn: ['turn_changed'],
    },
  });
}

const alice = {
  seatId: 'seat-alice',
  actorId: 'actor-alice',
  memberId: 'member-alice',
  displayName: 'Alice',
  kind: 'human',
};

const bob = {
  seatId: 'seat-bob',
  actorId: 'actor-bob',
  memberId: 'member-bob',
  displayName: 'Bob Bot',
  kind: 'agent',
};

test('wakeupOn only wakes seats in the emitted event audience', () => {
  const space = defineSpace({
    initialState: () => ({}),
    projectForSeat: () => ({ view: {}, legalActions: [{ action: 'pass' }], turn: '1' }),
    actions: {
      pass: {
        description: 'Pass to Bob',
        schema: {},
        handle(_state, _seat, _input, ctx) {
          ctx.emit('turn_changed', { round: 2 }, [bob.seatId]);
          ctx.emit('score_changed', { score: 4 });
        },
      },
    },
    agent: { wakeupOn: ['turn_changed'] },
  });
  const call = space.__makaHostCall;
  call('init', { roomId: 'room', spaceId: 'table' });
  call('join', { seat: { ...alice, kind: 'agent' } });
  call('join', { seat: bob });
  call('join', { seat: { ...bob, seatId: 'seat-carol', actorId: 'carol' } });
  const result = call('act', { seatId: alice.seatId, action: 'pass' });
  assert.deepEqual(result.wake, ['seat-bob']);
  assert.deepEqual(result.events['seat-bob'][0].payload, { round: 2 });
});

test('projectForSeat isolates private hole cards and never leaks opponent cards', () => {
  const runtime = createPokerSpace().createRuntime({
    roomId: 'room-1',
    spaceId: 'poker',
    config: { smallBlind: 10 },
  });

  const joinAlice = runtime.join(alice);
  const joinBob = runtime.join(bob);

  const aliceSnap = joinAlice.snapshots.get('seat-alice');
  const bobSnap = joinBob.snapshots.get('seat-bob');
  assert.ok(aliceSnap);
  assert.ok(bobSnap);

  assert.deepEqual(aliceSnap.view.myHoleCards, ['A♠', 'K♠']);
  assert.deepEqual(bobSnap.view.myHoleCards, ['2♦', '7♣']);
  assert.equal(JSON.stringify(aliceSnap).includes('2♦'), false);
  assert.equal(JSON.stringify(aliceSnap).includes('7♣'), false);
  assert.equal(JSON.stringify(bobSnap).includes('A♠'), false);
  assert.equal(JSON.stringify(bobSnap).includes('K♠'), false);

  // Mutating the delivered projection must not mutate authoritative host state.
  aliceSnap.view.myHoleCards.push('Q♥');
  const reobserved = runtime.observe('seat-alice');
  assert.deepEqual(reobserved?.view.myHoleCards, ['A♠', 'K♠']);
});

test('act rejects stale turns, illegal actions, unknown actions, and invalid params', () => {
  const runtime = createPokerSpace().createRuntime({
    roomId: 'room-1',
    spaceId: 'poker',
  });
  runtime.join(alice);
  runtime.join(bob);

  // Unknown seat
  const unknownSeat = runtime.act('seat-ghost', { action: 'bet', params: { amount: 20 } });
  assert.equal(unknownSeat.reply.ok, false);
  assert.equal(unknownSeat.reply.code, 'seat_not_found');

  // Unknown action
  const unknownAction = runtime.act('seat-alice', {
    requestId: 'r1',
    action: 'all_in',
    params: {},
    turn: 'h1:1',
  });
  assert.equal(unknownAction.reply.ok, false);
  assert.equal(unknownAction.reply.code, 'unknown_action');
  assert.equal(unknownAction.reply.requestId, 'r1');

  // Stale turn
  const stale = runtime.act('seat-alice', {
    requestId: 'r2',
    action: 'bet',
    params: { amount: 20 },
    turn: 'h1:0',
  });
  assert.equal(stale.reply.ok, false);
  assert.equal(stale.reply.code, 'stale_turn');
  assert.equal(stale.reply.currentTurn, 'h1:1');

  // Invalid params: below minimum, wrong type, unknown property, missing required
  for (const badParams of [{}, { amount: 5 }, { amount: 15.5 }, { amount: 20, extra: true }]) {
    const invalid = runtime.act('seat-alice', {
      action: 'bet',
      params: badParams,
      turn: 'h1:1',
    });
    assert.equal(invalid.reply.ok, false);
    assert.equal(invalid.reply.code, 'invalid_params');
  }

  // Valid bet advances turn and wakes agent Bob
  const ok = runtime.act('seat-alice', {
    requestId: 'r3',
    action: 'bet',
    params: { amount: 50 },
    turn: 'h1:1',
  });
  assert.equal(ok.reply.ok, true);
  assert.deepEqual(ok.reply.result, { pot: 50 });
  assert.equal(ok.reply.currentTurn, 'h1:2');
  assert.deepEqual(ok.wake, ['seat-bob']);
  assert.equal(ok.snapshots.size, 2);

  // Alice acting again with old turn fails with stale_turn
  const afterAdvance = runtime.act('seat-alice', {
    action: 'bet',
    params: { amount: 50 },
    turn: 'h1:1',
  });
  assert.equal(afterAdvance.reply.ok, false);
  assert.equal(afterAdvance.reply.code, 'stale_turn');
  assert.equal(afterAdvance.reply.currentTurn, 'h1:2');

  // Alice acting on Bob's turn with current turn fails with illegal_action
  const outOfTurn = runtime.act('seat-alice', {
    action: 'bet',
    params: { amount: 50 },
    turn: 'h1:2',
  });
  assert.equal(outOfTurn.reply.ok, false);
  assert.equal(outOfTurn.reply.code, 'illegal_action');
});

test('onDatagram passes raw binary frames and SpaceClientBridge bridges messages and binary', async () => {
  const runtime = createPokerSpace().createRuntime({
    roomId: 'room-1',
    spaceId: 'poker',
  });
  runtime.join(alice);
  runtime.join(bob);

  const outbound = runtime.datagram('seat-alice', new Uint8Array([0xde, 0xad, 0xbe, 0xef]));
  assert.equal(outbound.length, 1);
  assert.equal(outbound[0].recipients, 'all');
  assert.deepEqual(Array.from(outbound[0].bytes), [1, 0xde, 0xad, 0xbe, 0xef]);

  // End-to-end mock SpaceBridge
  let guestMsgHandler = null;
  let guestBinHandler = null;
  const mockBridge = {
    postMessage(msg) {
      if (msg.type === 'ready') {
        const snap = runtime.observe('seat-alice');
        guestMsgHandler?.(snap);
      } else if (msg.type === 'action') {
        const res = runtime.act('seat-alice', msg);
        guestMsgHandler?.(res.reply);
        const snap = res.snapshots.get('seat-alice');
        if (snap) guestMsgHandler?.(snap);
      }
    },
    postBinary(bytes) {
      for (const packet of runtime.datagram('seat-alice', bytes)) {
        guestBinHandler?.(packet.bytes);
      }
    },
    onMessage(cb) {
      guestMsgHandler = cb;
      return () => {
        guestMsgHandler = null;
      };
    },
    onBinary(cb) {
      guestBinHandler = cb;
      return () => {
        guestBinHandler = null;
      };
    },
  };

  const client = createSpaceClient(mockBridge);
  const snapshots = [];
  const binaries = [];
  client.onSnapshot((snap) => snapshots.push(snap));
  client.onBinary((bytes) => binaries.push(Array.from(bytes)));

  client.ready();
  assert.equal(snapshots.length, 1);
  assert.equal(snapshots[0].turn, 'h1:1');

  const res = await client.act('bet', { amount: 40 });
  assert.equal(res.ok, true);
  assert.deepEqual(res.result, { pot: 40 });
  assert.equal(client.snapshot()?.turn, 'h1:2');

  client.sendBinary(new Uint8Array([9, 8]));
  assert.deepEqual(binaries, [[1, 9, 8]]);

  // Verify host_context locale delivery & replay on late subscriber
  const locales = [];
  client.onHostContext((ctx) => locales.push(ctx.locale));
  guestMsgHandler?.({ type: 'host_context', locale: 'zh-CN' });
  guestMsgHandler?.({ type: 'host_context', locale: 'ja' });
  assert.deepEqual(locales, ['zh-CN', 'ja']);
  assert.deepEqual(client.hostContext(), { type: 'host_context', locale: 'ja' });
  const lateLocales = [];
  client.onHostContext((ctx) => lateLocales.push(ctx.locale));
  assert.deepEqual(lateLocales, ['ja']);

  // Verify additionalProperties: false rejects unknown keys even when properties is omitted
  const badFold = runtime.act('seat-bob', {
    action: 'fold',
    params: { unexpected: 1 },
    turn: 'h1:2',
  });
  assert.equal(badFold.reply.ok, false);
  assert.equal(badFold.reply.code, 'invalid_params');

  client.dispose();
});

test('room media routes replies and events independently of actions and binary data', async () => {
  const requests = [];
  let receive;
  const space = createSpaceClient({
    postMessage: (request) => requests.push(request),
    postBinary: () => assert.fail('media commands must stay on the control plane'),
    onMessage: (handler) => {
      receive = handler;
    },
    onBinary() {},
  });
  const { media } = space;
  const track = {
    trackId: 'a2eb31c6-059c-44d4-8ddc-72faf9caef95',
    kind: 'audio',
    owner: 'home',
    muted: false,
  };
  const published = media.publishTrack('audio', 'mic-1');
  const listed = media.listTracks();
  const [publish, list] = requests;
  assert.equal(publish.type, 'media');
  assert.deepEqual(publish.command, { op: 'publishTrack', kind: 'audio', deviceId: 'mic-1' });
  receive({ type: 'action_result', requestId: publish.requestId, ok: true });
  receive({ type: 'media_result', requestId: list.requestId, result: [] });
  receive({ type: 'media_result', requestId: publish.requestId, result: track });
  assert.deepEqual(await listed, []);
  assert.deepEqual(await published, track);

  const events = [];
  const stop = media.onAudioLevel((event) => events.push(event));
  media.onTracksChanged((tracks) => events.push(tracks));
  const level = { type: 'audioLevel', trackId: track.trackId, level: 0.6 };
  receive({ type: 'media_event', event: level });
  stop();
  receive({ type: 'media_event', event: level });
  receive({ type: 'media_event', event: { type: 'tracksChanged', tracks: [track] } });
  assert.deepEqual(events, [level, [track]]);

  const resume = media.setTrackMuted(track.trackId, false);
  receive({ type: 'media_result', requestId: requests.at(-1).requestId, error: 'capture denied' });
  await assert.rejects(resume, /capture denied/);
  const pending = media.subscribeTrack(track.trackId);
  space.dispose();
  await assert.rejects(pending, /disposed/);
  await assert.rejects(media.publishTrack('video'), /disposed/);
  assert.equal(requests.length, 4);
});

test('binary policy consumes the last accepted command in a separate realm', () => {
  const create = () =>
    defineSpace({
      initialState: () => ({ target: 1, position: 0 }),
      projectForSeat: (state) => ({
        view: { ...state },
        legalActions: [{ action: 'aim' }],
        turn: '1',
      }),
      actions: {
        aim: {
          handle(state, _seat, input) {
            state.target = input.target;
          },
        },
      },
      policyParams: (state) => ({ target: state.target }),
      onBinaryTick(state, action) {
        if (action.length) state.position = action[0];
        return new Uint8Array([state.position]);
      },
      onPolicyTick: (bytes, params) => new Uint8Array([bytes[0] + params.target]),
    });
  const host = create();
  const policy = create();
  assert.deepEqual(host.__makaHostCall('init', {}).policyParams, { target: 1 });
  const seat = { seatId: 'bot', memberId: 'm', actorId: 'a', kind: 'agent', displayName: 'Bot' };
  host.__makaHostCall('join', { seat });
  const result = host.__makaHostCall('act', {
    seatId: 'bot',
    action: 'aim',
    params: { target: 7 },
    turn: '1',
  });
  assert.deepEqual(result.policyParams, { target: 7 });
  policy.__makaSetPolicyParams(result.policyParams);
  const action = policy.__makaPolicyTick(host.__makaBinaryTick(new Uint8Array()));
  assert.deepEqual(host.__makaBinaryTick(action), new Uint8Array([7]));
  assert.equal(host.__makaHostCall('observe', { seatId: 'bot' }).view.position, 7);
});

test('standalone share client correlates replies, rejects errors and cancels pending requests on dispose', async () => {
  let receive;
  const requests = [];
  const client = createSpaceModelShareClient({
    postMessage: (message) => requests.push(message),
    onMessage: (fn) => {
      receive = fn;
    },
    onBinary() {},
  });
  const update = client.updateShareLimit({ shareId: 'p', tokenLimit: null });
  const accept = client.acceptInvite({ inviteToken: 'expired' });
  const [a, b] = requests;
  assert.equal(a.type, 'model_share_request');
  assert.deepEqual(a.command, {
    op: 'updateShareLimit',
    input: { shareId: 'p', tokenLimit: null },
  });
  receive({ type: 'model_share_result', requestId: b.requestId, ok: false, error: 'expired' });
  receive({
    type: 'model_share_result',
    requestId: a.requestId,
    ok: true,
    data: { tokenLimit: null },
  });
  await assert.rejects(accept, /expired/);
  assert.deepEqual(await update, { tokenLimit: null });
  const list = client.listShares();
  client.dispose();
  await assert.rejects(list, /disposed/);
  await assert.rejects(client.listShares(), /disposed/);
});

test('space replay reports errors and returns a working unsubscribe', (t) => {
  const reports = [];
  t.mock.method(globalThis, 'queueMicrotask', (task) => reports.push(task));
  let deliver;
  const client = createSpaceClient({
    onMessage(cb) {
      deliver = cb;
    },
    onBinary() {},
  });
  for (const [type, register] of [
    ['snapshot', 'onSnapshot'],
    ['host_context', 'onHostContext'],
  ]) {
    deliver({ type, locale: 'ja' });
    const error = new Error(type);
    const unsubscribe = client[register](() => {
      throw error;
    });
    unsubscribe();
    deliver({ type, locale: 'ja' });
    assert.equal(reports.length, 1);
    assert.throws(reports.pop(), (caught) => caught === error);
  }
});

test('space binary dispatch snapshots listeners and reports errors without interrupting delivery', (t) => {
  const reports = [];
  t.mock.method(globalThis, 'queueMicrotask', (task) => reports.push(task));
  let deliver;
  const client = createSpaceClient({
    onMessage() {},
    onBinary(cb) {
      deliver = cb;
    },
  });
  const seen = [];
  const stop = client.onBinary(() => {
    stop();
    remove();
    client.onBinary(([byte]) => seen.push(['new', byte]));
    throw new Error('binary');
  });
  const remove = client.onBinary(([byte]) => seen.push(['old', byte]));
  deliver(new Uint8Array([1]));
  deliver(new Uint8Array([2]));
  assert.deepEqual(seen, [
    ['old', 1],
    ['new', 2],
  ]);
  assert.equal(reports.length, 1);
  assert.throws(reports[0], /binary/);
});
