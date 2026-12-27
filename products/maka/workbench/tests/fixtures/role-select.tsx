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

import { cleanup, host as events, mount, signal, Text, View } from 'nsh';
import { HostProvider, type Host } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import type { AgentWorkspaceSelection } from '../../../../../packages/plugin-sdk/src/index.js';
import { resolvePendingWorkspaceTransition } from '../../../../../plugins/agent/conversations/ui/draftPermissions';
import { RoleSelect } from '../../app/RoleSelect';
import { rememberUsedRole, type RoleSummary } from '../../app/roleSettingsState';

const BASE_ROLES: RoleSummary[] = [
  {
    slug: 'astra-reviewer',
    location: 'user:maka',
    scope: 'user',
    path: '/home/.maka/agents/astra-reviewer.md',
    name: 'astra reviewer',
    description: 'astra的智力极高，但是容易给出过度防御的结论，注意识别',
    enabled: true,
    backend: {
      kind: 'model',
      connection: 'magpie',
      modelId: 'gpt-6.3-astra',
      thinkingLevel: 'high',
    },
    backendDisplay: {
      label: 'GPT-6.3-Astra',
      sourceName: 'Magpie',
      thinkingLevel: 'high',
      backend: {
        kind: 'model',
        connectionId: 'magpie',
        modelId: 'gpt-6.3-astra',
        thinkingLevel: 'high',
      },
    },
    permissions: 'inherit',
    workspace: 'same',
    skills: [],
    availability: { kind: 'available' },
    overridden: false,
  },
  {
    slug: 'maka-regular',
    location: 'user:maka',
    scope: 'user',
    path: '/home/.maka/agents/maka-regular.md',
    name: 'maka regular',
    description: '',
    enabled: true,
    backend: {
      kind: 'model',
      connection: 'neon',
      modelId: 'gemini-4-neon',
      thinkingLevel: 'high',
    },
    backendDisplay: {
      label: 'Gemini 4 Neon',
      sourceName: '',
      thinkingLevel: 'high',
      backend: {
        kind: 'model',
        connectionId: 'neon',
        modelId: 'gemini-4-neon',
        thinkingLevel: 'high',
      },
    },
    permissions: 'inherit',
    workspace: 'same',
    skills: [],
    availability: { kind: 'available' },
    overridden: false,
  },
  {
    slug: 'deep-auditor',
    location: 'user:maka',
    scope: 'user',
    path: '/home/.maka/agents/deep-auditor.md',
    name: 'deep auditor',
    description:
      'Long multi-line description covering security boundaries, migration invariants, concurrency hazards, performance regressions, and verification discipline across every subsystem in the repository with thorough real-world probes.',
    enabled: true,
    backend: {
      kind: 'model',
      connection: 'magpie',
      modelId: 'gpt-6.3-astra',
      thinkingLevel: 'high',
    },
    backendDisplay: {
      label: 'GPT-6.3-Astra',
      sourceName: 'Magpie',
      thinkingLevel: 'high',
      backend: {
        kind: 'model',
        connectionId: 'magpie',
        modelId: 'gpt-6.3-astra',
        thinkingLevel: 'high',
      },
    },
    permissions: 'read_only',
    workspace: 'worktree',
    skills: ['deep-code-review', 'simplify-audit', 'engineering-principles'],
    availability: { kind: 'available' },
    overridden: false,
  },
  {
    slug: 'long-verifier',
    location: 'user:maka',
    scope: 'user',
    path: '/home/.maka/agents/long-verifier.md',
    name: 'long verifier',
    description:
      'Another verbose multi-line role description intended to exceed the preview viewport height so switching roles after scrolling verifies that scroll state resets cleanly to the top of the newly hovered role preview.',
    enabled: true,
    backend: {
      kind: 'model',
      connection: 'neon',
      modelId: 'gemini-4-neon',
      thinkingLevel: 'high',
    },
    backendDisplay: {
      label: 'Gemini 4 Neon',
      sourceName: 'Antigravity',
      thinkingLevel: 'high',
      backend: {
        kind: 'model',
        connectionId: 'neon',
        modelId: 'gemini-4-neon',
        thinkingLevel: 'high',
      },
    },
    permissions: 'workspace_write',
    workspace: 'worktree',
    skills: ['deep-code-review', 'engineering-principles', 'statechart'],
    availability: { kind: 'available' },
    overridden: false,
  },
];

const EXTRA_ROLES: RoleSummary[] = [
  {
    slug: 'offline-helper',
    location: 'project:maka',
    scope: 'project',
    path: '/tmp/workspace/.maka/agents/offline-helper.md',
    name: 'offline helper',
    description: 'Unavailable role with reason line.',
    enabled: true,
    backend: null,
    backendDisplay: null,
    permissions: 'inherit',
    workspace: 'same',
    skills: [],
    availability: { kind: 'backendUnavailable' },
    overridden: false,
  },
];

