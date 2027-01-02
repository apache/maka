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
import type { InteractionRecord } from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import { HostProvider, type Host } from '../../app/host';
import { InteractionComposer } from '../../app/InteractionComposer';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

installWorkbenchLocaleCatalog();

const PROCESS_REF = 'maka://runtime/background-tasks/pty-handover-42';

function buildHandoverRecord(id: string): InteractionRecord {
  return {
    requestId: `req-handover-${id}`,
    execution: { sessionId: `sess-handover-${id}`, turnId: 'turn-1', runId: 'run-1' },
    createdAt: 1,
    outcome: null,
    request: {
      kind: 'human_handover',
      toolUseId: `tu-handover-${id}`,
      processRef: PROCESS_REF,
      reason: 'Enter sudo password in the terminal',
      promptKind: 'secret_prompt',
    },
  };
}

mount(() => {
  const generation = signal(1);
  const submitted = signal('none');
  const openedTerminal = signal('none');

  const currentRecord = () => buildHandoverRecord(String(generation()));
  const host = {
    query: async (_endpoint: string, method: string) => {
      const record = currentRecord();
      if (method === 'interaction') return record;
      return { entries: [{ requestId: record.requestId }] };
    },
    pendingControls: async () => [],
  } as unknown as Host;

  const resetCard = () => {
    submitted.set('none');
    openedTerminal.set('none');
    generation.set(generation() + 1);
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 12, gap: 8 }}>
        <View style={{ flexDirection: 'row', gap: 6 }}>
          <Button size="sm" accessibilityLabel="Reset handover" onPress={resetCard}>
            Reset
          </Button>
        </View>
        <Text testID="submitted-answer">{`Submitted: ${submitted()}`}</Text>
        <Text testID="opened-terminal">{`Opened: ${openedTerminal()}`}</Text>
        <View style={{ flex: 1, minHeight: 0, justifyContent: 'flex-end' }}>
          <Each of={[generation()]} key={(item) => String(item)}>
            {() => {
              const record = currentRecord();
              return (
                <InteractionComposer
                  sessionId={record.execution.sessionId}
                  requestId={record.requestId}
                  confirming={() => false}
                  focusComposer={() => {}}
                  openTerminal={(ref) => openedTerminal.set(ref)}
                  control={async (_method, input) => {
                    submitted.set(JSON.stringify(input.answer));
                    if (input.answer.kind === 'human_handover_confirm') {
                      return {
                        kind: 'recorded',
                        record: {
                          ...record,
                          outcome: {
                            kind: 'human_handover_completed',
                            committedAt: 2,
                          },
                        },
                      };
                    }
                    if (input.answer.kind === 'human_handover_cancel') {
                      return {
                        kind: 'recorded',
                        record: {
                          ...record,
                          outcome: {
                            kind: 'closure',
                            reason: 'producer_cancelled',
                            committedAt: 2,
                          },
                        },
                      };
                    }
                    return { kind: 'rejected', reason: 'invalid_answer' };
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
