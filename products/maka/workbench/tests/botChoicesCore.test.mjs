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
  canSubmitChoiceFromNoteEnter,
  createChoiceDraft,
  createChoicePointerClickState,
  formatBotChoiceLandmarkLabel,
  formatBotChoicePlainText,
  formatBotChoiceUserDisplayText,
  formatBotMessagePlainText,
  formatChoiceResolutionDisplayText,
  formatChoiceResolutionSummary,
  handleBotChoiceOptionPress,
  initialChoiceFocusIndex,
  mapBotChoiceErrorKey,
  parseColdBotChoiceUserMessage,
  setChoiceNote,
  stepBotChoiceKeyboard,
  toggleChoiceOption,
} from '../app/botChoicesCore.ts';
import { botTurnReply, createBotTranscriptCore } from '../app/botTranscriptCore.ts';
import { exportMessageFromBotMessage } from '../app/messageExport.ts';
import { isBotMessageExportable } from '../app/messageExportSelectionCore.ts';
import { buildTurnNavigationItems } from '../app/turnNavigationCore.ts';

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
  assert.deepEqual(core.choiceResolutionForMessage('u-settled-2'), settled);
  assert.deepEqual(core.choiceResolutionForTurn('t-settled-2'), settled);

  core.close();
});

test('user bubble display text prefers exact outbox resolution match by messageId', () => {
  const resolutions = new Map([
    [
      'msg-single',
      {
        selectedOptionIds: ['canary'],
        selectedLabels: ['Canary 10%'],
        resolvedAt: 1700000001000,
        messageId: 'msg-single',
      },
    ],
    [
      'msg-multi-note',
      {
        selectedOptionIds: ['unit', 'lint'],
        selectedLabels: ['Unit tests', 'Lint & format'],
        note: 'Run on macOS first\nThen Linux',
        resolvedAt: 1700000002000,
        messageId: 'msg-multi-note',
      },
    ],
    [
      'msg-note-only',
      {
        selectedOptionIds: [],
        selectedLabels: [],
        note: 'Defer rollout until Monday',
        resolvedAt: 1700000003000,
        messageId: 'msg-note-only',
      },
    ],
  ]);
  const lookup = (id) => resolutions.get(id) ?? null;

  assert.equal(
    formatBotChoiceUserDisplayText(
      {
        messageId: 'msg-single',
        text: '[Decision D12] How should we roll out v2?\nSelected: Canary 10% (canary)',
      },
      lookup,
    ),
    'Canary 10%',
  );
  assert.equal(
    formatBotChoiceUserDisplayText(
      {
        messageId: 'msg-multi-note',
        text: '[Decision D5 / qa_targets] Which test suites should run?\nSelected: Unit tests (unit), Lint & format (lint)\nNote: Run on macOS first\nThen Linux',
      },
      lookup,
    ),
    'Unit tests · Lint & format\nRun on macOS first\nThen Linux',
  );
  assert.equal(
    formatBotChoiceUserDisplayText(
      {
        messageId: 'msg-note-only',
        text: '[Decision D12] How should we roll out v2?\nNote: Defer rollout until Monday',
      },
      lookup,
    ),
    'Defer rollout until Monday',
  );
  assert.equal(
    formatChoiceResolutionDisplayText({ selectedLabels: ['   '], note: '   ' }),
    null,
    'empty resolution must return null so bubbles never render blank',
  );
});

