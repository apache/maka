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
import { Button } from '../app/ui';
import { hostSnapshot } from '../app/bridge';
import { createAttachmentPreview, replyGallery } from '../app/state/attachmentPreview';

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
  const images = ['small.png', 'missing.png', 'large.png'].map((path) => ({
    kind: 'workspace' as const,
    path,
  }));
  const visible = signal(true);
  function Thumbnail() {
    const image = preview.inlineImage(() => images[0]);
    return <Text>{image() ? 'thumbnail' : 'checking'}</Text>;
  }
  function status() {
    const page = preview.state();
    if (!page) return 'closed';
    const index = page.request.gallery?.index;
    if (page.kind === 'file') return index + ':' + page.path + ':' + page.version;
    return index + ':' + page.kind;
  }
  return (
    <View>
      <If when={visible()}>
        <Thumbnail />
      </If>
      <Button accessibilityLabel="Toggle" onPress={() => visible.set(!visible())}>
        <Text>Toggle</Text>
      </Button>
      <Button
        accessibilityLabel="Open"
        onPress={() => preview.open(replyGallery(images, images[1]))}
      >
        <Text>Open</Text>
      </Button>
      <Button accessibilityLabel="Large" onPress={() => preview.goTo(2)}>
        <Text>Large</Text>
      </Button>
      <Button accessibilityLabel="Small" onPress={() => preview.goTo(0)}>
        <Text>Small</Text>
      </Button>
      <Text>{status()}</Text>
    </View>
  );
});
