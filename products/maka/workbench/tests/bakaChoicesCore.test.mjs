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
  BAKA_CHOICE_DISMISS_ALL_CONFIRM_MS,
  BAKA_CHOICE_DOUBLE_CLICK_WINDOW_MS,
  bakaChoiceEntryKey,
  bakaChoiceItemKey,
  buildChoiceRespondInput,
  canSubmitChoice,
  classifyChoiceCardViewportPlacement,
  computeChoiceScrollOffset,
  createBakaChoiceDispatcher,
  createChoiceDraft,
  createChoicePointerClickState,
  deriveBakaActionQueue,
  deriveBakaChoiceViewportStrip,
  dismissAllBakaChoices,
  formatBakaChoicePlainText,
  formatBakaMessagePlainText,
  formatChoiceOptionDisplayLabels,
  formatChoiceResolutionSummary,
  handleBakaChoiceOptionPress,
  hasNewBakaActionQueueItems,
  initialChoiceFocusIndex,
  isBakaChoiceDismissed,
  isChoiceCardRectVisible,
  isOpenChoiceVisibleInViewport,
  isSingleActionChoice,
  mapBakaChoiceErrorKey,
  resolveBakaChoiceNavPosition,
  resolveOpenChoiceViewportPlacement,
  resolveChoiceSubmitDraft,
  setChoiceNote,
  stepBakaChoiceCyclic,
  stepBakaChoiceKeyboard,
  toggleChoiceOption,
} from '../app/bakaChoicesCore.ts';
import {
  bakaTurnActivity,
  bakaTurnEnding,
  bakaTurnReply,
  bakaTurnStartTimestamps,
  createBakaTranscriptCore,
  reportedImageSession,
} from '../app/bakaTranscriptCore.ts';
import { exportMessageFromBakaMessage } from '../app/messageExport.ts';
import { isBakaMessageExportable } from '../app/messageExportSelectionCore.ts';

const singlePrompt = {
  id: 'D12',
  prompt: 'How should we roll out v2?',
  mode: 'single',
  allowOther: true,
  options: [
    { id: 'canary', label: 'Canary 10%', description: 'Bake for 30 minutes first' },
    { id: 'full', label: 'Full rollout' },
  ],
};

const multiPrompt = {
  id: 'qa_targets',
  prompt: 'Which test suites should run?',
  mode: 'multi',
  allowOther: false,
  options: [
    { id: 'unit', label: 'Unit tests' },
    { id: 'e2e', label: 'End-to-end tests' },
    { id: 'lint', label: 'Lint & format' },
  ],
};

test('single choice draft supports selection switch, optional deselect with allowOther, and note-only submit', () => {
  let draft = createChoiceDraft();
  assert.equal(canSubmitChoice(singlePrompt, draft), false);
  assert.equal(buildChoiceRespondInput('s-baka', 12, singlePrompt, draft), null);

  draft = toggleChoiceOption(singlePrompt, draft, 'canary');
  assert.deepEqual(draft.selectedIds, ['canary']);
  assert.equal(canSubmitChoice(singlePrompt, draft), true);

  draft = toggleChoiceOption(singlePrompt, draft, 'full');
  assert.deepEqual(draft.selectedIds, ['full']);

  draft = toggleChoiceOption(singlePrompt, draft, 'full');
  assert.deepEqual(draft.selectedIds, []);
  assert.equal(canSubmitChoice(singlePrompt, draft), false);

  draft = setChoiceNote(draft, '  Wait until tomorrow morning.\nThen start the rollout.  ');
  assert.equal(canSubmitChoice(singlePrompt, draft), true);
  assert.deepEqual(buildChoiceRespondInput('s-baka', 12, singlePrompt, draft), {
    sessionId: 's-baka',
    sequence: 12,
    choiceId: 'D12',
    selectedOptionIds: [],
    note: 'Wait until tomorrow morning.\nThen start the rollout.',
  });

  const afterBad = toggleChoiceOption(singlePrompt, draft, 'unknown');
  assert.deepEqual(afterBad, draft);
});

test('multi choice draft toggles independently and ignores note when allowOther is false', () => {
  let draft = createChoiceDraft();
  draft = setChoiceNote(draft, 'extra note');
  assert.equal(canSubmitChoice(multiPrompt, draft), false);

  draft = toggleChoiceOption(multiPrompt, draft, 'unit');
  draft = toggleChoiceOption(multiPrompt, draft, 'lint');
  assert.deepEqual(draft.selectedIds, ['unit', 'lint']);
  assert.equal(canSubmitChoice(multiPrompt, draft), true);

  assert.deepEqual(buildChoiceRespondInput('s-baka', 5, multiPrompt, draft), {
    sessionId: 's-baka',
    sequence: 5,
    choiceId: 'qa_targets',
    selectedOptionIds: ['unit', 'lint'],
  });

  draft = toggleChoiceOption(multiPrompt, draft, 'unit');
  assert.deepEqual(draft.selectedIds, ['lint']);
});

test('resolved prompt blocks further selection and formats compact summary', () => {
  const resolved = {
    ...singlePrompt,
    resolution: {
      selectedOptionIds: ['canary'],
      selectedLabels: ['Canary 10%'],
      note: 'Watch p99',
      resolvedAt: 1700000000000,
      messageId: 'msg-1',
      turnId: 'turn-2',
    },
  };
  const draft = toggleChoiceOption(resolved, createChoiceDraft(), 'full');
  assert.deepEqual(draft.selectedIds, []);
  assert.equal(canSubmitChoice(resolved, { selectedIds: ['canary'], note: '' }), false);
  assert.equal(formatChoiceResolutionSummary(resolved.resolution), 'Canary 10%');
  assert.equal(
    formatChoiceResolutionSummary({
      selectedOptionIds: [],
      selectedLabels: [],
      note: 'Custom decision',
      resolvedAt: 1700000000000,
    }),
    'Custom decision',
  );
});

test('plain-text export projection hides internal slug, localizes cleanly, and preserves settled resolution', () => {
  const singleText = formatBakaChoicePlainText(singlePrompt, 12);
  assert.equal(
    singleText,
    [
      '[Choice · D12 · Single choice]',
      'How should we roll out v2?',
      '',
      '1. Canary 10% - Bake for 30 minutes first',
      '2. Full rollout',
      '',
      'Reply "D12 1" to choose (add a note like "D12 1 note", or reply "D12 other your reply").',
    ].join('\n'),
  );

  const multiText = formatBakaChoicePlainText(multiPrompt, 2);
  assert.equal(
    multiText,
    [
      '[Choice · D2 · Multiple choice]',
      'Which test suites should run?',
      '',
      '1. Unit tests',
      '2. End-to-end tests',
      '3. Lint & format',
      '',
      'Reply "D2 1,2" to choose.',
    ].join('\n'),
  );
  assert.equal(multiText.includes('qa_targets'), false);

  const combined = formatBakaMessagePlainText({
    sequence: 12,
    text: 'Checklist ready.',
    choices: singlePrompt,
  });
  assert.ok(combined.startsWith('Checklist ready.\n\n---\n\n[Choice · D12 · Single choice]'));

  const choiceOnly = formatBakaMessagePlainText({
    sequence: 2,
    text: '   ',
    choices: multiPrompt,
  });
  assert.ok(choiceOnly.startsWith('[Choice · D2 · Multiple choice]'));

  // Chinese choice card hides internal slug and renders natural Chinese copy.
  const zhPrompt = {
    id: 'wechat_preview_1230',
    prompt: '明天中午想吃什么？',
    mode: 'single',
    allowOther: true,
    options: [
      { id: 'sichuan', label: '川菜', description: '辣度适中，离公司近' },
      { id: 'japanese', label: '日料' },
    ],
  };
  const zhText = formatBakaChoicePlainText(zhPrompt, 3285);
  assert.equal(
    zhText,
    [
      '【请选择 · D3285 · 单选】',
      '明天中午想吃什么？',
      '',
      '1. 川菜：辣度适中，离公司近',
      '2. 日料',
      '',
      '直接回复「D3285 1」即可（附备注回「D3285 1 备注」；自定义回「D3285 其他 内容」）。',
    ].join('\n'),
  );
  assert.equal(zhText.includes('wechat_preview_1230'), false);
  assert.equal(zhText.includes('\u2014'), false);
  assert.equal(singleText.includes('\u2014'), false);

  const resolvedText = formatBakaChoicePlainText(
    {
      ...singlePrompt,
      resolution: {
        selectedOptionIds: ['canary'],
        selectedLabels: ['Canary 10%'],
        note: 'Check alerts',
        resolvedAt: 1700000000000,
      },
    },
    12,
  );
  assert.ok(resolvedText.includes('Selected: Canary 10%'));
  assert.ok(resolvedText.includes('Note: Check alerts'));
  assert.ok(!resolvedText.includes('Reply '));

  const msg = {
    sequence: 2,
    messageId: 'm-2',
    index: 0,
    text: '',
    choices: multiPrompt,
    at: 1700000000000,
    turnId: 't-1',
  };
  assert.equal(isBakaMessageExportable(msg), true);
  assert.equal(bakaTurnReply([msg]), multiPrompt.prompt);
  const exported = exportMessageFromBakaMessage(msg);
  assert.equal(exported.markdown, multiText);

  // Embedded newlines in prompt/label/description are collapsed cleanly
  const mlText = formatBakaChoicePlainText(
    {
      ...singlePrompt,
      prompt: 'How should we\nroll out v2?',
      options: [
        { id: 'canary', label: 'Canary\r\n10%', description: 'Bake\n30 min' },
        { id: 'full', label: 'Full rollout' },
      ],
    },
    12,
  );
  assert.equal(mlText.split('\n').length, 7);
  assert.ok(mlText.includes('[Choice · D12 · Single choice]\nHow should we roll out v2?'));
  assert.ok(mlText.includes('1. Canary 10% - Bake 30 min'));
});

test('mapBakaChoiceErrorKey maps known backend and rejection reasons cleanly', () => {
  assert.equal(
    mapBakaChoiceErrorKey('workspace_unavailable'),
    'Workspace is unavailable right now. Try again.',
  );
  assert.equal(
    mapBakaChoiceErrorKey({ reason: 'model_unavailable' }),
    'Model is unavailable right now. Try again.',
  );
  assert.equal(
    mapBakaChoiceErrorKey(new Error('baka_choice_option_invalid')),
    'That option is no longer valid.',
  );
  assert.equal(
    mapBakaChoiceErrorKey('baka_choice_note_too_long'),
    'Your note is too long. Shorten it and try again.',
  );
  assert.equal(
    mapBakaChoiceErrorKey('unexpected_failure'),
    'Could not submit your decision. Try again.',
  );
});