test('cold-history fallback cleanly strips protocol framing and preserves tricky labels/notes', () => {
  // Single choice with parentheses inside label
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-1',
      quotes: [{ sourceMessageId: 'bot/12' }],
      text: '[Decision D12] Roll out v2?\nSelected: Canary (10%) (canary)',
    }),
    'Canary (10%)',
  );

  // Multi choice with comma inside label and multi-line note
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-2',
      quotes: [{ sourceMessageId: 'bot/8' }],
      text: '[Decision D8 / region_approve] Which regions?\nSelected: Yes, US East (prod_us), Approve (prod_eu)\nNote: Start with US\nMonitor p99',
    }),
    'Yes, US East · Approve\nStart with US\nMonitor p99',
  );

  // Note-only decision
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-3',
      quotes: [{ sourceMessageId: 'bot/3' }],
      text: '[Decision D3] Proceed?\nNote: Hold until QA signs off',
    }),
    'Hold until QA signs off',
  );

  // CRLF line endings
  assert.deepEqual(
    parseColdBotChoiceUserMessage({
      quotes: [{ sourceMessageId: 'bot/4' }],
      text: '[Decision D4] Deploy?\r\nSelected: Staging first (staging)\r\nNote: Watch logs',
    }),
    { selectedLabels: ['Staging first'], note: 'Watch logs' },
  );

  // Cold HistoryQuote (omits sourceMessageId on wire; matched via label="Maka" + prompt prefix)
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-history-1',
      quotes: [{ text: 'How should we roll out v2?', label: 'Maka', truncated: false, note: null }],
      text: '[Decision D12] How should we roll out v2?\nSelected: Canary 10% (canary)',
    }),
    'Canary 10%',
  );

  // Parenthetical + comma inside a single option label must NEVER be split or silently stripped
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-zh-paren-comma',
      quotes: [{ sourceMessageId: 'bot/21' }],
      text: '[Decision D21] 请选择发布方案\nSelected: 选项 A (推荐), 含回滚 (opt_a)',
    }),
    '选项 A (推荐), 含回滚',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-space-paren-comma',
      quotes: [{ sourceMessageId: 'bot/22' }],
      text: '[Decision D22] 请选择发布方案\nSelected: 选项 A (dry run), 含回滚 (opt_a)',
    }),
    '选项 A (dry run), 含回滚',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-ascii-paren-comma-structured-id',
      quotes: [{ sourceMessageId: 'bot/23' }],
      text: '[Decision D23] How should we deploy?\nSelected: Deploy (fast), then verify (opt_fast)',
    }),
    'Deploy (fast), then verify',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-ascii-paren-comma-plain-id',
      quotes: [{ sourceMessageId: 'bot/24' }],
      text: '[Decision D24] How should we deploy?\nSelected: Deploy (fast), then verify (verify)',
    }),
    'Deploy (fast), then verify',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-upper-paren-comma',
      quotes: [{ sourceMessageId: 'bot/25' }],
      text: '[Decision D25] How should we deploy?\nSelected: Deploy (Recommended), then verify (opt_1)',
    }),
    'Deploy (Recommended), then verify',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-percent-paren-comma',
      quotes: [{ sourceMessageId: 'bot/26' }],
      text: '[Decision D26] Rollout?\nSelected: Canary (10%), then full (canary)',
    }),
    'Canary (10%), then full',
  );
  // Genuine multi-choice with plain word IDs and mixed plain + structured IDs still splits cleanly
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-multi-plain-ids',
      quotes: [{ sourceMessageId: 'bot/27' }],
      text: '[Decision D27 / qa_targets] Which test suites should run?\nSelected: Unit tests (unit), Lint & format (lint)',
    }),
    'Unit tests · Lint & format',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-multi-mixed-e2e',
      quotes: [{ sourceMessageId: 'bot/28' }],
      text: '[Decision D28 / qa_targets] Which test suites should run?\nSelected: Unit tests (unit), End-to-end tests (e2e)',
    }),
    'Unit tests · End-to-end tests',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-multi-mixed-prod-v2',
      quotes: [{ sourceMessageId: 'bot/29' }],
      text: '[Decision D29] Which targets should roll out?\nSelected: Canary (canary), Prod v2 (prod_v2)',
    }),
    'Canary · Prod v2',
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-multi-mixed-zh-api-v2',
      quotes: [{ sourceMessageId: 'bot/30' }],
      text: '[Decision D30] 需要同时发布哪些模块？\nSelected: 前端 (web), 后端 v2 (api_v2)',
    }),
    '前端 · 后端 v2',
  );

  // Cold HistoryQuote with mismatched prompt or user comment note must NOT match
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-history-mismatch',
      quotes: [{ text: 'Different quoted text', label: 'Maka', truncated: false, note: null }],
      text: '[Decision D12] How should we roll out v2?\nSelected: Canary 10% (canary)',
    }),
    null,
  );
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'cold-history-commented',
      quotes: [
        {
          text: 'How should we roll out v2?',
          label: 'Maka',
          truncated: false,
          note: { text: 'My comment' },
        },
      ],
      text: '[Decision D12] How should we roll out v2?\nSelected: Canary 10% (canary)',
    }),
    null,
  );
});

