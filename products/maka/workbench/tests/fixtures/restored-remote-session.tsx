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

import { effect, mount, signal, Text } from 'nsh';
import { Window } from 'nsh/desktop';
import {
  conversationSessionView,
  type ConversationSessionInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import type {
  UiContext,
  UiHost,
  UiRuntime,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import { activate } from '../../app/App';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

// The conversation provider tries its recent workspace as soon as its main view mounts.
function RecentWorkspace({ shell }: ConversationSessionInput) {
  const opened = signal(false);
  effect(() => {
    void shell.openSession(null).then(opened.set);
  });
  return (
    <If when={opened()}>
      <Text>Recent local workspace</Text>
    </If>
  );
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const runtime = {
    ready: () => true,
    contributions: () => [],
    stages: () => [],
    stageForScheme: () => undefined,
    renderStage: () => null,
    searchStage: async () => [],
    source: () => null,
    reloading: () => false,
    updateError: () => null,
    openStage: () => {},
    openStageUri: () => false,
    handleStages: () => () => {},
    renderView: (_, contract, input) =>
      contract.id === conversationSessionView.id ? (
        <RecentWorkspace {...(input as ConversationSessionInput)} />
      ) : null,
  } as UiRuntime<JSX.Element>;
  const context = {
    runtime,
    configuration: {},
    restored: {
      selection: { rootId: 'saved-remote', sessionId: 'saved-chat', kind: 'agent' },
      targetRootId: 'saved-remote',
      sidebarExpanded: false,
      settings: null,
    },
  } as UiContext<UiHost, JSX.Element>;
  const root = activate(context).exports.root;
  if (root.kind !== 'root') throw new Error('Expected a Workbench root');
  return root.render({ context, runtime });
}

mount(() => (
  <Window id="main" title="Restored Workbench">
    <Fixture />
  </Window>
));
