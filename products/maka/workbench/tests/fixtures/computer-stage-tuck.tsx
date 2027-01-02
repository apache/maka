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

import { computed, mount, signal, Text, View, type JSX } from 'nsh';
import {
  Button,
  createUiThemeAdapter,
  MakaUiProvider,
  presetLooks,
  resolveTheme,
  UI_RUNTIME_CONTRACT_VERSION,
} from '@maka-agent/ui';
import type { UiToolkit } from '@maka-agent/plugin-sdk';
import { ComputerStage } from '../../../../../plugins/agent/conversations/ui/ComputerStage';
import {
  createComputerStage,
  type ComputerSnapshot,
  type ComputerStageSource,
} from '../../../../../plugins/agent/conversations/ui/computerStageController';
import en from '../../locales/en.json';
import { registerWorkbenchLocaleRuntime } from '../../app/locale';

registerWorkbenchLocaleRuntime((_, key) => en[key] ?? key);

function makeSnapshot(phase: 'live' | 'finished'): ComputerSnapshot {
  return {
    sessionId: 'sess-tuck',
    bindingId: 'bind-1',
    revision: phase === 'live' ? 1 : 2,
    activeTargetId: 'win-1',
    phase,
    mode: 'background',
    targets: [
      {
        id: 'win-1',
        revision: 1,
        title: 'Safari — Release Notes',
        kind: 'browser',
      },
    ],
  };
}

function makeRuntime(dark: () => boolean): UiToolkit<JSX.Element> {
  const resolved = () =>
    resolveTheme({
      look: dark() ? presetLooks.default : presetLooks.paper,
      environment: {
        systemColorScheme: dark() ? 'dark' : 'light',
        os: 'macos',
        idiom: 'desktop',
      },
    });
  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon: (name) => <Text>{name}</Text>,
    toast: () => {},
    overlays: {
      toast: () => {},
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
      highContrast: () => false,
      reducedMotion: () => true,
      uiScale: () => 1,
      isTouchIdiom: () => false,
    },
  };
}

function FixtureApp() {
  const dark = signal(false);
  const waiting = signal(false);
  const frameErr = signal<string | undefined>(undefined);
  const viewport = signal({ width: 1000, height: 700 });
  const pushers: Array<(snap: ComputerSnapshot | null) => void> = [];
  const source: ComputerStageSource = {
    sessionId: 'sess-tuck',
    async subscribe() {
      const queue: Array<ComputerSnapshot | null> = [makeSnapshot('live')];
      return {
        async next() {
          if (queue.length > 0) return queue.shift()!;
          return await new Promise<ComputerSnapshot | null>((resolve) => {
            pushers.push(resolve);
          });
        },
        async close() {
          while (pushers.length > 0) pushers.shift()?.(null);
        },
      };
    },
  };

  const controller = createComputerStage({
    source: () => source,
    visible: () => true,
    report: () => {},
  });

  const statusText = computed(
    () =>
      `hidden=${controller.hidden()}|corner=${controller.corner()}|waiting=${waiting()}|err=${Boolean(frameErr())}`,
  );

  return (
    <MakaUiProvider runtime={makeRuntime(dark)}>
      <View
        testID="stage-host"
        onLayout={({ bounds }) => {
          viewport.set({ width: bounds.size.width, height: bounds.size.height });
        }}
        style={{
          flex: 1,
          position: 'relative',
          backgroundColor: dark() ? '#141518' : '#f7f6f3',
        }}
      >
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, padding: 12 }}>
          <Text testID="stage-status">{statusText()}</Text>
          <Button
            testID="toggle-waiting"
            emphasis="quiet"
            label="Waiting"
            onPress={() => waiting.set(!waiting())}
          />
          <Button
            testID="toggle-error"
            emphasis="quiet"
            label="Error"
            onPress={() => frameErr.set(frameErr() ? undefined : 'Stream disconnected')}
          />
          <Button
            testID="toggle-dark"
            emphasis="quiet"
            label="Dark"
            onPress={() => dark.set(!dark())}
          />
        </View>
        <ComputerStage
          controller={controller}
          viewport={viewport()}
          needsAttention={() => waiting()}
          frameSize={() => ({ width: 640, height: 420 })}
          frameError={() => frameErr()}
          frameReady={() => true}
          onPresent={() => {}}
          renderFrame={(target) => (
            <View
              style={{
                flexGrow: 1,
                backgroundColor: dark() ? '#1f232a' : '#ffffff',
                padding: 16,
                justifyContent: 'center',
                alignItems: 'center',
              }}
            >
              <Text>{target().title}</Text>
            </View>
          )}
        />
      </View>
    </MakaUiProvider>
  );
}

mount(() => <FixtureApp />);
