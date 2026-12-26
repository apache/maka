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
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  bakaAvatarStatusKey,
  deriveBakaAvatarState,
  needsStandaloneBotSelfCatalog,
} from '../app/bakaAvatarState.ts';
import {
  createBakaAvatarDriver,
  createBakaAvatarMotion,
  sampleBakaAvatarPose,
  setBakaAvatarMotionState,
  stepBakaAvatarMotion,
  triggerBakaAvatarWakeBurst,
} from '../app/bakaAvatarMotion.ts';
import { resolveBotHiddenTailAnchorKey } from '../app/botTranscriptCore.ts';

const here = dirname(fileURLToPath(import.meta.url));
const localesDir = join(here, '..', 'locales');
const manifestPath = join(here, '..', '..', '..', '..', 'locales.manifest.json');

function session(overrides = {}) {
  return {
    archived: false,
    activity: 'idle',
    hasUnread: false,
    hasActiveChildren: false,
    lastRunTerminal: null,
    ...overrides,
  };
}

test('deriveBakaAvatarState defaults to idle when nothing is active, unread, or failed', () => {
  assert.equal(deriveBakaAvatarState({}), 'idle');
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ lastRunTerminal: 'completed' }),
      localWorkers: [session({ lastRunTerminal: 'cancelled', hasUnread: true })],
      localOpenChoiceCount: 0,
      localBotUnread: false,
    }),
    'idle',
  );
});

test('deriveBakaAvatarState resolves each of the five states in single-root mode', () => {
  // has-news strictly follows outbox unread
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localBotUnread: true,
    }),
    'has-news',
  );
  // Viewing Baka suppresses has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localBotUnread: true,
      localBotSelected: true,
    }),
    'idle',
  );

  // thinking via bot self working, active children, working live worker, or retrying receipt
  assert.equal(
    deriveBakaAvatarState({ localBotSession: session({ activity: 'working' }) }),
    'thinking',
  );
  assert.equal(
    deriveBakaAvatarState({ localBotSession: session({ hasActiveChildren: true }) }),
    'thinking',
  );
  assert.equal(
    deriveBakaAvatarState({ localWorkers: [session({ activity: 'working' })] }),
    'thinking',
  );
  assert.equal(deriveBakaAvatarState({ localReceipts: ['retrying'] }), 'thinking');

  // waiting-for-you via open choices, bot waiting, worker waiting, or blocked/awaitingAccess receipt
  assert.equal(deriveBakaAvatarState({ localOpenChoiceCount: 1 }), 'waiting-for-you');
  assert.equal(
    deriveBakaAvatarState({ localBotSession: session({ activity: 'waiting' }) }),
    'waiting-for-you',
  );
  assert.equal(
    deriveBakaAvatarState({ localWorkers: [session({ activity: 'waiting' })] }),
    'waiting-for-you',
  );
  assert.equal(deriveBakaAvatarState({ localReceipts: ['awaitingAccess'] }), 'waiting-for-you');
  assert.equal(deriveBakaAvatarState({ localReceipts: ['blocked'] }), 'waiting-for-you');

  // failed via unhandled bot-self failure (cleared when botSelf.hasUnread clears) or transient worker receipt
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ lastRunTerminal: 'failed', hasUnread: true }),
    }),
    'failed',
  );
  assert.equal(deriveBakaAvatarState({ localReceipts: ['failed'] }), 'failed');
});

