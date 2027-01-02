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

import { MakaUiProvider, useResolvedTheme } from '@maka-agent/ui';
import { mount, signal, Text, View } from 'nsh';
import { DesktopCapsule, desktopGlass } from '../../app/BakaCapsule';
import { realtime } from '../../app/bakaRealtime';
import { dictationPreferences } from '../../app/dictationPreferences';
import type { BakaWorkbench } from '../../app/bakaWorkbench';
import {
  glassInset,
  glassRadius,
  headerHeight,
} from '../../app/floating/FloatingOverlayController';
import { RelayBar } from '../../app/floating/RelayBar';
import { createRelayInput, type Editor } from '../../app/floating/voiceRelay';
import { createHost, HostProvider, uiHost } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { workbenchUiRuntime } from '../../app/uiRuntime';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const boundHost = createHost(uiHost);
  const work = {
    appearance: () => ({
      displayName: 'Baka',
      showCapsuleAvatar: false,
      avatar: 'default',
    }),
  } as unknown as BakaWorkbench;

  const editor = signal<Editor | null>(null);
  const expanded = signal(false);
  const { edit, release } = createRelayInput(editor, editor.set);
  const ready = signal(false);

  void (async () => {
    await realtime.initialize(async () => 'baka');
    await dictationPreferences.initialize();
    await dictationPreferences.saveLocal('enabled', 'true');
    await dictationPreferences.refresh({ force: true });
    ready.set(true);
  })();

  const openTyping = () => {
    expanded.set(true);
    edit('call');
  };

  return (
    <HostProvider value={boundHost}>
      <MakaUiProvider runtime={workbenchUiRuntime}>
        <View
          style={{
            flex: 1,
            padding: 24,
            gap: 16,
            backgroundColor: useResolvedTheme().colors.background,
          }}
        >
          <Text>fixture-ready:{ready() ? 'yes' : 'no'}</Text>
          <Text>
            call-state:{realtime.session() ?? 'none'}:{realtime.muted() ? 'muted' : 'live'}:
            {realtime.state().userText ? 'text-on' : 'text-off'}
          </Text>
          <Text>editor-open:{editor() ? editor()!.kind : 'closed'}</Text>
          <Text>pref-screen:{realtime.preferences().screen ? 'on' : 'off'}</Text>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
            <View
              role="button"
              accessibilityLabel="Start supported call"
              onPress={() => {
                realtime.change({
                  enabled: true,
                  backend: 'openai_realtime',
                  connectionId: 'conn-openai',
                  screen: false,
                });
                realtime.start(false);
              }}
            >
              <Text>Start supported call</Text>
            </View>
            <View
              role="button"
              accessibilityLabel="Start unsupported call"
              onPress={() => {
                realtime.change({
                  enabled: true,
                  callMode: 'realtime',
                  backend: 'gemini_live',
                  connectionId: 'conn-gemini',
                  screen: false,
                });
                realtime.start(false);
              }}
            >
              <Text>Start unsupported call</Text>
            </View>
            <View
              role="button"
              accessibilityLabel="Start cascade call"
              onPress={() => {
                realtime.change({
                  enabled: true,
                  callMode: 'cascade',
                  backend: 'gemini_live',
                  connectionId: 'conn-gemini',
                  screen: true,
                  cascadeConnectionId: 'conn-openai',
                  cascadeModel: 'gpt-4.1',
                });
                realtime.start(false);
              }}
            >
              <Text>Start cascade call</Text>
            </View>
            <View
              role="button"
              accessibilityLabel="Open relay bar"
              onPress={() => {
                expanded.set(true);
                edit();
              }}
            >
              <Text>Open relay bar</Text>
            </View>
            <View
              role="button"
              accessibilityLabel="Show collapsed relay"
              onPress={() => {
                release();
                expanded.set(true);
              }}
            >
              <Text>Show collapsed relay</Text>
            </View>
          </View>
          <View
            style={{
              ...desktopGlass(false),
              width: 364,
              borderRadius: expanded() ? glassRadius : headerHeight / 2,
            }}
          >
            <DesktopCapsule
              work={work}
              rootId="local"
              expanded={expanded()}
              progress={expanded() ? 1 : 0}
              notice={null}
              onType={openTyping}
              open={() => {}}
            />
            <If when={expanded()}>
              <View
                style={{
                  marginLeft: glassInset - useResolvedTheme().geometry.lineWidth,
                  width: 364 - 2 * glassInset,
                  paddingBottom: glassInset,
                }}
              >
                <RelayBar
                  sessionId="baka"
                  compact
                  open={() => expanded()}
                  editor={editor()}
                  edit={edit}
                  release={release}
                />
              </View>
            </If>
          </View>
        </View>
      </MakaUiProvider>
    </HostProvider>
  );
}

mount(() => <Fixture />);
