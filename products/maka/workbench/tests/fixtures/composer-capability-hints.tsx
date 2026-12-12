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

import { cleanup, computed, mount, signal, Text, View, type JSX } from 'nsh';
import { Button } from '../../app/ui';
import type {
  ComposerSession,
  ComposerViewInput,
} from '../../../../../packages/plugin-sdk/src/composer-view.js';
import type {
  AgentBackendPreference,
  SettingsAssistantPreferences,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { Composer } from '../../../../../plugins/agent/composer/ui/Composer';
import {
  capabilityHintsFor,
  isCapabilityHintSource,
  type ComposerHintContext,
} from '../../app/composerCapabilityHints';
import { currentLocale, tr } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import {
  observePredictionPreferences,
  predictionPreferences,
  subscribePredictionPreferences,
} from '../../app/messagePrediction';

const FIXTURE_ROOT = 'fixture-composer-hints';

function makePrefs(revision: number, enabled: boolean): SettingsAssistantPreferences {
  return {
    revision,
    predictions: {
      enabled,
      ordinarySessionsOnly: false,
      liveSamplePercent: 100,
      catchUpSamplePercent: 100,
      prompt: null,
    },
    defaultPredictionPrompt: 'Default',
    resolvedLanguage: 'en',
    compactionPrompt: '',
    defaultCompactionPrompt: '',
    displayName: 'Fixture',
    workspaceInstructions: true,
    defaultSandboxMode: 'workspace-write',
    promptTemplates: [],
    imageGenerationChoices: [],
  } as unknown as SettingsAssistantPreferences;
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const hintStore = capabilityHintsFor(FIXTURE_ROOT);
  hintStore.reset();
  let prefRevision = 1;
  observePredictionPreferences(makePrefs(prefRevision, true), FIXTURE_ROOT);

  const mode = signal<'makabot' | 'workspace' | 'pending'>('makabot');
  const round = signal(1);
  const draft = signal('');
  const running = signal(false);
  const approvalBlocked = signal(false);
  const realPrediction = signal<{ sourceTurnId: string; text: string } | null>(null);
  const sentCount = signal(0);
  const lastSent = signal('');
  const prefsVersion = signal(0);
  const hintVersion = signal(0);
  let composerHandle: { focus(): void } | null = null;

  cleanup(subscribePredictionPreferences(() => prefsVersion.set(prefsVersion() + 1), FIXTURE_ROOT));
  cleanup(hintStore.subscribe(() => hintVersion.set(hintVersion() + 1)));

  const backend: AgentBackendPreference = {
    kind: 'model',
    connectionId: 'fixture',
    modelId: 'fixture-model',
    thinkingLevel: null,
  };
  const unused = (): never => {
    throw new Error('Unexpected action in composer-capability-hints fixture');
  };

  const sessionId = () => `${mode()}-${round()}`;
  const roundKey = () => `${sessionId()}:empty`;
  const contextForMode = (): ComposerHintContext | null =>
    mode() === 'makabot' ? 'makabot' : mode() === 'workspace' ? 'workspace' : null;

  const currentSuggestion = () => {
    prefsVersion();
    hintVersion();
    const enabled = predictionPreferences(FIXTURE_ROOT)?.predictions.enabled === true;
    const eligible = !running() && !approvalBlocked() && draft() === '';
    return hintStore.resolve({
      enabled,
      eligible,
      context: contextForMode(),
      roundKey: roundKey(),
      realPrediction: realPrediction(),
      realPredictionPending: false,
      translate: tr,
    });
  };

  const makeSession = (): ComposerSession<JSX.Element> => {
    const id = sessionId();
    return {
      sessionId: id,
      quotes: () => [],
      removeQuote: () => {},
      setQuoteNote: () => true,
      connected: () => true,
      draft,
      changeDraft: (text) => draft.set(text),
      editable: () => true,
      loading: () => false,
      empty: () => true,
      workspace: () => '/fixture/repo',
      sendBlock: () => null,
      error: () => '',
      dismissError: () => {},
      notice: () => '',
      metrics: () => '',
      recovering: () => false,
      sends: () => [],
      retrySend: unused,
      editSend: unused,
      checkSend: unused,
      dismissSend: unused,
      run: () => (running() ? 'run-1' : null),
      execution: () => null,
      prediction: {
        current: currentSuggestion,
        dismiss(sourceTurnId) {
          hintStore.dismiss(roundKey(), sourceTurnId, {
            accepted: hintStore.isPendingAccepted(id, sourceTurnId),
          });
          if (
            !isCapabilityHintSource(sourceTurnId) &&
            realPrediction()?.sourceTurnId === sourceTurnId
          ) {
            realPrediction.set(null);
          }
        },
      },
      stopping: () => false,
      continuation: () => null,
      continuing: () => false,
      continueRun: unused,
      backend: () => backend,
      modelDetails: () => ({
        kind: 'ready',
        choice: {
          selection: backend,
          sourceName: 'Fixture',
          label: 'Fixture model',
          thinkingLevels: [],
          defaultThinkingLevel: null,
        },
      }),
      refreshModel: unused,
      previewImage: unused,
      submit: (event) => {
        hintStore.recordSent(id, event.text, tr);
        lastSent.set(event.text);
        sentCount.set(sentCount() + 1);
        draft.set('');
      },
      sendRendered: (action) => {
        hintStore.recordSent(id, action.text, tr);
        lastSent.set(action.text);
        sentCount.set(sentCount() + 1);
        draft.set('');
      },
      stop: unused,
      permissions: {
        sessionId: id,
        snapshot: () => null,
        pending: () => false,
        error: () => '',
        select: unused,
      },
      queue: {
        sessionId: id,
        snapshot: () => ({ revision: 1, entries: [] }),
        running: () => false,
        read: unused,
        change: unused,
      },
      attachments: {
        sessionId: id,
        files: () => [],
        rows: () => [],
        ids: () => [],
        picker: () => false,
        restoring: () => false,
        error: () => '',
        notice: () => '',
        recovering: () => '',
        imageUri: () => '',
        renderPicker: () => <View />,
        intake: unused,
        open: () => {},
        remove: () => {},
        reportError: () => {},
        notify: () => {},
        clearNotice: () => {},
      },
      projectMcp: {
        proposal: () => null,
        pending: () => false,
        error: () => '',
        notice: () => '',
        trust: unused,
        decline: unused,
        dismiss: () => {},
      },
      checklist: {
        read: unused,
        async watch() {
          return {
            next: () => new Promise<null>(() => {}),
            async close() {},
          };
        },
      },
      computerAccess: {
        snapshot: () => ({ entries: [] }),
        stop: unused,
      },
      completion: {
        files: null,
        sessions: async () => [],
        pathLabel: () => '',
        skills: async () => ({ skills: [] }),
      },
    };
  };

  const makePending = (): NonNullable<ReturnType<NonNullable<ComposerViewInput['pending']>>> => {
    const id = `pending/${round()}`;
    return {
      id,
      workspace: () => '/fixture/repo',
      backend: () => backend,
      modelDetails: () => ({
        kind: 'ready',
        choice: {
          selection: backend,
          sourceName: 'Fixture',
          label: 'Fixture model',
          thinkingLevels: [],
          defaultThinkingLevel: null,
        },
      }),
      permissions: {
        id,
        access: () => null,
        requestPermissions: () => null,
        pending: () => false,
        selectAccess: unused,
        selectRequests: unused,
      },
      draft,
      changeDraft: (text) => draft.set(text),
      confirmation: () => `${round()}/0`,
      sending: () => false,
      ready: () => true,
      files: () => [],
      picking: () => false,
      intake: unused,
      reportError: unused,
      removeFile: unused,
      openPicker: unused,
      submit: (text) => {
        hintStore.recordSent(id, text, tr);
        lastSent.set(text);
        sentCount.set(sentCount() + 1);
        draft.set('');
      },
      completion: {
        files: null,
        sessions: async () => [],
        pathLabel: () => '',
        skills: async () => ({ skills: [] }),
      },
    };
  };

  const activeSession = computed(() => {
    mode();
    round();
    return mode() === 'pending' ? null : makeSession();
  });
  const activePending = computed(() => {
    mode();
    round();
    return mode() === 'pending' ? makePending() : null;
  });

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 8, padding: 8 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button
          onPress={() => {
            observePredictionPreferences(
              makePrefs(
                ++prefRevision,
                !(predictionPreferences(FIXTURE_ROOT)?.predictions.enabled ?? false),
              ),
              FIXTURE_ROOT,
            );
          }}
        >
          <Text>Toggle Predictions</Text>
        </Button>
        <Button
          onPress={() =>
            realPrediction.set(
              realPrediction() ? null : { sourceTurnId: 'real-turn-1', text: 'Real LLM follow-up' },
            )
          }
        >
          <Text>Toggle Real Prediction</Text>
        </Button>
        <Button onPress={() => running.set(!running())}>
          <Text>Toggle Busy</Text>
        </Button>
        <Button onPress={() => approvalBlocked.set(!approvalBlocked())}>
          <Text>Toggle Approval</Text>
        </Button>
        <Button
          onPress={() => {
            draft.set('');
            mode.set('workspace');
          }}
        >
          <Text>Mode Workspace</Text>
        </Button>
        <Button
          onPress={() => {
            draft.set('');
            mode.set('pending');
          }}
        >
          <Text>Mode Pending</Text>
        </Button>
        <Button
          onPress={() => {
            draft.set('');
            mode.set('makabot');
          }}
        >
          <Text>Mode MakaBot</Text>
        </Button>
        <Button
          onPress={() => {
            draft.set('');
            round.set(round() + 1);
          }}
        >
          <Text>Next Round</Text>
        </Button>
        <Button onPress={() => composerHandle?.focus()}>
          <Text>Focus Editor</Text>
        </Button>
      </View>
      <Text>{`draft:${draft() || '<empty>'}`}</Text>
      <Text>{`sent:${sentCount()}:${lastSent()}`}</Text>
      <Text>{`used:${(hintVersion(), hintStore.usedIds().size)}`}</Text>
      <Composer
        rootId={FIXTURE_ROOT}
        active={() => true}
        session={activeSession}
        pending={activePending}
        stopAction={() => () => {}}
        attach={(handle) => {
          composerHandle = handle;
        }}
        commands={() => []}
        models={<View />}
        request={<View />}
        settings={() => {}}
        chooseWorkspace={() => {}}
      />
    </View>
  );
}

mount(() => <Fixture />);
