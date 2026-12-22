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
import type {
  AgentRecallPage,
  AgentSession,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RecallSearch } from '../../app/RecallSearch';

installWorkbenchLocaleCatalog();

function page(titles: string[], complete: boolean): AgentRecallPage {
  return {
    facts: [],
    titles: titles.map(
      (title, index) =>
        ({
          id: String(index + 1),
          title,
          kind: 'agent',
          archived: false,
          workspace: { path: '/workspace' },
        }) as AgentSession,
    ),
    passages: [],
    complete,
    gaps: [],
  };
}

function Fixture() {
  let subscriptions = 0;
  const opened = signal('');
  const visible = signal(true);
  const host = {
    rootId: 'local',
    async subscribe() {
      const retry = subscriptions++ > 0;
      let firstPage = true;
      return {
        async next() {
          if (!firstPage) throw new Error('Connection closed while reading more matches');
          firstPage = false;
          return retry
            ? page(['Invoice notes', 'Invoice review', 'Invoice export'], true)
            : page(['Invoice notes', 'Invoice review'], false);
        },
        async close() {},
      };
    },
  } as Pick<Host, 'rootId' | 'subscribe'> as Host;

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1 }}>
        <Text>{opened()}</Text>
        <If when={visible()}>
          <RecallSearch
            origin={null}
            open={async (_, target) => {
              opened.set(`Opened invoice ${target.ref.sessionId}`);
              return true;
            }}
            close={() => visible.set(false)}
          />
        </If>
      </View>
    </HostProvider>
  );
}

mount(() => <Fixture />);
