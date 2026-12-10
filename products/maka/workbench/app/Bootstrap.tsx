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

import { cleanup, colorScheme, effect, mount, signal, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import { WINDOW_CONTROLS_OFFSET, WINDOW_MIN_SIZE, windowTitleBarHeight } from './chrome';
import { createPlugins } from './plugins/registry';
import { PluginInstances, renderContribution } from './plugins/RuntimeView';
import { errorText, renderText } from './text';
import { tr } from './locale';
import { installWorkbenchLocaleCatalog } from './localeCatalog';
import { appIcons, supportsAppIcon } from './appIcons';
import { initializeAppearance } from './appearance';
import { initializeComposerToolbar } from './composerToolbar';
import { initializeSidebarPreferences } from './sidebarPreferences';
import { Button, C, controlStyle, fontSizes, lineWidth, quietFocusStyle } from './ui';
import { DesktopLeaseDialog } from './DesktopLeaseDialog';
import { openDesktopLeaseSystemPermissions } from './desktopLeaseHost';
import { BootOverlay, BrandBootState } from './BootOverlay';
import {
  isWorkbenchBootReady,
  setWorkbenchBootReady,
  subscribeWorkbenchBootReady,
} from './bootRevealCore';
import { appUpdater } from './appUpdater';
import { nativeDesktop } from './nativeDesktop';

function Bootstrap() {
  installWorkbenchLocaleCatalog();
  appUpdater.init();
  nativeDesktop();
  const restored = signal(false);
  void initializeAppearance().then(() => restored.set(true));
  if (supportsAppIcon)
    effect(() => {
      if (restored()) void appIcons.follow(colorScheme());
    });
  initializeComposerToolbar();
  initializeSidebarPreferences();
  const plugins = createPlugins();
  const bootstrapUpdateError = () => {
    const reason = plugins.runtime.updateError();
    return reason !== null && !appUpdater.isInstalling() ? reason : null;
  };
  const workbenchReady = signal(isWorkbenchBootReady());
  const unsubscribeBootReady = subscribeWorkbenchBootReady((ready) => workbenchReady.set(ready));
  cleanup(() => {
    unsubscribeBootReady();
    setWorkbenchBootReady(false);
  });
  const overlayDismissed = signal(false);
  const bootError = () =>
    bootstrapUpdateError() !== null ||
    (plugins.runtime.ready() && !plugins.rootContribution()) ||
    plugins.rootContribution()?.entry.state().kind === 'failed';
  return (
    <View style={{ flex: 1, minHeight: 0, position: 'relative' }}>
      <PluginInstances plugins={plugins} />
      <Each
        of={plugins.rootContribution() ? [plugins.rootContribution()!] : []}
        key={(item) => item.key}
      >
        {(item) =>
          renderContribution(
            plugins,
            item(),
            { sessionId: null },
            {
              loading: () => (
                <If when={overlayDismissed() && !bootError()}>
                  <View
                    style={{
                      flex: 1,
                      justifyContent: 'center',
                      alignItems: 'center',
                      backgroundColor: C.background,
                    }}
                  >
                    <BrandBootState delay={0} />
                  </View>
                </If>
              ),
            },
          )
        }
      </Each>
      <If when={!plugins.rootContribution()}>
        <View
          style={{
            flex: 1,
            gap: 12,
            padding: 16,
            justifyContent: 'center',
            alignItems: 'center',
            backgroundColor: C.background,
          }}
        >
          <If
            when={overlayDismissed() && bootstrapUpdateError() === null && !plugins.runtime.ready()}
          >
            <BrandBootState delay={0} />
          </If>
          <If when={bootstrapUpdateError() !== null || plugins.runtime.ready()}>
            <Text style={{ fontSize: fontSizes.body, lineHeight: 20, color: C.secondary }}>
              {bootstrapUpdateError() !== null
                ? renderText(
                    errorText(
                      bootstrapUpdateError(),
                      'Could not load the workbench. Retry the connection.',
                    ),
                  )
                : tr('This deployment has no root UI selected.')}
            </Text>
          </If>
          <If when={bootstrapUpdateError() !== null}>
            <Button
              accessibilityLabel={tr('Retry')}
              onPress={plugins.runtime.retryUpdates}
              style={{ ...controlStyle(), borderWidth: lineWidth(), borderColor: C.line }}
              focusStyle={quietFocusStyle()}
            >
              <Text style={{ color: C.accentText }}>{tr('Retry')}</Text>
            </Button>
          </If>
        </View>
      </If>
      <BootOverlay
        workbenchReady={workbenchReady}
        bootError={bootError}
        onDismissed={() => overlayDismissed.set(true)}
      />
      <DesktopLeaseDialog openSystemPermissions={openDesktopLeaseSystemPermissions} />
    </View>
  );
}
mount(() => (
  <Window
    id="main"
    title="Maka"
    titleBar={{
      style: 'hidden',
      height: windowTitleBarHeight,
      controlsOffset: WINDOW_CONTROLS_OFFSET,
    }}
    minSize={WINDOW_MIN_SIZE}
    restoreBounds
    closeOnPress={false}
  >
    <Bootstrap />
  </Window>
));