function createMockBakaHost(initialMessages) {
  let storedMessages = initialMessages.map((m) => structuredClone(m));
  let headResolution = null;
  let headResolutions = [];
  let pageQueries = 0;
  let emitWatch = null;

  const host = {
    async query(_ep, _method, input) {
      if (input.limit === 0) {
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through: storedMessages.length,
          choiceResolution: headResolution,
          choiceResolutions: headResolutions,
          messages: [],
        };
      }
      pageQueries += 1;
      return {
        sessionId: 'baka-1',
        isBaka: true,
        through: storedMessages.length,
        choiceResolution: headResolution,
        choiceResolutions: headResolutions,
        nextAfter: null,
        messages: storedMessages
          .filter((m) => m.sequence > (input.after ?? 0))
          .map((m) => structuredClone(m)),
      };
    },
    async subscribe() {
      return {
        async next() {
          return await new Promise((resolve) => {
            emitWatch = resolve;
          });
        },
        async close() {},
      };
    },
  };

  return {
    host,
    getPageQueries: () => pageQueries,
    setStoredMessages: (next) => {
      storedMessages = next.map((m) => structuredClone(m));
    },
    setHeadResolutions: (ring) => {
      headResolutions = ring.map((u) => structuredClone(u));
      headResolution = headResolutions.at(-1) ?? null;
    },
    emit: () => emitWatch?.({ sessionId: 'baka-1' }),
  };
}

test('a single outbox update survives a failed page read without duplicating earlier replies', async (t) => {
  const first = { sequence: 1, messageId: 'm1', index: 0, text: 'A', at: 1, turnId: 't' };
  const second = { ...first, sequence: 2, messageId: 'm2', text: 'B', turnId: 't2' };
  const mock = createMockBakaHost([first]);
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    async () => {},
  );
  t.after(() => core.close());
  await new Promise(setImmediate);
  assert.deepEqual(core.forTurn('t'), [first]);
  const query = mock.host.query;
  mock.host.query = async (endpoint, method, input) => {
    if (input.limit !== 0) {
      mock.host.query = query;
      throw new Error('connection interrupted');
    }
    return query(endpoint, method, input);
  };
  mock.setStoredMessages([first, second]);
  mock.emit();
  await new Promise(setImmediate);
  assert.deepEqual(core.forTurn('t'), [first]);
  assert.deepEqual(core.forTurn('t2'), [second]);
  assert.equal(
    bakaTurnEnding({
      finished: true,
      outcome: 'completed',
      sent: core.forTurn('t2').length > 0,
      activity: 'awake',
    }),
    'replied',
  );
});

test('a transport failure on an open stream reconnects and catches up without a wake-up', async (t) => {
  const reply = { sequence: 1, messageId: 'm1', index: 0, text: 'A', at: 1, turnId: 't' };
  const mock = createMockBakaHost([]);
  const subscribe = mock.host.subscribe;
  mock.host.subscribe = async () => ({
    async next() {
      mock.setStoredMessages([reply]);
      throw new Error('connection interrupted');
    },
    async close() {
      mock.host.subscribe = subscribe;
    },
  });
  const delays = [];
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    async (ms) => {
      delays.push(ms);
    },
  );
  t.after(() => core.close());
  await new Promise(setImmediate);
  assert.deepEqual(core.latest(), reply);
  assert.deepEqual(delays, [500]);
});

test('a cancelled outbox read replaces the invalid stream without waiting for read retries', async (t) => {
  const reply = { sequence: 1, messageId: 'm1', index: 0, text: 'A', at: 1, turnId: 't' };
  const mock = createMockBakaHost([reply]);
  const query = mock.host.query;
  const subscribe = mock.host.subscribe;
  mock.host.subscribe = async () => {
    mock.host.subscribe = subscribe;
    mock.host.query = async () => {
      throw new Error('client subscription cancelled');
    };
    return {
      async next() {
        return null;
      },
      async close() {
        mock.host.query = query;
      },
    };
  };
  const delays = [];
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    async (ms) => {
      delays.push(ms);
    },
  );
  t.after(() => core.close());
  await new Promise(setImmediate);
  assert.deepEqual(core.latest(), reply);
  assert.deepEqual(delays, []);
});

test('a failed subscription can recover and load existing replies without a new event', async (t) => {
  const reply = { sequence: 1, messageId: 'm1', index: 0, text: 'A', at: 1, turnId: 't' };
  const mock = createMockBakaHost([reply]);
  const subscribe = mock.host.subscribe;
  mock.host.subscribe = async () => {
    mock.host.subscribe = subscribe;
    throw new Error('connection interrupted');
  };
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    async () => {},
  );
  t.after(() => core.close());
  await new Promise(setImmediate);
  assert.deepEqual(core.forTurn('t'), [reply]);
});

test('closing during read backoff leaves the transcript untouched', async () => {
  const mock = createMockBakaHost([
    { sequence: 1, messageId: 'm1', index: 0, text: 'A', at: 1, turnId: 't' },
  ]);
  const query = mock.host.query;
  mock.host.query = async () => {
    mock.host.query = query;
    throw new Error('connection interrupted');
  };
  const pause = Promise.withResolvers();
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    () => pause.promise,
    () => 'baka-1',
  );
  await new Promise(setImmediate);
  core.close();
  pause.resolve();
  await new Promise(setImmediate);
  assert.equal(core.latest(), null);
  assert.equal(mock.getPageQueries(), 0);
});

test('bakaTranscriptCore applies coalesced multi-card ring buffer updates without full page rescan', async () => {
  const card2 = { ...singlePrompt, id: 'D2', resolution: null };
  const card3 = { ...multiPrompt, id: 'qa_targets', resolution: null };
  const mock = createMockBakaHost([
    { sequence: 1, messageId: 'm-1', index: 0, text: 'Intro', at: 1000, turnId: 'turn-1' },
    {
      sequence: 2,
      messageId: 'm-2',
      index: 0,
      text: 'Card 2',
      choices: card2,
      at: 1100,
      turnId: 'turn-1',
    },
    {
      sequence: 3,
      messageId: 'm-3',
      index: 0,
      text: 'Card 3',
      choices: card3,
      at: 1200,
      turnId: 'turn-2',
    },
  ]);

  const core = createBakaTranscriptCore(mock.host, 'baka-1', () => {});
  await core.started;
  await new Promise((r) => setTimeout(r, 15));

  const queriesAfterBoot = mock.getPageQueries();
  assert.equal(core.forTurn('turn-1')[1].choices.resolution, null);
  assert.equal(core.forTurn('turn-2')[0].choices.resolution, null);

  // Two DIFFERENT cards (seq=2 and seq=3) settle before the watch delivers a single coalesced
  // wake carrying rev 1 and rev 2 in the bounded ring buffer (head.choiceResolution only holds rev 2).
  const res2 = {
    selectedOptionIds: ['canary'],
    selectedLabels: ['Canary 10%'],
    note: 'watch p99',
    resolvedAt: 2000,
    messageId: 'u-2',
    turnId: 't-u2',
  };
  const res3 = {
    selectedOptionIds: ['unit', 'e2e'],
    selectedLabels: ['Unit tests', 'End-to-end tests'],
    resolvedAt: 2100,
    messageId: 'u-3',
    turnId: null,
  };
  mock.setHeadResolutions([
    { revision: 1, sequence: 2, turnId: 'turn-1', choiceId: 'D2', resolution: res2 },
    { revision: 2, sequence: 3, turnId: 'turn-2', choiceId: 'qa_targets', resolution: res3 },
  ]);
  mock.emit();
  await new Promise((r) => setTimeout(r, 20));

  // Both distinct cards MUST be updated losslessly from the ring buffer with ZERO page rescans.
  assert.deepEqual(core.forTurn('turn-1')[1].choices.resolution, res2);
  assert.deepEqual(core.forTurn('turn-2')[0].choices.resolution, res3);
  assert.equal(
    mock.getPageQueries(),
    queriesAfterBoot,
    'ring buffer recovery must not trigger a full page catchUp',
  );

  core.close();
});

