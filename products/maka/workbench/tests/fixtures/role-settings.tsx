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

import { cleanup, effect, host as events, mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import { AppliedRoleDetails } from '../../app/AppliedRoleDetails';
import { RoleSettings } from '../../app/RoleSettings';
import { createRoleSettings, type RoleDetail, type RoleSummary } from '../../app/roleSettingsState';
import { createSettingsOperations } from '../../app/settingsOperations';
import { C, captionTextStyle } from '../../app/ui';
import { currentLocale } from '../../app/locale';
import type { Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

mount(() => {
  installWorkbenchLocaleCatalog();
  let saved: RoleDetail | null = null;
  let revision = 1;
  let conflict = false;
  const choice = {
    label: 'Test model',
    sourceName: 'Local',
    selection: { kind: 'model' as const, connectionId: 'local', modelId: 'test' },
    thinkingLevels: ['low', 'high'],
  };
  const makeDetail = (input: Record<string, any>, nextDigest: string): RoleDetail => {
    const hasBackend = Boolean(input.backend);
    const summary: RoleSummary = {
      slug: input.slug ?? 'reviewer',
      location: input.location ?? 'user:maka',
      scope: (input.location ?? 'user:maka').startsWith('project:') ? 'project' : 'user',
      path: `/home/.maka/agents/${input.slug ?? 'reviewer'}.md`,
      name: input.name ?? 'Reviewer',
      description: input.description ?? '',
      enabled: input.enabled ?? true,
      backend: input.backend ?? null,
      backendDisplay: hasBackend
        ? {
            label: 'Test model',
            sourceName: 'Local',
            thinkingLevel:
              input.backend.kind === 'model'
                ? (input.backend.thinkingLevel ?? null)
                : (input.backend.selection?.settings?.thinkingLevel ?? null),
            backend: {
              kind: 'model',
              connectionId: 'local',
              modelId: 'test',
              thinkingLevel:
                input.backend.kind === 'model' ? (input.backend.thinkingLevel ?? null) : null,
            },
          }
        : null,
      permissions: input.permissions ?? 'inherit',
      workspace: input.workspaceMode ?? 'same',
      skills: input.skills ?? [],
      availability: input.enabled === false ? { kind: 'disabled' } : { kind: 'available' },
      overridden: false,
    };
    return {
      summary,
      instruction: input.instruction ?? '',
      digest: nextDigest,
    };
  };

  const skills = [
    {
      bundled: false,
      location: 'user:agents' as const,
      path: '/home/.agents/skills/deep-code-review/SKILL.md',
      installation: null,
      preference: { enabled: true, pinned: false },
      reference: 'user:agents:deep-code-review',
      source: 'user',
      name: 'deep-code-review',
      description: 'Evidence-driven deep code review',
      valid: true,
      shadowedBy: null,
      issues: [],
    },
    {
      bundled: false,
      location: 'user:agents' as const,
      path: '/home/.agents/skills/simplify-audit/SKILL.md',
      installation: null,
      preference: { enabled: false, pinned: false },
      reference: 'user:agents:simplify-audit',
      source: 'user',
      name: 'simplify-audit',
      description: 'Audit complexity and dead paths',
      valid: true,
      shadowedBy: null,
      issues: [],
    },
    {
      bundled: true,
      location: null,
      path: 'bundled/deep-code-review/SKILL.md',
      installation: null,
      preference: { enabled: true, pinned: false },
      reference: 'bundled:deep-code-review',
      source: 'bundled',
      name: 'deep-code-review',
      description: 'Shadowed duplicate',
      valid: true,
      shadowedBy: 'user:agents:deep-code-review',
      issues: [],
    },
  ];

  const host = {
    pendingSettings: async () => [],
    query: async (endpoint: string, method: string) => {
      if (endpoint === 'skills' && method === 'list') {
        return {
          kind: 'page',
          writable: true,
          targets: [],
          preferencesWritable: true,
          preferenceRevision: 1,
          revision: 'skills-1',
          entries: skills,
          after: null,
          diagnostics: [],
        };
      }
      if (method === 'roles') {
        return {
          revision,
          roles: saved ? [saved.summary] : [],
          writableLocations: ['user:maka', 'user:agents'],
        };
      }
      if (method === 'role') return saved;
      if (method === 'model') return { kind: 'ready', choice };
      if (method === 'models')
        return { kind: 'ready', revision: 'models', next: null, choices: [choice] };
      throw Error(endpoint + ':' + method);
    },
    settingsMutation: async (_: string, method: string, input: Record<string, any>) => {
      let result: Record<string, unknown>;
      if (conflict) {
        result = { kind: 'conflict', actualDigest: 'digest-2' };
      } else if (method === 'deleteRole') {
        saved = null;
        revision += 1;
        result = { kind: 'deleted', slug: input.slug, location: input.location };
      } else {
        revision += 1;
        saved = makeDetail(input, `digest-${revision}`);
        result = { kind: 'saved', role: saved };
      }
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: result } },
          },
        },
      };
    },
  } as unknown as Host;

  const snapshot = {
    slug: 'reviewer',
    name: 'Reviewer',
    location: 'user:maka' as const,
    description: 'Review Rust changes',
    instruction:
      '# Review Rust changes\n\nIdentify correctness regressions.\nExplain the affected execution path and a concrete fix.\n\n保留完整的角色指令。',
    backend: {
      kind: 'model' as const,
      connectionId: 'local',
      modelId: 'test',
      thinkingLevel: 'high' as const,
    },
    backendLabel: 'Test model',
    backendSourceName: 'Local',
    permissions: 'read_only' as const,
    workspace: 'worktree' as const,
    skills: ['deep-code-review'],
  };

  const details = signal(false);
  const operations = createSettingsOperations(host);
  const owner = createRoleSettings(host, operations);
  effect(() => {
    void events.call('fixture.outcome', {
      error: operations.error(),
      details: details(),
      description: owner.editor()?.values.description,
    });
  });
  owner.activate();

  cleanup(
    events.on('fixture.conflict', () => {
      conflict = true;
      owner.change('description', 'My unsaved review draft');
      void owner.save();
    }),
  );
  cleanup(
    events.on('fixture.details', () => {
      saved = null;
      operations.error.set('');
      details.set(true);
    }),
  );

  return (
    <View style={{ flex: 1, backgroundColor: C.background }}>
      <View style={{ flexDirection: 'row', gap: 12, padding: 12 }}>
        <Button
          testID="new"
          accessibilityLabel={
            details() ? 'Snapshot shown' : operations.error() ? 'Conflict recorded' : 'New'
          }
          onPress={() => void owner.open(null)}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>New</Text>
        </Button>
        <Button
          testID="conflict"
          onPress={() => {
            conflict = true;
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>Conflict</Text>
        </Button>
        <Button testID="zh" onPress={() => currentLocale.set('zh-CN')}>
          <Text style={{ ...captionTextStyle, color: C.text }}>简体</Text>
        </Button>
        <Button testID="tw" onPress={() => currentLocale.set('zh-TW')}>
          <Text style={{ ...captionTextStyle, color: C.text }}>繁體</Text>
        </Button>
      </View>
      <Text style={{ ...captionTextStyle, color: C.text }}>{operations.error()}</Text>
      <If when={details()} else={<RoleSettings owner={owner} />}>
        <View style={{ padding: 24 }}>
          <AppliedRoleDetails
            role={snapshot}
            backend={{
              kind: 'model',
              connectionId: 'other',
              modelId: 'switched',
              thinkingLevel: 'low',
            }}
          />
        </View>
      </If>
    </View>
  );
});