test('deriveBakaAvatarState enforces strict precedence: failed > waiting-for-you > thinking > has-news > idle', () => {
  // failed beats waiting-for-you, thinking, and has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ lastRunTerminal: 'failed', hasUnread: true }),
      localWorkers: [session({ activity: 'waiting' }), session({ activity: 'working' })],
      localOpenChoiceCount: 3,
      localBotUnread: true,
    }),
    'failed',
  );

  // transient worker failed receipt also beats waiting-for-you, thinking, and has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'working' }),
      localWorkers: [session({ activity: 'waiting' })],
      localReceipts: ['failed'],
      localOpenChoiceCount: 2,
      localBotUnread: true,
    }),
    'failed',
  );

  // waiting-for-you beats thinking and has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'working' }),
      localWorkers: [session({ activity: 'working' })],
      localOpenChoiceCount: 1,
      localBotUnread: true,
    }),
    'waiting-for-you',
  );

  // thinking beats has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'working' }),
      localBotUnread: true,
    }),
    'thinking',
  );

  // Already-read or archived bot failures do not trigger failed, even if outbox has unrelated unread news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ lastRunTerminal: 'failed', hasUnread: false }),
      localBotUnread: true,
    }),
    'has-news',
  );
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ archived: true, lastRunTerminal: 'failed', hasUnread: true }),
      localBotUnread: false,
    }),
    'idle',
  );

  // Active working run supersedes a prior failed terminal while in progress
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'working', lastRunTerminal: 'failed', hasUnread: true }),
    }),
    'thinking',
  );
});

test('regression #1: historical failed idle workers never stick avatar in failed; transient receipt clears cleanly', () => {
  // An idle worker with lastRunTerminal='failed' and hasUnread=true cannot be cleared by
  // opening Baka or Mark All Read, so it must NOT trigger persistent failed.
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [session({ activity: 'idle', lastRunTerminal: 'failed', hasUnread: true })],
      localBotUnread: false,
    }),
    'idle',
  );

  // While a live worker failure receipt is active (12s window), avatar shows failed.
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: ['failed'],
    }),
    'failed',
  );

  // Once the transient receipt expires or is replaced by retry/completion, avatar recovers.
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: ['retrying'],
    }),
    'thinking',
  );
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: ['completed'],
    }),
    'idle',
  );
});

test('regression #2: silent wakeup setting botSelf.hasUnread without outboxUnread stays idle', () => {
  // Single-root: silent background wakeup marks bot session row unread without an outbox message.
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'idle', hasUnread: true, lastRunTerminal: 'completed' }),
      localBotUnread: false,
    }),
    'idle',
  );

  // Multi-computer: remote root with session.hasUnread=true but outbox unread=false stays idle.
  const roots = [
    { rootId: 'local', connected: true },
    { rootId: 'remote-a', connected: true },
  ];
  const botStates = new Map([
    [
      'local',
      {
        unread: false,
        openChoiceCount: 0,
        session: session({ hasUnread: true }),
        activeWorkers: [],
        workers: [],
      },
    ],
    [
      'remote-a',
      {
        unread: false,
        openChoiceCount: 0,
        session: session({ hasUnread: true, lastRunTerminal: 'completed' }),
        activeWorkers: [],
        workers: [],
      },
    ],
  ]);
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ hasUnread: true }),
      localWorkers: [],
      localBotUnread: false,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'idle',
  );
});

test('regression #3: sticky selectedWorker snapshots in sidebar workers do not contaminate thinking/failed', () => {
  const roots = [
    { rootId: 'local', connected: true },
    { rootId: 'remote-a', connected: true },
  ];
  // Remote sidebar `workers` contains a stale sticky selectedRemoteWorker snapshot (still showing
  // activity='working' or failed), while live `activeWorkers` is empty because the run ended.
  const botStates = new Map([
    [
      'local',
      {
        unread: false,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [session({ activity: 'working' })],
      },
    ],
    [
      'remote-a',
      {
        unread: false,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [
          session({ activity: 'working' }),
          session({ activity: 'idle', lastRunTerminal: 'failed', hasUnread: true }),
        ],
      },
    ],
  ]);

  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localBotUnread: false,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'idle',
  );
});