test('bakaTranscriptCore keeps watch/sync as SSOT so local AlreadyResolved never drops peer card resolution and overflow falls back to catchUp', async () => {
  const card2 = { ...singlePrompt, id: 'D2', resolution: null };
  const card3 = { ...multiPrompt, id: 'qa_targets', resolution: null };
  const initial = [
    { sequence: 1, messageId: 'm-1', index: 0, text: 'Intro', at: 1000, turnId: 'turn-1' },
    {
      sequence: 2,
      messageId: 'm-2',
      index: 0,
      text: 'Card 2',
      choices: card2,
      at: 1100,
      turnId: 'turn-1',
    },
    {
      sequence: 3,
      messageId: 'm-3',
      index: 0,
      text: 'Card 3',
      choices: card3,
      at: 1200,
      turnId: 'turn-2',
    },
  ];
  const mock = createMockBakaHost(initial);

  const core = createBakaTranscriptCore(mock.host, 'baka-1', () => {});
  await core.started;
  await new Promise((r) => setTimeout(r, 15));
  const queriesAfterBoot = mock.getPageQueries();

  // 1. Card A (seq=2) settles at rev=1 via watch/sync.
  const resA = {
    selectedOptionIds: ['full'],
    selectedLabels: ['Full rollout'],
    resolvedAt: 3000,
    messageId: 'u-a',
    turnId: 't-a',
  };
  mock.setHeadResolutions([
    { revision: 1, sequence: 2, turnId: 'turn-1', choiceId: 'D2', resolution: resA },
  ]);
  mock.emit();
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(core.forTurn('turn-1')[1].choices.resolution, resA);

  // 2. Peer resolves Card B (seq=3) at rev=2; before watch arrives, local client clicks old Card A
  //    and receives AlreadyResolved -> calls applyChoiceResolution without mutating revision.
  const resB = {
    selectedOptionIds: ['unit'],
    selectedLabels: ['Unit tests'],
    resolvedAt: 3500,
    messageId: 'u-b',
    turnId: 't-b',
  };
  assert.equal(core.applyChoiceResolution(2, 'D2', resA, 'turn-1'), true);

  // When sync delivers the rev=2 ring buffer, Card B MUST still be applied (never skipped!) with 0 rescans.
  mock.setHeadResolutions([
    { revision: 1, sequence: 2, turnId: 'turn-1', choiceId: 'D2', resolution: resA },
    { revision: 2, sequence: 3, turnId: 'turn-2', choiceId: 'qa_targets', resolution: resB },
  ]);
  mock.emit();
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(
    core.forTurn('turn-2')[0].choices.resolution,
    resB,
    'peer card B resolution at rev=2 must not be lost after local AlreadyResolved patch',
  );
  assert.equal(mock.getPageQueries(), queriesAfterBoot);

  // 3. Gap exceeding the 16-entry ring buffer (local rev=2, ring starts at rev=5..20) falls back to catchUp.
  const card4 = { ...multiPrompt, id: 'D4', resolution: null };
  const evictedRes4 = {
    selectedOptionIds: ['lint'],
    selectedLabels: ['Lint & format'],
    resolvedAt: 4000,
    messageId: 'u-evicted-4',
    turnId: 't-evicted-4',
  };
  mock.setStoredMessages([
    initial[0],
    { ...initial[1], choices: { ...card2, resolution: resA } },
    { ...initial[2], choices: { ...card3, resolution: resB } },
    {
      sequence: 4,
      messageId: 'm-4',
      index: 0,
      text: 'Card 4',
      choices: { ...card4, resolution: evictedRes4 },
      at: 1300,
      turnId: 'turn-2',
    },
  ]);
  const overflowRing = Array.from({ length: 16 }, (_, idx) => ({
    revision: 5 + idx,
    sequence: 99 + idx,
    turnId: 'turn-other',
    choiceId: `D${99 + idx}`,
    resolution: resA,
  }));
  mock.setHeadResolutions(overflowRing);
  mock.emit();
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    mock.getPageQueries() > queriesAfterBoot,
    'gap beyond 16-entry ring buffer must trigger full catchUp rebuild',
  );
  assert.deepEqual(
    core.forTurn('turn-2')[1].choices.resolution,
    evictedRes4,
    'evicted card 4 resolution must be recovered via full catchUp',
  );

  core.close();
});

test('in-flight catchUp returning an older unresolved snapshot never overwrites a locally patched resolution', async () => {
  const card2 = { ...singlePrompt, id: 'D2', resolution: null };
  let releaseDelayedPage = null;
  let pageCallCount = 0;
  let emitWatch = null;

  const host = {
    async query(_ep, _method, input) {
      if (input.limit === 0) {
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through: pageCallCount === 0 ? 1 : 2,
          choiceResolution: null,
          choiceResolutions: [],
          messages: [],
        };
      }
      pageCallCount += 1;
      if (pageCallCount === 1) {
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through: 1,
          nextAfter: null,
          messages: [
            { sequence: 1, messageId: 'm-1', index: 0, text: 'Intro', at: 1000, turnId: 'turn-1' },
          ],
        };
      }
      // Second page fetch stalls mid-flight while returning an older snapshot where Card 2 is still null.
      await new Promise((resolve) => {
        releaseDelayedPage = resolve;
      });
      return {
        sessionId: 'baka-1',
        isBaka: true,
        through: 2,
        nextAfter: null,
        messages: [
          {
            sequence: 2,
            messageId: 'm-2',
            index: 0,
            text: 'Card 2',
            choices: structuredClone(card2),
            at: 1100,
            turnId: 'turn-1',
          },
        ],
      };
    },
    async subscribe() {
      return {
        async next() {
          return await new Promise((resolve) => {
            emitWatch = resolve;
          });
        },
        async close() {},
      };
    },
  };

  const core = createBakaTranscriptCore(host, 'baka-1', () => {});
  await core.started;
  await new Promise((r) => setTimeout(r, 15));

  // Trigger a second catchUp page fetch and pause it in flight.
  emitWatch({ sessionId: 'baka-1' });
  await new Promise((r) => setTimeout(r, 15));
  assert.ok(releaseDelayedPage, 'second page fetch should be in flight');

  // While the stale page fetch is still awaiting, a terminal resolution for Card 2 arrives locally.
  const settled = {
    selectedOptionIds: ['canary'],
    selectedLabels: ['Canary 10%'],
    resolvedAt: 5000,
    messageId: 'u-settled-2',
    turnId: 't-settled-2',
  };
  core.applyChoiceResolution(2, 'D2', settled, 'turn-1');

  // Now the delayed older snapshot arrives with choices.resolution === null -> MUST NOT regress!
  releaseDelayedPage();
  await new Promise((r) => setTimeout(r, 20));

  const msgs = core.forTurn('turn-1');
  assert.equal(msgs.length, 2);
  assert.deepEqual(
    msgs[1].choices.resolution,
    settled,
    'in-flight catchUp with older snapshot must preserve settled choice resolution',
  );

  core.close();
});

test('settled summary joins multi-select with middle dot and disambiguates duplicate labels via description then id', () => {
  assert.equal(
    formatChoiceResolutionSummary(
      {
        selectedOptionIds: ['unit', 'lint'],
        selectedLabels: ['Unit tests', 'Lint & format'],
        resolvedAt: 1700000000000,
      },
      multiPrompt,
    ),
    'Unit tests · Lint & format',
  );

  const dupWithUniqueDescriptions = {
    id: 'region_approve',
    prompt: 'Which region should deploy?',
    mode: 'multi',
    options: [
      { id: 'prod_us', label: 'Approve', description: 'US East' },
      { id: 'prod_eu', label: 'Approve', description: 'EU West' },
    ],
  };
  assert.equal(
    formatChoiceResolutionSummary(
      {
        selectedOptionIds: ['prod_us', 'prod_eu'],
        selectedLabels: ['Approve', 'Approve'],
        resolvedAt: 1700000000000,
      },
      dupWithUniqueDescriptions,
    ),
    'Approve (US East) · Approve (EU West)',
  );

  const dupWithCollidingOrMissingDescriptions = {
    id: 'dup_desc',
    prompt: 'Choose target',
    mode: 'multi',
    options: [
      { id: 'a', label: 'Approve', description: 'Production' },
      { id: 'b', label: 'Approve', description: 'Production' },
      { id: 'c', label: 'Approve' },
      { id: 'd', label: 'Reject', description: 'Abort rollout' },
    ],
  };
  assert.deepEqual(
    formatChoiceOptionDisplayLabels(
      {
        selectedOptionIds: ['a', 'c', 'd'],
        selectedLabels: ['Approve', 'Approve', 'Reject'],
      },
      dupWithCollidingOrMissingDescriptions,
    ),
    ['Approve (a)', 'Approve (c)', 'Reject'],
  );

  // Cross-field collision (item 1 has id="default" with no description; item 2 has
  // description="default" with id="custom"): group-level policy falls back to id for the whole group.
  const crossFieldCollision = {
    id: 'cross_field',
    prompt: 'Deploy strategy',
    mode: 'multi',
    options: [
      { id: 'default', label: 'Deploy' },
      { id: 'custom', label: 'Deploy', description: 'default' },
    ],
  };
  assert.equal(
    formatChoiceResolutionSummary(
      {
        selectedOptionIds: ['default', 'custom'],
        selectedLabels: ['Deploy', 'Deploy'],
        resolvedAt: 1700000000000,
      },
      crossFieldCollision,
    ),
    'Deploy (default) · Deploy (custom)',
  );
});

test('keyboard state machine enforces two-step Enter confirmation in single and multi modes', () => {
  // Single choice: up/down wraps, first Enter selects, second Enter confirms, moving resets to select-first.
  let state = { focusedIndex: -1, draft: createChoiceDraft() };
  let step = stepBakaChoiceKeyboard(singlePrompt, state, 'down');
  assert.equal(step.focusedIndex, 0);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, true);

  step = stepBakaChoiceKeyboard(singlePrompt, state, 'down');
  assert.equal(step.focusedIndex, 1);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['full']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(singlePrompt, state, 'enter');
  assert.equal(step.submit, true);

  assert.equal(
    stepBakaChoiceKeyboard(singlePrompt, { focusedIndex: 0, draft: createChoiceDraft() }, 'up')
      .focusedIndex,
    1,
  );
  assert.equal(initialChoiceFocusIndex(singlePrompt, { selectedIds: ['full'], note: '' }), 1);

  // Multi choice: Space toggles independently; Enter submits existing selection without toggling focused item.
  let multiState = { focusedIndex: 0, draft: createChoiceDraft() };
  step = stepBakaChoiceKeyboard(multiPrompt, multiState, 'space');
  assert.deepEqual(step.draft.selectedIds, ['unit']);
  assert.equal(step.submit, false);
  multiState = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(multiPrompt, multiState, 'down');
  multiState = { focusedIndex: step.focusedIndex, draft: step.draft };
  step = stepBakaChoiceKeyboard(multiPrompt, multiState, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['unit']);
  assert.equal(step.submit, true);

  // Multi choice pure Arrow+Enter: first Enter selects when nothing is selected, second Enter submits.
  let emptyMulti = { focusedIndex: 1, draft: createChoiceDraft() };
  step = stepBakaChoiceKeyboard(multiPrompt, emptyMulti, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['e2e']);
  assert.equal(step.submit, false);
  emptyMulti = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBakaChoiceKeyboard(multiPrompt, emptyMulti, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['e2e']);
  assert.equal(step.submit, true);

  // Settled prompt blocks keyboard actions.
  const settledPrompt = {
    ...singlePrompt,
    resolution: {
      selectedOptionIds: ['canary'],
      selectedLabels: ['Canary 10%'],
      resolvedAt: 1700000000000,
    },
  };
  assert.equal(
    stepBakaChoiceKeyboard(
      settledPrompt,
      { focusedIndex: 0, draft: { selectedIds: ['canary'], note: '' } },
      'enter',
    ).handled,
    false,
  );
});

