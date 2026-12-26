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

import { effect, mount, signal, Text, View } from 'nsh';
import { Button } from '../app/ui';
import { hostSnapshot } from '../app/bridge';
import { createAttachmentPreview } from '../app/state/attachmentPreview';

mount(() => {
  const generation = signal(1);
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
  const preview = createAttachmentPreview('root', 'chat', () => true, generation);
  const worker = { kind: 'artifact', id: 'art', sessionId: 'worker' } as const;
  preview.inlineImage(() => worker);
  const source = { kind: 'uploaded', id: 'doc' } as const;
  const info = { name: 'shot.png', bytes: 68, mimeType: 'image/png' };
  const status = signal(preview.cachedUrl(info, source) === undefined ? 'cold' : 'unexpected hit');
  const shot = signal<string | undefined>(undefined);
  async function open() {
    await preview.open({ location: { kind: 'remote', source }, info });
    const ready = preview.state();
    if (ready?.kind !== 'ready') throw new Error('missing attachment');
    preview.close();
    if (
      preview.cachedUrl(info, source) !== ready.url ||
      preview.cachedUrl({ ...info, bytes: 69 }, source) !== undefined
    )
      throw new Error('wrong attachment');
    shot.set(ready.url);
  }
  function Artwork() {
    const image = preview.inlineImage(() => ({ kind: 'artifact', id: 'art' }));
    effect(() => {
      const row = image();
      if (!row || status() !== 'cold') return;
      if (
        preview.cachedReplyImage('art', row.url)?.blob.size !== 68 ||
        preview.cachedReplyImage('art', shot()!) !== undefined ||
        preview.state() !== null
      )
        throw new Error('wrong artwork');
      status.set('local ready');
    });
    async function openWorker() {
      const row = image()!;
      const request = { location: { kind: 'remote', source: worker } } as const;
      await preview.open(request);
      const first = preview.state();
      if (first?.kind !== 'ready' || first.url === row.url || preview.replyImage() !== undefined)
        throw new Error('worker artwork leaked into local actions');
      preview.close();
      await preview.open(request);
      const reopened = preview.state();
      if (
        reopened?.kind !== 'ready' ||
        reopened.url !== first.url ||
        preview.cachedReplyImage('art', row.url) === undefined
      )
        throw new Error('worker and local artwork must stay cached separately');
      preview.close();
      generation.set(2);
      if (
        preview.cachedReplyImage('art', row.url) !== undefined ||
        preview.cachedUrl(info, source) !== undefined
      )
        throw new Error('stale action');
      status.set('verified');
    }
    return (
      <Button accessibilityLabel="Worker" onPress={openWorker}>
        <Text>Worker</Text>
      </Button>
    );
  }
  return (
    <View>
      <Text>{status()}</Text>
      <Button accessibilityLabel="Open" onPress={open}>
        <Text>Open</Text>
      </Button>
      <If when={shot()}>
        <Artwork />
      </If>
    </View>
  );
});
