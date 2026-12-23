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
import { BotWorkerPills } from '../../app/BotWorkerPills';
import {
  botChoiceEntryKey,
  botChoiceItemKey,
  type BotChoiceVisibilitySnapshot,
  type BotOpenChoiceLike,
} from '../../app/botChoicesCore';
import type { ActiveWorker } from '../../app/botTranscriptCore';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import type { PromptTemplate } from '../../app/promptTemplatesCore';
import { Button } from '../../app/ui';

installWorkbenchLocaleCatalog();

type Scenario =
  | 'all'
  | 'no-prompt'
  | 'prompt-choice'
  | 'choice-only'
  | 'prompt-worker-hidden-choice'
  | 'single-choice'
  | 'all-visible';

const PINNED_TEMPLATES: readonly PromptTemplate[] = [
  {
    id: 'tpl-1',
    name: 'review',
    title: 'Prompt template',
    content: 'Review current diff',
    pinned: true,
    pinAction: 'insert',
    createdAt: 1,
    updatedAt: 1,
  },
];

const WORKERS: readonly ActiveWorker[] = [
  {
    id: 'worker-1',
    title: 'Worker task',
    activity: 'working',
    startedAt: 1,
  },
];

const CHOICE_1: BotOpenChoiceLike = {
  sequence: 10,
  turnId: 'turn-1',
  choices: {
    id: 'D10',
    prompt: 'Pick rollout strategy',
    mode: 'single',
    options: [
      { id: 'a', label: 'Canary' },
      { id: 'b', label: 'Full' },
    ],
  },
};

const CHOICE_2: BotOpenChoiceLike = {
  sequence: 12,
  turnId: 'turn-2',
  choices: {
    id: 'D12',
    prompt: 'Approve budget',
    mode: 'single',
    options: [
      { id: 'y', label: 'Yes' },
      { id: 'n', label: 'No' },
    ],
  },
};

const ALL_OFF_SNAPSHOT: BotChoiceVisibilitySnapshot = {
  inChatView: true,
  loadedEntryKeys: new Set([botChoiceEntryKey('turn-1'), botChoiceEntryKey('turn-2')]),
  visibleRowKeys: new Set(),
};

const ALL_VISIBLE_SNAPSHOT: BotChoiceVisibilitySnapshot = {
  inChatView: true,
  loadedEntryKeys: new Set([botChoiceEntryKey('turn-1'), botChoiceEntryKey('turn-2')]),
  visibleRowKeys: new Set([botChoiceEntryKey('turn-1'), botChoiceEntryKey('turn-2')]),
};

mount(() => {
  const scenario = signal<Scenario>('all');
  const lastJumped = signal('none');
  const jumpCount = signal(0);
  const lastFocusedKey = signal<string | null>(null);

  const switchScenario = (next: Scenario) => {
    scenario.set(next);
    lastJumped.set('none');
    jumpCount.set(0);
    lastFocusedKey.set(null);
  };

  const pinnedTemplates = () =>
    scenario() === 'all' ||
    scenario() === 'prompt-choice' ||
    scenario() === 'prompt-worker-hidden-choice'
      ? PINNED_TEMPLATES
      : [];
  const workers = () =>
    scenario() === 'all' ||
    scenario() === 'no-prompt' ||
    scenario() === 'prompt-worker-hidden-choice'
      ? WORKERS
      : [];
  const openChoices = () => (scenario() === 'single-choice' ? [CHOICE_1] : [CHOICE_1, CHOICE_2]);
  const visibility = () =>
    scenario() === 'all-visible' || scenario() === 'prompt-worker-hidden-choice'
      ? ALL_VISIBLE_SNAPSHOT
      : ALL_OFF_SNAPSHOT;

  return (
    <View style={{ flex: 1, padding: 12, gap: 8 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button accessibilityLabel="Scenario all" onPress={() => switchScenario('all')}>
          <Text>all</Text>
        </Button>
        <Button accessibilityLabel="Scenario no-prompt" onPress={() => switchScenario('no-prompt')}>
          <Text>no-prompt</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario prompt-choice"
          onPress={() => switchScenario('prompt-choice')}
        >
          <Text>prompt-choice</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario choice-only"
          onPress={() => switchScenario('choice-only')}
        >
          <Text>choice-only</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario prompt-worker-hidden-choice"
          onPress={() => switchScenario('prompt-worker-hidden-choice')}
        >
          <Text>prompt-worker-hidden-choice</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario single-choice"
          onPress={() => switchScenario('single-choice')}
        >
          <Text>single-choice</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario all-visible"
          onPress={() => switchScenario('all-visible')}
        >
          <Text>all-visible</Text>
        </Button>
      </View>
      <Text>{`Jumped: ${lastJumped()} (#${jumpCount()})`}</Text>
      <BotWorkerPills
        workers={workers}
        pinnedTemplates={pinnedTemplates}
        choiceStrip={{
          openChoices,
          visibility,
          lastFocusedKey,
          onJumpChoice: (choice) => {
            lastJumped.set(choice.choices.id);
            jumpCount.set(jumpCount() + 1);
            lastFocusedKey.set(botChoiceItemKey(choice.sequence, choice.choices.id));
          },
        }}
      />
    </View>
  );
});