test('regression #4: filter-independent botSelf snapshot preserves thinking/failed under archived sidebar view', () => {
  const roots = [
    { rootId: 'local', connected: true },
    { rootId: 'remote-a', connected: true },
  ];
  // Under an Archived sidebar filter, local/remote botStates still supply the filter-independent
  // botSelf snapshot from active_or_unread even when the sidebar list only displays archived rows.
  const botStates = new Map([
    [
      'local',
      {
        unread: false,
        openChoiceCount: 0,
        session: session({ activity: 'idle' }),
        activeWorkers: [],
        workers: [],
      },
    ],
    [
      'remote-a',
      {
        unread: false,
        openChoiceCount: 0,
        session: session({ activity: 'working' }),
        activeWorkers: [],
        workers: [],
      },
    ],
  ]);

  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'idle' }),
      localWorkers: [],
      localBotUnread: false,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'thinking',
  );

  // Remote Bot fails while user is browsing Archived conversations.
  botStates.set('remote-a', {
    unread: false,
    openChoiceCount: 0,
    session: session({ activity: 'idle', lastRunTerminal: 'failed', hasUnread: true }),
    activeWorkers: [],
    workers: [],
  });
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'idle' }),
      localWorkers: [],
      localBotUnread: false,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'failed',
  );
});

test('deriveBakaAvatarState aggregates multi-computer fleet roots respecting connection, filter, and selected root', () => {
  const roots = [
    { rootId: 'local', connected: true },
    { rootId: 'remote-a', connected: true },
    { rootId: 'remote-offline', connected: false },
  ];
  const botStates = new Map([
    [
      'local',
      {
        unread: true,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [],
      },
    ],
    [
      'remote-a',
      {
        unread: false,
        openChoiceCount: 0,
        session: session({ activity: 'working' }),
        activeWorkers: [],
        workers: [],
      },
    ],
    [
      'remote-offline',
      {
        unread: true,
        openChoiceCount: 2,
        session: session({ lastRunTerminal: 'failed', hasUnread: true }),
        activeWorkers: [],
        workers: [],
      },
    ],
  ]);

  // Disconnected remote failure is ignored; connected remote thinking beats local has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localBotUnread: true,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'thinking',
  );

  // Filtering to local root ignores remote-a thinking and shows local has-news
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localBotUnread: true,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: 'local',
        excludeUnreadRootId: null,
      },
    }),
    'has-news',
  );

  // Excluding unread for active local root drops has-news to idle
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localBotUnread: true,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: 'local',
        excludeUnreadRootId: 'local',
      },
    }),
    'idle',
  );

  // Connected remote failure propagates with highest precedence
  botStates.set('remote-a', {
    unread: true,
    openChoiceCount: 1,
    session: session({ lastRunTerminal: 'failed', hasUnread: true }),
    activeWorkers: [],
    workers: [],
  });
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session({ activity: 'working' }),
      localWorkers: [],
      localBotUnread: false,
      localOpenChoiceCount: 0,
      fleet: {
        localRootId: 'local',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: 'remote-a',
      },
    }),
    'failed',
  );
});

test('R2 regression #1: Bot Chat hidden partial assistant tail anchors read acknowledgement to visible failure row', () => {
  const entries = [
    { kind: 'row', key: 'row:user-1', turnKey: 'turn-1' },
    { kind: 'row', key: 'row:failure-1', turnKey: 'turn-1' },
  ];
  // Partial assistant reply produced before failure is hidden by Bot Chat; anchor lands on the same turn's failure row.
  assert.equal(
    resolveBotHiddenTailAnchorKey({ role: 'assistant', turnId: 'turn-1' }, entries),
    'row:failure-1',
  );
  // When the hidden turn has no visible entry of its own, falls back to the last visible display entry.
  assert.equal(
    resolveBotHiddenTailAnchorKey(
      { role: 'user', origin: { kind: 'bot_worker' }, turnId: 'turn-2' },
      entries,
    ),
    'row:failure-1',
  );
  // Visible human/session rows are not hidden by Bot Chat and must use their own row entry.
  assert.equal(
    resolveBotHiddenTailAnchorKey(
      { role: 'user', origin: { kind: 'session' }, turnId: 'turn-1' },
      entries,
    ),
    null,
  );
});

