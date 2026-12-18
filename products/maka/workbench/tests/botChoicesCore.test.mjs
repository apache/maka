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
  BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS,
  buildChoiceRespondInput,
  canSubmitChoice,
  createChoiceDraft,
  createChoicePointerClickState,
  deriveBotActionQueue,
  formatBotChoicePlainText,
  formatBotMessagePlainText,
  formatChoiceDismissalReason,
  formatChoiceOptionDisplayLabels,
  formatChoiceResolutionSummary,
  handleBotChoiceOptionPress,
  hasNewBotActionQueueItems,
  initialChoiceFocusIndex,
  isBotChoiceOpen,
  isSingleActionChoice,
  mapBotChoiceErrorKey,
  reconcileChoiceDraft,
  setChoiceNote,
  stepBotChoiceKeyboard,
  toggleChoiceOption,
} from '../app/botChoicesCore.ts';
import { botTurnReply, createBotTranscriptCore } from '../app/botTranscriptCore.ts';
import { exportMessageFromBotMessage } from '../app/messageExport.ts';
import { isBotMessageExportable } from '../app/messageExportSelectionCore.ts';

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
  assert.equal(buildChoiceRespondInput('s-bot', 12, singlePrompt, draft), null);

  draft = toggleChoiceOption(singlePrompt, draft, 'canary');
  assert.deepEqual(draft.selectedIds, ['canary']);
  assert.equal(canSubmitChoice(singlePrompt, draft), true);

  draft = toggleChoiceOption(singlePrompt, draft, 'full');
  assert.deepEqual(draft.selectedIds, ['full']);

  draft = toggleChoiceOption(singlePrompt, draft, 'full');
  assert.deepEqual(draft.selectedIds, []);
  assert.equal(canSubmitChoice(singlePrompt, draft), false);

  draft = setChoiceNote(draft, '  Wait until tomorrow morning  ');
  assert.equal(canSubmitChoice(singlePrompt, draft), true);
  assert.deepEqual(buildChoiceRespondInput('s-bot', 12, singlePrompt, draft), {
    sessionId: 's-bot',
    sequence: 12,
    choiceId: 'D12',
    selectedOptionIds: [],
    expectedRevision: 0,
    note: 'Wait until tomorrow morning',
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

  assert.deepEqual(buildChoiceRespondInput('s-bot', 5, multiPrompt, draft), {
    sessionId: 's-bot',
    sequence: 5,
    choiceId: 'qa_targets',
    selectedOptionIds: ['unit', 'lint'],
    expectedRevision: 0,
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

test('plain-text export projection matches explicit D<seq> channel fallback and preserves settled resolution', () => {
  const singleText = formatBotChoicePlainText(singlePrompt, 12);
  assert.equal(
    singleText,
    [
      '[Decision D12] How should we roll out v2? (Single choice)',
      '1. Canary 10% — Bake for 30 minutes first',
      '2. Full rollout',
      'Reply "D12 <number>" (e.g. "D12 1"), "D12 <number> <note>", or "D12 other <note>".',
    ].join('\n'),
  );

  const revisedText = formatBotChoicePlainText({ ...singlePrompt, revision: 2 }, 12);
  assert.equal(
    revisedText,
    [
      '[Decision D12] How should we roll out v2? (Single choice)',
      '1. Canary 10% — Bake for 30 minutes first',
      '2. Full rollout',
      'Reply "D12@r2 <number>" (e.g. "D12@r2 1"), "D12@r2 <number> <note>", or "D12@r2 other <note>".',
    ].join('\n'),
  );

  const multiText = formatBotChoicePlainText(multiPrompt, 2);
  assert.equal(
    multiText,
    [
      '[Decision D2 / qa_targets] Which test suites should run? (Multiple choice)',
      '1. Unit tests',
      '2. End-to-end tests',
      '3. Lint & format',
      'Reply "D2 <numbers>" (e.g. "D2 1,2").',
    ].join('\n'),
  );

  const combined = formatBotMessagePlainText({
    sequence: 12,
    text: 'Checklist ready.',
    choices: singlePrompt,
  });
  assert.ok(combined.startsWith('Checklist ready.\n\n[Decision D12]'));

  const choiceOnly = formatBotMessagePlainText({
    sequence: 2,
    text: '   ',
    choices: multiPrompt,
  });
  assert.ok(choiceOnly.startsWith('[Decision D2 / qa_targets]'));

  const resolvedText = formatBotChoicePlainText(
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
  assert.equal(isBotMessageExportable(msg), true);
  assert.equal(botTurnReply([msg]), multiPrompt.prompt);
  const exported = exportMessageFromBotMessage(msg);
  assert.equal(exported.markdown, multiText);

  // Embedded newlines in prompt/label/description are collapsed cleanly
  const mlText = formatBotChoicePlainText(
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
  assert.equal(mlText.split('\n').length, 4);
  assert.ok(mlText.includes('[Decision D12] How should we roll out v2? (Single choice)'));
  assert.ok(mlText.includes('1. Canary 10% — Bake 30 min'));
});

test('mapBotChoiceErrorKey maps known backend and rejection reasons cleanly', () => {
  assert.equal(
    mapBotChoiceErrorKey('workspace_unavailable'),
    'Workspace is unavailable right now. Try again.',
  );
  assert.equal(
    mapBotChoiceErrorKey({ reason: 'model_unavailable' }),
    'Model is unavailable right now. Try again.',
  );
  assert.equal(
    mapBotChoiceErrorKey(new Error('bot_choice_option_invalid')),
    'That option is no longer valid.',
  );
  assert.equal(
    mapBotChoiceErrorKey('bot_choice_note_too_long'),
    'Your note is too long. Shorten it and try again.',
  );
  assert.equal(
    mapBotChoiceErrorKey('unexpected_failure'),
    'Could not submit your decision. Try again.',
  );
});

function createMockBotHost(initialMessages) {
  let storedMessages = initialMessages.map((m) => structuredClone(m));
  let headResolution = null;
  let headResolutions = [];
  let pageQueries = 0;
  let emitWatch = null;

  const host = {
    async query(_ep, _method, input) {
      if (input.limit === 0) {
        return {
          sessionId: 'bot-1',
          isBot: true,
          through: storedMessages.length,
          choiceResolution: headResolution,
          choiceResolutions: headResolutions,
          messages: [],
        };
      }
      pageQueries += 1;
      return {
        sessionId: 'bot-1',
        isBot: true,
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
    emit: () => emitWatch?.({ sessionId: 'bot-1' }),
  };
}

test('botTranscriptCore applies coalesced multi-card ring buffer updates without full page rescan', async () => {
  const card2 = { ...singlePrompt, id: 'D2', resolution: null };
  const card3 = { ...multiPrompt, id: 'qa_targets', resolution: null };
  const mock = createMockBotHost([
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

  const core = createBotTranscriptCore(mock.host, 'bot-1', () => {});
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

test('botTranscriptCore keeps watch/sync as SSOT so local AlreadyResolved never drops peer card resolution and overflow falls back to catchUp', async () => {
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
  const mock = createMockBotHost(initial);

  const core = createBotTranscriptCore(mock.host, 'bot-1', () => {});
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
          sessionId: 'bot-1',
          isBot: true,
          through: pageCallCount === 0 ? 1 : 2,
          choiceResolution: null,
          choiceResolutions: [],
          messages: [],
        };
      }
      pageCallCount += 1;
      if (pageCallCount === 1) {
        return {
          sessionId: 'bot-1',
          isBot: true,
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
        sessionId: 'bot-1',
        isBot: true,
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

  const core = createBotTranscriptCore(host, 'bot-1', () => {});
  await core.started;
  await new Promise((r) => setTimeout(r, 15));

  // Trigger a second catchUp page fetch and pause it in flight.
  emitWatch({ sessionId: 'bot-1' });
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
  let step = stepBotChoiceKeyboard(singlePrompt, state, 'down');
  assert.equal(step.focusedIndex, 0);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, true);

  step = stepBotChoiceKeyboard(singlePrompt, state, 'down');
  assert.equal(step.focusedIndex, 1);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(singlePrompt, state, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['full']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(singlePrompt, state, 'enter');
  assert.equal(step.submit, true);

  assert.equal(
    stepBotChoiceKeyboard(singlePrompt, { focusedIndex: 0, draft: createChoiceDraft() }, 'up')
      .focusedIndex,
    1,
  );
  assert.equal(initialChoiceFocusIndex(singlePrompt, { selectedIds: ['full'], note: '' }), 1);

  // Multi choice: Space toggles independently; Enter submits existing selection without toggling focused item.
  let multiState = { focusedIndex: 0, draft: createChoiceDraft() };
  step = stepBotChoiceKeyboard(multiPrompt, multiState, 'space');
  assert.deepEqual(step.draft.selectedIds, ['unit']);
  assert.equal(step.submit, false);
  multiState = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, multiState, 'down');
  multiState = { focusedIndex: step.focusedIndex, draft: step.draft };
  step = stepBotChoiceKeyboard(multiPrompt, multiState, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['unit']);
  assert.equal(step.submit, true);

  // Multi choice pure Arrow+Enter: first Enter selects when nothing is selected, second Enter submits.
  let emptyMulti = { focusedIndex: 1, draft: createChoiceDraft() };
  step = stepBotChoiceKeyboard(multiPrompt, emptyMulti, 'enter');
  assert.deepEqual(step.draft.selectedIds, ['e2e']);
  assert.equal(step.submit, false);
  emptyMulti = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, emptyMulti, 'enter');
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
    stepBotChoiceKeyboard(
      settledPrompt,
      { focusedIndex: 0, draft: { selectedIds: ['canary'], note: '' } },
      'enter',
    ).handled,
    false,
  );
});

test('single-choice double-click submits without allowOther deselect bug, blocks triple-click, and never fires in multi mode', () => {
  const click1 = handleBotChoiceOptionPress(
    singlePrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'canary',
    1000,
  );
  assert.deepEqual(click1.draft.selectedIds, ['canary']);
  assert.equal(click1.submit, false);

  const click2 = handleBotChoiceOptionPress(
    singlePrompt,
    click1.draft,
    click1.nextClickState,
    'canary',
    1000 + BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS - 50,
  );
  assert.deepEqual(click2.draft.selectedIds, ['canary']);
  assert.equal(click2.submit, true);

  // Immediate 3rd click cannot re-trigger a second double-click submit.
  const click3 = handleBotChoiceOptionPress(
    singlePrompt,
    click2.draft,
    click2.nextClickState,
    'canary',
    1400,
  );
  assert.equal(click3.submit, false);

  // Slow click (> window) deselects allowOther option; quick re-click reselects without auto-submitting.
  const slowDeselect = handleBotChoiceOptionPress(
    singlePrompt,
    click1.draft,
    click1.nextClickState,
    'canary',
    1000 + BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS + 100,
  );
  assert.deepEqual(slowDeselect.draft.selectedIds, []);
  assert.equal(slowDeselect.submit, false);

  const reselect = handleBotChoiceOptionPress(
    singlePrompt,
    slowDeselect.draft,
    slowDeselect.nextClickState,
    'canary',
    1600,
  );
  assert.deepEqual(reselect.draft.selectedIds, ['canary']);
  assert.equal(reselect.submit, false);

  // Multi-choice double-click toggles without auto-submitting.
  const m1 = handleBotChoiceOptionPress(
    multiPrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'unit',
    1000,
  );
  const m2 = handleBotChoiceOptionPress(multiPrompt, m1.draft, m1.nextClickState, 'unit', 1150);
  assert.deepEqual(m2.draft.selectedIds, []);
  assert.equal(m2.submit, false);
});

test('single-option action cards, dismissal blocking, draft reconciliation, and action queue derivation', () => {
  const oneOption = {
    id: 'dns_cutover',
    prompt: 'Update DNS A record in Cloudflare',
    mode: 'single',
    allowOther: false,
    revision: 3,
    options: [{ id: 'done', label: 'Completed' }],
  };
  assert.equal(isBotChoiceOpen(oneOption), true);
  assert.equal(
    buildChoiceRespondInput('bot-1', 4, oneOption, { selectedIds: ['done'], note: '' })
      ?.expectedRevision,
    3,
  );
  assert.equal(isSingleActionChoice(oneOption), true);
  assert.equal(isSingleActionChoice({ ...oneOption, allowOther: true }), false);
  assert.equal(isSingleActionChoice(singlePrompt), false);

  const dismissedPrompt = {
    ...oneOption,
    dismissed: { at: 1700000001000, by: 'bot', reason: '  DNS already propagated  ' },
  };
  assert.equal(isBotChoiceOpen(dismissedPrompt), false);
  assert.equal(formatChoiceDismissalReason(dismissedPrompt.dismissed), 'DNS already propagated');
  assert.equal(canSubmitChoice(dismissedPrompt, { selectedIds: ['done'], note: '' }), false);
  assert.deepEqual(
    toggleChoiceOption(dismissedPrompt, createChoiceDraft(), 'done'),
    createChoiceDraft(),
  );
  assert.equal(
    stepBotChoiceKeyboard(dismissedPrompt, { focusedIndex: 0, draft: createChoiceDraft() }, 'enter')
      .handled,
    false,
  );
  assert.equal(
    handleBotChoiceOptionPress(
      dismissedPrompt,
      createChoiceDraft(),
      createChoicePointerClickState(),
      'done',
      1000,
    ).submit,
    false,
  );
  const plainDismissed = formatBotChoicePlainText(dismissedPrompt, 4);
  assert.match(plainDismissed, /Closed: DNS already propagated/);
  assert.doesNotMatch(plainDismissed, /Reply /);
  assert.equal(mapBotChoiceErrorKey('bot_choice_already_closed'), 'This item is already closed.');

  // In-place update reconciles draft: drops removed options, clamps multi->single, clears disallowed note.
  const staleDraft = { selectedIds: ['unit', 'removed', 'e2e'], note: 'keep?' };
  const updatedPrompt = {
    id: 'qa_targets',
    prompt: 'Updated target',
    mode: 'single',
    allowOther: false,
    revision: 2,
    options: [
      { id: 'unit', label: 'Unit tests' },
      { id: 'e2e', label: 'E2E' },
    ],
  };
  assert.deepEqual(reconcileChoiceDraft(updatedPrompt, staleDraft), {
    selectedIds: ['unit'],
    note: '',
  });

  // Zero-empty-state action queue derivation combines open choices + waiting workers.
  const emptyQueue = deriveBotActionQueue([], [{ id: 'w1', title: 'Build', activity: 'working' }]);
  assert.equal(emptyQueue.isEmpty, true);
  assert.equal(emptyQueue.totalCount, 0);

  const activeQueue = deriveBotActionQueue(
    [
      { sequence: 5, at: 500, choices: oneOption },
      { sequence: 2, at: 200, choices: singlePrompt },
      { sequence: 3, at: 300, choices: dismissedPrompt },
    ],
    [
      { id: 'w-run', title: 'Running', activity: 'working' },
      { id: 'w-wait', title: 'Approval needed', activity: 'waiting' },
    ],
  );
  assert.equal(activeQueue.isEmpty, false);
  assert.equal(activeQueue.totalCount, 3);
  assert.deepEqual(
    activeQueue.openChoices.map((item) => item.sequence),
    [2, 5],
  );
  assert.deepEqual(
    activeQueue.waitingWorkers.map((w) => w.id),
    ['w-wait'],
  );
  assert.equal(activeQueue.firstSummary, singlePrompt.prompt);
  assert.equal(
    hasNewBotActionQueueItems(new Set(activeQueue.itemKeys), activeQueue.itemKeys),
    false,
  );
  assert.equal(
    hasNewBotActionQueueItems(new Set(['choice:2:deploy_mode']), activeQueue.itemKeys),
    true,
  );
});

test('botTranscriptCore syncs openChoices, in-place choiceUpdates, and monotonic dismissal during in-flight catchUp', async () => {
  const baseChoice = {
    id: 'release_gate',
    prompt: 'Approve v1 release?',
    mode: 'single',
    allowOther: false,
    revision: 0,
    options: [{ id: 'yes', label: 'Ship' }],
  };
  let headState = {
    isBot: true,
    sessionId: 'bot-s',
    through: 1,
    openChoices: [{ sequence: 1, turnId: 't-1', at: 100, choices: baseChoice }],
    choiceUpdates: [],
    messages: [],
  };
  let messages = [
    {
      sequence: 1,
      messageId: 'm-1',
      index: 0,
      text: '',
      choices: baseChoice,
      at: 100,
      turnId: 't-1',
    },
  ];
  const waiters = [];
  const pushWatch = () => {
    const w = waiters.shift();
    if (w) w({ sessionId: 'bot-s', through: headState.through });
  };
  const host = {
    async query(_ep, _method, input) {
      if (input.limit === 0) return structuredClone(headState);
      return {
        isBot: true,
        sessionId: 'bot-s',
        through: headState.through,
        messages: structuredClone(messages.filter((m) => m.sequence > (input.after ?? 0))),
      };
    },
    async subscribe() {
      return {
        next: () => new Promise((resolve) => waiters.push(resolve)),
        async close() {
          while (waiters.length) waiters.shift()(null);
        },
      };
    },
  };

  let ticks = 0;
  const core = createBotTranscriptCore(
    host,
    'bot-s',
    () => {
      ticks += 1;
    },
    async () => {},
    () => 'bot-s',
  );
  await core.started;
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(core.openChoices().length, 1);
  assert.equal(core.forTurn('t-1')[0].choices.prompt, 'Approve v1 release?');

  // In-place update arrives via choiceUpdates ring without advancing through.
  const refreshedChoice = {
    ...baseChoice,
    prompt: 'Approve v1.1 release?',
    revision: 1,
    updatedAt: 200,
  };
  headState = {
    ...headState,
    openChoices: [{ sequence: 1, turnId: 't-1', at: 100, choices: refreshedChoice }],
    choiceUpdates: [{ revision: 1, sequence: 1, turnId: 't-1', choices: refreshedChoice }],
  };
  messages[0] = { ...messages[0], choices: refreshedChoice };
  pushWatch();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(core.forTurn('t-1')[0].choices.prompt, 'Approve v1.1 release?');
  assert.equal(core.forTurn('t-1')[0].choices.revision, 1);
  assert.equal(core.openChoices()[0].choices.prompt, 'Approve v1.1 release?');

  // Dismiss via choiceUpdates clears openChoices and marks historical message dismissed.
  const dismissedChoice = {
    ...refreshedChoice,
    dismissed: { at: 300, by: 'bot', reason: 'Merged automatically' },
  };
  headState = {
    ...headState,
    openChoices: [],
    choiceUpdates: [
      ...headState.choiceUpdates,
      { revision: 2, sequence: 1, turnId: 't-1', choices: dismissedChoice },
    ],
  };
  messages[0] = { ...messages[0], choices: dismissedChoice };
  pushWatch();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(core.openChoices().length, 0);
  assert.deepEqual(core.forTurn('t-1')[0].choices.dismissed, {
    at: 300,
    by: 'bot',
    reason: 'Merged automatically',
  });
  assert.ok(ticks > 0);
  core.close();
});