test('ordinary hand-typed user messages are never misclassified by cold-history fallback', () => {
  // Hand-typed text mimicking protocol format without a bot/<seq> quote
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-1',
      text: '[Decision D12] Roll out v2?\nSelected: Canary 10% (canary)',
    }),
    null,
  );

  // Hand-typed text with a non-bot quote
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-2',
      quotes: [{ sourceMessageId: 'msg-other-user' }],
      text: '[Decision D12] Roll out v2?\nSelected: Canary 10% (canary)',
    }),
    null,
  );

  // Quote sequence mismatch (quoted bot/5 but wrote [Decision D12])
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-3',
      quotes: [{ sourceMessageId: 'bot/5' }],
      text: '[Decision D12] Roll out v2?\nSelected: Canary 10% (canary)',
    }),
    null,
  );

  // Quoting a Bot card manually and replying with freeform prose
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-4',
      quotes: [{ sourceMessageId: 'bot/12' }],
      text: 'Can you explain option 1 vs option 2 first?',
    }),
    null,
  );

  // Missing (<id>) suffix in Selected line
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-5',
      quotes: [{ sourceMessageId: 'bot/12' }],
      text: '[Decision D12] Roll out v2?\nSelected: Canary 10%',
    }),
    null,
  );

  // Unexpected trailing line not prefixed with Note:
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-6',
      quotes: [{ sourceMessageId: 'bot/12' }],
      text: '[Decision D12] Roll out v2?\nSelected: Canary 10% (canary)\nExtra unframed line',
    }),
    null,
  );

  // Header only with no Selected/Note body
  assert.equal(
    formatBotChoiceUserDisplayText({
      messageId: 'hand-7',
      quotes: [{ sourceMessageId: 'bot/12' }],
      text: '[Decision D12] Roll out v2?',
    }),
    null,
  );
});

test('Navigation Rail cleans choice user rows and landmarks without mutating ordinary turns or producing blanks', () => {
  const settled = {
    selectedOptionIds: ['canary'],
    selectedLabels: ['Canary 10%'],
    note: 'Watch p99',
    resolvedAt: 1700000000000,
    messageId: 'u-choice-1',
    turnId: 'turn-choice-1',
  };
  const landmarkSettled = {
    selectedOptionIds: ['unit', 'lint'],
    selectedLabels: ['Unit tests', 'Lint & format'],
    resolvedAt: 1700000000100,
    messageId: 'u-choice-2',
    turnId: 'turn-choice-2',
  };
  const byMessage = new Map([[settled.messageId, settled]]);
  const byTurn = new Map([
    [settled.turnId, settled],
    [landmarkSettled.turnId, landmarkSettled],
    ['turn-ordinary-steered', settled],
  ]);

  assert.equal(
    formatBotChoiceLandmarkLabel(
      '[Decision D2 / qa_targets] Which test suites should run? Selected: Unit tests (unit)',
      landmarkSettled,
    ),
    'Unit tests · Lint & format',
  );
  assert.equal(
    formatBotChoiceLandmarkLabel(
      'Refactor the authentication module first',
      byTurn.get('turn-ordinary-steered'),
    ),
    null,
    'ordinary user landmark must not be overwritten even if a steered choice shares the turnId',
  );

  const items = buildTurnNavigationItems({
    botView: 'bot',
    landmarks: {
      through: 20,
      items: [
        {
          turnId: 'turn-choice-2',
          order: { path: [1], itemIndex: 0 },
          position: { kind: 'live', sequence: 1, fact: 'fact-1', itemIndex: 0 },
          lastPosition: { kind: 'live', sequence: 2, fact: 'fact-2', itemIndex: 0 },
          label:
            '[Decision D2 / qa_targets] Which suites? Selected: Unit tests (unit), Lint & format (lint)',
        },
        {
          turnId: 'turn-ordinary-steered',
          order: { path: [3], itemIndex: 0 },
          position: { kind: 'live', sequence: 3, fact: 'fact-3', itemIndex: 0 },
          lastPosition: { kind: 'live', sequence: 4, fact: 'fact-4', itemIndex: 0 },
          label: 'Refactor the authentication module first',
        },
      ],
    },
    userRows: [
      {
        role: 'user',
        field: 'body',
        messageId: 'u-choice-1',
        turnId: 'turn-choice-1',
        order: { path: [5], itemIndex: 0 },
        position: { kind: 'live', sequence: 5, fact: 'fact-5', itemIndex: 0 },
        quotes: [{ sourceMessageId: 'bot/12', text: 'How should we roll out v2?' }],
        text: '[Decision D12] How should we roll out v2?\nSelected: Canary 10% (canary)\nNote: Watch p99',
      },
    ],
    formatUserRowLabel: (row) => formatBotChoiceUserDisplayText(row, (id) => byMessage.get(id)),
    formatLandmarkLabel: (turnKey, label) =>
      formatBotChoiceLandmarkLabel(label, byTurn.get(turnKey)),
  });

  assert.deepEqual(
    items.map((item) => ({ turnKey: item.turnKey, label: item.label })),
    [
      { turnKey: 'turn-choice-2', label: 'Unit tests · Lint & format' },
      { turnKey: 'turn-ordinary-steered', label: 'Refactor the authentication module first' },
      { turnKey: 'turn-choice-1', label: 'Canary 10% Watch p99' },
    ],
  );
});