test('R2 regression #2: Web (localRootId=null) and remote roots surface transient worker receipts consistently', () => {
  const roots = [
    { rootId: 'host-a', connected: true },
    { rootId: 'host-b', connected: true },
    { rootId: 'host-offline', connected: false },
  ];

  // Remote root transient worker failure receipt triggers failed in multi-computer view.
  const botStates = new Map([
    [
      'host-a',
      {
        unread: false,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [],
        workerReceipts: new Map(),
      },
    ],
    [
      'host-b',
      {
        unread: false,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [],
        workerReceipts: new Map([['w-remote', 'failed']]),
      },
    ],
    [
      'host-offline',
      {
        unread: false,
        openChoiceCount: 0,
        session: session(),
        activeWorkers: [],
        workers: [],
        workerReceipts: new Map([['w-off', 'failed']]),
      },
    ],
  ]);

  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: null,
      fleet: {
        localRootId: 'host-a',
        activeRootId: 'host-a',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'failed',
  );

  // Web mode (localRootId === null): current mounted host's localReceipts are preserved instead of dropped.
  botStates.set('host-b', {
    unread: false,
    openChoiceCount: 0,
    session: session(),
    activeWorkers: [],
    workers: [],
    workerReceipts: new Map(),
  });
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: new Map([['w-web', 'failed']]),
      fleet: {
        localRootId: null,
        activeRootId: 'host-a',
        roots,
        botStates,
        computerFilter: null,
        excludeUnreadRootId: null,
      },
    }),
    'failed',
  );
  // Filtering Web sidebar to host-b excludes host-a's mounted localReceipts.
  assert.equal(
    deriveBakaAvatarState({
      localBotSession: session(),
      localWorkers: [],
      localReceipts: new Map([['w-web', 'failed']]),
      fleet: {
        localRootId: null,
        activeRootId: 'host-a',
        roots,
        botStates,
        computerFilter: 'host-b',
        excludeUnreadRootId: null,
      },
    }),
    'idle',
  );
});

test('R2 regression #3: Terminal mode enables standalone botSelfCatalog despite passing a local fleet', () => {
  // Terminal: no ownTitleBar activeOrUnread, fleet present with localRootId === host.rootId (excluded from rootCatalog).
  assert.equal(
    needsStandaloneBotSelfCatalog({
      hasAppActiveOrUnread: false,
      hasBotSession: true,
      hasFleet: true,
      fleetLocalRootId: 'local-root',
      hostRootId: 'local-root',
    }),
    true,
  );
  // Desktop with ownTitleBar: already covered by app-wide activeOrUnread.
  assert.equal(
    needsStandaloneBotSelfCatalog({
      hasAppActiveOrUnread: true,
      hasBotSession: true,
      hasFleet: true,
      fleetLocalRootId: 'local-root',
      hostRootId: 'local-root',
    }),
    false,
  );
  // Web fleet: localRootId is null so rootCatalog covers every root via watchBotSelf.
  assert.equal(
    needsStandaloneBotSelfCatalog({
      hasAppActiveOrUnread: false,
      hasBotSession: true,
      hasFleet: true,
      fleetLocalRootId: null,
      hostRootId: 'remote-root',
    }),
    false,
  );
  // Standalone non-fleet surface: enabled once botSession is known.
  assert.equal(
    needsStandaloneBotSelfCatalog({
      hasAppActiveOrUnread: false,
      hasBotSession: true,
      hasFleet: false,
      fleetLocalRootId: null,
      hostRootId: 'local-root',
    }),
    true,
  );
  assert.equal(
    needsStandaloneBotSelfCatalog({
      hasAppActiveOrUnread: false,
      hasBotSession: false,
      hasFleet: false,
      fleetLocalRootId: null,
      hostRootId: 'local-root',
    }),
    false,
  );
});

