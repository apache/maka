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

import { mount, platform, safeArea, signal, Text, View, windowSize } from 'nsh';
import { Button, Input } from 'nsh/base';
import { installWorkbenchLocaleCatalog } from '../workbench/app/localeCatalog';
import { tr } from '../workbench/app/locale';
import { initializeAppearance } from '../workbench/app/appearance';
import { C, fontSizes, fontWeights, lineWidth, radius } from '../workbench/app/ui';
import { AttachmentPicker, ComposerInput, webHostRuntime } from './src/webHost';
import { getServerOrigin } from './src/webBridge';

function MakaWebFoundation() {
  installWorkbenchLocaleCatalog();
  void initializeAppearance();

  const token = signal('');
  const status = signal('');
  const draft = signal('');
  const picked = signal<string[]>([]);
  const busy = signal(false);

  void getServerOrigin().then((origin) => webHostRuntime.initialize(origin));

  const connect = () => {
    if (!token().trim() || busy()) return;
    busy.set(true);
    status.set('');
    void webHostRuntime
      .signIn(token(), true)
      .then((info) => {
        const count = webHostRuntime.listRoots().length;
        status.set(info.role + ' · ' + String(count) + ' computers');
      })
      .catch((err: unknown) => {
        status.set(err instanceof Error ? err.message : String(err));
      })
      .finally(() => busy.set(false));
  };

  const insets = safeArea();
  const isNarrow = () => windowSize().width < 768;

  return (
    <View
      style={{
        flex: 1,
        backgroundColor: C.background,
        paddingTop: insets.top,
        paddingBottom: insets.bottom,
        paddingHorizontal: isNarrow() ? 16 : 32,
        justifyContent: 'center',
        alignItems: 'center',
      }}
    >
      <View
        style={{
          width: '100%',
          maxWidth: 480,
          backgroundColor: C.card,
          borderRadius: radius(16),
          borderWidth: lineWidth(),
          borderColor: C.line,
          padding: 20,
          gap: 14,
        }}
      >
        <View style={{ gap: 4 }}>
          <Text
            style={{ fontSize: fontSizes.title, fontWeight: fontWeights.semibold, color: C.text }}
          >
            {'Maka · NSH Web (' + platform.os + ')'}
          </Text>
          <Text style={{ fontSize: fontSizes.secondary, color: C.muted }}>
            {tr('Maka Server') +
              ' · ' +
              (isNarrow() ? 'Mobile' : 'Desktop') +
              ' (' +
              Math.round(windowSize().width) +
              '×' +
              Math.round(windowSize().height) +
              ')'}
          </Text>
        </View>

        <View style={{ gap: 8 }}>
          <Input
            placeholder="Bearer token"
            value={token()}
            onChange={(value) => token.set(value)}
            style={{
              height: 40,
              paddingHorizontal: 12,
              borderRadius: radius(10),
              borderWidth: lineWidth(),
              borderColor: C.line,
              backgroundColor: C.background,
              color: C.text,
              fontSize: fontSizes.body,
            }}
          />
          <Button
            disabled={busy() || !token().trim()}
            onPress={connect}
            style={{
              height: 40,
              borderRadius: radius(10),
              backgroundColor: C.action,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Text
              style={{
                color: C.onAction,
                fontWeight: fontWeights.medium,
                fontSize: fontSizes.body,
              }}
            >
              {busy() ? tr('Connecting…') : 'Connect'}
            </Text>
          </Button>
          <If when={Boolean(status())}>
            <Text style={{ fontSize: fontSizes.small, color: C.accentText }}>{status()}</Text>
          </If>
        </View>

        <View
          style={{
            borderTopWidth: lineWidth(),
            borderTopColor: C.line,
            paddingTop: 12,
            gap: 8,
          }}
        >
          <View
            style={{
              borderRadius: radius(12),
              borderWidth: lineWidth(),
              borderColor: C.line,
              backgroundColor: C.background,
              padding: 10,
              gap: 8,
            }}
          >
            <ComposerInput
              accessibilityLabel="Composer"
              value={draft()}
              placeholder="Web ComposerInput adapter…"
              styles={{ root: { fontSize: fontSizes.body, color: C.text } }}
              onChange={({ value }) => draft.set(value)}
            />
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
              }}
            >
              <AttachmentPicker
                label="+ Attach"
                borderColor={C.line}
                textStyle={{ color: C.secondary }}
                onPick={(files) => picked.set(files.map((f) => f.name))}
              />
              <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
                {picked().length > 0 ? picked().join(', ') : String(draft().length) + ' chars'}
              </Text>
            </View>
          </View>
        </View>
      </View>
    </View>
  );
}

mount(MakaWebFoundation);
