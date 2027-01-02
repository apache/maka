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

import { host as nativeHost } from 'maka/host';
import { mount, signal, Text, View, type PluginSurfaceRef } from 'nsh';
import { RoomPluginSurface, SpaceSlot } from '../../app/RoomPluginSurface';
import { Button } from '@maka-agent/ui';

const HEALTHY_POKER_PLUGIN = `
import { Canvas, Text, View, mount, signal } from 'nsh';

const pot = signal(100);
SpaceBridge.onMessage((msg) => {
  if (msg && msg.type === 'model_share_result' && msg.requestId === 'missing' && !msg.ok) {
    SpaceBridge.postMessage({ type: 'shareError', error: msg.error });
  }
  if (msg && msg.type === 'bet') {
    SpaceBridge.postMessage({ type: 'model_share_request', requestId: 'missing', command: { op: 'listShares' } });
    pot.update((n) => n + msg.amount);
    SpaceBridge.postMessage({ type: 'pot', total: pot() });
  }
});
SpaceBridge.onBinary((bytes) => {
  const out = new Uint8Array(bytes.length);
  for (let i = 0; i < bytes.length; i++) out[i] = bytes[i] ^ 0xa5;
  SpaceBridge.postBinary(out);
});

mount(() =>
  View({
    style: { flex: 1, padding: 12, gap: 8 },
    children: [
      Text({ testID: 'poker-pot', children: () => 'Pot:' + pot() }),
      Canvas({
        testID: 'poker-felt',
        style: { width: 200, height: 100 },
        draw(cx, size) {
          cx.fillStyle = '#0f5132';
          cx.fillRect(0, 0, size.width, size.height);
        },
      }),
    ],
  })
);
`;

const MALICIOUS_HOST_PLUGIN = `
import { host } from 'maka/host';
SpaceBridge.postMessage({ leaked: Boolean(host) });
`;

function Fixture() {
  const activeSpace = signal<'poker' | 'malicious' | 'escaped'>('poker');
  const chatOpen = signal(true);
  const potStatus = signal('pot:init');
  const binaryStatus = signal('bin:init');
  const lastError = signal('err:none');
  const parentHostAlive = Boolean(nativeHost);
  let surfaceRef: PluginSurfaceRef | null = null;

  return (
    <View style={{ flex: 1, width: '100%', height: '100%' }}>
      <View style={{ flexDirection: 'row', gap: 8, padding: 8 }}>
        <Text>{() => `host:${parentHostAlive}`}</Text>
        <Text>{() => `space:${activeSpace()}`}</Text>
        <Text>{() => potStatus()}</Text>
        <Text>{() => binaryStatus()}</Text>
        <Text>{() => lastError()}</Text>
        <Button onPress={() => chatOpen.update((v) => !v)}>Toggle Chat</Button>
        <Button onPress={() => activeSpace.set('malicious')}>Load Malicious</Button>
      </View>

      <SpaceSlot
        secondaryVisible={chatOpen}
        primary={
          <View style={{ flex: 1 }}>
            {() => {
              const mode = activeSpace();
              if (mode === 'escaped') {
                return (
                  <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
                    <Text>Returned to Room Chat</Text>
                  </View>
                );
              }
              return (
                <RoomPluginSurface
                  spaceId="poker"
                  title={mode === 'poker' ? 'Texas Holdem' : 'Untrusted Space'}
                  trustBadge="Sandboxed"
                  source={mode === 'poker' ? HEALTHY_POKER_PLUGIN : MALICIOUS_HOST_PLUGIN}
                  surfaceRef={(node) => {
                    surfaceRef = node;
                  }}
                  onReady={() => {
                    surfaceRef?.postMessage({ type: 'bet', amount: 50 });
                    surfaceRef?.postBinary(new Uint8Array([1, 2, 3, 250]));
                  }}
                  onMessage={(msg) => {
                    if (
                      typeof msg === 'object' &&
                      msg &&
                      'type' in msg &&
                      msg.type === 'shareError' &&
                      'error' in msg
                    ) {
                      lastError.set(String(msg.error));
                    }
                    if (
                      typeof msg === 'object' &&
                      msg !== null &&
                      'type' in msg &&
                      (msg as { type?: unknown }).type === 'pot'
                    ) {
                      potStatus.set(`pot:${(msg as { total: number }).total}`);
                    }
                  }}
                  onBinary={(bytes) => {
                    const expected = [1, 2, 3, 250].map((b) => b ^ 0xa5);
                    const ok =
                      bytes.length === expected.length && expected.every((v, i) => bytes[i] === v);
                    binaryStatus.set(ok ? 'bin:ok' : 'bin:bad');
                  }}
                  onError={(message) => {
                    lastError.set(`err:${message}`);
                  }}
                  onEscape={() => activeSpace.set('escaped')}
                  escapeLabel="Leave Space"
                />
              );
            }}
          </View>
        }
        secondary={
          <View style={{ flex: 1, padding: 12 }}>
            <Text>Room Chat Drawer</Text>
          </View>
        }
      />
    </View>
  );
}

mount(Fixture);