test('bakaAvatarMotion animates all 5 states with distinct physics and stops cleanly under reduceMotion', () => {
  // 1. idle: rests at 0Hz until wake burst triggers natural blink + gentle breath, then settles to false
  const engine = createBakaAvatarMotion('idle');
  let now = 0;
  assert.equal(stepBakaAvatarMotion(engine, now, false), false, 'initial idle rests at 0Hz');
  assert.equal(triggerBakaAvatarWakeBurst(engine), true);
  let minEyeOpen = 1;
  let maxBreathDy = 0;
  let idleFinished = false;
  for (let i = 0; i < 40; i += 1) {
    now += 16;
    const keep = stepBakaAvatarMotion(engine, now, false);
    const pose = sampleBakaAvatarPose(engine, false);
    minEyeOpen = Math.min(minEyeOpen, pose.eyeOpen);
    maxBreathDy = Math.max(maxBreathDy, Math.abs(pose.dy));
    if (!keep) {
      idleFinished = true;
      break;
    }
  }
  assert.equal(idleFinished, true, 'idle wake burst should settle and unsubscribe rAF');
  assert.ok(minEyeOpen < 0.35, `idle wake burst should blink naturally (minEyeOpen=${minEyeOpen})`);
  assert.ok(
    maxBreathDy > 0.25,
    `idle wake burst should breathe gently (maxBreathDy=${maxBreathDy})`,
  );

  // 2. thinking: continuous rhythmic head tilt, gaze scan, and advancing comet orbit
  setBakaAvatarMotionState(engine, 'thinking', false);
  let maxTilt = 0;
  let maxEyeX = 0;
  let maxOrbitAlpha = 0;
  const startOrbitPhase = engine.orbitPhase;
  for (let i = 0; i < 60; i += 1) {
    now += 16;
    assert.equal(stepBakaAvatarMotion(engine, now, false), true, 'thinking runs continuously');
    const pose = sampleBakaAvatarPose(engine, false);
    maxTilt = Math.max(maxTilt, Math.abs(pose.tiltRad));
    maxEyeX = Math.max(maxEyeX, Math.abs(pose.eyeX));
    maxOrbitAlpha = Math.max(maxOrbitAlpha, pose.orbitAlpha);
  }
  assert.ok(maxTilt > 0.1, 'thinking should tilt rhythmically');
  assert.ok(maxEyeX > 0.6, 'thinking eyes should scan side-to-side');
  assert.ok(maxOrbitAlpha > 0.8, 'thinking should show orbiting comet arc');
  assert.notEqual(engine.orbitPhase, startOrbitPhase, 'thinking comet should advance');

  // 3. waiting-for-you: playful upward hop + expanding ripple ping, then rests at 0Hz
  setBakaAvatarMotionState(engine, 'waiting-for-you', false);
  let minHopDy = 0;
  let maxRippleAlpha = 0;
  let waitingFinished = false;
  for (let i = 0; i < 90; i += 1) {
    now += 16;
    const keep = stepBakaAvatarMotion(engine, now, false);
    const pose = sampleBakaAvatarPose(engine, false);
    minHopDy = Math.min(minHopDy, pose.dy);
    maxRippleAlpha = Math.max(maxRippleAlpha, pose.rippleAlpha);
    if (!keep) {
      waitingFinished = true;
      break;
    }
  }
  assert.equal(waitingFinished, true, 'waiting-for-you burst should settle to 0Hz between beats');
  assert.ok(minHopDy < -1.2, `waiting-for-you should hop upward (minHopDy=${minHopDy})`);
  assert.ok(maxRippleAlpha > 0.3, 'waiting-for-you should emit a warm ripple ping');

  // 4. has-news: crisp spring pop-in + happy curved eyes + staggered badge overshoot, then rests at 0Hz
  setBakaAvatarMotionState(engine, 'has-news', false);
  let sawHappyEyes = false;
  let maxBadgeScale = 0;
  let maxNewsTilt = 0;
  let newsFinished = false;
  for (let i = 0; i < 70; i += 1) {
    now += 16;
    const keep = stepBakaAvatarMotion(engine, now, false);
    const pose = sampleBakaAvatarPose(engine, false);
    if (pose.eyeStyle === 'happy') sawHappyEyes = true;
    maxBadgeScale = Math.max(maxBadgeScale, pose.badgeScale);
    maxNewsTilt = Math.max(maxNewsTilt, Math.abs(pose.tiltRad));
    if (!keep) {
      newsFinished = true;
      break;
    }
  }
  assert.equal(newsFinished, true, 'has-news burst should settle to 0Hz');
  assert.equal(sawHappyEyes, true, 'has-news should show cheerful curved eyes during pop-in');
  assert.ok(maxBadgeScale > 1.03, 'has-news badge should spring-overshoot cleanly');
  assert.ok(maxNewsTilt > 0.1, 'has-news should wiggle playfully on entry');

  // 5. failed: crisp horizontal damped error shake that settles permanently to 0Hz
  setBakaAvatarMotionState(engine, 'failed', false);
  let maxShakeDx = 0;
  let failedFinished = false;
  for (let i = 0; i < 65; i += 1) {
    now += 16;
    const keep = stepBakaAvatarMotion(engine, now, false);
    const pose = sampleBakaAvatarPose(engine, false);
    maxShakeDx = Math.max(maxShakeDx, Math.abs(pose.dx));
    assert.equal(pose.eyeStyle, 'alert');
    if (!keep) {
      failedFinished = true;
      break;
    }
  }
  assert.equal(failedFinished, true, 'failed shake should settle permanently to 0Hz');
  assert.ok(maxShakeDx > 1.3, `failed should perform horizontal error shake (maxDx=${maxShakeDx})`);
  const settledPose = sampleBakaAvatarPose(engine, false);
  assert.equal(settledPose.dx, 0, 'failed error shake should settle cleanly to dx=0');

  // 6. reduceMotion: immediately halts frame loop and zeroes offsets
  let subscribed = 0;
  let timersScheduled = 0;
  const driver = createBakaAvatarDriver({
    initialState: 'thinking',
    isReducedMotion: () => true,
    subscribeFrame: () => {
      subscribed += 1;
      return () => {};
    },
    onFrame: () => {},
    scheduleTimeout: () => {
      timersScheduled += 1;
      return 1;
    },
    clearScheduledTimeout: () => {},
  });
  assert.equal(subscribed, 0, 'reduceMotion must not schedule animation frames');
  assert.equal(timersScheduled, 0, 'reduceMotion must not schedule wake timers');
  const stillPose = sampleBakaAvatarPose(driver.engine, true);
  assert.equal(stillPose.dx, 0);
  assert.equal(stillPose.dy, 0);
  assert.equal(stillPose.tiltRad, 0);
  assert.equal(stillPose.scaleX, 1);
  assert.equal(stillPose.scaleY, 1);
  driver.stop();
});

