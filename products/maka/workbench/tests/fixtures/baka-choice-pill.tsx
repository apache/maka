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
import { BakaWorkerPills } from '../../app/BakaWorkerPills';
import {
  bakaChoiceEntryKey,
  bakaChoiceItemKey,
  type BakaChoiceVisibilitySnapshot,
  type BakaOpenChoiceLike,
} from '../../app/bakaChoicesCore';
import type { ActiveWorker } from '../../app/bakaTranscriptCore';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import type { PromptTemplate } from '../../app/promptTemplatesCore';
import { Button } from '../../app/ui';

installWorkbenchLocaleCatalog();

type Scenario =
  | 'regular-session'
  | 'all'
  | 'no-prompt'
  | 'prompt-choice'
  | 'choice-only'
  | 'prompt-worker-hidden-choice'
  | 'single-choice'
  | 'single-choice-below'
  | 'all-visible'
  | 'three-workers'
  | 'five-workers'
  | 'many-workers-choice';

const PINNED_TEMPLATES: readonly PromptTemplate[] = [
  {
    id: 'tpl-1',
    name: 'review',
    title: 'Prompt template',
    content: 'Review current diff',
    pinAction: 'insert',
    updatedAt: 1,
  },
];

const WORKERS: readonly ActiveWorker[] = [
  {
    id: 'worker-1',
    title: 'Worker task',
    activity: 'working',
  },
];

function workerProgress(
  sessionId: string,
  kind: NonNullable<ActiveWorker['progress']>['kind'],
  detail = '',
): NonNullable<ActiveWorker['progress']> {
  return { sessionId, runId: `run-${sessionId}`, seq: 1, kind, detail };
}

const DYNAMIC_PROGRESS_STEPS: readonly {
  activity: ActiveWorker['activity'];
  progress?: ActiveWorker['progress'];
}[] = [
  { activity: 'working', progress: workerProgress('worker-alpha', 'thinking') },
  {
    activity: 'working',
    progress: workerProgress(
      'worker-alpha',
      'edit',
      'products/maka/workbench/app/BakaWorkerPills.tsx',
    ),
  },
  {
    activity: 'working',
    progress: workerProgress(
      'worker-alpha',
      'summary',
      'Inspecting full-width layout metrics across desktop, touch, and terminal idioms',
    ),
  },
  { activity: 'waiting', progress: workerProgress('worker-alpha', 'approval') },
];

function threeWorkers(step: number): readonly ActiveWorker[] {
  const first = DYNAMIC_PROGRESS_STEPS[step % DYNAMIC_PROGRESS_STEPS.length]!;
  return [
    {
      id: 'worker-alpha',
      title: 'Auth audit: trace token refresh regression across background workers',
      activity: first.activity,
      progress: first.progress,
    },
    {
      id: 'worker-beta',
      title: 'UI polish: stabilize pill row height',
      activity: 'working',
      progress: workerProgress(
        'worker-beta',
        'edit',
        'products/maka/workbench/app/BakaWorkerPills.tsx',
      ),
    },
    {
      id: 'worker-gamma',
      title: 'CI triage: verify failing test logs',
      activity: 'working',
      progress: workerProgress(
        'worker-gamma',
        'summary',
        'Comparing failure logs from macOS and Linux runners with long verbose output',
      ),
    },
  ];
}

const MANY_WORKERS: readonly ActiveWorker[] = [
  {
    id: 'mw-1',
    title: 'Auth audit: trace token refresh',
    activity: 'working',
    progress: workerProgress('mw-1', 'thinking'),
  },
  {
    id: 'mw-2',
    title: 'UI polish: stabilize worker pill height across long dynamic updates',
    activity: 'working',
    progress: workerProgress('mw-2', 'edit', 'BakaWorkerPills.tsx'),
  },
  {
    id: 'mw-3',
    title: 'Schema check: verify forward migration digest',
    activity: 'waiting',
    progress: workerProgress('mw-3', 'approval'),
  },
  {
    id: 'mw-4',
    title: 'Search index: benchmark FTS5 rebuild',
    activity: 'working',
    progress: workerProgress('mw-4', 'command', 'test'),
  },
  {
    id: 'mw-5',
    title: 'Docs sync: update architecture notes',
    activity: 'working',
    progress: workerProgress('mw-5', 'summary', 'Summarizing diff for final review checklist'),
  },
  {
    id: 'mw-6',
    title: 'Release prep: check package manifest',
    activity: 'completed',
  },
  {
    id: 'mw-7',
    title: 'Seventh worker: hidden until expanded',
    activity: 'working',
    progress: workerProgress('mw-7', 'thinking'),
  },
];

