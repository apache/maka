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
import type { Host } from '../../app/host';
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

const host = {
  state: () => 'connected',
  async query() {
    return {};
  },
  async mutate() {
    return {};
  },
  async subscribe() {
    return idleStream();
  },
  session(sessionId: string) {
    return {
      sessionId,
      pendingTerminals: async () => [],
    };
  },
} as unknown as Host;

function App() {
  const admitted = signal<string[]>(['session-a', 'session-b']);
  const lastOpened = signal<string>('none');
  const fakeRuntime = {
    ready: () => true,
    stages: () => [stageContribution, workspaceStageContribution],
    locale: () => 'en',
    handleStages: () => () => {},
  } as unknown as NonNullable<Parameters<typeof createResources>[1]['runtime']>;
  const resources = createResources(host, {
    runtime: fakeRuntime,
    sessions: () => admitted(),
    blocked: () => false,
    directory: () => '/tmp',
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

  return (
    <View style={{ width: '100%', height: '100%', gap: 4 }}>
      <Text>{`state:${summary()}`}</Text>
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
    </View>
  );
}

mount(() => <App />);