test('bakaAvatarMotion driver pauses all rAF and timers when visible=false and resumes on visible=true', () => {
  let visible = true;
  let activeRaf = null;
  let unsubCount = 0;
  const timers = new Map();
  let nextTimerId = 1;

  const driver = createBakaAvatarDriver({
    initialState: 'thinking',
    isReducedMotion: () => false,
    isVisible: () => visible,
    subscribeFrame: (cb) => {
      activeRaf = cb;
      return () => {
        if (activeRaf === cb) activeRaf = null;
        unsubCount += 1;
      };
    },
    onFrame: () => {},
    scheduleTimeout: (cb, ms) => {
      const id = nextTimerId++;
      timers.set(id, { cb, ms });
      return id;
    },
    clearScheduledTimeout: (id) => {
      timers.delete(id);
    },
  });

  // Active thinking subscribes rAF while visible.
  assert.notEqual(activeRaf, null);
  assert.equal(timers.size, 0);

  // Hiding workspace (e.g. switching to Settings or Rooms) unsubscribes rAF and leaves 0 timers.
  visible = false;
  driver.sync('thinking', false, false);
  assert.equal(activeRaf, null, 'hidden thinking must unsubscribe rAF immediately');
  assert.equal(timers.size, 0, 'hidden workspace must hold zero wake timers');
  assert.equal(unsubCount, 1);

  // Also verify hidden idle/waiting never schedules wake timers.
  driver.sync('idle', false, false);
  assert.equal(activeRaf, null);
  assert.equal(timers.size, 0);

  // Returning to visible resumes idle timer (and thinking rAF when active).
  visible = true;
  driver.sync('idle', false, true);
  assert.equal(activeRaf, null, 'resumed idle stays at 0Hz until wake timer');
  assert.equal(timers.size, 1, 'resumed idle schedules a single wake timer');

  driver.sync('thinking', false, true);
  assert.equal(timers.size, 0, 'switching to thinking clears idle wake timer');
  assert.notEqual(activeRaf, null, 'switching to thinking resumes rAF');

  driver.stop();
  assert.equal(activeRaf, null);
  assert.equal(timers.size, 0);
});