test('single-choice double-click submits without allowOther deselect bug, blocks triple-click, and never fires in multi mode', () => {
  const click1 = handleBakaChoiceOptionPress(
    singlePrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'canary',
    1000,
  );
  assert.deepEqual(click1.draft.selectedIds, ['canary']);
  assert.equal(click1.submit, false);

  const click2 = handleBakaChoiceOptionPress(
    singlePrompt,
    click1.draft,
    click1.nextClickState,
    'canary',
    1000 + BAKA_CHOICE_DOUBLE_CLICK_WINDOW_MS - 50,
  );
  assert.deepEqual(click2.draft.selectedIds, ['canary']);
  assert.equal(click2.submit, true);

  // Immediate 3rd click cannot re-trigger a second double-click submit.
  const click3 = handleBakaChoiceOptionPress(
    singlePrompt,
    click2.draft,
    click2.nextClickState,
    'canary',
    1400,
  );
  assert.equal(click3.submit, false);

  // Slow click (> window) deselects allowOther option; quick re-click reselects without auto-submitting.
  const slowDeselect = handleBakaChoiceOptionPress(
    singlePrompt,
    click1.draft,
    click1.nextClickState,
    'canary',
    1000 + BAKA_CHOICE_DOUBLE_CLICK_WINDOW_MS + 100,
  );
  assert.deepEqual(slowDeselect.draft.selectedIds, []);
  assert.equal(slowDeselect.submit, false);

  const reselect = handleBakaChoiceOptionPress(
    singlePrompt,
    slowDeselect.draft,
    slowDeselect.nextClickState,
    'canary',
    1600,
  );
  assert.deepEqual(reselect.draft.selectedIds, ['canary']);
  assert.equal(reselect.submit, false);

  // Multi-choice double-click toggles without auto-submitting.
  const m1 = handleBakaChoiceOptionPress(
    multiPrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'unit',
    1000,
  );
  const m2 = handleBakaChoiceOptionPress(multiPrompt, m1.draft, m1.nextClickState, 'unit', 1150);
  assert.deepEqual(m2.draft.selectedIds, []);
  assert.equal(m2.submit, false);
});

test('single-option CTA, dismissedBy formatting, action queue derivation, and closed error mapping', () => {
  const ctaPrompt = {
    id: 'dns_cutover',
    prompt: 'Switch DNS to 10.0.0.1',
    mode: 'single',
    options: [{ id: 'done', label: 'Done', description: 'After TTL propagates' }],
    allowOther: false,
  };
  assert.equal(isSingleActionChoice(ctaPrompt), true);
  assert.equal(isSingleActionChoice(singlePrompt), false);
  assert.equal(isSingleActionChoice({ ...ctaPrompt, mode: 'multi' }), false);

  const ctaWithOther = { ...ctaPrompt, allowOther: true };
  const noteDraft = setChoiceNote(createChoiceDraft(), '暂时无法完成');
  const noteOnlyPayload = buildChoiceRespondInput(
    'baka-1',
    3,
    ctaWithOther,
    resolveChoiceSubmitDraft(ctaWithOther, noteDraft, false),
  );
  assert.deepEqual(noteOnlyPayload, {
    sessionId: 'baka-1',
    sequence: 3,
    choiceId: 'dns_cutover',
    selectedOptionIds: [],
    note: '暂时无法完成',
  });
  const ctaPayload = buildChoiceRespondInput(
    'baka-1',
    3,
    ctaWithOther,
    resolveChoiceSubmitDraft(ctaWithOther, noteDraft, true),
  );
  assert.deepEqual(ctaPayload, {
    sessionId: 'baka-1',
    sequence: 3,
    choiceId: 'dns_cutover',
    selectedOptionIds: ['done'],
    note: '暂时无法完成',
  });

  const dismissedByBaka = {
    ...ctaPrompt,
    resolution: {
      selectedOptionIds: [],
      selectedLabels: [],
      note: 'Superseded by 10.0.0.9',
      resolvedAt: 1700000000000,
      dismissedBy: 'baka',
    },
  };
  assert.equal(isBakaChoiceDismissed(dismissedByBaka.resolution), true);
  const dismissedBySystem = {
    ...singlePrompt,
    id: 'D4',
    resolution: {
      selectedOptionIds: [],
      selectedLabels: [],
      note: 'Expired after 24h',
      resolvedAt: 910,
      dismissedBy: 'system',
    },
  };
  assert.equal(isBakaChoiceDismissed(dismissedBySystem.resolution), true);
  assert.match(formatBakaChoicePlainText(dismissedBySystem, 4), /Closed: Expired after 24h/);
  assert.equal(
    isBakaChoiceDismissed({
      selectedOptionIds: ['done'],
      selectedLabels: ['Done'],
      resolvedAt: 1700000000001,
    }),
    false,
  );
  assert.match(formatBakaChoicePlainText(dismissedByBaka, 3), /Closed: Superseded by 10\.0\.0\.9/);
  assert.match(
    formatBakaChoicePlainText(
      {
        ...dismissedByBaka,
        resolution: { ...dismissedByBaka.resolution, note: null, dismissedBy: 'user' },
      },
      3,
    ),
    /Closed\./,
  );
  assert.equal(
    mapBakaChoiceErrorKey('baka_choice_already_resolved'),
    'This item is already closed.',
  );

  const queue = deriveBakaActionQueue(
    [
      { sequence: 2, at: 20, choices: dismissedByBaka },
      { sequence: 3, at: 30, choices: ctaPrompt },
    ],
    [
      { id: 'w-run', title: 'Indexing repo', activity: 'working' },
      { id: 'w-wait', title: 'Approve deploy', activity: 'waiting' },
    ],
  );
  assert.equal(queue.totalCount, 2);
  assert.equal(queue.isEmpty, false);
  assert.equal(queue.firstSummary, 'Switch DNS to 10.0.0.1');
  assert.deepEqual(queue.itemKeys, ['c:3:dns_cutover', 'w:w-wait']);
  assert.equal(hasNewBakaActionQueueItems(new Set(['c:3:dns_cutover']), queue.itemKeys), true);
  assert.equal(
    hasNewBakaActionQueueItems(new Set(['c:3:dns_cutover', 'w:w-wait']), queue.itemKeys),
    false,
  );
});

test('createBakaChoiceDispatcher runs distinct cards D1 and D2 concurrently without blocking', async () => {
  const resolvers = new Map();
  const calls = [];
  const dispatcher = createBakaChoiceDispatcher((method, input) => {
    calls.push(`${method}:${input.sequence}`);
    return new Promise((resolve) => {
      resolvers.set(input.sequence, resolve);
    });
  });

  const p1 = dispatcher.submit({
    sessionId: 'baka-1',
    sequence: 1,
    choiceId: 'deploy',
    selectedOptionIds: ['canary'],
  });
  const p2 = dispatcher.dismiss({
    sessionId: 'baka-1',
    sequence: 2,
    choiceId: 'dns_cutover',
  });
  // Duplicate concurrent click on the exact same card (seq 1) coalesces onto p1.
  const p1Dup = dispatcher.submit({
    sessionId: 'baka-1',
    sequence: 1,
    choiceId: 'deploy',
    selectedOptionIds: ['canary'],
  });

  assert.deepEqual(calls, ['respondBakaChoice:1', 'dismissBakaChoice:2']);
  assert.equal(p1Dup, p1);

  // Conflicting action on the same card (dismiss while submit is in flight) must reject,
  // never returning the submit promise typed as a dismiss result.
  await assert.rejects(
    dispatcher.dismiss({ sessionId: 'baka-1', sequence: 1, choiceId: 'deploy' }),
    /baka_choice_action_in_flight/,
  );
  assert.deepEqual(calls, ['respondBakaChoice:1', 'dismissBakaChoice:2']);

  // Resolve D2 before D1 to prove both cards execute independently in parallel.
  resolvers.get(2)({
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: {
            kind: 'success',
            value: {
              kind: 'dismissed',
              sequence: 2,
              choiceId: 'dns_cutover',
              resolution: {
                selectedOptionIds: [],
                selectedLabels: [],
                resolvedAt: 20,
                dismissedBy: 'user',
              },
              choiceResolutionRevision: 1,
            },
          },
        },
      },
    },
  });
  const r2 = await p2;
  assert.equal(r2.kind, 'dismissed');
  assert.equal(r2.resolution.dismissedBy, 'user');

  resolvers.get(1)({
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: {
            kind: 'success',
            value: {
              kind: 'resolved',
              sequence: 1,
              choiceId: 'deploy',
              resolution: {
                selectedOptionIds: ['canary'],
                selectedLabels: ['Canary'],
                resolvedAt: 21,
              },
              messageId: 'm1',
              choiceResolutionRevision: 2,
            },
          },
        },
      },
    },
  });
  const r1 = await p1;
  assert.equal(r1.kind, 'resolved');
  assert.equal(r1.sequence, 1);
});

