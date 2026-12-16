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
import { Button } from 'nsh/base';
import type {
  InteractionQuestion,
  InteractionRecord,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import { HostProvider, type Host } from '../../app/host';
import { InteractionComposer } from '../../app/InteractionComposer';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

installWorkbenchLocaleCatalog();

type Scenario = 'multi' | 'single' | 'wrap';

function buildRecord(scenario: Scenario): InteractionRecord {
  const questions: InteractionQuestion[] =
    scenario === 'single'
      ? [
          {
            question: 'Single question',
            options: [
              { label: 'Yes', description: 'Confirm action' },
              { label: 'No', description: 'Cancel action' },
            ],
          },
        ]
      : [
          {
            question: 'First question',
            options: [
              { label: 'Alpha', description: 'First choice' },
              { label: 'Beta', description: 'Second choice' },
            ],
          },
          {
            question: 'Second question',
            options: [
              { label: 'One', description: 'Numeric one' },
              { label: 'Two', description: 'Numeric two' },
            ],
          },
        ];

  return {
    requestId: `req-${scenario}`,
    execution: { sessionId: `sess-${scenario}`, turnId: 'turn-1', runId: 'run-1' },
    createdAt: 1,
    outcome: null,
    request: {
      kind: 'question',
      toolUseId: `tool-${scenario}`,
      questions,
    },
  };
}

mount(() => {
  const scenario = signal<Scenario>('multi');
  const submitted = signal('none');

  const currentRecord = () => buildRecord(scenario());
  const host = {
    query: async (_endpoint: string, method: string) => {
      const record = currentRecord();
      if (method === 'interaction') return record;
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
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button accessibilityLabel="Mode multi" onPress={() => switchScenario('multi')}>
            <Text>Mode multi</Text>
          </Button>
          <Button accessibilityLabel="Mode single" onPress={() => switchScenario('single')}>
            <Text>Mode single</Text>
          </Button>
          <Button accessibilityLabel="Mode wrap" onPress={() => switchScenario('wrap')}>
            <Text>Mode wrap</Text>
          </Button>
        </View>
        <Text>{`Submitted: ${submitted()}`}</Text>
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
                  if (input.answer.kind !== 'question') throw new Error('Unexpected answer');
                  submitted.set(JSON.stringify(input.answer.answers));
                  return {
                    kind: 'recorded',
                    record: {
                      ...record,
                      outcome: {
                        kind: 'question_answer',
                        answers: input.answer.answers,
                        committedAt: 2,
                      },
                    },
                  };
                }}
              />
            );
          }}
        </Each>
      </View>
    </HostProvider>
  );
});
