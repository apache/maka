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

import { cleanup, mount, signal, Text, View } from 'nsh';
import { Button } from '../../app/ui';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/index.js';
import { CurrentFile } from '../../app/CurrentFile';
import { createHost, HostProvider, type Host } from '../../app/host';
import { createResources } from '../../app/stage/resources';
import { StageOverlays } from '../../app/stage/ResourcePane';
import { createPreviewDialog, Workbench } from '../../app/Workbench';

const fixtureModule = {
  module: 'ui.js',
  configuration: {},
  definitionBasis: 'fixture',
  bindingBasis: 'fixture',
  imports: {},
  contributions: {},
};
const stageContribution: UiContributionRef = {
  key: 'artideck-ui/artideck',
  instance: {
    ...fixtureModule,
    instance: ['artideck-ui'],
    path: ['artideck-ui'],
    package: { id: 'community.artideck', revision: 'rev-1' },
  },
  id: 'artideck',
  declaration: {
    kind: 'stage',
    title: { fallback: 'Artideck' },
    icon: 'mosaic',
    order: 26,
    singleton: false,
    launchpad: true,
    schemes: ['artideck'],
  },
};

const workspaceStageContribution: UiContributionRef = {
  key: 'workspace-files-ui/files',
  instance: {
    ...fixtureModule,
    instance: ['workspace-files-ui'],
    path: ['workspace-files-ui'],
    package: { id: 'maka.agent.workspace-files', revision: 'rev-1' },
  },
  id: 'files',
  declaration: {
    kind: 'stage',
    title: { fallback: 'Files' },
    icon: 'folder',
    order: 20,
    singleton: true,
    launchpad: true,
  },
};

const idleStream = () => {
  let end: ((value: null) => void) | undefined;
  return {
    next() {
      return new Promise((resolve) => {
        end = resolve;
      });
    },
    async close() {
      end?.(null);
    },
  };
};

const DOC_ATTACHMENT_ID = 'attachment-0123456789abcdef0123456789abcdef';
const LOCKED_DOC_ATTACHMENT_ID = 'attachment-encrypted0000000000000000000000';

