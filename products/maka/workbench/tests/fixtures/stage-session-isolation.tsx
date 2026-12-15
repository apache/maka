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
import { Button } from '../../app/ui';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/index.js';
import { CurrentFile } from '../../app/CurrentFile';
import { createHost, HostProvider, type Host } from '../../app/host';
import { createResources } from '../../app/stage/resources';

const stageContribution: UiContributionRef = {
  instance: {
    instance: 'artideck-ui',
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
  instance: {
    instance: 'workspace-files-ui',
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

const host = createHost({
  state: () => 'connected',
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
      const path = input.path as { attachment?: { id?: string } } | undefined;
      if (path?.attachment?.id === DOC_ATTACHMENT_ID) {
        return {
          kind: 'ready',
          version: 'sha256:' + 'a'.repeat(64),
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
  return (
    <HostProvider value={host}>
      <View style={{ width: '100%', height: '100%', gap: 4 }}>
        <Text>{`state:${summary()}`}</Text>
        <Text>{`handoff:${handoffSummary()}`}</Text>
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
        <Each of={activeFileModel() ? [activeFileModel()!] : []} key={(m) => m.target.title}>
          {(m) => (
            <View style={{ flex: 1, minHeight: 160 }}>
              <CurrentFile
                model={m()}
                canAsk={() => true}
                onAsk={(quote) => {
                  resources.deliverPrompt('session-b', { quotes: [quote] }, 'insert');
                }}
              />
            </View>
          )}
        </Each>
      </View>
    </HostProvider>
  );
}

mount(() => <App />);
