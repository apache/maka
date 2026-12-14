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

  // Deselect when allowOther is true so user can submit a note alone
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

  // Unknown option id is ignored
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

test('plain-text export projection matches channel fallback and preserves settled resolution', () => {
  const singleText = formatBotChoicePlainText(singlePrompt);
  assert.equal(
    singleText,
    [
      '[Decision #D12] How should we roll out v2? (Single choice)',
      '1. Canary 10% — Bake for 30 minutes first',
      '2. Full rollout',
      'Reply with the option number, label, or your own note.',
    ].join('\n'),
  );

  const multiText = formatBotChoicePlainText(multiPrompt);
  assert.equal(
    multiText,
    [
      '[Decision #qa_targets] Which test suites should run? (Multiple choice)',
      '1. Unit tests',
      '2. End-to-end tests',
      '3. Lint & format',
      'Reply with one or more option numbers or labels.',
    ].join('\n'),
  );

  const combined = formatBotMessagePlainText({ text: 'Checklist ready.', choices: singlePrompt });
  assert.ok(combined.startsWith('Checklist ready.\n\n[Decision #D12]'));

  const choiceOnly = formatBotMessagePlainText({ text: '   ', choices: multiPrompt });
  assert.ok(choiceOnly.startsWith('[Decision #qa_targets]'));

  const resolvedText = formatBotChoicePlainText({
    ...singlePrompt,
    resolution: {
      selectedOptionIds: ['canary'],
      selectedLabels: ['Canary 10%'],
      note: 'Check alerts',
      resolvedAt: 1700000000000,
    },
  });
  assert.ok(resolvedText.includes('Selected: Canary 10%'));
  assert.ok(resolvedText.includes('Note: Check alerts'));

  // Export & preview helpers treat choice-only messages as exportable and previewable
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
  const mlText = formatBotChoicePlainText({
    ...singlePrompt,
    prompt: 'How should we\nroll out v2?',
    options: [
      { id: 'canary', label: 'Canary\r\n10%', description: 'Bake\n30 min' },
      { id: 'full', label: 'Full rollout' },
    ],
  });
  assert.equal(mlText.split('\n').length, 4);
  assert.ok(mlText.includes('[Decision #D12] How should we roll out v2? (Single choice)'));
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

test('botTranscriptCore syncs in-place choiceResolution updates and missed-revision rebuilds', async () => {
  let headResolution = null;
  let storedMessages = [
    {
      sequence: 1,
      messageId: 'm-1',
      index: 0,
      text: 'Choose deploy strategy',
      choices: { ...singlePrompt, resolution: null },
      at: 1000,
      turnId: 'turn-1',
    },
  ];
  let emitWatch = null;
  const host = {
    async query(_ep, _method, input) {
      if (input.limit === 0) {
        return {
          sessionId: 'bot-1',
          isBot: true,
          through: storedMessages.length,
          choiceResolution: headResolution,
          messages: [],
        };
      }
      return {
        sessionId: 'bot-1',
        isBot: true,
        through: storedMessages.length,
        choiceResolution: headResolution,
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

  let changes = 0;
  const core = createBotTranscriptCore(host, 'bot-1', () => {
    changes += 1;
  });
  await core.started;
  await new Promise((r) => setTimeout(r, 10));

  assert.equal(core.forTurn('turn-1')[0].choices.resolution, null);

  // 1. In-place incremental revision=1 updates cached message without advancing through
  const res1 = {
    selectedOptionIds: ['canary'],
    selectedLabels: ['Canary 10%'],
    note: 'gradual',
    resolvedAt: 2000,
    turnId: 'turn-2',
  };
  storedMessages[0] = {
    ...storedMessages[0],
    choices: { ...singlePrompt, resolution: res1 },
  };
  headResolution = {
    revision: 1,
    sequence: 1,
    turnId: 'turn-1',
    choiceId: 'D12',
    resolution: res1,
  };
  emitWatch({ sessionId: 'bot-1' });
  await new Promise((r) => setTimeout(r, 15));

  assert.deepEqual(core.forTurn('turn-1')[0].choices.resolution, res1);
  assert.ok(changes > 0);

  // 2. Local applyChoiceResolution immediately patches cached transcript
  const msg2 = {
    sequence: 2,
    messageId: 'm-2',
    index: 0,
    text: '',
    choices: { ...multiPrompt, resolution: null },
    at: 3000,
    turnId: 'turn-2',
  };
  storedMessages = [...storedMessages, msg2];
  emitWatch({ sessionId: 'bot-1' });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(core.forTurn('turn-2')[0].choices.resolution, null);

  const res2 = {
    selectedOptionIds: ['unit'],
    selectedLabels: ['Unit tests'],
    resolvedAt: 4000,
    turnId: 'turn-3',
  };
  assert.equal(core.applyChoiceResolution(2, 'qa_targets', res2, 'turn-2'), true);
  assert.deepEqual(core.forTurn('turn-2')[0].choices.resolution, res2);

  // 3. Missed revision jump (1 -> 3) triggers clean rebuild from outbox
  const res2Updated = {
    ...res2,
    selectedOptionIds: ['unit', 'e2e'],
    selectedLabels: ['Unit tests', 'End-to-end tests'],
  };
  storedMessages[1] = {
    ...storedMessages[1],
    choices: { ...multiPrompt, resolution: res2Updated },
  };
  headResolution = {
    revision: 3,
    sequence: 2,
    turnId: 'turn-2',
    choiceId: 'qa_targets',
    resolution: res2Updated,
  };
  emitWatch({ sessionId: 'bot-1' });
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(core.forTurn('turn-2')[0].choices.resolution, res2Updated);

  core.close();
});
