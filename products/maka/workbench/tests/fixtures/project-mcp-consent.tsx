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

import { cleanup, computed, effect, keymap, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  AgentBackendPreference,
  ComposerSession,
} from '../../../../../packages/plugin-sdk/src/composer-view.js';
import { Composer } from '../../../../../plugins/agent/composer/ui/Composer';
import {
  confirmAfterProjectMcp,
  sendRequiresProjectMcpCheck,
  shouldProbeProjectMcpOnAuthorityWait,
} from '../../../../../plugins/agent/conversations/ui/sendReceipt';
import { createAttachmentDraft } from '../../app/attachmentDraft';
import type { Host, ScopedHost } from '../../app/host';
import { currentLocale, tr } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createProjectMcp } from '../../app/projectMcp';
import { Button, useResolvedTheme } from '@maka-agent/ui';

installWorkbenchLocaleCatalog();

const noop = () => {};
const unused = (): never => {
  throw new Error('Unexpected action');
};
const neverWatch = async () => ({ next: () => new Promise<null>(noop), async close() {} });

const backend: AgentBackendPreference = {
  kind: 'model',
  connectionId: 'conn',
  modelId: 'model',
  thinkingLevel: null,
};
const modelDetails = () => ({
  kind: 'ready' as const,
  choice: { selection: backend, sourceName: 'Fixture', label: 'Fixture', thinkingLevels: [] },
});

function makeConfig(revision: string) {
  return {
    kind: 'configuration' as const,
    revision,
    path: '/Users/alex/projects/maka-workspace/.maka/mcp.json',
    trusted: false,
    declined: false,
    servers: [
      {
        name: 'github',
        launch: 'npx -y @modelcontextprotocol/server-github --token-source env',
        environment: ['GITHUB_TOKEN'],
        headers: [],
        readOnlyTools: [],
      },
      {
        name: 'postgres-readonly',
        launch:
          'uvx mcp-server-postgres postgresql://localhost:5432/app?sslmode=require&application_name=maka',
        environment: [],
        headers: [],
        readOnlyTools: ['query'],
      },
      {
        name: 'linear',
        launch: 'https://mcp.linear.app/sse',
        environment: [],
        headers: ['Authorization'],
        readOnlyTools: [],
      },
    ],
    disabled: ['legacy-jira'],
  };
}

