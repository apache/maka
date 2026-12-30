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

import { host as shell, mount, signal, Text, View, type JSX } from 'nsh';
import { activate } from '../../../../../plugins/settings/settings/ui.tsx';
import type {
  UiContext,
  UiHost,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsViewInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

installWorkbenchLocaleCatalog();

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;

function makeOverview(opts: { cleaned: boolean; dbstatPending?: boolean }) {
  const walBytes = opts.cleaned ? 0 : 12 * MIB;
  const freelistBytes = opts.cleaned ? 0 : 100 * MIB;
  const updatesBytes = opts.cleaned ? 0 : 30 * MIB;
  const logsBytes = opts.cleaned ? 0 : 10 * MIB;
  const configBytes = 8 * MIB;
  const clientStateBytes = 5 * MIB;
  const databaseCoreBytes = Math.round(6.26 * GIB);
  const systemReclaimable = walBytes + freelistBytes + updatesBytes + logsBytes;
  const systemBytes = systemReclaimable + databaseCoreBytes + configBytes + clientStateBytes;
  const conversationsBytes = 400 * MIB;

  return {
    stateRootPath: '/fixture/maka-root',
    totalBytes: conversationsBytes + systemBytes,
    reclaimableSafeBytes: systemReclaimable,
    categories: [
      {
        id: 'conversations',
        bytes: conversationsBytes,
        reclaimableBytes: 0,
        itemCount: 4,
        secondaryCount: 0,
        warning: false,
      },
      {
        id: 'worktrees',
        bytes: 0,
        reclaimableBytes: 0,
        itemCount: 0,
        secondaryCount: 0,
        warning: false,
      },
      {
        id: 'checkpoints',
        bytes: 0,
        reclaimableBytes: 0,
        itemCount: 0,
        secondaryCount: 0,
        warning: false,
      },
      {
        id: 'search_memory',
        bytes: 0,
        reclaimableBytes: 0,
        itemCount: 0,
        secondaryCount: 0,
        warning: false,
      },
      {
        id: 'plugins',
        bytes: 0,
        reclaimableBytes: 0,
        itemCount: 0,
        secondaryCount: 0,
        warning: false,
      },
      {
        id: 'system',
        bytes: systemBytes,
        reclaimableBytes: systemReclaimable,
        itemCount: opts.cleaned ? 0 : 2,
        secondaryCount: 0,
        warning: false,
      },
    ],
    details: {
      artifactBytes: 0,
      importedSnapshotBytes: 0,
      sharedContentBytes: 0,
      searchIndexBytes: 0,
      memoryBytes: 0,
      memoryEntryCount: 0,
      databaseBytes: conversationsBytes + databaseCoreBytes + walBytes + freelistBytes,
      databaseCoreBytes,
      databaseWalBytes: walBytes,
      databaseFreelistBytes: freelistBytes,
      pendingContentReleases: 0,
      dbstatAvailable: true,
      dbstatPending: Boolean(opts.dbstatPending),
      configBytes,
      clientStateBytes,
      updatesCacheBytes: updatesBytes,
      updatesCacheFiles: opts.cleaned ? 0 : 2,
      hostLogsBytes: logsBytes,
      hostLogsFiles: opts.cleaned ? 0 : 3,
      checkpointOrphanBytes: 0,
      checkpointOrphanObjects: 0,
      checkpointOrphanSessions: 0,
      checkpointActiveOperations: 0,
      worktreeOrphanCount: 0,
      plugins: [],
    },
  };
}

function recordedSuccess(operationId: string, value: unknown) {
  return {
    operationId,
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value },
        },
      },
    },
  };
}