test('single-choice keyboard state machine supports Arrow navigation and two-step Enter (select then confirm)', () => {
  let state = { focusedIndex: -1, draft: createChoiceDraft() };

  // ArrowDown from unfocused (-1) focuses index 0
  let step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'ArrowDown' });
  assert.equal(step.handled, true);
  assert.equal(step.focusedIndex, 0);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  // First Enter on unselected option 0 selects it without submitting
  step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'Enter' });
  assert.equal(step.handled, true);
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  // Second Enter on already-selected option 0 confirms immediately
  step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'Enter' });
  assert.equal(step.handled, true);
  assert.deepEqual(step.draft.selectedIds, ['canary']);
  assert.equal(step.submit, true);

  // Moving to option 1 via ArrowDown then pressing Enter switches selection first (no premature submit)
  step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'ArrowDown' });
  assert.equal(step.focusedIndex, 1);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'Enter' });
  assert.deepEqual(step.draft.selectedIds, ['full']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  // Pressing Enter again on now-selected option 1 confirms
  step = stepBotChoiceKeyboard(singlePrompt, state, { key: 'Enter' });
  assert.deepEqual(step.draft.selectedIds, ['full']);
  assert.equal(step.submit, true);

  // ArrowUp wraps from 0 to last option
  const wrappedUp = stepBotChoiceKeyboard(
    singlePrompt,
    { focusedIndex: 0, draft: createChoiceDraft() },
    { key: 'ArrowUp' },
  );
  assert.equal(wrappedUp.focusedIndex, 1);

  // initialChoiceFocusIndex prefers already-selected option
  assert.equal(initialChoiceFocusIndex(singlePrompt, { selectedIds: ['full'], note: '' }), 1);
  assert.equal(initialChoiceFocusIndex(singlePrompt, createChoiceDraft()), 0);
});

test('multi-choice keyboard state machine supports both Space+Enter and pure Arrow+Enter workflows', () => {
  // Workflow A: Space to toggle multiple options, then Enter to confirm without toggling focused unselected option
  let state = { focusedIndex: 0, draft: createChoiceDraft() };

  let step = stepBotChoiceKeyboard(multiPrompt, state, { key: ' ' });
  assert.equal(step.handled, true);
  assert.deepEqual(step.draft.selectedIds, ['unit']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, state, { key: 'ArrowDown' });
  state = { focusedIndex: step.focusedIndex, draft: step.draft };
  step = stepBotChoiceKeyboard(multiPrompt, state, { key: 'ArrowDown' });
  assert.equal(step.focusedIndex, 2);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, state, { key: 'Space' });
  assert.deepEqual(step.draft.selectedIds, ['unit', 'lint']);
  assert.equal(step.submit, false);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  // Move focus to unselected middle option (e2e) and press Enter -> submits ['unit', 'lint'] cleanly
  step = stepBotChoiceKeyboard(multiPrompt, state, { key: 'ArrowUp' });
  assert.equal(step.focusedIndex, 1);
  state = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, state, { key: 'Enter' });
  assert.deepEqual(step.draft.selectedIds, ['unit', 'lint']);
  assert.equal(step.submit, true);

  // Space again on checked option unchecks it
  const toggledOff = stepBotChoiceKeyboard(
    multiPrompt,
    { focusedIndex: 0, draft: { selectedIds: ['unit'], note: '' } },
    { key: ' ' },
  );
  assert.deepEqual(toggledOff.draft.selectedIds, []);
  assert.equal(toggledOff.submit, false);

  // Workflow B: Pure Arrow + Enter (first Enter selects when empty, second Enter confirms)
  let pureState = { focusedIndex: 1, draft: createChoiceDraft() };
  step = stepBotChoiceKeyboard(multiPrompt, pureState, { key: 'Enter' });
  assert.equal(step.handled, true);
  assert.deepEqual(step.draft.selectedIds, ['e2e']);
  assert.equal(step.submit, false);
  pureState = { focusedIndex: step.focusedIndex, draft: step.draft };

  step = stepBotChoiceKeyboard(multiPrompt, pureState, { key: 'Enter' });
  assert.equal(step.handled, true);
  assert.deepEqual(step.draft.selectedIds, ['e2e']);
  assert.equal(step.submit, true);
});