test('1/N cyclic card navigation hides on single or settled cards and wraps cleanly across multiple open cards', () => {
  const c1 = {
    sequence: 10,
    turnId: 'turn-1',
    at: 1000,
    choices: { ...singlePrompt, id: 'D10', prompt: 'Pick rollout strategy', resolution: null },
  };
  const c2 = {
    sequence: 12,
    turnId: 'turn-2',
    at: 2000,
    choices: { ...multiPrompt, id: 'D12', prompt: 'Select release checks', resolution: null },
  };
  const c3 = {
    sequence: 15,
    turnId: 'turn-3',
    at: 3000,
    choices: {
      id: 'D15',
      prompt: 'Approve database migration?',
      mode: 'single',
      options: [{ id: 'approve', label: 'Approve migration' }],
      resolution: null,
    },
  };
  const decided = {
    sequence: 8,
    turnId: 'turn-0',
    at: 800,
    choices: {
      ...singlePrompt,
      id: 'D8',
      resolution: {
        selectedOptionIds: ['canary'],
        selectedLabels: ['Canary 10%'],
        resolvedAt: 900,
      },
    },
  };
  const dismissed = {
    sequence: 9,
    turnId: 'turn-0b',
    at: 850,
    choices: {
      ...singlePrompt,
      id: 'D9',
      resolution: {
        selectedOptionIds: [],
        selectedLabels: [],
        resolvedAt: 860,
        dismissedBy: 'user',
      },
    },
  };

  // Single open card: no navigation controls.
  assert.equal(resolveBakaChoiceNavPosition([decided, c1, dismissed], 10, 'D10'), null);
  assert.equal(resolveBakaChoiceNavPosition([decided, c1, dismissed], 8, 'D8'), null);
  assert.equal(resolveBakaChoiceNavPosition([decided, c1, dismissed], 9, 'D9'), null);

  // Multiple open cards: decided/dismissed cards are excluded from count and cyclic order.
  const queue = [decided, c1, dismissed, c2, c3];
  const nav1 = resolveBakaChoiceNavPosition(queue, 10, 'D10');
  assert.ok(nav1);
  assert.equal(nav1.index, 1);
  assert.equal(nav1.total, 3);
  assert.equal(nav1.prev.sequence, 15);
  assert.equal(nav1.next.sequence, 12);

  const nav2 = resolveBakaChoiceNavPosition(queue, 12, 'D12');
  assert.ok(nav2);
  assert.equal(nav2.index, 2);
  assert.equal(nav2.total, 3);
  assert.equal(nav2.prev.sequence, 10);
  assert.equal(nav2.next.sequence, 15);

  const nav3 = resolveBakaChoiceNavPosition(queue, 15, 'D15');
  assert.ok(nav3);
  assert.equal(nav3.index, 3);
  assert.equal(nav3.total, 3);
  assert.equal(nav3.prev.sequence, 12);
  assert.equal(nav3.next.sequence, 10);

  // Settled cards never get nav metadata even when openCount > 1.
  assert.equal(resolveBakaChoiceNavPosition(queue, 8, 'D8'), null);
  assert.equal(resolveBakaChoiceNavPosition(queue, 9, 'D9'), null);

  // Cyclic stepper helper handles null focus and wrap-around.
  assert.equal(stepBakaChoiceCyclic(queue, null, 1)?.sequence, 10);
  assert.equal(stepBakaChoiceCyclic(queue, null, -1)?.sequence, 15);
  assert.equal(stepBakaChoiceCyclic(queue, bakaChoiceItemKey(15, 'D15'), 1)?.sequence, 10);
  assert.equal(stepBakaChoiceCyclic(queue, bakaChoiceItemKey(10, 'D10'), -1)?.sequence, 15);
  assert.equal(stepBakaChoiceCyclic([decided, dismissed], null, 1), null);
});

test('isChoiceCardRectVisible requires meaningful overlap and rejects barely-peeking or off-screen cards', () => {
  const viewport = { top: 100, height: 600 }; // [100, 700]
  assert.equal(isChoiceCardRectVisible({ top: 200, height: 150 }, viewport), true);
  assert.equal(isChoiceCardRectVisible({ top: 660, height: 150 }, viewport), true); // 40px visible
  assert.equal(isChoiceCardRectVisible({ top: 690, height: 150 }, viewport), false); // only 10px peeking
  assert.equal(isChoiceCardRectVisible({ top: -100, height: 150 }, viewport), false); // completely above
  assert.equal(isChoiceCardRectVisible({ top: 700, height: 150 }, viewport), false); // completely below
  // Small compact/terminal card (32px tall): threshold caps at 50% (16px).
  assert.equal(isChoiceCardRectVisible({ top: 682, height: 32 }, viewport), true); // 18px >= 16px
  assert.equal(isChoiceCardRectVisible({ top: 690, height: 32 }, viewport), false); // 10px < 16px
  assert.equal(isChoiceCardRectVisible({ top: Number.NaN, height: 100 }, viewport), false);
  assert.equal(isChoiceCardRectVisible({ top: 200, height: 0 }, viewport), false);
});

test('viewport-aware strip hides when all open choices are visible, shows when scrolled off or in cold history, and drops settled cards', () => {
  const cold = {
    sequence: 2,
    turnId: 'turn-cold',
    at: 200,
    choices: {
      ...singlePrompt,
      id: 'D2',
      prompt: 'Older page rollout approval\nsecond line',
      resolution: null,
    },
  };
  const c1 = {
    sequence: 10,
    turnId: 'turn-1',
    at: 1000,
    choices: { ...singlePrompt, id: 'D10', prompt: 'Pick rollout strategy', resolution: null },
  };
  const c2 = {
    sequence: 12,
    turnId: 'turn-2',
    at: 2000,
    choices: { ...multiPrompt, id: 'D12', prompt: 'Select release checks', resolution: null },
  };
  const settled = {
    sequence: 14,
    turnId: 'turn-3',
    at: 3000,
    choices: {
      ...singlePrompt,
      id: 'D14',
      prompt: 'Already handled',
      resolution: {
        selectedOptionIds: ['canary'],
        selectedLabels: ['Canary 10%'],
        resolvedAt: 3100,
      },
    },
  };
  const dismissed = {
    sequence: 16,
    turnId: 'turn-4',
    at: 4000,
    choices: {
      ...singlePrompt,
      id: 'D16',
      prompt: 'Dismissed card',
      resolution: {
        selectedOptionIds: [],
        selectedLabels: [],
        resolvedAt: 4100,
        dismissedBy: 'baka',
      },
    },
  };

  // 1. All open choices visible in viewport -> strip auto-hides (zero screen space).
  const allVisibleSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
  };
  const hiddenStrip = deriveBakaChoiceViewportStrip([c1, c2, settled, dismissed], allVisibleSnap);
  assert.equal(hiddenStrip.visible, false);
  assert.equal(hiddenStrip.openCount, 2);
  assert.equal(hiddenStrip.offViewportCount, 0);
  assert.equal(hiddenStrip.activeChoice, null);

  // 2. Partial scroll: turn-1 scrolled above viewport, turn-2 still visible -> strip shows.
  const partialSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-2')]),
    orderedEntryKeys: [bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')],
  };
  const partialStrip = deriveBakaChoiceViewportStrip([c1, c2, settled], partialSnap);
  assert.equal(partialStrip.visible, true);
  assert.equal(partialStrip.openCount, 2);
  assert.equal(partialStrip.offViewportCount, 1);
  assert.equal(partialStrip.activeChoice?.sequence, 10);
  assert.equal(partialStrip.summary, 'Pick rollout strategy');
  assert.equal(partialStrip.activeIsColdHistory, false);

  // Only turn-1 is above viewport and turn-2 is visible at the bottom: ↑ jumps to 10, ↓ is disabled (null).
  assert.equal(partialStrip.prevTarget?.sequence, 10);
  assert.equal(partialStrip.nextTarget, null);

  // 3. Tall turn edge case: row is in visibleRowKeys, but measuredCardPlacement says card is below viewport.
  const tallTurnSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1')]),
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-1')]),
    measuredCardPlacement: new Map([[bakaChoiceItemKey(10, 'D10'), 'below']]),
  };
  assert.equal(resolveOpenChoiceViewportPlacement(c1, tallTurnSnap), 'below');
  assert.equal(isOpenChoiceVisibleInViewport(c1, tallTurnSnap), false);
  const tallStrip = deriveBakaChoiceViewportStrip([c1], tallTurnSnap);
  assert.equal(tallStrip.visible, true);
  assert.equal(tallStrip.activeChoice?.sequence, 10);
  assert.equal(tallStrip.prevTarget, null);
  assert.equal(tallStrip.nextTarget?.sequence, 10);

  // Once the card itself scrolls into view, strip hides.
  const tallVisibleSnap = {
    ...tallTurnSnap,
    measuredCardPlacement: new Map([[bakaChoiceItemKey(10, 'D10'), 'visible']]),
  };
  assert.equal(deriveBakaChoiceViewportStrip([c1], tallVisibleSnap).visible, false);

  // After a row leaves visibleRowKeys, rowRange takes precedence over any stale measuredCardPlacement ('visible', 'above', or 'below').
  const staleVisibleSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
    orderedEntryKeys: [bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')],
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-2')]),
    measuredCardPlacement: new Map([[bakaChoiceItemKey(10, 'D10'), 'visible']]),
  };
  assert.equal(resolveOpenChoiceViewportPlacement(c1, staleVisibleSnap), 'above');
  const staleBelowSnap = {
    ...staleVisibleSnap,
    measuredCardPlacement: new Map([[bakaChoiceItemKey(10, 'D10'), 'below']]),
  };
  assert.equal(resolveOpenChoiceViewportPlacement(c1, staleBelowSnap), 'above');

  // 4. Cold history unloaded card (not in loadedEntryKeys) is treated as above viewport even when loaded cards are visible.
  const coldStrip = deriveBakaChoiceViewportStrip([cold, c1, c2], allVisibleSnap);
  assert.equal(coldStrip.visible, true);
  assert.equal(coldStrip.openCount, 3);
  assert.equal(coldStrip.offViewportCount, 1);
  assert.equal(coldStrip.aboveChoices.map((item) => item.sequence).join(','), '2');
  assert.equal(coldStrip.activeChoice?.sequence, 2);
  assert.equal(coldStrip.summary, 'Older page rollout approval second line');
  assert.equal(coldStrip.activeIsColdHistory, true);
  assert.equal(coldStrip.prevTarget?.sequence, 2);
  assert.equal(coldStrip.nextTarget, null);
  // When user focused visible D12, ↑ steps to D10 (its predecessor) and ↓ hits bottom boundary (null).
  const coldFocusedStrip = deriveBakaChoiceViewportStrip(
    [cold, c1, c2],
    allVisibleSnap,
    bakaChoiceItemKey(12, 'D12'),
  );
  assert.equal(coldFocusedStrip.prevTarget?.sequence, 10);
  assert.equal(coldFocusedStrip.nextTarget, null);

  // 5. Empty viewport positioned strictly between D10 (above) and D12 (below): both ↑ and ↓ work from anywhere.
  const middleViewportSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([
      bakaChoiceEntryKey('turn-1'),
      bakaChoiceEntryKey('turn-mid'),
      bakaChoiceEntryKey('turn-2'),
    ]),
    orderedEntryKeys: [
      bakaChoiceEntryKey('turn-1'),
      bakaChoiceEntryKey('turn-mid'),
      bakaChoiceEntryKey('turn-2'),
    ],
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-mid')]),
  };
  const middleStrip = deriveBakaChoiceViewportStrip([cold, c1, c2], middleViewportSnap);
  assert.equal(middleStrip.visible, true);
  assert.deepEqual(
    middleStrip.aboveChoices.map((item) => item.sequence),
    [2, 10],
  );
  assert.deepEqual(
    middleStrip.belowChoices.map((item) => item.sequence),
    [12],
  );
  assert.equal(middleStrip.prevTarget?.sequence, 10);
  assert.equal(middleStrip.nextTarget?.sequence, 12);
  // Stale lastFocusedKey (off-viewport cold card) is ignored in favor of current viewport position.
  const middleStaleFocusStrip = deriveBakaChoiceViewportStrip(
    [cold, c1, c2],
    middleViewportSnap,
    bakaChoiceItemKey(2, 'D2'),
  );
  assert.equal(middleStaleFocusStrip.prevTarget?.sequence, 10);
  assert.equal(middleStaleFocusStrip.nextTarget?.sequence, 12);

  // 6. All open choices above viewport (scrolled to bottom): ↑ jumps to nearest above (12), ↓ is disabled.
  const allOffSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
    visibleRowKeys: new Set(),
  };
  const allOffStrip = deriveBakaChoiceViewportStrip([cold, c1, c2], allOffSnap);
  assert.equal(allOffStrip.visible, true);
  assert.equal(allOffStrip.offViewportCount, 3);
  assert.equal(allOffStrip.activeChoice?.sequence, 12);
  assert.equal(allOffStrip.prevTarget?.sequence, 12);
  assert.equal(allOffStrip.nextTarget, null);

  // 7. Single open choice off-viewport: directional arrow toward card is enabled, opposite is disabled.
  const singleAboveStrip = deriveBakaChoiceViewportStrip([c1], {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-tail')]),
    orderedEntryKeys: [bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-tail')],
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-tail')]),
  });
  assert.equal(singleAboveStrip.visible, true);
  assert.equal(singleAboveStrip.prevTarget?.sequence, 10);
  assert.equal(singleAboveStrip.nextTarget, null);

  const singleBelowStrip = deriveBakaChoiceViewportStrip([c1], {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-head'), bakaChoiceEntryKey('turn-1')]),
    orderedEntryKeys: [bakaChoiceEntryKey('turn-head'), bakaChoiceEntryKey('turn-1')],
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-head')]),
  });
  assert.equal(singleBelowStrip.visible, true);
  assert.equal(singleBelowStrip.prevTarget, null);
  assert.equal(singleBelowStrip.nextTarget?.sequence, 10);

  // Trajectory view treats all open choices as above/off-viewport.
  const trajectoryStrip = deriveBakaChoiceViewportStrip([c1], {
    ...allVisibleSnap,
    inChatView: false,
  });
  assert.equal(trajectoryStrip.visible, true);
  assert.equal(trajectoryStrip.prevTarget?.sequence, 10);
  assert.equal(trajectoryStrip.nextTarget, null);

  // 8. All decided / dismissed -> strip hidden with openCount 0.
  const emptyStrip = deriveBakaChoiceViewportStrip([settled, dismissed], allOffSnap);
  assert.equal(emptyStrip.visible, false);
  assert.equal(emptyStrip.openCount, 0);
});