function Fixture() {
  let cleaned = false;
  let opSeq = 0;
  let holdNextPostCleanupOverview = false;
  let postCleanupOverviewWaiters: Array<() => void> = [];
  let waitForDbstatWaiters: Array<() => void> = [];
  const cleanupCalls = signal(0);
  const cleanupState = signal<'idle' | 'running' | 'done'>('idle');
  const heldOverviews = signal(0);
  const heldDbstatWaits = signal(0);
  let finishCleanup: (() => void) | null = null;

  shell.on('fixture-hold-post-cleanup-overview', () => {
    holdNextPostCleanupOverview = true;
  });

  shell.on('fixture-finish-cleanup', () => {
    const release = finishCleanup;
    finishCleanup = null;
    release?.();
  });

  shell.on('fixture-release-first-overview', () => {
    const first = postCleanupOverviewWaiters.shift();
    first?.();
  });

  shell.on('fixture-release-dbstat-waits', () => {
    const waiters = waitForDbstatWaiters;
    waitForDbstatWaiters = [];
    for (const release of waiters) release();
  });

  const opened = signal(true);
  shell.on('fixture-reopen-settings', () => {
    opened.set(true);
  });

  const host = {
    rootId: 'local',
    pendingSettings: async () => [],
    refresh: async () => {},
    async query(endpoint: string, method: string, input?: { waitForDbstat?: boolean }) {
      if (endpoint === 'settings' && method === 'storageOverview') {
        if (input?.waitForDbstat) {
          heldDbstatWaits.set(heldDbstatWaits() + 1);
          await new Promise<void>((resolve) => {
            waitForDbstatWaiters.push(resolve);
          });
          return makeOverview({ cleaned, dbstatPending: false });
        }
        if (cleaned && holdNextPostCleanupOverview) {
          holdNextPostCleanupOverview = false;
          heldOverviews.set(heldOverviews() + 1);
          await new Promise<void>((resolve) => {
            postCleanupOverviewWaiters.push(resolve);
          });
          return makeOverview({ cleaned, dbstatPending: true });
        }
        if (
          cleaned &&
          heldOverviews() > 0 &&
          waitForDbstatWaiters.length === 0 &&
          heldDbstatWaits() === 0
        ) {
          return makeOverview({ cleaned, dbstatPending: true });
        }
        return makeOverview({ cleaned });
      }
      if (endpoint === 'settings' && method === 'assistantPreferences') {
        return {
          revision: 1,
          language: 'en',
          resolvedLanguage: 'en',
          displayName: 'Ada',
          avatar: null,
          memory: { enabled: true, agentReadEnabled: false },
          workspaceInstructions: true,
          predictions: {
            enabled: true,
            ordinarySessionsOnly: false,
            liveSamplePercent: 100,
            catchUpSamplePercent: 100,
            prompt: null,
          },
          defaultPredictionPrompt: 'Default prediction',
          compactionPrompt: 'Default compaction',
          defaultCompactionPrompt: 'Default compaction',
          defaultSandboxMode: 'workspace-write',
          shell: { preference: 'auto', executable: '', titles: true },
          gitBashCandidates: [],
          decisions: {
            recommendTools: true,
            recommendSkills: true,
            computerRisk: false,
            dynamicEffort: false,
          },
          promptTemplates: [],
          imageGeneration: { mode: 'auto' },
          imageGenerationChoices: [],
          imageGenerationResolved: null,
          storageLifecycle: {},
        };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    async settingsMutation(
      endpoint: string,
      method: string,
      input: { action?: { kind?: string; dryRun?: boolean } },
    ) {
      const id = `op-${++opSeq}`;
      if (endpoint === 'settings' && method === 'storageCleanup') {
        if (input?.action?.kind === 'apply_storage_lifecycle' && input.action.dryRun) {
          return recordedSuccess(id, { reclaimedBytes: 0, removedItems: 0, skippedItems: 0 });
        }
        cleanupCalls.set(cleanupCalls() + 1);
        cleanupState.set('running');
        await new Promise<void>((resolve) => {
          finishCleanup = resolve;
        });
        cleaned = true;
        cleanupState.set('done');
        return recordedSuccess(id, {
          reclaimedBytes: 152 * MIB,
          removedItems: 5,
          skippedItems: 0,
        });
      }
      throw new Error(`Unexpected settingsMutation ${endpoint}.${method}`);
    },
    async subscribe() {
      return {
        next: () => new Promise(() => {}),
        close: async () => {},
      };
    },
  } as unknown as UiHost;

  const instance = ['settings'];
  const generalContribution = {
    key: 'general',
    id: 'general',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'General' },
    },
  };
  const storageContribution = {
    key: 'storage',
    id: 'storage',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Storage' },
    },
  };
  const contributions = [generalContribution, storageContribution];

  let activated: ReturnType<typeof activate>;
  const context = {
    instance,
    application: host,
    services: { management: [{}] },
    operations: { pending: async () => [] },
    locale: () => 'en' as const,
    runtime: {
      setLocale: () => {},
      contributions: () => contributions,
      root: () => null,
      source: () => null,
      ready: () => true,
      settings: () => contributions,
      settingsSearch: () => [],
      render: (target: { key: string }, props: UiViewProps<JSX.Element>) => {
        const entry =
          target.key === 'general' ? activated.exports?.general : activated.exports?.storage;
        if (entry?.kind !== 'settings') {
          throw new Error(`Missing settings export for ${target.key}`);
        }
        return entry.render(props);
      },
    },
  } as unknown as UiContext<UiHost, JSX.Element>;

  activated = activate(context);
  const settingsView = activated.exports?.Settings;
  if (settingsView?.kind !== 'view') throw new Error('Missing Settings view contribution');

  const viewInput: SettingsViewInput = {
    opened,
    page: 'storage',
    close() {
      opened.set(false);
    },
  };

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Text testID="cleanup-calls" style={{ height: 1, opacity: 0 }}>
        {`cleanup-calls:${cleanupCalls()}`}
      </Text>
      <Text testID="cleanup-state" style={{ height: 1, opacity: 0 }}>
        {`cleanup-state:${cleanupState()}`}
      </Text>
      <Text testID="settings-opened" style={{ height: 1, opacity: 0 }}>
        {`opened:${opened()}`}
      </Text>
      <Text testID="held-overviews" style={{ height: 1, opacity: 0 }}>
        {`held-overviews:${heldOverviews()}`}
      </Text>
      <Text testID="held-dbstat" style={{ height: 1, opacity: 0 }}>
        {`held-dbstat:${heldDbstatWaits()}`}
      </Text>
      {settingsView.render({ context, runtime: context.runtime, input: viewInput })}
    </View>
  );
}

mount(() => <Fixture />);
