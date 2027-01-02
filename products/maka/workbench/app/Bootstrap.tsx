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

import {
  Canvas,
  cleanup,
  colorScheme,
  computed,
  effect,
  signal,
  mount,
  platform,
  reduceMotion,
  Text,
  View,
} from 'nsh';
import {
  Button,
  FONT_SIZES,
  MakaUiProvider,
  registerHostUiRuntime,
  resolveControlStyle,
  resolveFocusRingStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Window } from 'nsh/desktop';
import { mainWindowTitleBar, WINDOW_MIN_SIZE } from './chrome';
import { resolveBootPhase } from './plugins/bootTargets';
import { createPlugins } from './plugins/registry';
import { PluginInstances, renderContribution } from './plugins/RuntimeView';
import { errorText, renderText } from './text';
import { tr } from './locale';
import { installWorkbenchLocaleCatalog } from './localeCatalog';
import { appIcons, supportsAppIcon } from './appIcons';
import { initializeAppearance } from './appearance';
import { initializeComposerToolbar } from './composerToolbar';
import { initializeSidebarPreferences, sidebarPreferences } from './sidebarPreferences';
import { initializeInputSourcePreferences } from './inputSourcePreferences';
import { initializeTrayMenuPreferences } from './trayMenuPreferences';

import { registerWorkbenchHoldDictation } from './holdDictation';
import { workbenchUiRuntime } from './uiRuntime';
import { DesktopLeaseDialog } from './DesktopLeaseDialog';
import { openDesktopLeaseSystemPermissions } from './desktopLeaseHost';
import { LoadingState } from './Loading';
import { appUpdater } from './appUpdater';
import { nativeDesktop } from './nativeDesktop';

function BrandBootState() {
  const theme = () => useResolvedTheme();
  if (theme().terminal) return <LoadingState />;
  const size = 40;
  return (
    <View
      role="progressbar"
      accessibilityLabel={tr('Loading…')}
      style={{
        alignItems: 'center',
        justifyContent: 'center',
        animationName: reduceMotion() ? 'none' : 'pulse',
        animationDuration: theme().motion.pulse,
        animationTimingFunction: 'ease-in-out',
        animationIterationCount: 'infinite',
        animationFrameRate: 24,
      }}
    >
      <Canvas
        accessibilityElementsHidden
        style={[{ width: size, height: size }, { pointerEvents: 'none' }]}
        draw={(cx) => {
          cx.scale(size / 18, size / 18);
          cx.strokeStyle = theme().surfaces.panel.foregrounds.secondary;
          cx.lineWidth = 1.75;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.beginPath();
          cx.moveTo(2.7, 15.6);
          cx.lineTo(9, 6);
          cx.lineTo(15.3, 15.6);
          cx.moveTo(6.165, 10.32);
          cx.lineTo(9, 14.765);
          cx.lineTo(11.835, 10.32);
          cx.moveTo(6.25, 2.4);
          cx.lineTo(11.75, 2.4);
          cx.stroke();
        }}
      />
    </View>
  );
}

function Bootstrap() {
  cleanup(registerHostUiRuntime(workbenchUiRuntime));
  cleanup(registerWorkbenchHoldDictation());
  installWorkbenchLocaleCatalog();
  appUpdater.init();
  nativeDesktop();
  const appearanceRestored = signal(false);
  const preferencesReady = signal(false);
  const appearanceInit = initializeAppearance().then(() => appearanceRestored.set(true));
  if (supportsAppIcon)
    effect(() => {
      if (appearanceRestored()) void appIcons.follow(colorScheme());
    });
  void Promise.all([
    appearanceInit,
    initializeComposerToolbar(),
    initializeSidebarPreferences(),
    platform.idiom === 'terminal' ? undefined : sidebarPreferences.layout.load('desktop'),
    platform.idiom === 'terminal' ? undefined : sidebarPreferences.stage.load('desktop'),
    initializeTrayMenuPreferences(),
    initializeInputSourcePreferences(),
  ]).then(() => preferencesReady.set(true));
  const plugins = createPlugins(undefined, undefined, { preloadStartup: true });
  const bootstrapUpdateError = () => {
    const reason = plugins.runtime.updateError();
    return reason !== null && !appUpdater.isInstalling() ? reason : null;
  };
  const bootPhase = computed(() =>
    resolveBootPhase({
      hasRoot: plugins.rootContribution() !== null,
      catalogReady: plugins.runtime.ready(),
      hasUpdateError: bootstrapUpdateError() !== null,
      preferencesReady: preferencesReady(),
      startupStatuses: plugins.startupEntries().map((entry) => entry.state().kind),
    }),
  );
  const bootSettled = signal(false);
  effect(() => {
    if (!bootSettled() && bootPhase() === 'ready') bootSettled.set(true);
  });
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const showRoot = computed(
    () => plugins.rootContribution() !== null && (bootSettled() || bootPhase() === 'ready'),
  );
  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: theme().surfaces.panel.background }}>
      <PluginInstances plugins={plugins} />
      <Each of={showRoot() ? [plugins.rootContribution()!] : []} key={(item) => item.key}>
        {(item) => renderContribution(plugins, item(), { sessionId: null })}
      </Each>
      <If when={!showRoot()}>
        <View
          style={{
            flex: 1,
            gap: 12,
            padding: 16,
            justifyContent: 'center',
            alignItems: 'center',
            backgroundColor: theme().surfaces.panel.background,
          }}
        >
          <If when={bootPhase() === 'booting'}>
            <BrandBootState />
          </If>
          <If when={bootPhase() === 'error'}>
            <Text
              style={{
                fontSize: FONT_SIZES.body,
                lineHeight: 20,
                color: theme().surfaces.panel.foregrounds.secondary,
              }}
            >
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
          <If when={bootPhase() === 'error' && bootstrapUpdateError() !== null}>
            <Button
              emphasis="default"
              accessibilityLabel={tr('Retry')}
              onPress={plugins.runtime.retryUpdates}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouch() }),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.line,
              }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Text style={{ color: theme().surfaces.panel.foregrounds.accentText }}>
                {tr('Retry')}
              </Text>
            </Button>
          </If>
        </View>
      </If>
      <DesktopLeaseDialog openSystemPermissions={openDesktopLeaseSystemPermissions} />
    </View>
  );
}

function BootstrapWindow() {
  const theme = () => useResolvedTheme();
  return (
    <Window
      id="main"
      title="Maka"
      backgroundColor={theme().surfaces.canvas.background}
      titleBar={mainWindowTitleBar()}
      minSize={WINDOW_MIN_SIZE}
      defaultPosition="center"
      restoreBounds
      closeOnPress={false}
    >
      <Bootstrap />
    </Window>
  );
}

mount(() => (
  <MakaUiProvider runtime={workbenchUiRuntime}>
    <BootstrapWindow />
  </MakaUiProvider>
));