test('bakaAvatarMotion driver unsubscribes rAF to 0Hz after idle, has-news, and failed bursts with zero timer leaks', () => {
  let activeRaf = null;
  const timers = new Map();
  let nextTimerId = 1;
  let now = 0;

  const runBurstToRest = () => {
    let steps = 0;
    while (activeRaf && steps < 120) {
      now += 16;
      const keep = activeRaf(now);
      if (!keep) activeRaf = null;
      steps += 1;
    }
    return steps;
  };

  const driver = createBakaAvatarDriver({
    initialState: 'idle',
    isReducedMotion: () => false,
    isVisible: () => true,
    subscribeFrame: (cb) => {
      activeRaf = cb;
      return () => {
        if (activeRaf === cb) activeRaf = null;
      };
    },
    onFrame: () => {},
    scheduleTimeout: (cb, ms) => {
      const id = nextTimerId++;
      timers.set(id, { cb, ms });
      return id;
    },
    clearScheduledTimeout: (id) => {
      timers.delete(id);
    },
  });

  // 1. idle starts at 0Hz with one wake timer; firing timer runs blink burst then unsubscribes back to 0Hz.
  assert.equal(activeRaf, null, 'idle must not subscribe rAF while resting');
  assert.equal(timers.size, 1);
  const [idleTimer] = [...timers.values()];
  timers.clear();
  idleTimer.cb();
  assert.notEqual(activeRaf, null, 'wake timer starts blink burst');
  const idleFrames = runBurstToRest();
  assert.ok(
    idleFrames > 5 && idleFrames < 60,
    `idle burst should finish promptly (frames=${idleFrames})`,
  );
  assert.equal(activeRaf, null, 'idle must unsubscribe rAF after blink completes');
  assert.equal(timers.size, 1, 'idle schedules exactly one next wake timer');

  // 2. has-news runs pop burst then unsubscribes rAF to 0Hz and holds one revisit timer.
  driver.sync('has-news', false, true);
  assert.notEqual(activeRaf, null);
  const newsFrames = runBurstToRest();
  assert.ok(newsFrames > 10 && newsFrames < 80);
  assert.equal(activeRaf, null, 'has-news must unsubscribe rAF after pop settles');
  assert.equal(timers.size, 1, 'has-news schedules one revisit wake timer');

  // 3. failed runs error shake burst then unsubscribes rAF permanently with zero wake timers.
  driver.sync('failed', false, true);
  assert.notEqual(activeRaf, null);
  const failedFrames = runBurstToRest();
  assert.ok(failedFrames > 10 && failedFrames < 80);
  assert.equal(activeRaf, null, 'failed must unsubscribe rAF after shake completes');
  assert.equal(timers.size, 0, 'failed settled state must hold zero wake timers (0Hz permanently)');

  driver.stop();
  assert.equal(activeRaf, null);
  assert.equal(timers.size, 0);
});

test('bakaAvatarStatusKey maps every state to a valid key across all 12 locales', () => {
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const states = ['idle', 'thinking', 'waiting-for-you', 'has-news', 'failed'];
  const keys = states.map((state) => bakaAvatarStatusKey(state));
  assert.equal(new Set(keys).size, 5);

  const catalogs = new Map(
    manifest.locales.map((locale) => [
      locale.tag,
      JSON.parse(readFileSync(join(localesDir, `${locale.tag}.json`), 'utf8')),
    ]),
  );

  for (const locale of manifest.locales) {
    const primary = catalogs.get(locale.tag);
    const parent = locale.overlay ? catalogs.get(locale.overlay) : null;
    for (const key of keys) {
      const value = primary[key] ?? parent?.[key];
      assert.equal(
        typeof value,
        'string',
        `Locale ${locale.tag} is missing translation for "${key}"`,
      );
      assert.ok(value.trim().length > 0, `Locale ${locale.tag} has empty value for "${key}"`);
    }
  }
});
