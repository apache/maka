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
  buildChoiceRespondInput,
  canSubmitChoice,
  createChoiceDraft,
  formatBotChoicePlainText,
  formatBotMessagePlainText,
  formatChoiceResolutionSummary,
  mapBotChoiceErrorKey,
  setChoiceNote,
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
      'Reply "D12 <number>" (e.g. "D12 1") or "D12 <number> <note>".',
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

test('botTranscriptCore advances local revision on applyChoiceResolution and falls back to full catchUp when gap exceeds 16', async () => {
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

  // 1. Local rapid multi-card clicks pass choiceResolutionRevision -> watch echo triggers ZERO rescan.
  const localRes2 = {
    selectedOptionIds: ['full'],
    selectedLabels: ['Full rollout'],
    resolvedAt: 3000,
    messageId: 'u-local-2',
    turnId: 't-local-2',
  };
  assert.equal(core.applyChoiceResolution(2, 'D2', localRes2, 'turn-1', 1), true);
  mock.setHeadResolutions([
    { revision: 1, sequence: 2, turnId: 'turn-1', choiceId: 'D2', resolution: localRes2 },
  ]);
  mock.emit();
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(mock.getPageQueries(), queriesAfterBoot);

  // 2. Gap exceeding the 16-entry ring buffer (local rev=1, ring starts at rev=4..19, so rev 2 & 3
  //    were evicted): card 3 settled at evicted rev=2 -> MUST fall back to full catchUp rebuild.
  const evictedRes3 = {
    selectedOptionIds: ['lint'],
    selectedLabels: ['Lint & format'],
    resolvedAt: 4000,
    messageId: 'u-evicted-3',
    turnId: 't-evicted-3',
  };
  mock.setStoredMessages([
    initial[0],
    { ...initial[1], choices: { ...card2, resolution: localRes2 } },
    { ...initial[2], choices: { ...card3, resolution: evictedRes3 } },
  ]);
  const overflowRing = Array.from({ length: 16 }, (_, idx) => ({
    revision: 4 + idx,
    sequence: 99 + idx,
    turnId: 'turn-other',
    choiceId: `D${99 + idx}`,
    resolution: localRes2,
  }));
  mock.setHeadResolutions(overflowRing);
  mock.emit();
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    mock.getPageQueries() > queriesAfterBoot,
    'gap beyond 16-entry ring buffer must trigger full catchUp rebuild',
  );
  assert.deepEqual(
    core.forTurn('turn-2')[0].choices.resolution,
    evictedRes3,
    'evicted card 3 resolution must be recovered via full catchUp',
  );

  core.close();
});
