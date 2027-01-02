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
import { SpecView, specPresentation } from '../../app/SpecView';
import { SpecRenderer } from '../../app/spec/runtime';
import { SpecSession } from '../../app/spec/session';
import { Button, useResolvedTheme } from '@maka-agent/ui';

const brokenSpec = JSON.stringify({
  root: 'x',
  elements: { x: { type: 'Bogus', props: {}, children: [] } },
});

const flakySpec = {
  root: 'flaky',
  elements: { flaky: { type: 'Flaky', props: {}, children: [] } },
};

function App() {
  const canSend = signal(true);
  const sent = signal<string[]>([]);
  let pending: PromiseWithResolvers<boolean> | null = null;

  const runtimeSession = new SpecSession();
  let flakyAttempts = 0;

  return (
    <View style={{ padding: 12, gap: 12, backgroundColor: useResolvedTheme().colors.background }}>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <Button emphasis="default" onPress={() => canSend.set(!canSend())}>
          Toggle writable
        </Button>
        <Button
          emphasis="default"
          onPress={() => {
            pending?.resolve(true);
            pending = null;
          }}
        >
          Finish send
        </Button>
      </View>
      <Text>{() => `sent:${sent().length}:${sent().at(-1) ?? ''}`}</Text>

      <View testID="writable-card">
        <SpecView
          source={() => brokenSpec}
          streaming={() => false}
          retrySpec={{
            canSend,
            send(prompt) {
              sent.set([...sent(), prompt]);
              pending = Promise.withResolvers<boolean>();
              return pending.promise;
            },
          }}
        />
      </View>

      <View testID="readonly-card">
        <SpecView source={() => brokenSpec} streaming={() => false} />
      </View>

      <View testID="runtime-card">
        <SpecRenderer
          presentation={specPresentation}
          spec={() => flakySpec}
          session={runtimeSession}
          registry={{
            Flaky() {
              flakyAttempts += 1;
              if (flakyAttempts === 1) throw new Error('Transient render crash');
              return <Text>Recovered locally</Text>;
            },
          }}
        />
      </View>
    </View>
  );
}

mount(() => <App />);