const CHOICE_1: BakaOpenChoiceLike = {
  sequence: 10,
  turnId: 'turn-1',
  at: 1000,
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

const CHOICE_2: BakaOpenChoiceLike = {
  sequence: 12,
  turnId: 'turn-2',
  at: 2000,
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

const ORDERED_KEYS: readonly string[] = [
  bakaChoiceEntryKey('turn-head'),
  bakaChoiceEntryKey('turn-1'),
  bakaChoiceEntryKey('turn-mid'),
  bakaChoiceEntryKey('turn-2'),
  bakaChoiceEntryKey('turn-tail'),
];

const LOADED_KEYS: ReadonlySet<string> = new Set(ORDERED_KEYS);

const ALL_VISIBLE_SNAPSHOT: BakaChoiceVisibilitySnapshot = {
  inChatView: true,
  loadedEntryKeys: LOADED_KEYS,
  orderedEntryKeys: ORDERED_KEYS,
  visibleRowKeys: new Set([bakaChoiceEntryKey('turn-1'), bakaChoiceEntryKey('turn-2')]),
};

function initialViewportRow(next: Scenario): string {
  if (next === 'single-choice') return bakaChoiceEntryKey('turn-tail');
  if (next === 'single-choice-below') return bakaChoiceEntryKey('turn-head');
  return bakaChoiceEntryKey('turn-mid');
}

mount(() => {
  const scenario = signal<Scenario>('all');
  const lastJumped = signal('none');
  const jumpCount = signal(0);
  const dismissAllCount = signal(0);
  const dismissedAll = signal(false);
  const lastFocusedKey = signal<string | null>(null);
  const viewportRow = signal<string>(initialViewportRow('all'));
  const progressStep = signal(0);

  const switchScenario = (next: Scenario) => {
    scenario.set(next);
    lastJumped.set('none');
    jumpCount.set(0);
    dismissedAll.set(false);
    lastFocusedKey.set(null);
    viewportRow.set(initialViewportRow(next));
    progressStep.set(0);
  };

  const isBakaSession = () => scenario() !== 'regular-session';
  const pinnedTemplates = () =>
    scenario() === 'all' ||
    scenario() === 'prompt-choice' ||
    scenario() === 'prompt-worker-hidden-choice'
      ? PINNED_TEMPLATES
      : [];
  const workers = () => {
    if (scenario() === 'three-workers') return threeWorkers(progressStep());
    if (scenario() === 'five-workers') return MANY_WORKERS.slice(0, 5);
    if (scenario() === 'many-workers-choice') return MANY_WORKERS;
    return scenario() === 'all' ||
      scenario() === 'no-prompt' ||
      scenario() === 'prompt-worker-hidden-choice'
      ? WORKERS
      : [];
  };
  const openChoices = () => {
    if (
      !isBakaSession() ||
      dismissedAll() ||
      scenario() === 'three-workers' ||
      scenario() === 'five-workers'
    )
      return [];
    return scenario() === 'single-choice' || scenario() === 'single-choice-below'
      ? [CHOICE_1]
      : [CHOICE_1, CHOICE_2];
  };
  const visibility = (): BakaChoiceVisibilitySnapshot | null => {
    if (!isBakaSession()) return null;
    if (scenario() === 'all-visible' || scenario() === 'prompt-worker-hidden-choice') {
      return ALL_VISIBLE_SNAPSHOT;
    }
    return {
      inChatView: true,
      loadedEntryKeys: LOADED_KEYS,
      orderedEntryKeys: ORDERED_KEYS,
      visibleRowKeys: new Set([viewportRow()]),
    };
  };

  return (
    <View style={{ flex: 1, padding: 12, gap: 8 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button
          accessibilityLabel="Scenario regular-session"
          onPress={() => switchScenario('regular-session')}
        >
          <Text>regular-session</Text>
        </Button>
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
          accessibilityLabel="Scenario single-choice-below"
          onPress={() => switchScenario('single-choice-below')}
        >
          <Text>single-choice-below</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario all-visible"
          onPress={() => switchScenario('all-visible')}
        >
          <Text>all-visible</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario three-workers"
          onPress={() => switchScenario('three-workers')}
        >
          <Text>three-workers</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario five-workers"
          onPress={() => switchScenario('five-workers')}
        >
          <Text>five-workers</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario many-workers-choice"
          onPress={() => switchScenario('many-workers-choice')}
        >
          <Text>many-workers-choice</Text>
        </Button>
        <Button
          accessibilityLabel="Cycle worker progress"
          onPress={() => progressStep.set((progressStep() + 1) % DYNAMIC_PROGRESS_STEPS.length)}
        >
          <Text>cycle-progress</Text>
        </Button>
      </View>
      <Text>{`Jumped: ${lastJumped()} (#${jumpCount()}) | DismissedAll: #${dismissAllCount()} | ProgressStep: ${progressStep()}`}</Text>
      <BakaWorkerPills
        workers={workers}
        pinnedTemplates={pinnedTemplates}
        choiceStrip={{
          openChoices,
          visibility,
          lastFocusedKey,
          onJumpChoice: (choice) => {
            lastJumped.set(choice.choices.id);
            jumpCount.set(jumpCount() + 1);
            lastFocusedKey.set(bakaChoiceItemKey(choice.sequence, choice.choices.id));
            if (choice.turnId) viewportRow.set(bakaChoiceEntryKey(choice.turnId));
          },
          onDismissAll: () => {
            if (!isBakaSession()) return;
            dismissAllCount.set(dismissAllCount() + 1);
            dismissedAll.set(true);
          },
        }}
      />
    </View>
  );
});