function Fixture() {
  let revision = 'rev-1';
  let mcpMode: 'absent' | 'untrusted' | 'trusted' = 'absent';
  let mcpQueryCount = 0;

  const waitingAuthority = signal(false);
  const runKey = signal('run-0');
  const access = signal<'workspace_write' | 'read_only'>('workspace_write');
  const draft = signal('');
  const steerStatus = signal('idle');

  const host = {
    async query(_service: string, method: string) {
      if (method === 'projectMcp') {
        mcpQueryCount += 1;
        if (mcpMode === 'absent') return { kind: 'absent' as const };
        return mcpMode === 'trusted'
          ? { ...makeConfig(revision), trusted: true }
          : makeConfig(revision);
      }
      return null;
    },
  } as unknown as Host;

  const control = async (method: string) => {
    if (method === 'trustProjectMcp') {
      mcpMode = 'trusted';
      waitingAuthority.set(false);
      return { kind: 'trusted' };
    }
    if (method === 'declineProjectMcp') {
      mcpMode = 'trusted';
      waitingAuthority.set(false);
      return { kind: 'declined' };
    }
    return null;
  };

  const projectMcp = createProjectMcp(host, 's1', control as never, {
    resuming: () => waitingAuthority(),
  });

  let lastWaitKey = '';
  effect(() => {
    const shouldProbe = shouldProbeProjectMcpOnAuthorityWait({
      state: waitingAuthority()
        ? { kind: 'waiting', authorityUnavailable: true }
        : { kind: 'running' },
      workspaceUnavailable: false,
      isBaka: false,
      access: access(),
    });
    if (!shouldProbe) {
      lastWaitKey = '';
      return;
    }
    const key = `${runKey()}\0/Users/alex/projects/maka-workspace\0${access()}`;
    if (key === lastWaitKey) return;
    lastWaitKey = key;
    void projectMcp.check().catch(() => {
      if (lastWaitKey === key) lastWaitKey = '';
    });
  });

  const executionWaitMessage = computed(() => {
    if (waitingAuthority() && !projectMcp.proposal())
      return tr('Waiting for access to be restored');
    return '';
  });

  const triggerNativeSteer = async () => {
    const selection: { backend?: AgentBackendPreference } = {};
    if (
      sendRequiresProjectMcpCheck(selection, { isBaka: false, readOnly: access() === 'read_only' })
    ) {
      const result = await confirmAfterProjectMcp(
        projectMcp.check,
        async () => {
          steerStatus.set('abandoned');
        },
        async () => {
          steerStatus.set('confirmed');
          return 'ok';
        },
      );
      if (result.kind === 'approval_required') {
        steerStatus.set('approval_required');
      }
    }
  };

  const attachments = createAttachmentDraft({
    sessionId: 's1',
    client: {
      findUpload: async () => null,
      watchUploads: () => {
        let sent = false;
        return {
          next: () => (!sent ? ((sent = true), Promise.resolve([])) : new Promise(noop)),
          close: noop,
        };
      },
    } as unknown as ScopedHost,
    changed: noop,
    focus: noop,
  });

  const session = {
    sessionId: 's1',
    quotes: () => [],
    removeQuote: noop,
    setQuoteNote: () => true,
    connected: () => true,
    draft,
    changeDraft: (t: string) => draft.set(t),
    editable: () => true,
    loading: () => false,
    empty: () => false,
    workspace: () => '/Users/alex/projects/maka-workspace',
    sendBlock: () => null,
    error: () => '',
    dismissError: noop,
    notice: () => '',
    metrics: () => '',
    recovering: () => false,
    sends: () => [],
    run: () => (waitingAuthority() ? runKey() : null),
    execution: () => null,
    prediction: { current: () => null, dismiss: noop },
    stopping: () => false,
    continuation: () => null,
    continuing: () => false,
    backend: () => backend,
    modelDetails,
    submit: noop,
    sendRendered: noop,
    permissions: {
      sessionId: 's1',
      snapshot: () => null,
      pending: () => false,
      error: () => '',
    },
    queue: {
      sessionId: 's1',
      snapshot: () => ({ revision: 1, entries: [] }),
      running: () => false,
    },
    projectMcp: {
      proposal: projectMcp.proposal,
      pending: projectMcp.pending,
      pendingAction: projectMcp.pendingAction,
      resuming: projectMcp.resuming,
      error: projectMcp.error,
      notice: projectMcp.notice,
      trust: projectMcp.trust,
      decline: projectMcp.decline,
      dismiss: projectMcp.dismiss,
    },
    checklist: { read: unused, watch: neverWatch },
    completion: { files: null, sessions: async () => [], skills: async () => ({ items: [] }) },
    attachments: {
      ...attachments,
      sessionId: 's1',
      imageUri: () => '',
      renderPicker: () => <View />,
      intake: noop,
    },
  } as unknown as ComposerSession<JSX.Element>;

  cleanup(keymap.bind({}));
  return (
    <View
      style={{
        width: '100%',
        height: '100%',
        backgroundColor: useResolvedTheme().colors.background,
        padding: 16,
        justifyContent: 'space-between',
      }}
    >
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, alignItems: 'center' }}>
        <Button
          accessibilityLabel="Enter authorityUnavailable without proposal"
          onPress={() => {
            mcpMode = 'absent';
            runKey.set('run-absent');
            waitingAuthority.set(true);
          }}
        >
          <Text>WaitNoMcp</Text>
        </Button>
        <Button
          accessibilityLabel="Enter authorityUnavailable"
          onPress={() => {
            mcpMode = 'untrusted';
            revision = 'rev-wait';
            runKey.set('run-mcp');
            waitingAuthority.set(true);
          }}
        >
          <Text>Wait</Text>
        </Button>
        <Button
          accessibilityLabel="Trigger nativeSteer"
          onPress={() => {
            mcpMode = 'untrusted';
            revision = 'rev-steer';
            waitingAuthority.set(false);
            void triggerNativeSteer();
          }}
        >
          <Text>Steer</Text>
        </Button>
        <Button accessibilityLabel="Switch zh-CN" onPress={() => currentLocale.set('zh-CN')}>
          <Text>zh-CN</Text>
        </Button>
        <Button accessibilityLabel="Switch en" onPress={() => currentLocale.set('en')}>
          <Text>en</Text>
        </Button>
        <Text>
          {() =>
            `steer:${steerStatus()} queries:${mcpQueryCount} notice:${projectMcp.notice() || 'none'}`
          }
        </Text>
      </View>
      <Composer
        session={() => session}
        pending={() => null}
        active={() => true}
        shelfStatus={() =>
          executionWaitMessage() ? { tone: 'info', message: executionWaitMessage() } : null
        }
        stopAction={() => noop}
        attach={noop}
        commands={() => []}
        models={<View />}
        settings={noop}
        chooseWorkspace={noop}
      />
    </View>
  );
}

mount(() => <Fixture />);