test('classifyChoiceCardViewportPlacement distinguishes above, visible, and below including edge overlaps', () => {
  const viewport = { top: 200, height: 400 };
  assert.equal(classifyChoiceCardViewportPlacement({ top: 40, height: 100 }, viewport), 'above');
  assert.equal(classifyChoiceCardViewportPlacement({ top: 110, height: 100 }, viewport), 'above');
  assert.equal(classifyChoiceCardViewportPlacement({ top: 240, height: 120 }, viewport), 'visible');
  assert.equal(classifyChoiceCardViewportPlacement({ top: 590, height: 100 }, viewport), 'below');
  assert.equal(classifyChoiceCardViewportPlacement({ top: 680, height: 100 }, viewport), 'below');
});

test('dismissAllBakaChoices settles open choices concurrently and isolates partial failures', async () => {
  assert.equal(BAKA_CHOICE_DISMISS_ALL_CONFIRM_MS, 4000);
  const openA = {
    sequence: 2,
    turnId: 'turn-cold',
    at: 100,
    choices: { ...singlePrompt, id: 'D2' },
  };
  const openB = {
    sequence: 10,
    turnId: 'turn-1',
    at: 200,
    choices: { ...singlePrompt, id: 'D10' },
  };
  const openC = {
    sequence: 12,
    turnId: 'turn-2',
    at: 300,
    choices: { ...singlePrompt, id: 'D12' },
  };
  const alreadySettled = {
    sequence: 14,
    turnId: 'turn-3',
    at: 400,
    choices: {
      ...singlePrompt,
      id: 'D14',
      resolution: { selectedOptionIds: ['a'], selectedLabels: ['A'], resolvedAt: 450 },
    },
  };
  const called = [];
  const settledCallbacks = [];
  const dispatcher = {
    async dismiss(input) {
      called.push(input);
      if (input.sequence === 2) {
        return {
          kind: 'dismissed',
          sequence: 2,
          choiceId: 'D2',
          choiceResolutionRevision: 1,
          resolution: {
            selectedOptionIds: [],
            selectedLabels: [],
            resolvedAt: 900,
            dismissedBy: 'user',
          },
        };
      }
      if (input.sequence === 10) {
        return {
          kind: 'already_resolved',
          sequence: 10,
          choiceId: 'D10',
          resolution: {
            selectedOptionIds: [],
            selectedLabels: [],
            resolvedAt: 850,
            dismissedBy: 'baka',
          },
        };
      }
      throw new Error('network_timeout');
    },
  };

  const result = await dismissAllBakaChoices({
    sessionId: 'baka-session-1',
    openChoices: [openA, openB, openC, alreadySettled],
    dispatcher,
    concurrency: 2,
    onSettled: (item, resolution) =>
      settledCallbacks.push(`${item.sequence}:${resolution.dismissedBy}`),
  });

  assert.equal(called.length, 3);
  assert.equal(result.total, 3);
  assert.equal(result.dismissed, 1);
  assert.equal(result.alreadyResolved, 1);
  assert.equal(result.failed, 1);
  assert.match(String(result.firstError), /network_timeout/);
  assert.deepEqual(settledCallbacks.sort(), ['10:baka', '2:user']);

  const empty = await dismissAllBakaChoices({
    sessionId: 'baka-session-1',
    openChoices: [alreadySettled],
    dispatcher,
  });
  assert.equal(empty.total, 0);
  assert.equal(empty.failed, 0);
});

test('bidirectional history windows classify unloaded newer choices as below and older choices as above', () => {
  const older = {
    sequence: 10,
    turnId: 'turn-10',
    at: 1000,
    choices: { ...singlePrompt, id: 'D10', prompt: 'Older choice' },
  };
  const mid = {
    sequence: 50,
    turnId: 'turn-50',
    at: 5000,
    choices: { ...singlePrompt, id: 'D50', prompt: 'Middle loaded choice' },
  };
  const newer1 = {
    sequence: 90,
    turnId: 'turn-90',
    at: 9000,
    choices: { ...singlePrompt, id: 'D90', prompt: 'Newer choice 1' },
  };
  const newer2 = {
    sequence: 95,
    turnId: 'turn-95',
    at: 9500,
    choices: { ...singlePrompt, id: 'D95', prompt: 'Newer choice 2' },
  };

  // Case A: Home jump to oldest page (before === null, after !== null) with no Baka turns loaded.
  const homeSnap = {
    inChatView: true,
    loadedEntryKeys: new Set(['row/r-1']),
    visibleRowKeys: new Set(['row/r-1']),
    orderedEntryKeys: ['row/r-1'],
    hasNewerHistory: true,
    hasOlderHistory: false,
    orderedTurnKeys: ['turn-1', 'turn-50', 'turn-90', 'turn-95'],
    loadedTurnKeys: new Set(['turn-1']),
    loadedSequenceRange: null,
    loadedTimeRange: [100, 200],
  };
  const homeStrip = deriveBakaChoiceViewportStrip([newer1, newer2], homeSnap);
  assert.equal(homeStrip.visible, true);
  assert.deepEqual(homeStrip.aboveChoices, []);
  assert.deepEqual(
    homeStrip.belowChoices.map((c) => c.sequence),
    [90, 95],
  );
  assert.equal(homeStrip.prevTarget, null);
  assert.equal(homeStrip.nextTarget?.sequence, 90);

  // Case B: Recall/turn jump to middle page (before !== null, after !== null) containing only non-choice user turns.
  const middlePageSnap = {
    inChatView: true,
    loadedEntryKeys: new Set(['row/r-40', 'row/r-45']),
    visibleRowKeys: new Set(['row/r-40']),
    orderedEntryKeys: ['row/r-40', 'row/r-45'],
    hasNewerHistory: true,
    hasOlderHistory: true,
    orderedTurnKeys: ['turn-10', 'turn-40', 'turn-45', 'turn-90', 'turn-95'],
    loadedTurnKeys: new Set(['turn-40', 'turn-45']),
    loadedSequenceRange: null,
    loadedTimeRange: [4000, 4500],
  };
  const middlePageStrip = deriveBakaChoiceViewportStrip([older, newer1, newer2], middlePageSnap);
  assert.deepEqual(
    middlePageStrip.aboveChoices.map((c) => c.sequence),
    [10],
  );
  assert.deepEqual(
    middlePageStrip.belowChoices.map((c) => c.sequence),
    [90, 95],
  );
  assert.equal(middlePageStrip.prevTarget?.sequence, 10);
  assert.equal(middlePageStrip.nextTarget?.sequence, 90);

  // Case C: Middle page containing loaded Baka sequence range [40, 60] (including visible D50) with unloaded D10 above and D95 below.
  const middleBakaSnap = {
    inChatView: true,
    loadedEntryKeys: new Set([bakaChoiceEntryKey('turn-50')]),
    visibleRowKeys: new Set([bakaChoiceEntryKey('turn-50')]),
    orderedEntryKeys: [bakaChoiceEntryKey('turn-50')],
    hasNewerHistory: true,
    hasOlderHistory: true,
    loadedSequenceRange: [40, 60],
    loadedTimeRange: [4000, 6000],
  };
  const middleBakaStrip = deriveBakaChoiceViewportStrip([older, mid, newer2], middleBakaSnap);
  assert.deepEqual(
    middleBakaStrip.aboveChoices.map((c) => c.sequence),
    [10],
  );
  assert.deepEqual(
    middleBakaStrip.belowChoices.map((c) => c.sequence),
    [95],
  );
  assert.equal(middleBakaStrip.prevTarget?.sequence, 10);
  assert.equal(middleBakaStrip.nextTarget?.sequence, 95);
});