test('keyboard state machine and note Enter strictly block IME composition, modifiers, and inactive states', () => {
  const selectedSingle = { focusedIndex: 0, draft: { selectedIds: ['canary'], note: '' } };

  // IME composing blocked on both option list and note input
  assert.equal(
    stepBotChoiceKeyboard(singlePrompt, selectedSingle, { key: 'Enter', isComposing: true })
      .handled,
    false,
  );
  assert.equal(
    canSubmitChoiceFromNoteEnter(
      singlePrompt,
      { selectedIds: [], note: 'Wait until tomorrow' },
      { key: 'Enter', isComposing: true },
    ),
    false,
  );

  // Modifier chords are never hijacked
  assert.equal(
    stepBotChoiceKeyboard(singlePrompt, selectedSingle, { key: 'Enter', metaKey: true }).handled,
    false,
  );
  assert.equal(
    stepBotChoiceKeyboard(singlePrompt, selectedSingle, {
      key: 'ArrowDown',
      modifiers: { control: true },
    }).handled,
    false,
  );
  assert.equal(
    canSubmitChoiceFromNoteEnter(
      singlePrompt,
      { selectedIds: ['canary'], note: 'ok' },
      { key: 'Enter', shiftKey: true },
    ),
    false,
  );

  // Valid note-only Enter submits when allowOther is true and note is non-empty
  assert.equal(
    canSubmitChoiceFromNoteEnter(
      singlePrompt,
      { selectedIds: [], note: 'Wait until tomorrow' },
      { key: 'Enter', isComposing: false },
    ),
    true,
  );
  // Empty note with no selection cannot submit
  assert.equal(
    canSubmitChoiceFromNoteEnter(
      singlePrompt,
      { selectedIds: [], note: '   ' },
      { key: 'Enter', isComposing: false },
    ),
    false,
  );

  // Guarded states: submitting, readOnly, disabled, and resolved
  for (const guard of [{ submitting: true }, { readOnly: true }, { disabled: true }]) {
    const blocked = stepBotChoiceKeyboard(singlePrompt, selectedSingle, { key: 'Enter' }, guard);
    assert.equal(blocked.handled, false);
    assert.equal(blocked.submit, false);
    assert.equal(
      canSubmitChoiceFromNoteEnter(
        singlePrompt,
        { selectedIds: ['canary'], note: 'ok' },
        { key: 'Enter' },
        guard,
      ),
      false,
    );
  }

  const resolvedPrompt = {
    ...singlePrompt,
    resolution: {
      selectedOptionIds: ['canary'],
      selectedLabels: ['Canary 10%'],
      resolvedAt: 1700000000000,
    },
  };
  assert.equal(
    stepBotChoiceKeyboard(resolvedPrompt, selectedSingle, { key: 'Enter' }).handled,
    false,
  );
  assert.equal(
    canSubmitChoiceFromNoteEnter(
      resolvedPrompt,
      { selectedIds: ['canary'], note: 'ok' },
      { key: 'Enter' },
    ),
    false,
  );
});

