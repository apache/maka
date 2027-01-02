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

import { mount, Scroll, signal, Text, View } from 'nsh';
import { createAppUpdater } from '../../app/appUpdater';
import type { UpdaterSnapshot } from '../../app/appUpdaterCore';
import { Toaster } from '../../app/Feedback';
import { createToastStore } from '../../app/toastStore';
import { Button, useResolvedTheme } from '@maka-agent/ui';
import { WhatsNewOverlay, WhatsNewSidebarCard } from '../../app/WhatsNew';
import { createWhatsNewController } from '../../app/whatsNewState';
import { DEFAULT_SIDEBAR_WIDTH, isBrowserDocked, isCompactViewport } from '../../app/Workbench';

const LONG_NOTES = [
  '- Added PDF preview',
  '- Faster workspace startup',
  ...Array.from(
    { length: 36 },
    (_, idx) => `- Release highlight item ${idx + 3} with changelog details`,
  ),
].join('\n');

function Fixture() {
  const dismissedCount = signal(0);
  const stateCalls = signal(0);
  const uiLocale = signal('en');
  const sidebarExpanded = signal(false);
  const mode = signal<'conversations' | 'rooms'>('conversations');
  const heavyChrome = signal(false);
  const dockHeight = signal<number | null>(null);
  const dockWidth = signal<number | null>(null);

  const toastStore = createToastStore();
  let activeToastId: string | null = null;

  const currentSnapshot = signal<UpdaterSnapshot>({
    channel: 'release',
    currentVersion: '0.4.0',
    canInstall: true,
    status: 'upToDate',
    whatsNew: {
      currentVersion: '0.4.0',
      previousVersion: '0.3.0',
      shouldPresent: true,
      notes: LONG_NOTES,
      highlightsLocalized: {
        'zh-CN': '### 更新亮点\n\n- 新增 PDF 预览\n- 启动速度显著提升',
      },
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    },
  });

  const updater = createAppUpdater(
    {
      call: async (method) => {
        if (method === 'updater.state') {
          stateCalls.set(stateCalls() + 1);
          return currentSnapshot();
        }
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
      on: () => () => {},
      openUrl: async () => {},
    },
    true,
  );

  const controller = createWhatsNewController({
    updater,
    getLocale: uiLocale,
    settleMs: 0,
  });
  const sidebarDocked = () => isBrowserDocked({ expanded: sidebarExpanded() });
  const mobileDrawerOpen = () => isCompactViewport() && sidebarExpanded();

  return (
    <View style={{ flex: 1, flexDirection: 'row', minHeight: 0 }}>
      <View
        style={{
          width: DEFAULT_SIDEBAR_WIDTH,
          minHeight: 0,
          flexDirection: 'column',
          padding: 12,
          gap: 8,
          backgroundColor: useResolvedTheme().colors.sidebar,
          display: sidebarDocked() ? 'flex' : 'none',
        }}
      >
        <If when={heavyChrome()}>
          <View style={{ height: 340, flexShrink: 0 }}>
            <Text>Heavy sidebar chrome</Text>
          </View>
        </If>
        <View
          style={{ flex: 1, minHeight: 0, gap: 8 }}
          onLayout={({ bounds }) => {
            dockHeight.set(bounds.size.height);
            dockWidth.set(bounds.size.width);
          }}
        >
          <Scroll style={{ flex: 1, minHeight: 32 }}>
            <View style={{ gap: 6 }}>
              <Text>Rooms</Text>
              <Text>Conversations</Text>
              <Text>{mode() === 'rooms' ? 'Room selected' : 'Conversation selected'}</Text>
            </View>
          </Scroll>
          <WhatsNewSidebarCard
            controller={controller}
            eligible={sidebarDocked}
            availableHeight={dockHeight}
            availableWidth={dockWidth}
          />
        </View>
        <Button accessibilityLabel="Sidebar Settings" onPress={() => {}} style={{ height: 32 }}>
          <Text>Settings</Text>
        </Button>
      </View>
      <View
        style={{
          flex: 1,
          minWidth: 0,
          padding: 16,
          gap: 8,
          alignItems: 'flex-start',
        }}
      >
        <Text>{`dismissed:${dismissedCount()}`}</Text>
        <Text>{`stateCalls:${stateCalls()}`}</Text>
        <Text>{`mode:${mode()}`}</Text>
        <Text>{`bannerVisible:${controller.bannerVisible()}`}</Text>
        <Button accessibilityLabel="Manual What's New" onPress={controller.openManual}>
          <Text>Manual What&apos;s New</Text>
        </Button>
        <Button accessibilityLabel="Locale en" onPress={() => uiLocale.set('en')}>
          <Text>Locale en</Text>
        </Button>
        <Button accessibilityLabel="Locale zh-CN" onPress={() => uiLocale.set('zh-CN')}>
          <Text>Locale zh-CN</Text>
        </Button>
        <Button accessibilityLabel="Locale ja" onPress={() => uiLocale.set('ja')}>
          <Text>Locale ja</Text>
        </Button>
        <Button
          accessibilityLabel="Use Zh-Only Notes"
          onPress={() => {
            const snap = currentSnapshot();
            if (!snap.whatsNew) return;
            const next: UpdaterSnapshot = {
              ...snap,
              whatsNew: {
                ...snap.whatsNew,
                shouldPresent: true,
                notes: null,
                highlightsLocalized: {
                  'zh-CN': '### 更新亮点\n\n- 仅中文更新亮点',
                },
              },
            };
            currentSnapshot.set(next);
            void updater.loadReleaseNotes();
          }}
        >
          <Text>Use Zh-Only Notes</Text>
        </Button>
        <Button
          accessibilityLabel="Toggle Sidebar"
          onPress={() => sidebarExpanded.set(!sidebarExpanded())}
        >
          <Text>Toggle Sidebar</Text>
        </Button>
        <Button
          accessibilityLabel="Toggle Mode"
          onPress={() => mode.set(mode() === 'conversations' ? 'rooms' : 'conversations')}
        >
          <Text>Toggle Mode</Text>
        </Button>
        <Button
          accessibilityLabel="Toggle Heavy Chrome"
          onPress={() => heavyChrome.set(!heavyChrome())}
        >
          <Text>Toggle Heavy Chrome</Text>
        </Button>
        <Button
          accessibilityLabel="Show Toast"
          onPress={() => {
            activeToastId = toastStore.show({
              tone: 'danger',
              message: 'Connection interrupted',
              persistent: true,
            });
          }}
        >
          <Text>Show Toast</Text>
        </Button>
        <Button
          accessibilityLabel="Clear Toast"
          onPress={() => {
            if (activeToastId) {
              toastStore.dismiss(activeToastId);
              activeToastId = null;
            }
          }}
        >
          <Text>Clear Toast</Text>
        </Button>
      </View>
      <If when={mobileDrawerOpen()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 320,
            backgroundColor: useResolvedTheme().colors.sidebar,
            padding: 12,
            gap: 8,
          }}
        >
          <Text>Compact Navigation Drawer</Text>
          <Button accessibilityLabel="Close Drawer" onPress={() => sidebarExpanded.set(false)}>
            <Text>Close Drawer</Text>
          </Button>
        </View>
      </If>
      <Toaster store={toastStore} />
      <WhatsNewOverlay
        controller={controller}
        mobileDrawerOpen={mobileDrawerOpen}
        toastStore={toastStore}
      />
    </View>
  );
}

mount(() => <Fixture />);