test('computeChoiceScrollOffset positions tall-turn choice cards at ~25% viewport height and clamps within scroll bounds', () => {
  // Viewport [100, 700] (height 600), desired top = 100 + 150 = 250.
  // Card currently at y=950 (below viewport in a tall turn), currentOffset=400 -> target=400+(950-250)=1100.
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 400,
      maxOffset: 1500,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: 950,
    }),
    1100,
  );

  // Card above viewport at y=-150, currentOffset=800 -> target=800+(-150-250)=400.
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 800,
      maxOffset: 1500,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: -150,
    }),
    400,
  );

  // Clamps to 0 at top and maxOffset at bottom.
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 50,
      maxOffset: 1500,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: 100,
    }),
    0,
  );
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 1300,
      maxOffset: 1500,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: 900,
    }),
    1500,
  );

  // Unmeasured maxOffset (null) avoids clamping upper bound prematurely.
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 0,
      maxOffset: null,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: 1050,
    }),
    800,
  );

  // Invalid / zero viewport returns null.
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: 0,
      maxOffset: 1000,
      viewportTop: 100,
      viewportHeight: 0,
      cardTop: 400,
    }),
    null,
  );
  assert.equal(
    computeChoiceScrollOffset({
      currentOffset: Number.NaN,
      maxOffset: 1000,
      viewportTop: 100,
      viewportHeight: 600,
      cardTop: 400,
    }),
    null,
  );
});

function createPagedMockBakaHost(initialMessages, pageSize = 100) {
  let stored = initialMessages.map((m) => structuredClone(m));
  const queries = [];
  let emitWatch = null;

  const host = {
    async query(_ep, _method, input) {
      queries.push(structuredClone(input));
      const through = stored.at(-1)?.sequence ?? 0;
      if (input.limit === 0) {
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through,
          messages: [],
        };
      }
      if (input.tail || input.before != null) {
        const upper = input.before ?? through + 1;
        const eligible = stored.filter((m) => m.sequence < upper);
        const start = Math.max(0, eligible.length - pageSize);
        const slice = eligible.slice(start).map((m) => structuredClone(m));
        const nextBefore = start > 0 && slice.length > 0 ? slice[0].sequence : null;
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through,
          nextAfter: null,
          nextBefore,
          messages: slice,
        };
      }
      const after = input.after ?? 0;
      const eligible = stored.filter((m) => m.sequence > after);
      const slice = eligible.slice(0, pageSize).map((m) => structuredClone(m));
      const nextAfter = eligible.length > pageSize ? slice.at(-1).sequence : null;
      return {
        sessionId: 'baka-1',
        isBaka: true,
        through,
        nextAfter,
        messages: slice,
      };
    },
    async subscribe() {
      return {
        async next() {
          return await new Promise((resolve) => {
            emitWatch = resolve;
          });
        },
        async close() {},
      };
    },
  };

  return {
    host,
    queries,
    append: (msg) => {
      stored = [...stored, structuredClone(msg)];
    },
    emit: () => emitWatch?.({ sessionId: 'baka-1' }),
  };
}

test('bakaTranscriptCore loads the latest tail page in 1 RPC on large outboxes and backfills older pages on demand', async (t) => {
  const all = Array.from({ length: 851 }, (_, idx) => {
    const seq = idx + 1;
    return {
      sequence: seq,
      messageId: 'm-' + seq,
      index: 0,
      text: 'Reply #' + seq,
      at: 100_000 + seq * 1000,
      turnId: 'turn-' + seq,
    };
  });
  const mock = createPagedMockBakaHost(all, 100);
  let changes = 0;
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {
      changes += 1;
    },
    async () => {},
    () => 'baka-1',
  );
  t.after(() => core.close());

  await core.started;
  await new Promise(setImmediate);

  // Initial mount must do a single tail RPC (zero after=0 full scans) and expose the latest reply immediately.
  assert.equal(mock.queries.length, 1);
  assert.deepEqual(mock.queries[0], { tail: true, sessionId: 'baka-1' });
  assert.equal(core.latest()?.sequence, 851);
  assert.equal(core.forTurn('turn-851')[0]?.text, 'Reply #851');
  assert.equal(core.forTurn('turn-752')[0]?.text, 'Reply #752');
  assert.equal(core.forTurn('turn-5').length, 0);
  assert.equal(core.hasMoreBefore(), true);
  assert.ok(changes >= 1);

  // Scrolling up to turn-680 pulls only the single preceding page (652..751), never scanning back to seq 1.
  await core.ensureCoveredBefore(100_000 + 680 * 1000);
  assert.equal(mock.queries.length, 2);
  assert.deepEqual(mock.queries[1], { before: 752, sessionId: 'baka-1' });
  assert.equal(core.forTurn('turn-680')[0]?.text, 'Reply #680');
  assert.equal(core.latest()?.sequence, 851);

  // Clicking an old Prompt Anchor (turn-5) backfills on demand without overwriting latest().
  const found = await core.ensureTurnLoaded('turn-5');
  assert.equal(found, true);
  assert.equal(core.forTurn('turn-5')[0]?.text, 'Reply #5');
  assert.equal(core.hasMoreBefore(), false);
  assert.equal(core.latest()?.sequence, 851);

  // Live watch updates continue catching up incrementally from cursor=851 without rescanning older pages.
  mock.append({
    sequence: 852,
    messageId: 'm-852',
    index: 0,
    text: 'Reply #852',
    at: 100_000 + 852 * 1000,
    turnId: 'turn-852',
  });
  const countBeforeLive = mock.queries.length;
  mock.emit();
  await new Promise(setImmediate);
  assert.equal(core.latest()?.sequence, 852);
  assert.equal(core.forTurn('turn-852')[0]?.text, 'Reply #852');
  assert.equal(core.forTurn('turn-5')[0]?.text, 'Reply #5');
  const liveAfterQuery = mock.queries.slice(countBeforeLive).find((q) => q.after != null);
  assert.deepEqual(liveAfterQuery, { after: 851, sessionId: 'baka-1' });
});

test('bakaTranscriptCore falls back cleanly to legacy after=0 paging on real jsonschema and agent_input_invalid rejections', async (t) => {
  for (const rejection of [
    "Additional properties are not allowed ('tail' was unexpected)",
    'agent_input_invalid',
  ]) {
    const all = Array.from({ length: 120 }, (_, idx) => {
      const seq = idx + 1;
      return {
        sequence: seq,
        messageId: 'm-' + seq,
        index: 0,
        text: 'Legacy #' + seq,
        at: 1000 + seq,
        turnId: 'turn-' + seq,
      };
    });
    const mock = createPagedMockBakaHost(all, 100);
    const rawQuery = mock.host.query;
    mock.host.query = async (ep, method, input) => {
      if (input.tail || input.before != null) {
        throw new Error(rejection);
      }
      return rawQuery(ep, method, input);
    };
    const core = createBakaTranscriptCore(
      mock.host,
      'baka-1',
      () => {},
      async () => {},
      () => 'baka-1',
    );
    t.after(() => core.close());

    await core.started;
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.equal(core.latest()?.sequence, 120, rejection);
    assert.equal(core.forTurn('turn-1')[0]?.text, 'Legacy #1', rejection);
    assert.equal(core.forTurn('turn-120')[0]?.text, 'Legacy #120', rejection);
    assert.equal(core.hasMoreBefore(), false, rejection);
    core.close();
  }
});

test('reportedImageSession resolves folded WorkGroup and FoldedWork multi-worker attachments and rejects ambiguous ids', () => {
  const foldedRow = {
    role: 'assistant',
    field: 'body',
    text: '',
    foldedWork: {
      reportedAttachments: [
        { attachmentId: 'img_z', sessionId: 'worker-z' },
        { attachmentId: 'img_a', sessionId: 'worker-a' },
        { attachmentId: 'img_shared', sessionId: 'worker-z' },
        { attachmentId: 'img_shared', sessionId: 'worker-a' },
      ],
    },
  };
  assert.equal(reportedImageSession([foldedRow], 'attachment:img_z'), 'worker-z');
  assert.equal(reportedImageSession([foldedRow], 'maka://runtime/attachments/img_a'), 'worker-a');
  assert.equal(reportedImageSession([foldedRow], 'attachment:img_shared'), undefined);

  const workRow = {
    role: 'tool_call',
    field: 'body',
    text: '',
    work: {
      reportedAttachments: [{ attachmentId: 'img_w', sessionId: 'worker-w' }],
    },
  };
  assert.equal(reportedImageSession([workRow], 'attachment:img_w'), 'worker-w');
});

