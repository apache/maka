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

import { MakaUiProvider } from '@maka-agent/ui';
import {
  cleanup,
  computed,
  effect,
  host as shell,
  mount,
  signal,
  Storage,
  Text,
  View,
  type JSX,
} from 'nsh';
import type { SettingsPageInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { realtime } from '../../app/bakaRealtime';
import { BakaRealtimeSettings } from '../../app/BakaRealtimeSettings';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createCommands } from '../../app/QuickCommands';
import type { QuickTools } from '../../app/QuickTools';
import { createShortcutCoordinator } from '../../app/quickToolsSettingsCore';
import { workbenchUiRuntime } from '../../app/uiRuntime';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const commands = createCommands(() => false);
  const enabled = signal(true);
  const quick = {
    enabled,
    entries: () => [],
    commands,
  } as unknown as QuickTools;

  const callTriggers = signal(0);
  const launcherTriggers = signal(0);
  const typingTriggers = signal(0);
  const registered = new Map<string, () => void>();
  const globalAdapter = {
    register(shortcut: string, onPress: () => void) {
      registered.set(shortcut, onPress);
      return Promise.resolve(true);
    },
    unregister(shortcut: string) {
      registered.delete(shortcut);
    },
  };
  const coordinator = createShortcutCoordinator(globalAdapter);

  const callShortcut = computed(() => realtime.preferences().call);
  effect(() => {
    const targets = [
      {
        shortcut: commands.launcher(),
        field: 'launcherShortcut',
        ownerId: 'launcher',
        onPress: () => launcherTriggers.set(launcherTriggers() + 1),
      },
    ];
    const call = callShortcut();
    if (call) {
      targets.push({
        shortcut: call,
        field: 'bakaRealtime.call',
        ownerId: 'bakaRealtime',
        onPress: () => callTriggers.set(callTriggers() + 1),
      });
    }
    void coordinator.sync(targets);
  });

  const typingShortcut = computed(() => realtime.preferences().typing);
  effect(() => {
    cleanup(
      realtime.bindTypingShortcut(globalAdapter, typingShortcut(), () =>
        typingTriggers.set(typingTriggers() + 1),
      ),
    );
  });

  cleanup(
    shell.on('fixture.fireGlobal', (payload: unknown) => {
      const key = (payload as { shortcut?: string })?.shortcut;
      if (key) registered.get(key)?.();
    }),
  );

  void (async () => {
    const seeded = (shell?.params as { storedPrefs?: string } | undefined)?.storedPrefs;
    if (typeof seeded === 'string') {
      await Storage.setItem('maka.baka.realtime', seeded);
    }
    await realtime.initialize(async () => 'baka');
  })();

  const opened = signal<string | null>(null);
  let pendingSaved: ((id: string) => void) | undefined;
  cleanup(
    shell.on('fixture.completeConnection', (payload: unknown) => {
      const id = (payload as { connectionId?: string })?.connectionId;
      if (id) pendingSaved?.(id);
    }),
  );
  cleanup(
    shell.on('fixture.setLocale', (payload: unknown) => {
      const locale = (payload as { locale?: string })?.locale;
      if (locale) currentLocale.set(locale);
    }),
  );
  cleanup(
    shell.on('fixture.startCall', () => {
      realtime.start(false);
    }),
  );
  const input: SettingsPageInput = {
    settings: {
      attach: () => () => {},
      openConnections: (options) => {
        pendingSaved = options?.onConnectionSaved;
        opened.set(
          options
            ? `connections opened:${options.mode ?? 'list'}:${options.realtimeBackend ?? 'none'}`
            : 'connections opened',
        );
      },
    },
  };

  return (
    <MakaUiProvider runtime={workbenchUiRuntime}>
      <View style={{ flex: 1 }}>
        <Text>{() => `typing:${realtime.preferences().typing ?? 'none'}`}</Text>
        <Text>{() => `call:${realtime.preferences().call ?? 'none'}`}</Text>
        <Text>{() => `hold:${realtime.preferences().hold ?? 'none'}`}</Text>
        <Text>{() => `launcher:${commands.launcher()}`}</Text>
        <Text>
          {() =>
            `fired:call=${callTriggers()},launcher=${launcherTriggers()},typing=${typingTriggers()}`
          }
        </Text>
        <Text>
          {() =>
            `mode:${realtime.preferences().callMode}|cascade:${realtime.preferences().cascadeConnectionId ?? 'none'}/${realtime.preferences().cascadeModel ?? 'none'}|voice:${realtime.preferences().cascadeVoice ?? 'default'}`
          }
        </Text>
        <If when={!!opened()}>
          <Text>{() => opened()!}</Text>
        </If>
        <BakaRealtimeSettings quick={quick} input={input} />
      </View>
    </MakaUiProvider>
  );
}

mount(() => <Fixture />);