let releaseCheck: (() => void) | undefined;
let hold = false;
const host = createHost({
  state: () => 'connected',
  pdfViewerUrl: async () => 'http://127.0.0.1:1/v/test-token/index.html',
  assetUri: (uri: string) => uri,
  markdownLink: (target: string) => {
    if (target.startsWith('attachment:')) {
      return { kind: 'attachment' as const, id: target.slice('attachment:'.length) };
    }
    if (target.startsWith('https://')) {
      return { kind: 'remote' as const, uri: target };
    }
    return { kind: 'invalid' as const };
  },
  pathLabel: (p: unknown) => (typeof p === 'string' ? p : 'file'),
  async query(_endpoint: string, method: string, input: Record<string, unknown>) {
    if (method === 'readFileRange') {
      if ((input.path as { absolute?: string }).absolute === '/tmp/shared.pdf') {
        if (input.sessionId !== 'session-a') return { kind: 'absent' };
        return {
          kind: 'ready',
          version: 'shared',
          totalBytes: 8,
          offset: 0,
          bytesRead: input.limit === 1 ? 1 : 8,
          eof: input.limit !== 1,
          dataBase64: input.limit === 1 ? 'JQ==' : 'JVBERi0xLjc=',
          mimeType: 'application/pdf',
        };
      }
      if (hold)
        await new Promise<void>((resolve) => {
          releaseCheck = resolve;
        });
      return { kind: 'ready', version: 'v1' };
    }
    if (method === 'previewSpreadsheet') {
      return {
        kind: 'ready',
        version: 'v1',
        fileBytes: 1024,
        sheets: ['Sales'],
        totalSheets: 1,
        sheetsTruncated: false,
        activeSheet: 'Sales',
        activeSheetIndex: 0,
        headers: ['A'],
        rowOffset: 0,
        totalRows: 1,
        totalCols: 1,
        rowsTruncated: false,
        colsTruncated: false,
        omittedRows: 0,
        omittedCols: 0,
        cellsTruncated: false,
        rows: [['APAC']],
      };
    }
    if (method === 'attachmentDescriptor') {
      if (input.id === DOC_ATTACHMENT_ID) {
        return {
          name: 'architecture.docx',
          mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
          bytes: 2048,
          isImage: false,
        };
      }
      if (input.id === LOCKED_DOC_ATTACHMENT_ID) {
        return {
          name: 'locked.docx',
          mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
          bytes: 4096,
          isImage: false,
        };
      }
      return null;
    }
    if (method === 'readDocxPreview') {
      if (
        (input.path as { absolute?: string }).absolute === '/tmp/shared.docx' &&
        input.sessionId === 'session-a'
      ) {
        return {
          kind: 'ready',
          version: 'shared',
          rangeVersion: 'shared-range',
          bytes: 1024,
          paragraphCount: 1,
          wordCount: 2,
          truncated: false,
          markdown: 'Payment terms',
        };
      }
      const path = input.path as { attachment?: { id?: string } } | undefined;
      if (path?.attachment?.id === DOC_ATTACHMENT_ID) {
        return {
          kind: 'ready',
          version: 'sha256:' + 'a'.repeat(64),
          rangeVersion: 'sha256:' + 'a'.repeat(64),
          bytes: 2048,
          title: 'Attachment Spec',
          author: 'Maka',
          paragraphCount: 2,
          wordCount: 8,
          truncated: false,
          markdown: '# Attachment Spec\n\nRendered from opaque attachment link.',
        };
      }
      if (path?.attachment?.id === LOCKED_DOC_ATTACHMENT_ID) {
        return {
          kind: 'encrypted',
          bytes: 4096,
        };
      }
    }
    return {};
  },
  async mutate() {
    return {};
  },
  async subscribe() {
    return idleStream();
  },
  async readFile() {
    return {
      readFile: () => new Promise(() => {}),
      close: async () => {},
    };
  },
  async openBrowser() {},
  session(sessionId: string) {
    return {
      sessionId,
      pendingTerminals: async () => [],
    };
  },
} as unknown as Parameters<typeof createHost>[0]) as Host;