test('ensureCoveredBefore uses strict < boundary, ensureTurnLoaded honors cancellation, and concurrent catchUp never regresses earliestAt', async (t) => {
  // 250 messages where seq 150 and seq 151 share the exact same timestamp (boundary turn split across pages).
  const boundaryAt = 100_000 + 151 * 1000;
  const all = Array.from({ length: 250 }, (_, idx) => {
    const seq = idx + 1;
    const at = seq === 150 ? boundaryAt : 100_000 + seq * 1000;
    return {
      sequence: seq,
      messageId: 'm-' + seq,
      index: 0,
      text: 'Msg #' + seq,
      at,
      turnId: seq === 150 || seq === 151 ? 'turn-split' : 'turn-' + seq,
    };
  });
  const mock = createPagedMockBakaHost(all, 100);
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {},
    async () => {},
    () => 'baka-1',
  );
  t.after(() => core.close());

  await core.started;
  await new Promise(setImmediate);
  // Tail page loaded 151..250; earliestAt === boundaryAt (seq 151).
  assert.equal(core.forTurn('turn-split').length, 1);

  // B6: strict < ensures boundary timestamp boundaryAt pulls the preceding page so seq 150 is not missed.
  await core.ensureCoveredBefore(boundaryAt);
  assert.equal(core.forTurn('turn-split').length, 2);
  assert.equal(core.forTurn('turn-split')[0]?.sequence, 150);
  assert.equal(core.forTurn('turn-split')[1]?.sequence, 151);

  // B7: cancellation stops ensureTurnLoaded before issuing any additional before RPC.
  const queriesBeforeCancel = mock.queries.length;
  let active = false;
  const cancelledFound = await core.ensureTurnLoaded('turn-1', { isActive: () => active });
  assert.equal(cancelledFound, false);
  assert.equal(mock.queries.length, queriesBeforeCancel);

  // B8: concurrent incremental catchUp resolving after loadOlderPage must never regress earliestAt.
  const rawQuery = mock.host.query;
  const holdCatchUp = Promise.withResolvers();
  let catchUpStarted = false;
  mock.host.query = async (ep, method, input) => {
    if (input.after === 250) {
      catchUpStarted = true;
      await holdCatchUp.promise;
    }
    return rawQuery(ep, method, input);
  };
  mock.append({
    sequence: 251,
    messageId: 'm-251',
    index: 0,
    text: 'Msg #251',
    at: 999_000,
    turnId: 'turn-251',
  });
  mock.emit();
  await new Promise((resolve) => setTimeout(resolve, 15));
  assert.equal(catchUpStarted, true);

  // While catchUp(after=250) is suspended, loadOlderPage pulls page 1..50 (earliestAt -> 101_000).
  const loadedFinal = await core.loadOlder();
  assert.equal(loadedFinal, true);
  assert.equal(core.forTurn('turn-1')[0]?.sequence, 1);

  // Release catchUp(after=250); it must not regress earliestAt back to the pre-loadOlder snapshot.
  holdCatchUp.resolve();
  await new Promise((resolve) => setTimeout(resolve, 15));
  assert.equal(core.latest()?.sequence, 251);
  assert.equal(core.forTurn('turn-1')[0]?.sequence, 1);

  // Calling ensureCoveredBefore(200_000) after catchUp must issue ZERO extra queries.
  const queriesAfter = mock.queries.length;
  await core.ensureCoveredBefore(200_000);
  assert.equal(mock.queries.length, queriesAfter);
});

test('coversBefore suppresses premature baka/<turn>/note across 320 paged outbox messages until each turn is covered', async (t) => {
  // 320 outbox messages across 4 pages of 100: [221..320], [121..220], [21..120], [1..20].
  const all = Array.from({ length: 320 }, (_, idx) => {
    const seq = idx + 1;
    return {
      sequence: seq,
      messageId: 'm-' + seq,
      index: 0,
      text: 'Reply #' + seq,
      at: 100_000 + seq * 1000,
      turnId: 'turn-' + seq,
    };
  });
  const mock = createPagedMockBakaHost(all, 100);
  let changes = 0;
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => {
      changes += 1;
    },
    async () => {},
    () => 'baka-1',
  );
  t.after(() => core.close());

  const turnSpecs = [
    { turnId: 'turn-pre-outbox', startAt: 50_000, slept: false },
    { turnId: 'turn-10', startAt: 110_000, slept: false },
    { turnId: 'turn-50', startAt: 150_000, slept: false },
    { turnId: 'turn-unanswered-old', startAt: 160_000, slept: false },
    { turnId: 'turn-slept-old', startAt: 165_000, slept: true },
    { turnId: 'turn-150', startAt: 250_000, slept: false },
    { turnId: 'turn-unanswered-mid', startAt: 240_000, slept: false },
    { turnId: 'turn-boundary-221', startAt: 321_000, slept: false },
    { turnId: 'turn-unanswered-recent', startAt: 350_000, slept: false },
    { turnId: 'turn-slept-recent', startAt: 360_000, slept: true },
    { turnId: 'turn-280', startAt: 380_000, slept: false },
  ];
  const rows = turnSpecs.map((spec) => ({
    turnId: spec.turnId,
    role: 'user',
    timestamp: spec.startAt,
    timing: { startedAt: spec.startAt, finished: { outcome: 'completed', at: spec.startAt + 500 } },
    ...(spec.slept ? { foldedWork: { slept: true } } : {}),
  }));
  const activities = bakaTurnActivity(rows);
  const starts = bakaTurnStartTimestamps(rows);

  const projectTurn = (turnId) => {
    const sent = core.forTurn(turnId).length > 0;
    const startAt = starts.get(turnId) ?? null;
    const note =
      core.coversBefore(startAt) &&
      bakaTurnEnding({
        finished: true,
        outcome: 'completed',
        sent,
        activity: activities.get(turnId),
      }) === 'unanswered';
    if (sent) return `baka/${turnId}`;
    if (note) return `baka/${turnId}/note`;
    return null;
  };

  // Before initial sync finishes, nothing is covered and no unanswered notes appear.
  assert.equal(core.outboxStatus(), 'loading');
  for (const spec of turnSpecs) {
    assert.equal(projectTurn(spec.turnId), null);
  }

  // Page 1 (tail: seq 221..320, earliestAt = 321_000, hasMoreBefore = true).
  await core.started;
  await new Promise(setImmediate);
  assert.equal(core.outboxStatus(), 'ready');
  assert.equal(core.hasMoreBefore(), true);

  assert.equal(projectTurn('turn-280'), 'baka/turn-280');
  assert.equal(projectTurn('turn-unanswered-recent'), 'baka/turn-unanswered-recent/note');
  assert.equal(projectTurn('turn-slept-recent'), null);
  // Boundary timestamp (=== earliestAt) and all older turns must NOT flash baka/<turn>/note.
  assert.equal(projectTurn('turn-boundary-221'), null);
  assert.equal(projectTurn('turn-150'), null);
  assert.equal(projectTurn('turn-unanswered-mid'), null);
  assert.equal(projectTurn('turn-50'), null);
  assert.equal(projectTurn('turn-unanswered-old'), null);
  assert.equal(projectTurn('turn-10'), null);
  assert.equal(projectTurn('turn-pre-outbox'), null);
  assert.equal(core.coversBefore(null), false);

  // Page 2 (seq 121..220, earliestAt = 221_000, hasMoreBefore = true).
  assert.equal(await core.loadOlder(), true);
  assert.equal(projectTurn('turn-boundary-221'), 'baka/turn-boundary-221/note');
  assert.equal(projectTurn('turn-150'), 'baka/turn-150');
  assert.equal(projectTurn('turn-unanswered-mid'), 'baka/turn-unanswered-mid/note');
  // Still uncovered older turns must NOT flash baka/<turn>/note.
  assert.equal(projectTurn('turn-50'), null);
  assert.equal(projectTurn('turn-unanswered-old'), null);
  assert.equal(projectTurn('turn-10'), null);
  assert.equal(projectTurn('turn-pre-outbox'), null);

  // Page 3 (seq 21..120, earliestAt = 121_000, hasMoreBefore = true).
  assert.equal(await core.loadOlder(), true);
  assert.equal(projectTurn('turn-50'), 'baka/turn-50');
  assert.equal(projectTurn('turn-unanswered-old'), 'baka/turn-unanswered-old/note');
  assert.equal(projectTurn('turn-slept-old'), null);
  assert.equal(projectTurn('turn-10'), null);
  assert.equal(projectTurn('turn-pre-outbox'), null);

  // Page 4 (final: seq 1..20, nextBefore = null, hasMoreBefore = false).
  assert.equal(await core.loadOlder(), true);
  assert.equal(core.hasMoreBefore(), false);
  assert.equal(projectTurn('turn-10'), 'baka/turn-10');
  // Turns predating the earliest outbox message (and null timestamps) are now covered.
  assert.equal(projectTurn('turn-pre-outbox'), 'baka/turn-pre-outbox/note');
  assert.equal(core.coversBefore(null), true);

  // An empty terminal older page clearing nextBefore must still notify subscribers so coversBefore updates.
  const emptyTailHost = {
    query: async (_ep, _method, input) => {
      if (input.tail) {
        return {
          sessionId: 'baka-1',
          isBaka: true,
          through: 10,
          nextBefore: 10,
          messages: [
            {
              sequence: 10,
              messageId: 'm-10',
              index: 0,
              text: 'Latest',
              at: 200_000,
              turnId: 't-10',
            },
          ],
        };
      }
      if (input.before === 10) {
        return { sessionId: 'baka-1', isBaka: true, through: 10, nextBefore: null, messages: [] };
      }
      return { sessionId: 'baka-1', isBaka: true, through: 10, nextBefore: null, messages: [] };
    },
    subscribe: async () => ({
      async next() {
        return new Promise(() => {});
      },
      async close() {},
    }),
  };
  let emptyChanges = 0;
  const emptyCore = createBakaTranscriptCore(
    emptyTailHost,
    'baka-1',
    () => {
      emptyChanges += 1;
    },
    async () => {},
    () => 'baka-1',
  );
  t.after(() => emptyCore.close());
  await emptyCore.started;
  await new Promise(setImmediate);
  assert.equal(emptyCore.hasMoreBefore(), true);
  assert.equal(emptyCore.coversBefore(100_000), false);
  const changesBeforeEmptyPage = emptyChanges;
  assert.equal(await emptyCore.loadOlder(), false);
  assert.equal(emptyCore.hasMoreBefore(), false);
  assert.equal(emptyCore.coversBefore(100_000), true);
  assert.ok(emptyChanges > changesBeforeEmptyPage);
  assert.ok(changes > 0);
});

test('voice-only changes publish summaries and fetch a transcript page only on demand', async (t) => {
  const mock = createMockBakaHost([]);
  let revision = 0;
  const bodyReads = [];
  const query = mock.host.query;
  const call = { callId: 'v', startedAt: 3, count: 129 };
  mock.host.query = async (endpoint, method, input) => {
    if (input.callId) {
      bodyReads.push(input);
      return { utterances: [{ sequence: input.after + 1 }] };
    }
    return {
      ...(await query(endpoint, method, input)),
      callRevision: revision,
      calls: revision && input.tail ? [call] : [],
    };
  };
  let changed = 0;
  const core = createBakaTranscriptCore(
    mock.host,
    'baka-1',
    () => changed++,
    async () => {},
  );
  t.after(() => core.close());
  await new Promise(setImmediate);
  const previous = changed;
  const read = core.readThrough();
  revision++;
  mock.emit();
  await new Promise(setImmediate);
  assert.ok(changed > previous);
  assert.deepEqual(core.calls(), [call]);
  assert.deepEqual(bodyReads, []);
  assert.deepEqual(await core.callPage('v', 32), [{ sequence: 33 }]);
  assert.deepEqual(bodyReads, [{ callId: 'v', sessionId: 'baka-1', after: 32, limit: 32 }]);
  assert.equal(core.readThrough(), read);
});
