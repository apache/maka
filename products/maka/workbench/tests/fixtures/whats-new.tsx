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
import { createAppUpdater } from '../../app/appUpdater';
import { Button } from '../../app/ui';
import { createWhatsNewController } from '../../app/whatsNewState';
import { WhatsNewOverlay } from '../../app/WhatsNew';
import type { UpdaterSnapshot } from '../../app/appUpdaterCore';

function Fixture() {
  const dismissedCount = signal(0);
  const jumpedRoute = signal('');
  const currentSnapshot = signal<UpdaterSnapshot>({
    channel: 'release',
    currentVersion: '0.4.0',
    canInstall: true,
    status: 'upToDate',
    whatsNew: {
      currentVersion: '0.4.0',
      previousVersion: '0.3.0',
      shouldPresent: true,
      notes: '## Highlights\n- Improved Channels routing\n- Faster workspace startup',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0',
    },
  });
  let pushState: ((payload: unknown) => void) | null = null;

  const updater = createAppUpdater(
    {
      call: async (method) => {
        if (method === 'updater.state') return currentSnapshot();
        if (method === 'updater.dismissWhatsNew') {
          dismissedCount.set(dismissedCount() + 1);
          const next: UpdaterSnapshot = {
            ...currentSnapshot(),
            whatsNew: currentSnapshot().whatsNew
              ? { ...currentSnapshot().whatsNew!, shouldPresent: false }
              : null,
          };
          currentSnapshot.set(next);
          return next;
        }
        if (method === 'updater.loadReleaseNotes') return currentSnapshot();
        return null;
      },
      on: (_event, listener) => {
        pushState = listener;
        return () => {
          pushState = null;
        };
      },
      openUrl: async () => {},
    },
    true,
  );

  const controller = createWhatsNewController({ updater, settleMs: 0 });

  const switchToFreshInstall = () => {
    const next: UpdaterSnapshot = {
      ...currentSnapshot(),
      whatsNew: {
        currentVersion: '0.4.0',
        previousVersion: null,
        shouldPresent: false,
        notes: '## Highlights\n- Fresh install release notes',
        releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0',
      },
    };
    currentSnapshot.set(next);
    pushState?.(next);
  };

  return (
    <View style={{ flex: 1, padding: 16, gap: 12 }}>
      <Text>{`dismissed:${dismissedCount()}`}</Text>
      <Text>{`jumped:${jumpedRoute()}`}</Text>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <Button accessibilityLabel="Manual What's New" onPress={controller.openManual}>
          <Text>Manual What&apos;s New</Text>
        </Button>
        <Button accessibilityLabel="Mode Fresh Install" onPress={switchToFreshInstall}>
          <Text>Mode Fresh Install</Text>
        </Button>
      </View>
      <WhatsNewOverlay controller={controller} openSettings={(page) => jumpedRoute.set(page)} />
    </View>
  );
}

mount(() => <Fixture />);
