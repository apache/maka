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

import { Button } from '@maka-agent/ui';
import { mount, signal, Text, View } from 'nsh';
import type {
  InteractionRecord,
  Permissions,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import { HostProvider, type Host } from '../../app/host';
import { InteractionComposer } from '../../app/InteractionComposer';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

installWorkbenchLocaleCatalog();

type Scenario = 'long_command' | 'no_tool_use' | 'session_approval';

const LONG_COMMAND = [
  'git -C /Users/m4n5ter/maka-approval-scope-ux status --short && \\',
  'cargo nextest run --locked -p maka-workbench --test workbench_ui interaction_permission_scope && \\',
  'node --test products/maka/workbench/tests/*.test.mjs && \\',
  'npx biome check products/maka/workbench/app/InteractionComposer.tsx && \\',
  'just typecheck && \\',
  'node scripts/ci.mjs check pr --strict --verify-all-packages --report-json /tmp/maka-verify-approval-scope/report.json && \\',
  'python3 -c "import json, pathlib; p = pathlib.Path(\'/tmp/maka-verify-approval-scope/report.json\'); print(json.dumps(json.loads(p.read_text()), indent=2))" && \\',
  'echo "Finished full verification pipeline across workbench, plugins, runtime contracts, and UI layout checks."',
].join('\n');

const SAMPLE_PERMISSIONS: Permissions = {
  filesystem: [
    {
      path: '/Users/m4n5ter/maka-approval-scope-ux',
      scope: 'subtree',
      access: 'write',
    },
    {
      path: '/Users/m4n5ter/.cargo/registry',
      scope: 'subtree',
      access: 'read',
    },
    {
      path: '/tmp/maka-verify-approval-scope',
      scope: 'subtree',
      access: 'write',
    },
  ],
  network: {
    restricted: {
      destinations: [
        { host: 'github.com', port: 443 },
        { host: 'crates.io', port: 443 },
      ],
    },
  },
};

function buildPermissionRecord(id: string, toolUseId: string | null): InteractionRecord {
  return {
    requestId: `req-${id}`,
    execution: { sessionId: `sess-${id}`, turnId: 'turn-1', runId: 'run-1' },
    createdAt: 1,
    outcome: null,
    request: {
      kind: 'permissions',
      target: { kind: 'call', operation_id: `op-${id}` },
      toolUseId,
      basis: { boundaryRevision: 1, binding: 'workspace' },
      request: {
        reason:
          'Need write access to the isolated clone and temporary verification folder to run UI checks and inspect layout metrics.',
        command: {
          command: LONG_COMMAND,
          cwd: '/Users/m4n5ter/maka-approval-scope-ux',
        },
        permissions: SAMPLE_PERMISSIONS,
      },
    },
  };
}

const CHILD_PERMISSION_RECORD = buildPermissionRecord('child-perm', 'tool-child-1');

function buildRecord(scenario: Scenario): InteractionRecord {
  if (scenario === 'no_tool_use') return buildPermissionRecord('no-tool', null);
  if (scenario === 'session_approval') {
    return {
      requestId: 'req-session-approval',
      execution: { sessionId: 'sess-parent', turnId: 'turn-1', runId: 'run-1' },
      createdAt: 2,
      outcome: null,
      request: {
        kind: 'session_approval',
        toolUseId: 'tool-parent-1',
        basis: { boundaryRevision: 1, binding: 'workspace' },
        sessionId: CHILD_PERMISSION_RECORD.execution.sessionId,
        requestId: CHILD_PERMISSION_RECORD.requestId,
        answer: {
          kind: 'permissions',
          decision: {
            decision: 'allow',
            scope: 'session',
            permissions: SAMPLE_PERMISSIONS,
          },
        },
      },
    };
  }
  return buildPermissionRecord('long', 'tool-long-1');
}

mount(() => {
  const scenario = signal<Scenario>('long_command');
  const submitted = signal('none');

  const currentRecord = () => buildRecord(scenario());
  const host = {
    query: async (_endpoint: string, method: string, params?: Record<string, unknown>) => {
      const record = currentRecord();
      if (method === 'interaction') {
        if (params?.requestId === CHILD_PERMISSION_RECORD.requestId) {
          return CHILD_PERMISSION_RECORD;
        }
        return record;
      }
      if (method === 'observe') {
        return {
          session: {
            id: CHILD_PERMISSION_RECORD.execution.sessionId,
            title: 'Child worker conversation',
          },
        };
      }
      return { entries: [{ requestId: record.requestId }] };
    },
    pendingControls: async () => [],
  } as unknown as Host;

  const switchScenario = (next: Scenario) => {
    submitted.set('none');
    scenario.set(next);
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 12, gap: 8 }}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
          <Button
            size="sm"
            accessibilityLabel="Scenario long"
            onPress={() => switchScenario('long_command')}
          >
            Long
          </Button>
          <Button
            size="sm"
            accessibilityLabel="Scenario no_tool"
            onPress={() => switchScenario('no_tool_use')}
          >
            NoTool
          </Button>
          <Button
            size="sm"
            accessibilityLabel="Scenario child"
            onPress={() => switchScenario('session_approval')}
          >
            Child
          </Button>
        </View>
        <Text testID="submitted-answer">{`Submitted: ${submitted()}`}</Text>
        <View style={{ flex: 1, minHeight: 0, justifyContent: 'flex-end' }}>
          <Each of={[scenario()]} key={(item) => item}>
            {() => {
              const record = currentRecord();
              return (
                <InteractionComposer
                  sessionId={record.execution.sessionId}
                  requestId={record.requestId}
                  confirming={() => false}
                  focusComposer={() => {}}
                  control={async (_method, input) => {
                    submitted.set(JSON.stringify(input.answer));
                    if (input.answer.kind === 'permissions') {
                      return {
                        kind: 'recorded',
                        record: {
                          ...record,
                          outcome: {
                            kind: 'permissions_decision',
                            decision: input.answer.decision,
                            committedAt: 3,
                          },
                        },
                      };
                    }
                    if (input.answer.kind === 'session_approval') {
                      return {
                        kind: 'recorded',
                        record: {
                          ...record,
                          outcome: {
                            kind: 'session_approval_decision',
                            decision: input.answer.decision,
                            committedAt: 3,
                          },
                        },
                      };
                    }
                    throw new Error(`Unexpected answer kind: ${input.answer.kind}`);
                  }}
                />
              );
            }}
          </Each>
        </View>
      </View>
    </HostProvider>
  );
});
