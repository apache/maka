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

import { mount, Scroll, signal, View } from 'nsh';

import type { Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import { MarkdownBody } from '../../app/MarkdownBody';
import { Button } from '../../app/ui';

const MARKDOWN = [
  '- Light: [baka-chat-light.png](https://example.com/baka-chat-light.png)',
  '  ![inline-in-list](attachment:img-inline)',
  '',
  '- Linked inline: [![linked-inline](attachment:img-linked-inline)](https://example.com/linked-inline)',
  '',
  'Status ![small-inline](attachment:img-small-inline) ok.',
  '',
  '![consecutive-a](attachment:img-consec-a)',
  '![consecutive-b](attachment:img-consec-b)',
  '',
  '- Block in list:',
  '',
  '  ![block-in-list](attachment:img-list-block)',
  '',
  '![standalone-block](attachment:img-block)',
  '',
  '[![linked-block](attachment:img-linked-block)](https://example.com/linked)',
  '',
  '![small-block](attachment:img-small-block)',
].join('\n');

const row: Row = {
  key: 'msg-1',
  messageId: 'msg-1',
  role: 'assistant',
  field: 'body',
  text: MARKDOWN,
  prefix: true,
  closedAt: 1,
};

const host = {
  markdownSource: async (_sessionId: string, target: string) => ({
    kind: 'image' as const,
    uri: target.replace(/^attachment:/, 'asset:/attachment-image/'),
  }),
} as unknown as Host;

function Harness() {
  const containerWidth = signal(600);
  return (
    <HostProvider value={host}>
      <View style={{ width: containerWidth(), height: 800 }}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button accessibilityLabel="Width 400" onPress={() => containerWidth.set(400)}>
            400
          </Button>
          <Button accessibilityLabel="Width 3000" onPress={() => containerWidth.set(3000)}>
            3000
          </Button>
        </View>
        <Scroll style={{ flex: 1, width: '100%' }}>
          <View style={{ width: '100%', minWidth: 0, paddingHorizontal: 20 }}>
            <MarkdownBody
              sessionId="sess-1"
              row={() => row}
              sourceId="msg-1"
              openLink={() => {}}
              userScroll={() => {}}
            />
          </View>
        </Scroll>
      </View>
    </HostProvider>
  );
}

mount(() => <Harness />);
