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

/// <reference lib="es2024.promise" />

import { AttachmentPreviewModal } from '../app/screens/chats/AttachmentPreviewModal';
import { iosAttachments } from 'maka/host';
import { Button } from '../app/ui';
import { effect, mount, signal, Text, View } from 'nsh';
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
  const status = signal('starting');
  const info = { mimeType: 'application/pdf', name: 'duplicate.pdf', bytes: 3 };
  const supported = (mime: string) => iosAttachments.supportsDocument(mime);
  const supplied: number[] = [];
  const delivered = Promise.withResolvers<string>();
  const supply = async (index: number, url: string) => {
    supplied.push(index);
    delivered.resolve(url);
  };
  const reconnect = Promise.withResolvers<void>();
  const failed = Promise.withResolvers<void>();
  const retried = Promise.withResolvers<void>();
  let retrying = false;
  effect(() => {
    const current = preview.state();
    if (
      current?.kind === 'failed' &&
      current.request.location.kind === 'remote' &&
      current.request.location.source.kind === 'history'
    )
      failed.resolve();
    if (retrying && current?.kind === 'ready') retried.resolve();
  });
  async function run() {
    await preview.open({
      info,
      location: {
        kind: 'remote',
        source: { kind: 'room', messageId: 'message', attachmentIndex: 2 },
      },
      messageItems: [info, { ...info, mimeType: 'text/html' }, info, info],
    });
    const gallery = preview.documentGallery(supported, supply);
    if (gallery?.index !== 1 || gallery.count !== 3) throw new Error('wrong selection');
    gallery.request(0);
    gallery.request(2);
    status.set('swiped');
    const url = await delivered.promise;
    await Promise.resolve();
    const document = iosAttachments.documentPreview(info.mimeType, info.name)!;
    try {
      await document.present(url);
      throw new Error('still live');
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
    } finally {
      document.dispose();
    }
    gallery.request(0);
    generation.set(2);
    status.set('disconnected');
    await reconnect.promise;
    gallery.dispose();
    gallery.request(2);
    generation.set(1);
    await preview.open({
      info,
      location: {
        kind: 'remote',
        source: {
          kind: 'history',
          position: { kind: 'live', sequence: 3, fact: 'five', itemIndex: 1 },
          through: 12,
          attachmentIndex: 0,
        },
      },
      messageItems: [info, info],
    });
    const history = preview.documentGallery(supported, supply)!;
    history.request(1);
    await failed.promise;
    if (preview.state()?.kind !== 'failed') throw new Error('bad digest accepted');
    history.dispose();
    retrying = true;
    preview.retry();
    await retried.promise;
    if (preview.documentGallery(supported, supply)?.index !== 1 || supplied.join(',') !== '2')
      throw new Error('wrong page delivered');
    // Replace only the native presenter: the first attempt fails, then the user
    // retries from the viewer and swipes back to the first history document.
    let attempts = 0;
    const dismissed = Promise.withResolvers<void>();
    iosAttachments.documentPreview = () => ({
      async present() {
        throw new Error('gallery lost on retry');
      },
      async presentGallery(_url, index, count, request) {
        if (index !== 1 || count !== 2) throw new Error('wrong gallery');
        if (++attempts === 1) throw new Error('presentation rejected');
        request(0);
        return dismissed.promise;
      },
      async supply(index) {
        if (index !== 0) throw new Error('wrong retry page');
        dismissed.resolve();
      },
      dispose() {},
    });
    status.set('verified');
    await dismissed.promise;
    status.set('paged');
  }
  void run().catch((error) => status.set(String(error)));
  return (
    <View>
      <Text>{status()}</Text>
      <If when={status() === 'verified'}>
        <AttachmentPreviewModal preview={preview} />
      </If>
      <Button accessibilityLabel="Reconnect" onPress={() => reconnect.resolve()}>
        <Text>Reconnect</Text>
      </Button>
    </View>
  );
});
