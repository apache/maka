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

import { host as nativeHost } from 'maka/host';
import { mount, signal, Text, View, type JSX } from 'nsh';
import { Button } from 'nsh/base';
import type {
  ResourceUpdate,
  TerminalOutputEvent,
  UiContributionRef,
  UiRuntime,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { currentLocale, tr } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import { WORKSPACE_FILES_PACKAGE_ID } from '../../app/stage/launchpadCore';
import { ResourcePane } from '../../app/stage/ResourcePane';
import { createResources } from '../../app/stage/resources';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  layeredColor,
  proportionalLineHeight,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
const captionTextStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: proportionalLineHeight(FONT_SIZES.secondary, useResolvedTheme().terminal),
});
const layered = (fill: string, state: 'hover' | 'selected' | 'press') => {
  const t = useResolvedTheme();
  return layeredColor(fill, t.colors.text, state, t.dark, t.highContrast);
};
const radius = (n: number) => resolveThemeNominalRadius(useResolvedTheme(), n);

type Mode = 'baka' | 'root' | 'root-no-baka' | 'regular';

const PTY_SIZE = { cols: 80, rows: 24 };
const completed = <T,>(value: T) => ({ kind: 'completed' as const, value });

function makeStream(...initial: unknown[]) {
  const queue = [...initial];
  let wake: ((value: unknown) => void) | undefined;
  return {
    next() {
      if (queue.length) return Promise.resolve(completed(queue.shift()));
      return new Promise((resolve) => {
        wake = resolve;
      });
    },
    emit(value: unknown) {
      if (wake) {
        const resolve = wake;
        wake = undefined;
        resolve(completed(value));
      } else {
        queue.push(value);
      }
    },
    async close() {
      wake?.(null);
      wake = undefined;
    },
  };
}

function makeStage(
  pkgId: string,
  id: string,
  title: string,
  icon: string,
  order: number,
): UiContributionRef {
  return {
    key: `${pkgId}:${id}`,
    id,
    declaration: {
      kind: 'stage',
      title: { fallback: title },
      icon,
      order,
      singleton: true,
      launchpad: true,
    },
    instance: {
      instance: pkgId,
      path: pkgId,
      package: { id: pkgId },
    },
  } as unknown as UiContributionRef;
}

function makePty(
  sessionId: string,
  ref: string,
  visibility: 'user' | 'model',
  cwd: string,
  cmd: string,
  startedAt: number,
): ResourceUpdate {
  return {
    sessionId,
    ownership: { kind: 'local' },
    correlation: {},
    visibility,
    initiator: 'user',
    result: {
      ref,
      kind: 'shell_run',
      mode: 'pty',
      status: 'running',
      cwd,
      cmd,
      startedAt,
      updatedAt: startedAt,
      revision: 1,
    },
  };
}