test('single-choice double-click submits within window without allowOther deselect bug or triple-click double submit', () => {
  // Single choice with allowOther: true — double click within 400ms keeps option selected and submits once
  let draft = createChoiceDraft();
  let clickState = createChoicePointerClickState();

  const click1 = handleBotChoiceOptionPress(singlePrompt, draft, clickState, 'canary', 1000);
  assert.deepEqual(click1.draft.selectedIds, ['canary']);
  assert.equal(click1.submit, false);
  draft = click1.draft;
  clickState = click1.nextClickState;

  const click2 = handleBotChoiceOptionPress(
    singlePrompt,
    draft,
    clickState,
    'canary',
    1000 + BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS - 50,
  );
  assert.deepEqual(
    click2.draft.selectedIds,
    ['canary'],
    'double-clicking an allowOther single-choice option must NOT deselect it',
  );
  assert.equal(click2.submit, true);
  assert.deepEqual(click2.nextClickState, { optionId: null, atMs: 0 });
  draft = click2.draft;
  clickState = click2.nextClickState;

  // Immediate 3rd click (even if submitting flag weren't checked) cannot trigger a second double-click submit
  const click3 = handleBotChoiceOptionPress(singlePrompt, draft, clickState, 'canary', 1400);
  assert.equal(click3.submit, false);

  // Slow click (> 400ms) on allowOther single-choice deselects, and an immediate re-click does NOT auto-submit
  const slowStart = handleBotChoiceOptionPress(
    singlePrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'canary',
    2000,
  );
  const slowDeselect = handleBotChoiceOptionPress(
    singlePrompt,
    slowStart.draft,
    slowStart.nextClickState,
    'canary',
    2000 + BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS + 100,
  );
  assert.deepEqual(slowDeselect.draft.selectedIds, []);
  assert.equal(slowDeselect.submit, false);
  assert.deepEqual(slowDeselect.nextClickState, { optionId: null, atMs: 0 });

  const reselectSoon = handleBotChoiceOptionPress(
    singlePrompt,
    slowDeselect.draft,
    slowDeselect.nextClickState,
    'canary',
    2600,
  );
  assert.deepEqual(reselectSoon.draft.selectedIds, ['canary']);
  assert.equal(reselectSoon.submit, false);

  // Clicking option A then quickly clicking option B does not double-click submit
  const clickA = handleBotChoiceOptionPress(
    singlePrompt,
    createChoiceDraft(),
    createChoicePointerClickState(),
    'canary',
    3000,
  );
  const clickB = handleBotChoiceOptionPress(
    singlePrompt,
    clickA.draft,
    clickA.nextClickState,
    'full',
    3120,
  );
  assert.deepEqual(clickB.draft.selectedIds, ['full']);
  assert.equal(clickB.submit, false);
});

test('multi-choice double-click never auto-submits and guarded states block option presses', () => {
  let draft = createChoiceDraft();
  let clickState = createChoicePointerClickState();

  const first = handleBotChoiceOptionPress(multiPrompt, draft, clickState, 'unit', 1000);
  assert.deepEqual(first.draft.selectedIds, ['unit']);
  assert.equal(first.submit, false);
  draft = first.draft;
  clickState = first.nextClickState;

  const second = handleBotChoiceOptionPress(multiPrompt, draft, clickState, 'unit', 1150);
  assert.deepEqual(second.draft.selectedIds, []);
  assert.equal(second.submit, false);

  // Guarded states prevent re-entry on double-click
  const armed = { optionId: 'canary', atMs: 1000 };
  for (const guard of [{ submitting: true }, { readOnly: true }, { disabled: true }]) {
    const blocked = handleBotChoiceOptionPress(
      singlePrompt,
      { selectedIds: ['canary'], note: '' },
      armed,
      'canary',
      1100,
      guard,
    );
    assert.equal(blocked.submit, false);
    assert.deepEqual(blocked.nextClickState, { optionId: null, atMs: 0 });
  }

  const resolvedPrompt = {
    ...singlePrompt,
    resolution: {
      selectedOptionIds: ['canary'],
      selectedLabels: ['Canary 10%'],
      resolvedAt: 1700000000000,
    },
  };
  const blockedResolved = handleBotChoiceOptionPress(
    resolvedPrompt,
    { selectedIds: ['canary'], note: '' },
    armed,
    'canary',
    1100,
  );
  assert.equal(blockedResolved.submit, false);
});
