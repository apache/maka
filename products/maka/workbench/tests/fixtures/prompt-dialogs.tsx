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
import type { ConversationHandle } from '../../../../../plugins/agent/conversations/ui/Conversation';
import type { LibraryItem } from '../../../../../plugins/application/quick-library/library';
import {
  LibrarySettings,
  type Library,
} from '../../../../../plugins/application/quick-library/settings';
import { CompactDialog } from '../../app/CompactDialog';
import { createHost, HostProvider } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { hasOpenModalSurface, WindowDialog } from '../../app/ModalDialog';
import { SessionCompactionPrompt } from '../../app/SessionCompactionPrompt';
import { SessionSystemPrompt } from '../../app/SessionSystemPrompt';
import { Button } from '../../app/ui';

const LONG_PROMPT = 'First line of instructions\nSecond line of instructions\nFinal line';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const mode = signal<'idle' | 'compact' | 'compaction' | 'system' | 'snippets'>('idle');
  const showing = signal(false);
  const reason = signal('');
  const submitted = signal('');
  const savedItems = signal<readonly LibraryItem[]>([]);

  const host = createHost({
    async query(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'compactionPrompt') {
        return {
          revision: 3,
          prompt: LONG_PROMPT,
          compactionPrompt: LONG_PROMPT,
          defaultCompactionPrompt: 'Default prompt',
        };
      }
      if (endpoint === 'agent' && method === 'systemPrompt') {
        return {
          revision: 4,
          prompt: LONG_PROMPT,
        };
      }
      return null;
    },
    async command() {
      return { kind: 'accepted', operationId: 'op-1' };
    },
  } as unknown as UiHost);

  const owner = {
    sessionId: 'sess-1',
    async compact(prompt?: string) {
      submitted.set(`compact:${prompt ?? ''}`);
    },
  } as unknown as ConversationHandle;

  const session = {
    id: 'sess-1',
    title: 'Prompt test',
    revision: 3,
    labels: [],
    archived: false,
    pinned: false,
    workspace: { path: '/tmp/workspace' },
  };

  const library: Library = {
    items: savedItems,
    failure: signal<unknown>(null),
    requestEdit: () => () => {},
    takePendingEdit: () => null,
    save(next) {
      savedItems.set(next);
      const last = next[next.length - 1];
      if (last) submitted.set(`snippet:${JSON.stringify(last.value)}`);
    },
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 12, gap: 8 }}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button accessibilityLabel="Open compact" onPress={() => mode.set('compact')}>
            <Text>Open compact</Text>
          </Button>
          <Button accessibilityLabel="Open compaction" onPress={() => mode.set('compaction')}>
            <Text>Open compaction</Text>
          </Button>
          <Button accessibilityLabel="Open system" onPress={() => mode.set('system')}>
            <Text>Open system</Text>
          </Button>
          <Button accessibilityLabel="Open snippets" onPress={() => mode.set('snippets')}>
            <Text>Open snippets</Text>
          </Button>
        </View>
        <Button accessibilityLabel="Show modal" onPress={() => showing.set(true)}>
          <Text>{hasOpenModalSurface() ? 'Modal mounted' : 'Modal gone'}</Text>
        </Button>
        <Text>{reason()}</Text>
        <WindowDialog
          open={showing()}
          testID="controlled"
          startingClass="opacity-0 scale-96"
          endingClass="opacity-0 scale-96 duration-150"
          closeOnSwipe
          backdropTestID="scrim"
          backdropClass="bg-black"
          onOpenChange={(event) => {
            reason.set(event.reason);
            showing.set(event.open);
          }}
        >
          <Text>Controlled modal</Text>
        </WindowDialog>
        <Text testID="result">{submitted()}</Text>
        <If when={mode() === 'compact'}>
          <CompactDialog owner={owner} close={() => mode.set('idle')} />
        </If>
        <If when={mode() === 'compaction'}>
          <SessionCompactionPrompt
            session={session}
            current={() => mode() === 'compaction'}
            close={() => mode.set('idle')}
            change={async (action) => {
              if (action.kind === 'compaction_prompt') {
                submitted.set(`compaction:${action.prompt ?? ''}`);
              }
            }}
          />
        </If>
        <If when={mode() === 'system'}>
          <SessionSystemPrompt
            session={session}
            current={() => mode() === 'system'}
            close={() => mode.set('idle')}
            change={async (action) => {
              if (action.kind === 'system_prompt') {
                submitted.set(`system:${action.prompt ?? ''}`);
              }
            }}
          />
        </If>
        <If when={mode() === 'snippets'}>
          <LibrarySettings library={library} kind="snippet" input={undefined} />
        </If>
      </View>
    </HostProvider>
  );
}

mount(Fixture);