mount(() => {
  const rawLocale =
    typeof nativeHost?.systemLocale === 'string' && nativeHost.systemLocale.length > 0
      ? nativeHost.systemLocale
      : 'en';
  currentLocale.set(rawLocale);
  installWorkbenchLocaleCatalog();

  const hidden = signal(false);
  const mode = signal<Mode>('baka');
  const bakaReady = signal(true);
  const localHost = signal(true);
  const startLog = signal('start:none');
  const watchLog = signal('watch:none');
  const watchOpen = signal(0);
  const controlLog = signal('control:none');
  const stopLog = signal('stop:none');

  const shells: ResourceUpdate[] = [
    makePty('baka-session-1', 'model-on-baka', 'model', '/workspace/hidden', 'workspace-shell', 1),
    makePty(
      'regular-session-1',
      'workspace-pty',
      'model',
      '/workspace/project',
      'project-shell',
      2,
    ),
  ];
  let nextShell = 0;
  let nextController = 0;
  const listListeners = new Set<() => void>();

  const filteredPage = (sessionId: string, humanOnly?: boolean) => {
    const items = shells.filter((entry) => {
      if (entry.sessionId !== sessionId) return false;
      if (humanOnly === true) return entry.visibility === 'user';
      if (humanOnly === false) return entry.visibility === 'model';
      return true;
    });
    return {
      resources: items,
      total: items.length,
      revision: items
        .map((s) => `${s.result.ref}:${s.result.revision}:${s.result.status}`)
        .join(','),
    };
  };

  const notifyLists = () => {
    for (const fn of listListeners) fn();
  };

  const host = {
    get localFolderPicker() {
      return localHost();
    },
    pathLabel: (p: { bytesBase64: string }) => p.bytesBase64,
    async query(service: string, method: string, input: any) {
      if (service === 'terminal' && method === 'list') {
        return completed(filteredPage(input.sessionId, input.humanOnly));
      }
      if (service === 'terminal' && method === 'control') {
        const ref = input.controller.target.ref;
        const humanOnly = Boolean(input.controller.target.humanOnly);
        if (typeof input.input === 'string' && input.input.length > 0) {
          const rendered = input.input.replace(/\r/g, '<CR>');
          controlLog.set(`control:${ref}:human=${humanOnly}:${rendered}`);
        } else if (Array.isArray(input.actions) && input.actions.length > 0) {
          const summary = input.actions
            .map((action: { type: string; key?: string; text?: string }) =>
              action.type === 'text' ? (action.text ?? '') : (action.key ?? action.type),
            )
            .join(',');
          controlLog.set(`control:${ref}:human=${humanOnly}:${summary}`);
        }
        return completed({
          sequence: input.sequence,
          controllerId: input.controller.controllerId,
        });
      }
      return null;
    },
    async subscribe(service: string, method: string, input: any) {
      if (service === 'terminal' && method === 'watchList') {
        watchLog.set(`watch:${input.sessionId}:${String(input.humanOnly)}`);
        watchOpen.set(watchOpen() + 1);
        let closed = false;
        const s = makeStream(filteredPage(input.sessionId, input.humanOnly));
        const push = () => s.emit(filteredPage(input.sessionId, input.humanOnly));
        listListeners.add(push);
        return {
          ...s,
          async close() {
            if (!closed) {
              closed = true;
              watchOpen.set(Math.max(0, watchOpen() - 1));
            }
            listListeners.delete(push);
            await s.close();
          },
        };
      }
      if (service === 'terminal' && method === 'acquire') {
        const shell = shells.find((entry) => entry.result.ref === input.ref);
        if (!shell) throw new Error('Active PTY is not available');
        const output = {
          mode: 'pty' as const,
          ...PTY_SIZE,
          screen: '',
          scrollback: '',
          cursor: { x: 0, y: 0, visible: true },
          alternateScreen: false,
          truncated: false,
          redacted: false,
        };
        const resource: ResourceUpdate = { ...shell, result: { ...shell.result, output } };
        const controllerId = `ctrl-${++nextController}`;
        return makeStream({ held: true, controllerId, nextSequence: 1, resource });
      }
      if (service === 'terminal' && method === 'watchOutput') {
        const geometry = { size: PTY_SIZE, initialSize: PTY_SIZE };
        const events: TerminalOutputEvent[] = [
          { kind: 'resize', sequence: 1, ...geometry },
          { kind: 'data', sequence: 2, ...geometry, dataBase64: 'UXVpY2sgb2s=' },
          { kind: 'pending', after: 2, ...geometry },
        ];
        return makeStream(...events);
      }
      return makeStream();
    },
    session(sid: string) {
      return {
        sessionId: sid,
        async pendingTerminals() {
          return [];
        },
        async terminal(method: string, input: any) {
          if (method === 'start') {
            const ref = `user-pty-${++nextShell}`;
            const humanOnly = Boolean(input.humanOnly);
            startLog.set(`start:${input.sessionId}:human=${humanOnly}:cwd=${input.cwd ?? 'none'}`);
            const created = makePty(
              input.sessionId,
              ref,
              humanOnly ? 'user' : 'model',
              humanOnly ? '/Users/alice' : '/workspace/project',
              humanOnly ? 'quick-shell' : 'workspace-shell',
              shells.length + 10,
            );
            shells.push(created);
            notifyLists();
            return {
              reply: {
                receipt: {
                  kind: 'recorded',
                  outcome: { kind: 'returned', result: { value: completed(created) } },
                },
              },
            };
          }
          if (method === 'stop') {
            stopLog.set(`stop:${input.ref}:human=${String(input.humanOnly)}`);
            const idx = shells.findIndex((entry) => entry.result.ref === input.ref);
            if (idx >= 0) {
              const prev = shells[idx]!;
              shells[idx] = {
                ...prev,
                result: {
                  ...prev.result,
                  status: 'cancelled',
                  revision: prev.result.revision + 1,
                },
              };
              notifyLists();
            }
            return {
              reply: {
                receipt: {
                  kind: 'recorded',
                  outcome: {
                    kind: 'returned',
                    result: { value: completed({ applied: true, resource: shells[idx] }) },
                  },
                },
              },
            };
          }
          if (method === 'release') {
            return {
              reply: {
                receipt: {
                  kind: 'recorded',
                  outcome: {
                    kind: 'returned',
                    result: {
                      value: completed({ controllerId: input.controllerId, released: true }),
                    },
                  },
                },
              },
            };
          }
          throw new Error(`Unexpected terminal mutation: ${method}`);
        },
      };
    },
  } as unknown as Host;

  const stages: readonly UiContributionRef[] = [
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'terminals', 'Terminal', 'terminal', 20),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'agent-terminals', 'Agent commands', 'app', 30),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'changes', 'Changes', 'diff', 40),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'files', 'Files', 'folder', 50),
    makeStage('maka.notes', 'notes', 'Notes', 'note', 15),
    makeStage('community.product-studio', 'studio', 'Product Studio', 'globe', 60),
    makeStage('community.open-artifacts', 'artifacts', 'Open Artifacts', 'app', 70),
  ];

  const runtime = {
    ready: () => true,
    locale: () => currentLocale(),
    stages: () => stages,
    searchStages: async () => [],
    handleStages: () => () => {},
    renderer: () => null,
  } as unknown as UiRuntime<JSX.Element>;

  const bakaSessionId = () =>
    mode() === 'root-no-baka' ? null : bakaReady() ? 'baka-session-1' : null;
  const mountedSessions = () =>
    mode() === 'baka' ? ['baka-session-1'] : mode() === 'regular' ? ['regular-session-1'] : [];

  const resources = createResources(host, {
    runtime,
    sessions: mountedSessions,
    bakaSession: bakaSessionId,
    blocked: () => false,
    directory: (sid) => (sid === 'regular-session-1' ? '/workspace/project' : '/Users/alice'),
    hideWorkspaceTools: (sid) => Boolean(bakaSessionId()) && sid === bakaSessionId(),
    canPrompt: () => true,
    prompt: () => true,
    report: () => {},
  });

  const switchMode = (next: Mode) => {
    mode.set(next);
    if (next === 'baka') resources.openLaunchpad({ sessionId: 'baka-session-1' });
    else if (next === 'regular') resources.openLaunchpad({ sessionId: 'regular-session-1' });
    else resources.openLaunchpad({ sessionId: null });
  };

  resources.openLaunchpad({ sessionId: 'baka-session-1' });
  const ViewRuntime = viewRuntimeContext.Provider;

  return (
    <HostProvider value={host}>
      <ViewRuntime value={runtime}>
        <View
          style={{
            flex: 1,
            backgroundColor: useResolvedTheme().colors.background,
            flexDirection: 'row',
          }}
        >
          <View
            style={{
              width: 260,
              borderRightWidth: 1,
              borderRightColor: useResolvedTheme().colors.lineSoft,
              padding: 12,
              gap: 8,
            }}
          >
            <Text
              style={{
                fontSize: 14,
                fontWeight: FONT_WEIGHTS.semibold,
                color: useResolvedTheme().colors.text,
              }}
            >
              {mode() === 'baka' ? 'Baka' : mode() === 'regular' ? 'Workspace' : 'Root'}
            </Text>
            <View style={{ flexDirection: 'row', gap: 6, flexWrap: 'wrap' }}>
              <Button
                accessibilityLabel="mode:baka"
                onPress={() => switchMode('baka')}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    mode() === 'baka'
                      ? layered(useResolvedTheme().colors.surface, 'selected')
                      : useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  Baka
                </Text>
              </Button>
              <Button
                accessibilityLabel="mode:root"
                onPress={() => switchMode('root')}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    mode() === 'root'
                      ? layered(useResolvedTheme().colors.surface, 'selected')
                      : useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  Root
                </Text>
              </Button>
              <Button
                accessibilityLabel="mode:root-no-baka"
                onPress={() => switchMode('root-no-baka')}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    mode() === 'root-no-baka'
                      ? layered(useResolvedTheme().colors.surface, 'selected')
                      : useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  Root No Baka
                </Text>
              </Button>
              <Button
                accessibilityLabel="mode:regular"
                onPress={() => switchMode('regular')}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    mode() === 'regular'
                      ? layered(useResolvedTheme().colors.surface, 'selected')
                      : useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  Regular
                </Text>
              </Button>
              <Button
                accessibilityLabel="toggle:bakaReady"
                onPress={() => bakaReady.set(!bakaReady())}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor: useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  {bakaReady() ? 'Baka:ready' : 'Baka:pending'}
                </Text>
              </Button>
              <Button
                accessibilityLabel="toggle:localHost"
                onPress={() => localHost.set(!localHost())}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor: useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  {localHost() ? 'Host:local' : 'Host:remote'}
                </Text>
              </Button>
              <Button
                accessibilityLabel="action:toggleRootTerminal"
                onPress={() => resources.toggleTerminal(null)}
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor: useResolvedTheme().colors.surface,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.text }}>
                  Toggle Root Term
                </Text>
              </Button>
            </View>
            <Button accessibilityLabel="Switch destination" onPress={() => hidden.set(!hidden())}>
              <Text>Switch destination</Text>
            </Button>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {startLog()}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {watchLog()}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {`watch-open:${watchOpen()}`}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {controlLog()}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {stopLog()}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {`sections:${resources.openSections().join(',')}`}
            </Text>
            <Text style={{ ...captionTextStyle(), color: useResolvedTheme().colors.muted }}>
              {`shells:${
                resources.terminals
                  .shells()
                  .map((s) => s.value().result.ref)
                  .join(',') || 'none'
              }`}
            </Text>
          </View>
          <View style={{ flex: 1, minWidth: 0 }}>
            <Each of={resources.scope() ? [resources.scope()!] : []} key={(scope) => scope}>
              {() => (
                <View
                  style={{ flex: 1, flexDirection: 'column', display: hidden() ? 'none' : 'flex' }}
                >
                  <ResourcePane
                    resources={resources}
                    compact={mode() === 'baka'}
                    hidden={hidden()}
                    docked={true}
                  />
                </View>
              )}
            </Each>
          </View>
        </View>
      </ViewRuntime>
    </HostProvider>
  );
});
