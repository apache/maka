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

import { mount, signal, Text, View } from 'nsh';
import { BakaChoiceCard } from '../../app/BakaChoiceCard';
import {
  bakaChoiceEntryKey,
  bakaChoiceItemKey,
  type BakaOpenChoiceLike,
  resolveBakaChoiceNavPosition,
} from '../../app/bakaChoicesCore';
import { BakaComposerActions } from '../../app/BakaComposerActions';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { dispatchPinnedPromptTemplate, type PromptTemplate } from '../../app/promptTemplatesCore';
import { Button } from '@maka-agent/ui';

installWorkbenchLocaleCatalog();

const choices: BakaOpenChoiceLike[] = ['Region', 'Rollout', 'Budget'].map((prompt, index) => ({
  sequence: 10 + index,
  turnId: prompt,
  at: 1000 + index,
  choices: {
    id: `D${10 + index}`,
    prompt,
    mode: 'single',
    options: [
      { id: 'approve', label: 'Approve' },
      { id: 'reject', label: 'Reject' },
    ],
  },
}));

const rows = choices.map((item) => bakaChoiceEntryKey(item.turnId!));
const templates: PromptTemplate[] = [
  {
    id: '1',
    name: 'review',
    title: 'Review',
    content: 'Review changes',
    pinAction: 'insert',
    updatedAt: 1,
  },
  {
    id: '2',
    name: 'test',
    title: '',
    content: 'Run tests',
    pinAction: 'send',
    updatedAt: 2,
  },
];

mount(() => {
  const current = signal(choices[1]!);
  const submitted = signal('');
  const mode = signal<'card' | 'strip' | 'all'>('card');
  const pending = signal(choices);
  const editable = signal(true);
  const actions = signal('');
  const shortcuts = {
    pinnedTemplates: () => templates,
    canInsertPinnedTemplate: editable,
    onActivatePinnedTemplate(template, modifiers) {
      dispatchPinnedPromptTemplate({
        template,
        modifiers,
        canSend: true,
        canInsert: editable(),
        onInsert: (text) => actions.set(`${actions()}insert:${text}.`),
        onSend: (text) => actions.set(`${actions()}send:${text}.`),
      });
    },
  } satisfies Parameters<typeof BakaComposerActions>[0];

  return (
    <View style={{ flex: 1, gap: 8 }}>
      <If
        when={mode() === 'card'}
        else={
          <View>
            <BakaComposerActions
              {...shortcuts}
              choiceStrip={{
                openChoices: pending,
                visibility: () => ({
                  inChatView: true,
                  orderedEntryKeys: rows,
                  loadedEntryKeys: new Set(rows),
                  visibleRowKeys: new Set(
                    mode() === 'all' ? rows : [bakaChoiceEntryKey(current().turnId!)],
                  ),
                }),
                lastFocusedKey: () => bakaChoiceItemKey(current().sequence, current().choices.id),
                onJumpChoice: current.set,
                onDismissAll: () => pending.set([]),
              }}
            />
            <Text>{`Current ${current().choices.id} / pending ${pending().length}`}</Text>
            <Button accessibilityLabel="Show all choices" onPress={() => mode.set('all')}>
              <Text>Show all choices</Text>
            </Button>
          </View>
        }
      >
        <BakaComposerActions {...shortcuts} />
        <Each of={[current()]} key={(item) => item.sequence}>
          {(item) => (
            <BakaChoiceCard
              sessionId="baka-root"
              sequence={item().sequence}
              choices={() => item().choices}
              navigation={() =>
                resolveBakaChoiceNavPosition(choices, item().sequence, item().choices.id)
              }
              onNavigateChoice={current.set}
              onDismiss={async ({ sessionId, sequence, choiceId }) => {
                submitted.set(`dismiss/${sessionId}/${sequence}/${choiceId}`);
                const resolution = {
                  dismissedBy: 'user' as const,
                  resolvedAt: 2000,
                  selectedOptionIds: [],
                  selectedLabels: [],
                };
                current.set({
                  ...item(),
                  choices: { ...item().choices, resolution },
                });
                return {
                  kind: 'dismissed',
                  sequence,
                  choiceId,
                  resolution,
                  choiceResolutionRevision: 1,
                };
              }}
              onSubmit={async ({ sessionId, sequence, choiceId, selectedOptionIds }) => {
                submitted.set([sessionId, sequence, choiceId, ...selectedOptionIds].join('/'));
                return {
                  kind: 'rejected',
                  reason: 'baka_choice_already_resolved',
                };
              }}
            />
          )}
        </Each>
        <Text>{submitted()}</Text>
        <Button accessibilityLabel="Show viewport" onPress={() => mode.set('strip')}>
          <Text>Show viewport</Text>
        </Button>
      </If>
      <Text>{actions()}</Text>
      <Button accessibilityLabel="Lock composer" onPress={() => editable.set(false)}>
        <Text>Lock composer</Text>
      </Button>
    </View>
  );
});
