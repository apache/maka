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

import { cleanup, mount, signal, Storage, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createPermissionSettings } from '../../app/permissionSettingsState';
import { SystemPermissionSettings } from '../../app/SystemPermissionSettings';
import { AUTO_COPY_APP_PATH_STORAGE_KEY } from '../../app/systemPermissionsCore';

type Scenario = 'local' | 'host-only' | 'desktop-error' | 'remote' | 'unbundled';

mount(() => {
  currentLocale.set('en');
  installWorkbenchLocaleCatalog();
  const scenario = signal<Scenario>('local');
  const mountKey = signal(0);
  const lastOpened = signal('none');
  const storedValue = signal('unset');

  const createOwnerFor = (mode: Scenario) => {
    const hasDesktopBundle = mode === 'local' || mode === 'remote';
    const hasLocalHost = mode === 'local' || mode === 'host-only' || mode === 'desktop-error';
    const owner = createPermissionSettings({
      cancelMicrophoneRequest() {},
      observePermissionSetting: async () => null,
      desktopPermissionSettings: async () => {
        if (mode === 'desktop-error') {
          throw new Error('desktop permissions unavailable');
        }
        return {
          supported: true,
          application: 'Maka Nightly',
          bundlePath: hasDesktopBundle ? '/Applications/Maka Nightly.app' : null,
          canReveal: hasDesktopBundle,
          canRestart: true,
          microphone: 'granted',
          screen_recording: 'effective',
          accessibility: mode === 'host-only' ? 'pendingRestart' : 'effective',
          input_monitoring: 'missing',
        };
      },
      hostPermissionSettings: async () => ({
        local: hasLocalHost,
        status: {
          supported: true,
          application: mode === 'remote' ? 'Remote Host' : 'Maka Host',
          bundlePath: hasLocalHost
            ? '/Applications/Maka Host.app'
            : mode === 'remote'
              ? '/Applications/Remote.app'
              : null,
          stateDomain: mode === 'remote' ? 'remote' : 'local',
          grants: [
            { grant: 'accessibility', state: 'effective' },
            { grant: 'screen_recording', state: 'effective' },
          ],
        },
      }),
      revealPermissionApplication: async () => {},
      performPermissionSetting: async (subject, action, grant) => {
        if (action === 'open') {
          lastOpened.set(`${subject}:${grant}`);
        }
      },
    });
    owner.activate();
    return owner;
  };

  const remount = (next: Scenario) => {
    scenario.set(next);
    mountKey.set(mountKey() + 1);
  };

  return (
    <View style={{ flexGrow: 1, gap: 8 }}>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <Button accessibilityLabel="Scenario local" onPress={() => remount('local')}>
          <Text>Local</Text>
        </Button>
        <Button accessibilityLabel="Scenario host-only" onPress={() => remount('host-only')}>
          <Text>Host only</Text>
        </Button>
        <Button
          accessibilityLabel="Scenario desktop-error"
          onPress={() => remount('desktop-error')}
        >
          <Text>Desktop error</Text>
        </Button>
        <Button accessibilityLabel="Scenario remote" onPress={() => remount('remote')}>
          <Text>Remote</Text>
        </Button>
        <Button accessibilityLabel="Scenario unbundled" onPress={() => remount('unbundled')}>
          <Text>Unbundled</Text>
        </Button>
        <Button accessibilityLabel="Remount page" onPress={() => remount(scenario())}>
          <Text>Remount</Text>
        </Button>
        <Button
          accessibilityLabel="Read stored auto-copy"
          onPress={() => {
            void Storage.getItem(AUTO_COPY_APP_PATH_STORAGE_KEY).then((value) => {
              storedValue.set(value ?? 'null');
            });
          }}
        >
          <Text>Read storage</Text>
        </Button>
        <Text>{`opened:${lastOpened()}`}</Text>
        <Text>{`stored:${storedValue()}`}</Text>
      </View>
      <Each of={[mountKey()]} key={(id) => String(id)}>
        {() => {
          const owner = createOwnerFor(scenario());
          cleanup(owner.deactivate);
          return <SystemPermissionSettings owner={owner} />;
        }}
      </Each>
    </View>
  );
});
