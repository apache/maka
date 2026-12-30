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

import { computed, effect, host, mount, signal, Text, View } from 'nsh';
import { hostSnapshot } from '../app/bridge';
import { HistoryAttachments } from '../app/screens/chats/AttachmentStrip';
import { createAttachmentPreview, type AttachmentPreview } from '../app/state/attachmentPreview';
import { Button } from '../app/ui';

mount(() => {
  hostSnapshot.set({
    revision: 1,
    devicePeerId: 'phone',
    server: null,
    hosts: [],
    connections: {
      root: {
        status: 'connected',
        connection: {
          rootId: 'root',
          hostName: 'Mac',
          epoch: 'one',
          session: 'one',
          generation: 1,
          endpoints: ['agent'],
          pathSummary: null,
          transport: 'websocket',
        },
      },
    },
  });
  const preview = createAttachmentPreview(
    'root',
    'chat',
    () => true,
    () => 1,
  );
  const through = signal(20);
  host.on('test.advance', () => through.update((value) => value + 1));
  const visibleRows = signal<readonly string[]>([]);
  const visibleKeys = computed(() => new Set(visibleRows()));
  const leaked = signal(false);
  const inlineStatus = signal('unmounted');
  const info = { name: 'shot.png', mimeType: 'image/png', bytes: 32836 };
  const source = () => ({
    kind: 'history' as const,
    through: through(),
    position: { kind: 'live' as const, sequence: 3, fact: 'five', itemIndex: 1 },
    attachmentIndex: 0,
  });
  const original = source();
  const inlineAttachment: AttachmentPreview['inlineAttachment'] = (address) => {
    const result = preview.inlineAttachment(address);
    effect(() => {
      const image = result.image();
      if (through() === 21 && image) leaked.set(true);
      inlineStatus.set(image ? 'ready' : result.failed() ? 'failed' : 'loading');
    });
    return result;
  };
  const open = () => preview.open({ info, location: { kind: 'remote', source: source() } });
  return (
    <View>
      <Text>{'inline ' + inlineStatus()}</Text>
      <Text>{'gallery ' + (preview.state()?.kind ?? 'closed')}</Text>
      <Text>{'fence ' + through()}</Text>
      <Text>{leaked() ? 'new fence leaked' : 'new fence clean'}</Text>
      <Button accessibilityLabel="Show" onPress={() => visibleRows.set(['row'])}>
        <Text>Show</Text>
      </Button>
      <Button accessibilityLabel="Scroll" onPress={() => visibleRows.set(['row', 'adjacent'])}>
        <Text>Scroll</Text>
      </Button>
      <Button accessibilityLabel="Advance" onPress={() => through.update((value) => value + 1)}>
        <Text>Advance</Text>
      </Button>
      <Button accessibilityLabel="Open" onPress={open}>
        <Text>Open</Text>
      </Button>
      <Button accessibilityLabel="Close" onPress={preview.close}>
        <Text>Close</Text>
      </Button>
      <Button
        accessibilityLabel="Decode failure"
        onPress={() => {
          const state = preview.state();
          if (state?.kind === 'ready') preview.displayFailed(state.url, 'test decode failure');
        }}
      >
        <Text>Decode failure</Text>
      </Button>
      <If when={preview.cachedUrl(info, original)}>
        <Button
          accessibilityLabel="Original"
          onPress={() => preview.open({ info, location: { kind: 'remote', source: original } })}
        >
          <Text>Original</Text>
        </Button>
      </If>
      <HistoryAttachments
        items={[info]}
        source={source}
        onPreview={{
          open: (info, source) => void preview.open({ info, location: { kind: 'remote', source } }),
          cachedUrl: preview.cachedUrl,
          duration: preview.duration,
        }}
        thumbnails={{ visible: visibleKeys().has('row'), inlineAttachment }}
      />
    </View>
  );
});
