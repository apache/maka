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
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import { createHost, HostProvider } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SessionInspector } from '../../app/SessionInspector';
import type { SessionLink } from '../../app/sessionLinksCore';
import { Button } from '../../app/ui';

const SESSION_ID = 'fixture-assets-session';
const ASSET_COUNT = 120;

function makeLink(index: number, customKey?: string, customLabel?: string): SessionLink {
  const padded = String(index).padStart(3, '0');
  const key = customKey ?? `asset-${padded}`;
  const target = `https://example.org/${key}`;
  const at = 1_700_000_000_000 + index * 1_000;
  const anchor = {
    anchorSessionId: SESSION_ID,
    entryKey: `entry-${key}`,
    sourceKey: `source-${key}`,
    sourceKind: 'row' as const,
    at,
    order: index,
  };
  return {
    key,
    label: customLabel ?? `Asset ${padded}`,
    target,
    openTarget: target,
    copyTarget: target,
    kind: 'Web page',
    targetSessionId: SESSION_ID,
    sessionId: SESSION_ID,
    at,
    occurrenceCount: 1,
    firstAnchor: anchor,
    latestAnchor: anchor,
    anchorSessionId: SESSION_ID,
    actors: ['assistant'],
  };
}

function buildLinks(): SessionLink[] {
  const items: SessionLink[] = [];
  for (let index = 0; index < ASSET_COUNT; index += 1) {
    items.push(makeLink(index));
  }
  return items;
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const host = createHost({
    rootId: 'local',
    pathLabel: () => '',
    session: () => ({ pendingTerminals: async () => [] }),
    async query(endpoint: string, method: string) {
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
    async mutation() {
      throw new Error('Unexpected raw host.mutation');
    },
    async subscribe() {
      return {
        async next() {
          return null;
        },
        async close() {},
      };
    },
  } as unknown as UiHost);

  const links = signal<SessionLink[]>(buildLinks());
  const lastOpened = signal('');
  const lastJumped = signal('');
  const replaced = signal(false);
  const lastRestored = signal('');
  let lastRestoreFocus: (() => boolean) | null = null;

  const replaceHead = () => {
    const rest = links().slice(1);
    const replacement = makeLink(999, 'asset-999', 'Asset 999');
    links.set([replacement, ...rest]);
    replaced.set(true);
  };

  return (
    <HostProvider value={host}>
      <View style={{ width: 900, height: 640, padding: 12, gap: 8 }}>
        <View style={{ height: 500, minHeight: 0 }}>
          <SessionInspector
            sessionId={SESSION_ID}
            floating={false}
            answerSources={() => []}
            links={() => links()}
            openLink={async () => {}}
            openSessionLink={async (target, restoreFocus) => {
              lastRestoreFocus = restoreFocus;
              const found = links().find((item) => item.openTarget === target);
              lastOpened.set(found ? found.key : target);
            }}
            jumpToAsset={(link) => {
              lastJumped.set(link.key);
            }}
          />
        </View>
        <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
          <Button
            accessibilityLabel="Arm replace head"
            onPress={() => {
              setTimeout(replaceHead, 300);
            }}
          >
            <Text>Arm replace head</Text>
          </Button>
          <Button
            accessibilityLabel="Arm shrink to 2"
            onPress={() => {
              setTimeout(() => {
                links.set(links().slice(0, 2));
              }, 300);
            }}
          >
            <Text>Arm shrink to 2</Text>
          </Button>
          <Button accessibilityLabel="Replace head now" onPress={replaceHead}>
            <Text>Replace head now</Text>
          </Button>
          <Button
            accessibilityLabel="Restore last focus"
            onPress={() => {
              const restored = lastRestoreFocus ? lastRestoreFocus() : false;
              lastRestored.set(String(restored));
            }}
          >
            <Text>Restore last focus</Text>
          </Button>
          <Text>{`replaced:${replaced()}`}</Text>
          <Text>{`opened:${lastOpened()}`}</Text>
          <Text>{`jumped:${lastJumped()}`}</Text>
          <Text>{`restored:${lastRestored()}`}</Text>
        </View>
      </View>
    </HostProvider>
  );
}

mount(Fixture);