function App() {
  const admitted = signal<string[]>(['session-a', 'session-b']);
  const lastOpened = signal<string>('none');
  const delivered = signal<string>('none');
  const fakeRuntime = {
    ready: () => true,
    stages: () => [stageContribution, workspaceStageContribution],
    stageForScheme: () => undefined,
    stageForExtension: () => undefined,
    locale: () => 'en',
    handleStages: () => () => {},
  } as unknown as NonNullable<Parameters<typeof createResources>[1]['runtime']>;
  const resources = createResources(host, {
    runtime: fakeRuntime,
    sessions: () => admitted(),
    blocked: () => false,
    directory: () => '/tmp',
    prompt: (sessionId, action) => {
      const label = action.quotes?.[0]?.label ?? action.text ?? '';
      delivered.set(`${sessionId}:${label}`);
      return true;
    },
    report: () => {},
  });

  const summary = () => {
    const tabs = resources.tabs();
    const tab = tabs.find((entry) => entry.kind === 'stage');
    const ctxA = resources.activeStageContext('session-a')?.selection ?? 'null';
    const ctxB = resources.activeStageContext('session-b')?.selection ?? 'null';
    const ctxAny = resources.activeStageContext()?.selection ?? 'null';
    return `opened=${lastOpened()}:shown=${resources.shown()}:full=${resources.fullscreen()}:tabs=${tabs.length}:owner=${tab?.sessionId ?? 'none'}:ctxA=${ctxA}:ctxB=${ctxB}:ctxAny=${ctxAny}`;
  };
  const handoffSummary = () => {
    const active = resources.activeTab();
    const kind = active?.kind ?? 'none';
    const title = active?.title ?? 'none';
    const ext = active?.kind === 'image' ? (active.image.externalUrl ?? 'none') : 'none';
    const ro = active?.kind === 'file' ? String(active.model.readOnly) : 'none';
    return `scope=${resources.sessionId() ?? 'none'}:active=${kind}:${title}:ro=${ro}:ext=${ext}:delivered=${delivered()}`;
  };

  const activeFileModel = () => {
    const tab = resources.activeTab();
    return tab?.kind === 'file' ? tab.model : null;
  };
  const inWorkbench = signal(false);
  const withCard = signal(false);
  const card = {
    render: () => {
      admitted.set(['session-a']);
      cleanup(() => admitted.set([]));
      return <Text>Side question</Text>;
    },
  };
  const leaveResult = signal('');
  const visible = signal(true);
  const sides = [
    {
      render: () => (
        <View>
          <Text>Receiving session</Text>
          <Button
            onPress={async () => {
              if (await resources.confirmLeaveSession('session-a')) lastOpened.set('leaving');
            }}
          >
            Prepare to leave
          </Button>
          <If when={lastOpened() === 'leaving'}>
            <Text>Ready to leave</Text>
          </If>
        </View>
      ),
    },
  ];
  const closePreview = resources.closePreview;
  const dialog = createPreviewDialog({
    shown: () => inWorkbench() && resources.shown(),
    suppressed: () => false,
  });
  const openWorkbook = () => {
    admitted.set(['session-a']);
    resources.openFileRaw({
      sessionId: 'session-a',
      path: { absolute: '/tmp/report.xlsx' },
      title: 'report.xlsx',
      parent: null,
    });
  };
  const Controls = () => (
    <HostProvider value={host}>
      <View
        style={{
          width: '100%',
          height: '100%',
          gap: 4,
          flexDirection: 'column',
          display: visible() ? 'flex' : 'none',
        }}
      >
        <Text>{`state:${summary()}`}</Text>
        <Text>{`handoff:${handoffSummary()}`}</Text>
        <If when={activeFileModel()?.selectionQuestion}>
          <Button
            onPress={async () => {
              let latest = false;
              const first = resources.confirmLeaveSession('session-a', () => !latest);
              latest = true;
              const second = resources.confirmLeaveSession('session-a', () => latest);
              leaveResult.set((await Promise.all([first, second])).join(','));
            }}
          >
            Switch twice
          </Button>
          <Button
            onPress={async () => {
              let current = true;
              const leaving = resources.confirmLeaveSession('session-a', () => current);
              current = false;
              leaveResult.set((await leaving) ? 'Left workspace' : 'Cancelled navigation');
            }}
          >
            Supersede switch
          </Button>
          <Text>{leaveResult()}</Text>
          <Button
            onPress={async () => {
              visible.set(false);
              resources.openOverlay(() => (
                <View style={{ position: 'absolute', top: 0, left: 0 }}>
                  <Text>Hidden preview overlay</Text>
                </View>
              ));
              const left = await resources.confirmLeaveSession('session-a');
              leaveResult.set(left ? 'Left workspace' : 'Retained workspace');
              visible.set(true);
            }}
          >
            Leave hidden workspace
          </Button>
          <Button
            onPress={() => {
              hold = true;
            }}
          >
            Delay verification
          </Button>
          <Button
            onPress={async () => {
              const leaving = resources.confirmLeaveSession('session-a');
              hold = false;
              releaseCheck?.();
              if (await leaving) lastOpened.set('left');
            }}
          >
            Leave and retain pane
          </Button>
          <Button
            onPress={async () => {
              if (await resources.confirmLeaveSession('session-a')) {
                admitted.set(['session-b']);
                lastOpened.set('switched');
              }
            }}
          >
            Switch to B
          </Button>
        </If>
        <View style={{ flexDirection: 'row' }}>
          <Button onPress={openWorkbook}>Open Workbook</Button>
          <Button
            onPress={() => {
              inWorkbench.set(true);
              resources.openFileRaw({
                sessionId: 'session-a',
                path: { absolute: '/tmp/shared.pdf' },
                title: 'shared.pdf',
                parent: null,
              });
            }}
          >
            Open PDF in Workbench
          </Button>
          <Each of={['docx', 'pdf']}>
            {(extension) => (
              <Button
                onPress={() =>
                  resources.openFileRaw(
                    {
                      sessionId: 'session-a',
                      path: { absolute: '/tmp/shared.' + extension() },
                      title: 'shared.' + extension(),
                      parent: null,
                    },
                    undefined,
                    'session-b',
                  )
                }
              >
                {'Shared ' + extension().toUpperCase()}
              </Button>
            )}
          </Each>
        </View>
        <Button
          onPress={() => {
            withCard.set(true);
            inWorkbench.set(true);
            openWorkbook();
          }}
        >
          Open with side card
        </Button>
        <View
          role="button"
          accessibilityLabel="Open in Workbench"
          onPress={() => {
            inWorkbench.set(true);
            openWorkbook();
          }}
        >
          <Text>Open in Workbench</Text>
        </View>
        <Button
          onPress={() => {
            const ok = resources.openPluginStage(stageContribution, {
              sessionId: 'session-background',
              tabKey: 'bg-probe',
            });
            lastOpened.set(String(ok));
          }}
        >
          Open Background Stage
        </Button>
        <Button
          onPress={() => {
            const ok = resources.openPluginStage(stageContribution, { tabKey: 'fallback-stage' });
            lastOpened.set(String(ok));
          }}
        >
          Open Default Stage
        </Button>
        <Button
          onPress={() => {
            const tab = resources.tabs().find((entry) => entry.kind === 'stage');
            if (tab?.kind === 'stage') {
              tab.activeContext.set({
                kind: 'note',
                id: 'note-a',
                title: 'Note A',
                selection: 'secret-from-a',
              });
            }
          }}
        >
          Publish Context A
        </Button>
        <Button
          onPress={() => {
            admitted.set([]);
            lastOpened.set('cleared');
          }}
        >
          Clear Sessions
        </Button>
        <Button
          onPress={() => {
            admitted.set(['session-a']);
            lastOpened.set('restored');
          }}
        >
          Restore Session A
        </Button>
        <Button
          onPress={() => {
            const ok = resources.openPluginStage(workspaceStageContribution);
            lastOpened.set(String(ok));
          }}
        >
          Open Workspace Stage
        </Button>
        <Button
          onPress={() => {
            const ok = resources.openPluginStage(stageContribution, { tabKey: 'second-stage' });
            lastOpened.set(String(ok));
          }}
        >
          Open Second Stage
        </Button>
        <Button
          onPress={() => {
            const ok = resources.openPluginStageInScope(
              stageContribution,
              { kind: 'root' },
              { tabKey: 'third-root-stage' },
            );
            lastOpened.set(String(ok));
          }}
        >
          Open Third Root Stage
        </Button>
        <Button
          onPress={() => {
            resources.goBack();
            lastOpened.set('back');
          }}
        >
          Go Back
        </Button>
        <Button
          onPress={() => {
            resources.toggleStage({ sessionId: 'session-a' });
            lastOpened.set('toggled');
          }}
        >
          Toggle Session A Stage
        </Button>
        <Button
          onPress={() => {
            const tab = resources.tabs().find((entry) => entry.kind === 'stage');
            if (tab) {
              void resources.closeTab({ sessionId: tab.sessionId, instance: tab.instance });
            }
          }}
        >
          Close Stage Tab
        </Button>
        <Button
          onPress={() => {
            const ok = resources.deliverPrompt(
              'session-a',
              { quotes: [{ label: 'README.md#L2', text: 'hello' }] },
              'insert',
            );
            lastOpened.set(`promptA=${ok}`);
          }}
        >
          Prompt Session A
        </Button>
        <Button
          onPress={() => {
            resources.openAttachment({
              sessionId: 'session-b',
              source: { kind: 'uploaded', id: 'att-notes' },
              name: 'notes.md',
            });
            lastOpened.set('attB');
          }}
        >
          Open Attachment B
        </Button>
        <Button
          onPress={() => {
            resources.openAttachment({
              sessionId: 'session-background',
              source: { kind: 'uploaded', id: 'att-bg' },
              name: 'secret.md',
            });
            lastOpened.set('attBg');
          }}
        >
          Open Background Attachment
        </Button>
        <Button
          onPress={() => {
            void resources.openLink('session-b', 'https://cdn.example.com/chart.png', () => false);
          }}
        >
          Open Remote Image B
        </Button>
        <Button
          onPress={() => {
            void resources.openLink('session-b', 'attachment:' + DOC_ATTACHMENT_ID, () => false);
          }}
        >
          Open Docx Attachment Link
        </Button>
        <Button
          onPress={() => {
            void resources.openLink(
              'session-b',
              'attachment:' + LOCKED_DOC_ATTACHMENT_ID,
              () => false,
            );
          }}
        >
          Open Encrypted Docx Attachment Link
        </Button>
        <Each of={activeFileModel() ? [activeFileModel()!] : []} key={(m) => m}>
          {(m) => {
            const tab = resources.activeTab()!;
            return (
              <View style={{ flex: 1, minHeight: 160 }}>
                <CurrentFile
                  model={m()}
                  openImageViewer={() => {}}
                  selectionAsk={{
                    mode: () => 'send',
                    deliver: (quote, text, mode) =>
                      resources.deliverPrompt(tab.sessionId!, { quotes: [quote], text }, mode),
                  }}
                  canAsk={() => true}
                  onAsk={(quote) =>
                    resources.deliverPrompt('session-b', { quotes: [quote] }, 'insert')
                  }
                />
              </View>
            );
          }}
        </Each>
      </View>
      <StageOverlays resources={resources} visible={visible} />
    </HostProvider>
  );
  return (
    <If when={inWorkbench()} else={<Controls />}>
      <HostProvider value={host}>
        <Workbench
          expanded={() => false}
          sidebarWidth={() => 0}
          setSidebarWidth={() => {}}
          previewShown={resources.shown}
          previewFullscreen={resources.fullscreen}
          sides={() => (withCard() ? [] : sides)}
          card={() => (withCard() ? card : null)}
          preferredSide={() =>
            resources.selectionConversation()?.sessionId === 'session-a' ? 0 : -1
          }
          previewDialog={dialog}
          closePreview={closePreview}
          navigation={() => null}
          preview={(docked) => (
            <View ref={resources.attach} style={{ flex: 1 }}>
              <Text>{docked() ? 'Docked workbook' : 'Workbook dialog'}</Text>
              <Text>{delivered()}</Text>
              <If when={docked()} else={<Button onPress={closePreview}>Close preview</Button>}>
                <Button onPress={() => resources.setFullscreen(!resources.fullscreen())}>
                  {resources.fullscreen() ? 'Restore workbook' : 'Fullscreen workbook'}
                </Button>
              </If>
              <CurrentFile
                model={activeFileModel()!}
                openImageViewer={() => {}}
                selectionAsk={{
                  insideDialog: false,
                  mode: () => 'send',
                  deliver: (quote, text, mode) =>
                    resources.deliverPrompt('session-a', { quotes: [quote], text }, mode),
                  get viewChat() {
                    return resources.fullscreen()
                      ? () => resources.setFullscreen(false)
                      : undefined;
                  },
                }}
              />
            </View>
          )}
        >
          <Button onPress={() => {}}>Conversation</Button>
          <Button onPress={() => resources.toggleStage({ sessionId: 'session-a' })}>
            {resources.shown() ? 'Hide workspace' : 'Show workspace'}
          </Button>
        </Workbench>
      </HostProvider>
    </If>
  );
}

mount(() => <App />);
