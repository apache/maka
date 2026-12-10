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

import { effect, platform, Storage, untracked } from 'nsh';
import type {
  QuickToolsPlatform,
  QuickToolsPreferenceChange,
  QuickToolsPreferences,
  QuickToolsPreferencesPatch,
  QuickToolsSettingsAnswer,
} from './quickToolsSettingsBus';
import type { Host, Input } from './host';
import type { QuickTools } from './QuickTools';
import {
  getQuickToolsShortcutReconciler,
  publishQuickToolsExternalApply,
  registerQuickToolsAgentBridge,
  subscribeQuickToolsLocalChange,
  updateQuickToolsAgentBridge,
} from './quickToolsSettingsBus';
import {
  applyQuickToolsSettingsLocally,
  readQuickToolsPreferences,
} from './quickToolsSettingsCore';

type QuickToolCommandInfo = NonNullable<Input<'agent', 'quickToolsSync'>['commands']>[number];

const RECONNECT_DELAYS_MS = [500, 1000, 2000, 5000] as const;

function desktopQuickToolsPlatform(): QuickToolsPlatform | null {
  if (platform.idiom === 'terminal') return null;
  if (platform.os === 'macos') return 'macos';
  if (platform.os === 'windows') return 'windows';
  if (platform.os === 'linux') return 'linux';
  return null;
}

function makeClientId(os: QuickToolsPlatform): string {
  const random =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `desktop-${os}-${random}`;
}

function collectCommands(quick: QuickTools): QuickToolCommandInfo[] {
  return quick.entries().map((item) => ({
    key: item.key,
    title: item.entry.title,
    keywords: [...item.entry.keywords],
  }));
}

export function startDesktopQuickToolsSync(host: Host, quick: QuickTools): () => void {
  const desktopPlatform = desktopQuickToolsPlatform();
  if (!desktopPlatform) return () => {};

  const clientId = makeClientId(desktopPlatform);
  let alive = true;
  let revision = 1;
  let connected = false;
  let activeStream: { close(): Promise<void> } | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let workQueue: Promise<void> = Promise.resolve();

  const serialize = <T>(work: () => Promise<T>): Promise<T> => {
    const run = workQueue.then(work, work);
    workQueue = run.then(
      () => {},
      () => {},
    );
    return run;
  };

  const resolveCommandTitle = (entryKey: string): string | undefined =>
    untracked(quick.entries).find((item) => item.key === entryKey)?.entry.title;

  const currentBridge = () => ({
    clientId,
    platform: desktopPlatform,
    connected,
    resolveCommandTitle,
  });

  const publishConnectionState = (nextConnected: boolean) => {
    if (connected === nextConnected) return;
    connected = nextConnected;
    updateQuickToolsAgentBridge(currentBridge());
  };

  const pushSnapshot = async (settings?: QuickToolsPreferences, currentRevision?: number) => {
    if (!alive || !connected) return;
    try {
      const snapshot = settings ?? (await readQuickToolsPreferences(Storage, desktopPlatform));
      const rev = currentRevision ?? revision;
      if (!alive || !connected) return;
      await host.query('agent', 'quickToolsSync', {
        clientId,
        platform: desktopPlatform,
        revision: rev,
        settings: snapshot,
        commands: collectCommands(quick),
      });
    } catch {
      // Next reconnect pushes the latest snapshot.
    }
  };

  const executeLocalApply = (
    expectedRevision: number,
    expectedBefore: QuickToolsPreferences,
    patch: QuickToolsPreferencesPatch,
    changes: readonly QuickToolsPreferenceChange[],
  ): Promise<QuickToolsSettingsAnswer> =>
    serialize(async () =>
      applyQuickToolsSettingsLocally({
        storage: Storage,
        platform: desktopPlatform,
        getRevision: () => revision,
        advanceRevision: () => {
          revision += 1;
          return revision;
        },
        expectedRevision,
        expectedBefore,
        patch,
        changes,
        reconcileShortcuts: getQuickToolsShortcutReconciler() ?? undefined,
        onApplied: async (next, nextRevision) => {
          publishQuickToolsExternalApply(next);
          await pushSnapshot(next, nextRevision);
        },
        onConflict: async (current, currentRevision) => {
          await pushSnapshot(current, currentRevision);
        },
      }),
    );

  const stopBridge = registerQuickToolsAgentBridge(currentBridge());

  const stopLocalListener = subscribeQuickToolsLocalChange(() => {
    void serialize(async () => {
      if (!alive) return;
      revision += 1;
      await pushSnapshot(undefined, revision);
    });
  });

  // Keep the same revision on catalog metadata refreshes so pending CAS confirmations stay valid.
  let lastCommandsSignature = '';
  effect(() => {
    const signature = collectCommands(quick)
      .map((item) => `${item.key}\t${item.title}\t${(item.keywords ?? []).join(',')}`)
      .join('\n');
    if (signature === lastCommandsSignature) return;
    lastCommandsSignature = signature;
    if (connected) {
      updateQuickToolsAgentBridge(currentBridge());
      void serialize(async () => {
        if (!alive || !connected) return;
        await pushSnapshot(undefined, revision);
      });
    }
  });

  const waitMs = (ms: number) =>
    new Promise<boolean>((resolve) => {
      if (!alive) {
        resolve(false);
        return;
      }
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        resolve(alive);
      }, ms);
    });

  void (async () => {
    let attempt = 0;
    while (alive) {
      let stream: {
        next(): Promise<
          | { kind: 'connected'; clientId: string; revision: number }
          | {
              kind: 'apply';
              requestId: string;
              expectedRevision: number;
              expectedBefore: QuickToolsPreferences;
              patch: QuickToolsPreferencesPatch;
              changes: QuickToolsPreferenceChange[];
            }
          | null
        >;
        close(): Promise<void>;
      } | null = null;
      try {
        const snapshot = await readQuickToolsPreferences(Storage, desktopPlatform);
        if (!alive) return;
        stream = await host.subscribe('agent', 'quickToolsConnect', {
          clientId,
          platform: desktopPlatform,
          revision,
          settings: snapshot,
          commands: collectCommands(quick),
        });
        if (!alive) {
          await stream.close().catch(() => {});
          return;
        }
        activeStream = stream;
        publishConnectionState(true);
        attempt = 0;
        for (;;) {
          const event = await stream.next();
          if (!alive || event === null) break;
          if (event.kind === 'apply') {
            try {
              const result = await executeLocalApply(
                event.expectedRevision,
                event.expectedBefore,
                event.patch,
                event.changes,
              );
              if (alive) {
                await host.query('agent', 'quickToolsApplyResult', {
                  clientId,
                  requestId: event.requestId,
                  result,
                });
              }
            } catch (reason) {
              console.warn('QuickTools apply failed:', reason);
            }
          }
        }
      } catch {
        // Reconnect with bounded backoff while desktop workbench stays open.
      } finally {
        publishConnectionState(false);
        if (stream) {
          if (activeStream === stream) activeStream = null;
          await stream.close().catch(() => {});
        }
      }
      if (!alive) return;
      const delay = RECONNECT_DELAYS_MS[Math.min(attempt, RECONNECT_DELAYS_MS.length - 1)]!;
      attempt += 1;
      if (!(await waitMs(delay))) return;
    }
  })();

  return () => {
    alive = false;
    connected = false;
    stopLocalListener();
    stopBridge();
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    const stream = activeStream;
    activeStream = null;
    void stream?.close().catch(() => {});
  };
}