const PROJECT_ROLES: Record<string, RoleSummary[]> = {
  '/tmp/project-a': [
    {
      slug: 'project-a-helper',
      location: 'project:maka',
      scope: 'project',
      path: '/tmp/project-a/.maka/agents/project-a-helper.md',
      name: 'project a helper',
      description: 'Project A scoped role.',
      enabled: true,
      backend: null,
      backendDisplay: null,
      permissions: 'inherit',
      workspace: 'same',
      skills: [],
      availability: { kind: 'available' },
      overridden: false,
    },
  ],
  '/tmp/project-b': [
    {
      slug: 'project-b-helper',
      location: 'project:maka',
      scope: 'project',
      path: '/tmp/project-b/.maka/agents/project-b-helper.md',
      name: 'project b helper',
      description: 'Project B scoped role.',
      enabled: true,
      backend: null,
      backendDisplay: null,
      permissions: 'inherit',
      workspace: 'same',
      skills: [],
      availability: { kind: 'available' },
      overridden: false,
    },
  ],
};

mount(() => {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const workspace = signal<AgentWorkspaceSelection>({
    kind: 'directory',
    path: '/tmp/workspace',
  });
  const selected = signal<RoleSummary | null>(null);
  let activeRoles = BASE_ROLES;
  let gatedPath: string | null = null;
  let releaseWaiters: (() => void)[] = [];

  const waitForGate = (wsPath?: string) => {
    if (!wsPath || wsPath !== gatedPath) return Promise.resolve();
    return new Promise<void>((resolve) => {
      releaseWaiters.push(resolve);
    });
  };

  cleanup(
    events.on('fixture.grouped', () => {
      activeRoles = [...BASE_ROLES, ...EXTRA_ROLES];
      rememberUsedRole('astra-reviewer', 'local');
      selected.set(BASE_ROLES[0]);
    }),
  );
  cleanup(
    events.on('fixture.gate', (value: unknown) => {
      gatedPath = value ? String(value) : null;
    }),
  );
  cleanup(
    events.on('fixture.release', () => {
      gatedPath = null;
      for (const resolve of releaseWaiters.splice(0)) resolve();
    }),
  );
  cleanup(
    events.on('fixture.workspace', (value: unknown) => {
      const nextPath = String(value);
      const nextWorkspace: AgentWorkspaceSelection = { kind: 'directory', path: nextPath };
      const transition = resolvePendingWorkspaceTransition({
        currentWorkspace: workspace(),
        nextWorkspace,
        fromDraftScreen: true,
        hasEdits: selected() !== null,
        currentRoleScope: selected()?.scope ?? null,
      });
      workspace.set(nextWorkspace);
      if (transition.kind === 'update-workspace' && transition.clearRole) {
        selected.set(null);
      }
    }),
  );

  const rolesFor = (input?: { workspace?: AgentWorkspaceSelection }) => {
    const wsPath = input?.workspace && 'path' in input.workspace ? input.workspace.path : undefined;
    const scoped = wsPath ? (PROJECT_ROLES[wsPath] ?? []) : [];
    return { wsPath, roles: [...scoped, ...activeRoles] };
  };

  const host = {
    rootId: 'local',
    subscribe: async (
      service: string,
      method: string,
      input?: { workspace?: AgentWorkspaceSelection },
    ) => {
      if (service === 'agent' && method === 'watchRoles') {
        const { wsPath, roles } = rolesFor(input);
        let delivered = false;
        let closed = false;
        return {
          next: async () => {
            if (closed || delivered) return new Promise<null>(() => {});
            await waitForGate(wsPath);
            if (closed) return null;
            delivered = true;
            return { roles };
          },
          close: async () => {
            closed = true;
          },
        };
      }
      return {
        next: async () => null,
        close: async () => {},
      };
    },
    query: async (
      service: string,
      method: string,
      input?: { workspace?: AgentWorkspaceSelection },
    ) => {
      if (service === 'agent' && method === 'roles') {
        const { wsPath, roles } = rolesFor(input);
        await waitForGate(wsPath);
        return { roles };
      }
      return {};
    },
    command: async () => ({}),
  } as unknown as Host;

  return (
    <HostProvider value={host}>
      <View
        style={{
          flex: 1,
          justifyContent: 'flex-end',
          alignItems: 'flex-end',
          padding: 40,
          gap: 12,
        }}
      >
        <Text>
          {(() => {
            const ws = workspace();
            return 'path' in ws ? `workspace:${ws.path}` : 'workspace:none';
          })()}
        </Text>
        <Text>{selected() ? `selected:${selected()!.slug}` : 'selected:none'}</Text>
        <RoleSelect
          workspace={workspace}
          selected={selected}
          select={(role) => selected.set(role)}
          clear={() => selected.set(null)}
          createFromCurrent={() => {}}
        />
      </View>
    </HostProvider>
  );
});
