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

import { cleanup, keymap, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  AgentHistorySourcePage,
  AgentHistorySourceRead,
  HistoryTool,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type {
  AgentBackendPreference,
  ComposerSession,
  ComposerViewInput,
} from '../../../../../packages/plugin-sdk/src/composer-view.js';
import type {
  UiCatalog,
  UiModule,
  UiRuntime,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import { Composer } from '../../../../../plugins/agent/composer/ui/Composer';
import { createAttachmentDraft } from '../../app/attachmentDraft';
import type { Browsing, BrowserProject, BrowserSession } from '../../app/browsing';
import type { Row } from '../../app/history';
import { HostProvider, type Host, type ScopedHost } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances } from '../../app/plugins/RuntimeView';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import { ProviderSearchCard } from '../../app/ProviderSearchCard';
import { ToolCard } from '../../app/ToolCard';
import { Button } from '../../app/ui';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

type Deferred<T> = {
  promise: Promise<T>;
  resolve(value: T): void;
};

function createDeferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const sessionId = 'transient-spinners';
const through = 10;
const pos = (sequence: number) => ({
  kind: 'live' as const,
  sequence,
  fact: `fact-${sequence}`,
  itemIndex: 0,
});

const readTool: HistoryTool = {
  toolUseId: 'tool-read',
  call: {
    ancestorToolUseIds: [],
    origin: 'provider',
    presentation: 'maka.workspace.Files@1/read',
    position: pos(2),
    name: 'Read',
    title: null,
    pending: false,
    dispatched: true,
  },
  result: {
    position: pos(3),
    settlement: 'returned',
    isError: false,
    image: false,
    images: 0,
  },
};

const searchTool: HistoryTool = {
  toolUseId: 'tool-search',
  call: {
    ancestorToolUseIds: [],
    origin: 'provider',
    presentation: 'maka.agent.Provider@1/search',
    position: pos(4),
    name: 'web_search',
    title: null,
    pending: false,
    dispatched: true,
  },
  result: {
    position: pos(5),
    settlement: 'returned',
    isError: false,
    image: false,
    images: 0,
  },
};

const searchArgsRef = {
  key: 'search-args',
  field: 'arguments' as const,
  position: pos(4),
  toolUseId: 'tool-search',
  name: 'web_search',
  presentation: 'maka.agent.Provider@1/search',
  callPosition: pos(4),
  resultPosition: pos(5),
};

const searchOutputRef = {
  key: 'search-out',
  field: 'result' as const,
  position: pos(5),
  toolUseId: 'tool-search',
  name: 'web_search',
  presentation: 'maka.agent.Provider@1/search',
  callPosition: pos(4),
  resultPosition: pos(5),
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const mode = signal<
    | 'message'
    | 'tool'
    | 'search'
    | 'sidebar'
    | 'composer'
    | 'stage'
    | 'stage-options'
    | 'stage-retry'
  >('message');
  const readGate = signal<Deferred<void>>(createDeferred());
  const stageGate = signal<Deferred<void>>(createDeferred());
  const customStageGate = signal<Deferred<void>>(createDeferred());
  const retryStageGate = signal<Deferred<void>>(createDeferred());
  let retryStageAttempts = 0;
  const customStageLoadingMode = signal<'none' | 'custom'>('none');
  const browserLoading = signal(false);
  const composerLoading = signal(false);
  const composerRecovering = signal(false);
  const composerContinuing = signal(false);
  const usePendingComposer = signal(false);
  const pendingSending = signal(false);

  const resetReads = () => {
    readGate.set(createDeferred());
  };

  const resolveReads = () => {
    readGate().resolve();
  };

  const resolveStage = () => {
    stageGate().resolve();
  };

  const resolveCustomStage = () => {
    customStageGate().resolve();
  };

  const resolveRetryStage = () => {
    retryStageGate().resolve();
  };

  const host = {
    async query(endpoint: string, method: string, input: AgentHistorySourceRead) {
      if (endpoint !== 'agent' || method !== 'source') return {};
      await readGate().promise;
      const seq = input.source.kind === 'row' ? input.source.position.sequence : -1;
      if (seq === 1) {
        return {
          kind: 'ready',
          through,
          source: {
            position: pos(1),
            timestamp: null,
            role: 'user',
            fields: ['body'],
            field: 'body',
            format: 'text',
            offset: 0,
            totalBytes: 24,
            text: 'Full delegated body text',
            tool: null,
          },
        } satisfies AgentHistorySourcePage;
      }
      if (seq === 2) {
        const text = JSON.stringify({ path: 'src/app.ts' });
        return {
          kind: 'ready',
          through,
          source: {
            position: pos(2),
            timestamp: null,
            role: 'tool_call',
            fields: ['arguments'],
            field: 'arguments',
            format: 'json',
            offset: 0,
            totalBytes: text.length,
            text,
            tool: readTool,
          },
        } satisfies AgentHistorySourcePage;
      }
      if (seq === 3) {
        const text = JSON.stringify({
          kind: 'completed',
          value: {
            content: 'export const ok = true;\n',
            offset: 0,
            returnedLines: 1,
            totalLines: 1,
          },
        });
        return {
          kind: 'ready',
          through,
          source: {
            position: pos(3),
            timestamp: null,
            role: 'tool_result',
            fields: ['result'],
            field: 'result',
            format: 'json',
            offset: 0,
            totalBytes: text.length,
            text,
            tool: readTool,
          },
        } satisfies AgentHistorySourcePage;
      }
      if (seq === 4) {
        const text = JSON.stringify({ query: 'maka workbench' });
        return {
          kind: 'ready',
          through,
          source: {
            position: pos(4),
            timestamp: null,
            role: 'tool_call',
            fields: ['arguments'],
            field: 'arguments',
            format: 'json',
            offset: 0,
            totalBytes: text.length,
            text,
            tool: searchTool,
          },
        } satisfies AgentHistorySourcePage;
      }
      const text = JSON.stringify({
        results: [{ title: 'Maka Docs', url: 'https://example.com/maka' }],
      });
      return {
        kind: 'ready',
        through,
        source: {
          position: pos(5),
          timestamp: null,
          role: 'tool_result',
          fields: ['result'],
          field: 'result',
          format: 'json',
          offset: 0,
          totalBytes: text.length,
          text,
          tool: searchTool,
        },
      } satisfies AgentHistorySourcePage;
    },
    subscribe: async () => ({ next: async () => null, close: async () => {} }),
  } as unknown as Host;

  const messageRow: Row = {
    role: 'user',
    field: 'body',
    text: 'Preview…',
    position: pos(1),
    totalBytes: 24,
    origin: { kind: 'session', execution: { sessionId: 'sender-1', turnId: 't1', runId: 'r1' } },
    metadataThrough: through,
  };
  const messageExpanded = signal(true);
  const messageSourceMode = signal(false);

  const toolRow: Row = {
    role: 'tool_call',
    field: 'arguments',
    text: '',
    position: pos(2),
    tool: readTool,
  };

  const projects: BrowserProject[] = [
    {
      reference: { id: 'proj-1', revision: '1' },
      name: 'Alpha',
      archived: false,
      available: true,
      path: '/work/alpha',
    },
  ];
  const sessions: BrowserSession[] = [
    {
      id: 'session-1',
      title: 'Existing session',
      updatedAt: Date.now(),
      pinned: false,
      archived: false,
      activity: 'idle',
      hasUnread: false,
      parentSessionId: null,
      workspace: { projectId: 'proj-1', path: '/work/alpha' },
    } as unknown as BrowserSession,
  ];
  const browsing: Browsing = {
    scope: () => ({ kind: 'all' }),
    filter: () => 'all',
    sessions: () => sessions,
    needsYouCount: () => 0,
    projects: () => projects,
    hasMore: () => false,
    loading: browserLoading,
    waitingForRevision: () => false,
    error: () => '',
    groupedSessions: () => [],
    sessionGroups: () => [],
    sessionGroupsLoaded: () => true,
    sessionGroupsError: () => '',
    setGroupedSessionsActive: () => {},
    projectError: () => '',
    setScope: () => {},
    setFilter: () => {},
    loadMore: async () => 'complete',
    refresh: async () => {},
  };

  const draft = signal('hello');
  const backend: AgentBackendPreference = {
    kind: 'model',
    connectionId: 'conn',
    modelId: 'model',
    thinkingLevel: null,
  };
  const scopedClient = {
    findUpload: async () => null,
    watchUploads: () => {
      let sent = false;
      return {
        next: () => {
          if (!sent) {
            sent = true;
            return Promise.resolve([]);
          }
          return new Promise(() => {});
        },
        close: () => {},
      };
    },
  } as unknown as ScopedHost;
  const attachments = createAttachmentDraft({
    sessionId,
    client: scopedClient,
    changed: () => {},
    focus: () => {},
  });
  const unused = (): never => {
    throw new Error('Unexpected action');
  };
  const session: ComposerSession<JSX.Element> = {
    sessionId,
    quotes: () => [],
    removeQuote: () => {},
    setQuoteNote: () => true,
    connected: () => true,
    draft,
    changeDraft: (text) => draft.set(text),
    editable: () => !composerLoading(),
    loading: composerLoading,
    empty: () => false,
    workspace: () => '/work/alpha',
    sendBlock: () => null,
    error: () => '',
    dismissError: () => {},
    notice: () => '',
    metrics: () => '',
    recovering: composerRecovering,
    sends: () => [],
    retrySend: unused,
    editSend: unused,
    checkSend: unused,
    dismissSend: unused,
    run: () => null,
    execution: () => null,
    prediction: { current: () => null, dismiss: () => {} },
    stopping: () => false,
    continuation: () => null,
    continuing: composerContinuing,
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
    submit: () => {},
    sendRendered: () => {},
    stop: unused,
    permissions: {
      sessionId,
      snapshot: () => null,
      pending: () => false,
      error: () => '',
      select: unused,
    },
    queue: {
      sessionId,
      snapshot: () => ({ revision: 1, entries: [] }),
      running: () => false,
      read: unused,
      change: unused,
    },
    projectMcp: {
      proposal: () => null,
      pending: () => false,
      error: () => '',
      notice: () => '',
      trust: unused,
      decline: unused,
      dismiss: unused,
    },
    computerAccess: { snapshot: () => ({ entries: [] }), stop: unused },
    checklist: {
      read: unused,
      async watch() {
        return { next: () => new Promise<null>(() => {}), async close() {} };
      },
    },
    completion: {
      files: null,
      sessions: async () => [],
      skills: async () => ({ items: [] }),
    },
    attachments: {
      sessionId,
      files: attachments.files,
      rows: attachments.rows,
      ids: attachments.ids,
      picker: attachments.picker,
      restoring: attachments.restoring,
      error: attachments.error,
      notice: attachments.notice,
      recovering: attachments.recovering,
      imageUri: () => '',
      renderPicker: () => <View />,
      intake: () => {},
      open: attachments.open,
      remove: attachments.remove,
      reportError: attachments.reportError,
      notify: attachments.notify,
      clearNotice: attachments.clearNotice,
    },
  };

  const pendingDraft = signal('pending hello');
  const pendingComposer: NonNullable<ReturnType<NonNullable<ComposerViewInput['pending']>>> = {
    id: 'pending-1',
    workspace: () => '/work/alpha',
    backend: () => backend,
    modelDetails: () => ({
      kind: 'ready',
      choice: {
        selection: backend,
        sourceName: 'Fixture',
        label: 'Fixture model',
        thinkingLevels: [],
      },
    }),
    permissions: {
      id: 'pending-1',
      access: () => null,
      requestPermissions: () => null,
      pending: () => false,
      selectAccess: unused,
      selectRequests: unused,
    },
    draft: pendingDraft,
    changeDraft: (text: string) => pendingDraft.set(text),
    confirmation: () => 'fixture',
    sending: pendingSending,
    ready: () => true,
    files: () => [],
    picking: () => false,
    intake: unused,
    reportError: unused,
    removeFile: unused,
    openPicker: unused,
    submit: unused,
    completion: {
      files: null,
      sessions: async () => [],
      pathLabel: unused,
      skills: async () => ({ skills: [] }),
    },
  };

  const stageCatalog: UiCatalog = {
    source: { deployment: 'dep-stage', revision: 1 },
    ui: null,
    instances: [
      {
        instance: ['stage-inst'],
        path: ['stage-plugin'],
        package: { id: 'maka.stage-demo', version: '1.0.0', revision: 'sha256-stage-demo' },
        definitionBasis: 'def-1',
        bindingBasis: 'bind-1',
        configuration: {},
        contributions: {
          panel: { kind: 'stage', title: 'Demo Stage' },
        },
      },
      {
        instance: ['stage-custom-inst'],
        path: ['stage-custom-plugin'],
        package: { id: 'maka.stage-custom', version: '1.0.0', revision: 'sha256-stage-custom' },
        definitionBasis: 'def-custom-1',
        bindingBasis: 'bind-custom-1',
        configuration: {},
        contributions: {
          panel: { kind: 'stage', title: 'Custom Options Stage' },
        },
      },
      {
        instance: ['stage-retry-inst'],
        path: ['stage-retry-plugin'],
        package: { id: 'maka.stage-retry', version: '1.0.0', revision: 'sha256-stage-retry' },
        definitionBasis: 'def-retry-1',
        bindingBasis: 'bind-retry-1',
        configuration: {},
        contributions: {
          panel: { kind: 'stage', title: 'Retry Stage' },
        },
      },
    ],
  };
  const stageApp = {
    restored: null,
    async refresh() {},
    async readUi() {
      return stageCatalog;
    },
    async subscribe() {
      return { next: () => new Promise(() => {}), async close() {} };
    },
    async loadUiModule(moduleId: string): Promise<UiModule<JSX.Element>> {
      if (moduleId === 'maka-ui-stage-custom.js') {
        await customStageGate().promise;
        return {
          activate() {
            return {
              exports: {
                panel: {
                  kind: 'stage',
                  render: () => <Text>Custom stage ready</Text>,
                },
              },
            };
          },
        };
      }
      if (moduleId === 'maka-ui-stage-retry.js') {
        retryStageAttempts += 1;
        if (retryStageAttempts === 1) {
          throw new Error('Transient stage plugin failure');
        }
        await retryStageGate().promise;
        return {
          activate() {
            return {
              exports: {
                panel: {
                  kind: 'stage',
                  render: () => <Text>Retry stage recovered</Text>,
                },
              },
            };
          },
        };
      }
      await stageGate().promise;
      return {
        activate() {
          return {
            exports: {
              panel: {
                kind: 'stage',
                render: () => <Text>Stage content ready</Text>,
              },
            },
          };
        },
      };
    },
    async bindUi() {
      return {
        imports: {},
        application: () => stageApp,
        pending: async () => [],
        recover: async () => null,
        abandon: async () => {},
        query: async () => null,
        subscribe: async () => ({ next: async () => null, close: async () => {} }),
        mutation: async () => null,
        beginMutation: async () => null,
        close: async () => {},
      };
    },
    async beginUiReload() {},
    cancelUiReload() {},
    reloadUi() {},
  };
  const stagePlugins = createPlugins(
    stageApp as unknown as Parameters<typeof createPlugins>[0],
    false,
  );

  cleanup(keymap.bind({}));
  const ViewRuntime = viewRuntimeContext.Provider;
  const stubRuntime = { renderer: () => null } as unknown as UiRuntime<JSX.Element>;

  return (
    <HostProvider value={host}>
      <ViewRuntime value={stubRuntime}>
        <PluginInstances plugins={stagePlugins} />
        <View style={{ width: '100%', height: '100%', padding: 12, gap: 8 }}>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
            <Button
              accessibilityLabel="Mode Message"
              onPress={() => {
                resetReads();
                mode.set('message');
              }}
            >
              <Text>Message</Text>
            </Button>
            <Button
              accessibilityLabel="Mode Tool"
              onPress={() => {
                resetReads();
                mode.set('tool');
              }}
            >
              <Text>Tool</Text>
            </Button>
            <Button
              accessibilityLabel="Mode Search"
              onPress={() => {
                resetReads();
                mode.set('search');
              }}
            >
              <Text>Search</Text>
            </Button>
            <Button accessibilityLabel="Mode Sidebar" onPress={() => mode.set('sidebar')}>
              <Text>Sidebar</Text>
            </Button>
            <Button accessibilityLabel="Mode Composer" onPress={() => mode.set('composer')}>
              <Text>Composer</Text>
            </Button>
            <Button accessibilityLabel="Mode Stage" onPress={() => mode.set('stage')}>
              <Text>Stage</Text>
            </Button>
            <Button
              accessibilityLabel="Mode Stage Options"
              onPress={() => mode.set('stage-options')}
            >
              <Text>Stage Options</Text>
            </Button>
            <Button accessibilityLabel="Mode Stage Retry" onPress={() => mode.set('stage-retry')}>
              <Text>Stage Retry</Text>
            </Button>
            <Button accessibilityLabel="Resolve Reads" onPress={resolveReads}>
              <Text>Resolve Reads</Text>
            </Button>
            <Button accessibilityLabel="Resolve Stage" onPress={resolveStage}>
              <Text>Resolve Stage</Text>
            </Button>
            <Button
              accessibilityLabel="Use Custom Stage Fallback"
              onPress={() => customStageLoadingMode.set('custom')}
            >
              <Text>Custom Fallback</Text>
            </Button>
            <Button accessibilityLabel="Resolve Custom Stage" onPress={resolveCustomStage}>
              <Text>Resolve Custom Stage</Text>
            </Button>
            <Button accessibilityLabel="Resolve Retry Stage" onPress={resolveRetryStage}>
              <Text>Resolve Retry Stage</Text>
            </Button>
            <Button
              accessibilityLabel="Start Sidebar Loading"
              onPress={() => browserLoading.set(true)}
            >
              <Text>Start Sidebar Loading</Text>
            </Button>
            <Button
              accessibilityLabel="Stop Sidebar Loading"
              onPress={() => browserLoading.set(false)}
            >
              <Text>Stop Sidebar Loading</Text>
            </Button>
            <Button
              accessibilityLabel="Start Composer Loading"
              onPress={() => composerLoading.set(true)}
            >
              <Text>Start Composer Loading</Text>
            </Button>
            <Button
              accessibilityLabel="Stop Composer Loading"
              onPress={() => composerLoading.set(false)}
            >
              <Text>Stop Composer Loading</Text>
            </Button>
            <Button
              accessibilityLabel="Start Composer Continuing"
              onPress={() => composerContinuing.set(true)}
            >
              <Text>Start Composer Continuing</Text>
            </Button>
            <Button
              accessibilityLabel="Stop Composer Continuing"
              onPress={() => composerContinuing.set(false)}
            >
              <Text>Stop Composer Continuing</Text>
            </Button>
            <Button
              accessibilityLabel="Start Composer Recovering"
              onPress={() => composerRecovering.set(true)}
            >
              <Text>Start Composer Recovering</Text>
            </Button>
            <Button
              accessibilityLabel="Stop Composer Recovering"
              onPress={() => composerRecovering.set(false)}
            >
              <Text>Stop Composer Recovering</Text>
            </Button>
            <Button
              accessibilityLabel="Use Pending Composer"
              onPress={() => usePendingComposer.set(true)}
            >
              <Text>Use Pending Composer</Text>
            </Button>
            <Button
              accessibilityLabel="Start Pending Sending"
              onPress={() => pendingSending.set(true)}
            >
              <Text>Start Pending Sending</Text>
            </Button>
            <Button
              accessibilityLabel="Stop Pending Sending"
              onPress={() => pendingSending.set(false)}
            >
              <Text>Stop Pending Sending</Text>
            </Button>
          </View>

          <If when={mode() === 'message'}>
            <MessageRow
              item={() => messageRow}
              sessionId={sessionId}
              through={() => through}
              viewState={{ expanded: messageExpanded, sourceMode: messageSourceMode }}
              toolMaxHeight={() => 300}
              previewImage={() => {}}
              openLink={async () => {}}
              userScroll={() => {}}
            />
          </If>

          <If when={mode() === 'tool'}>
            <ToolCard
              row={() => toolRow}
              sessionId={sessionId}
              ownerKey={() => readTool.toolUseId}
              through={() => through}
              expanded={() => true}
              original={() => false}
              maxHeight={() => 300}
              expand={() => {}}
              showOriginal={() => {}}
              openLink={async () => {}}
              previewImage={() => {}}
              userScroll={() => {}}
            />
          </If>

          <If when={mode() === 'search'}>
            <ProviderSearchCard
              args={searchArgsRef}
              output={searchOutputRef}
              sessionId={sessionId}
              through={through}
              original={() => false}
              openLink={async () => {}}
              isError={false}
            />
          </If>

          <If when={mode() === 'sidebar'}>
            <View style={{ width: 256, height: 480 }}>
              <WorkspaceBrowser
                docked={() => true}
                connectionLost={() => false}
                browsing={browsing}
                selected={() => 'session-1'}
                switching={() => false}
                focusRequest={() => false}
                focusHandled={() => {}}
                attach={() => {}}
                close={() => {}}
                collapse={() => {}}
                selectSession={async () => true}
                create={async () => {}}
                newConversation={() => {}}
                settings={() => {}}
                search={() => {}}
                changeSession={async () => {}}
              />
            </View>
          </If>

          <If when={mode() === 'composer'}>
            <Composer
              session={() => (usePendingComposer() ? null : session)}
              pending={() => (usePendingComposer() ? pendingComposer : null)}
              active={() => true}
              stopAction={() => () => {}}
              attach={() => {}}
              commands={() => []}
              models={<View />}
              settings={() => {}}
              chooseWorkspace={() => {}}
            />
          </If>

          <If when={mode() === 'stage'}>
            <View style={{ width: 320, height: 220 }}>
              <Each
                of={stagePlugins.runtime
                  .stages()
                  .filter((ref) => ref.instance.package.id === 'maka.stage-demo')}
                key={(ref) => ref.key}
              >
                {(ref) =>
                  stagePlugins.runtime.renderStage(ref(), {
                    sessionId,
                    workspaceDirectory: () => '/work/alpha',
                    tabKey: 'demo',
                    params: {},
                    active: () => true,
                    docked: () => true,
                    fullscreen: () => false,
                    stage: {
                      setTabMeta() {},
                      open() {
                        return false;
                      },
                      openRawFile() {
                        return false;
                      },
                      close() {},
                      prompt() {
                        return false;
                      },
                      openOverlay() {
                        return () => {};
                      },
                      publishActiveContext() {},
                    },
                  })
                }
              </Each>
            </View>
          </If>

          <If when={mode() === 'stage-options'}>
            <View style={{ width: 320, height: 220 }}>
              <Each
                of={stagePlugins.runtime
                  .stages()
                  .filter((ref) => ref.instance.package.id === 'maka.stage-custom')}
                key={(ref) => ref.key}
              >
                {(ref) =>
                  stagePlugins.runtime.renderStage(
                    ref(),
                    {
                      sessionId,
                      workspaceDirectory: () => '/work/alpha',
                      tabKey: 'custom',
                      params: {},
                      active: () => true,
                      docked: () => true,
                      fullscreen: () => false,
                      stage: {
                        setTabMeta() {},
                        open() {
                          return false;
                        },
                        openRawFile() {
                          return false;
                        },
                        close() {},
                        prompt() {
                          return false;
                        },
                        openOverlay() {
                          return () => {};
                        },
                        publishActiveContext() {},
                      },
                    },
                    {
                      get loading() {
                        return customStageLoadingMode() === 'none'
                          ? false
                          : () => <Text>Custom stage fallback</Text>;
                      },
                    },
                  )
                }
              </Each>
            </View>
          </If>

          <If when={mode() === 'stage-retry'}>
            <View style={{ width: 320, height: 220 }}>
              <Each
                of={stagePlugins.runtime
                  .stages()
                  .filter((ref) => ref.instance.package.id === 'maka.stage-retry')}
                key={(ref) => ref.key}
              >
                {(ref) =>
                  stagePlugins.runtime.renderStage(ref(), {
                    sessionId,
                    workspaceDirectory: () => '/work/alpha',
                    tabKey: 'retry',
                    params: {},
                    active: () => true,
                    docked: () => true,
                    fullscreen: () => false,
                    stage: {
                      setTabMeta() {},
                      open() {
                        return false;
                      },
                      openRawFile() {
                        return false;
                      },
                      close() {},
                      prompt() {
                        return false;
                      },
                      openOverlay() {
                        return () => {};
                      },
                      publishActiveContext() {},
                    },
                  })
                }
              </Each>
            </View>
          </If>
        </View>
      </ViewRuntime>
    </HostProvider>
  );
}

mount(() => <Fixture />);
