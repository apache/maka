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
  cleanup,
  computed,
  effect,
  ErrorBoundary,
  host,
  mount,
  signal,
  Text,
  untracked,
  View,
  type JSX,
} from 'nsh';
import {
  Button,
  createUiThemeAdapter,
  IconButton,
  MakaUiProvider,
  Menu,
  MenuItem,
  MenuSeparator,
  Pill,
  presetLooks,
  registerHostUiRuntime,
  resolveTheme,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiContributionRef, UiToolkit } from '@maka-agent/plugin-sdk';
import { appearance } from '../../app/appearance';
import { Icon, isIconName } from '../../app/Icon';
import {
  SettingsAnchor,
  SettingsAnchorProvider,
  type AnchorRequest,
} from '../../app/SettingsAnchor';
import { SettingsRow, SettingsSection, settingsColumnStyle } from '../../app/SettingsPage';
import { SettingsPreset, SettingsPresetGrid } from '../../app/SettingsPreset';
import { RootUiSettings } from '../../app/RootUiSettings';
import type { RootUiSettingsOwner } from '../../app/rootUiSettingsState';
import {
  ChannelAccountActions,
  ChannelTestBanner,
  channelStatusMeta,
} from '../../../../../plugins/shared/ChannelSettingsKit';
import {
  COLORS as SCREENSHOT_COLORS,
  ScreenshotSettingsPage,
  type ScreenshotSettings,
} from '../../../../../plugins/application/screenshot/settings';

type ThemePresetId = 'light' | 'dark' | 'paper-mixed' | 'high-contrast';

const PAPER_MIXED_LOOK: Look = {
  ...presetLooks.paper,
  cssVars: {
    ...presetLooks.paper.cssVars,
    light: {
      ...presetLooks.paper.cssVars.light,
      card: '#101010',
    },
  },
};

function presetConfig(id: ThemePresetId): {
  look: Look | null;
  scheme: 'light' | 'dark';
  highContrast: boolean;
} {
  switch (id) {
    case 'dark':
      return { look: null, scheme: 'dark', highContrast: false };
    case 'paper-mixed':
      return { look: PAPER_MIXED_LOOK, scheme: 'light', highContrast: false };
    case 'high-contrast':
      return { look: presetLooks.contrast, scheme: 'light', highContrast: true };
    case 'light':
    default:
      return { look: null, scheme: 'light', highContrast: false };
  }
}

function makeRuntime(mode: () => ThemePresetId): {
  ui: UiToolkit<JSX.Element>;
  resolved: () => ResolvedTheme;
} {
  const resolved = (): ResolvedTheme => {
    const cfg = presetConfig(mode());
    return resolveTheme({
      look: cfg.look,
      environment: {
        systemColorScheme: cfg.scheme,
        colorSchemePreference: cfg.scheme,
        os: 'macos',
        idiom: 'desktop',
      },
      accessibility: {
        highContrast: cfg.highContrast,
        reducedMotion: true,
      },
    });
  };
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  const ui: UiToolkit<JSX.Element> = {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon(name, props) {
      if (isIconName(name)) {
        const color = () => {
          const raw = props?.color;
          const resolvedColor = typeof raw === 'function' ? raw() : raw;
          return resolvedColor || resolved().colors.text;
        };
        return (
          <Icon
            name={name}
            size={props?.size ?? 14}
            color={color()}
            filled={Boolean(props?.filled)}
          />
        );
      }
      return <Text testID={`icon-${name}`}>{name}</Text>;
    },
    toast,
    overlays: {
      toast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
      highContrast: () => resolved().highContrast,
      reducedMotion: () => true,
      uiScale: () => 1,
      isTouchIdiom: () => false,
    },
  };
  return { ui, resolved };
}

function makeInterfaceChoice(id: string, pkgId: string): UiContributionRef {
  return {
    key: `${pkgId}:${id}`,
    id,
    kind: 'root',
    instance: {
      path: ['workspace', id],
      package: {
        id: pkgId,
        version: '0.4.0',
      },
    },
  } as unknown as UiContributionRef;
}

mount(() => {
  const mode = signal<ThemePresetId>('light');
  effect(() => {
    const cfg = presetConfig(mode());
    try {
      appearance.chooseTheme(cfg.scheme);
      appearance.changeLook(cfg.look ?? presetLooks.default, false);
    } catch {
      // Headless QuickJS test environments without full theme storage keep local runtime state.
    }
  });
  const { ui, resolved } = makeRuntime(mode);
  registerHostUiRuntime(ui);

  // 1. ChannelSettingsKit state
  const channelEnabled = signal(true);
  const channelConfirming = signal(false);
  const overlayMenuOpen = signal(false);
  const channelEvent = signal('idle');
  const channelBanner = signal<{ ok: boolean; text: string } | null>({
    ok: true,
    text: 'Slack bot @maka-bot verified',
  });

  // 2. SettingsPreset state
  const presetChoice = signal<'default' | 'classic'>('default');

  // 3. ScreenshotSettingsPage state
  type ScreenshotPrefs = ReturnType<ScreenshotSettings['current']>;
  const screenshotPrefs = signal<ScreenshotPrefs>({
    folder: '/Users/demo/Screenshots',
    color: SCREENSHOT_COLORS[0],
    size: 'medium',
    pictureBoxes: true,
  });
  const screenshotSettings: ScreenshotSettings = {
    current: screenshotPrefs,
    failure: signal<unknown>(null),
    change(patch) {
      screenshotPrefs.set({ ...screenshotPrefs(), ...patch });
    },
  };

  // 4. RootUiSettings mock owner
  const uiChoices = [
    makeInterfaceChoice('workbench', 'community.maka-workbench'),
    makeInterfaceChoice('minimal', 'community.maka-minimal-shell'),
    makeInterfaceChoice('studio', 'community.maka-product-studio'),
  ];
  const selectedUiKey = signal(uiChoices[0].key);
  const uiQuery = signal('');
  const uiNotice = signal('');
  const filteredUi = computed(() => {
    const q = uiQuery().trim().toLowerCase();
    return uiChoices.filter((choice) =>
      `${choice.instance.path.join(' / ')} ${choice.id} ${choice.instance.package.id}`
        .toLowerCase()
        .includes(q),
    );
  });
  const rootUiOwner = {
    query: uiQuery,
    busy: () => false,
    error: () => '',
    notice: uiNotice,
    pending: () => [],
    pendingKnown: () => true,
    choices: () => uiChoices,
    selected: (choice: UiContributionRef) => selectedUiKey() === choice.key,
    current: () => uiChoices.find((choice) => choice.key === selectedUiKey()) ?? null,
    disabled: () => false,
    activate: () => {},
    filtered: filteredUi,
    action: (choice: UiContributionRef) => ({
      source: { id: 'local', revision: 1 } as never,
      key: choice.key,
    }),
    choose: (request: { key: string } | null) => {
      if (!request) return;
      selectedUiKey.set(request.key);
      uiNotice.set(`switched:${request.key}`);
    },
  } as unknown as RootUiSettingsOwner;

  // 5. SettingsAnchor state
  const anchorRequest = signal<AnchorRequest | null>(null);
  const anchorFinished = signal(0);

  const stopHostMode = host.on('pr5.setMode', (payload) => {
    const data = payload as {
      mode?: string;
      seq?: number;
      interactiveOverlay?: boolean;
    } | null;
    const next = data?.mode;
    if (next === 'light' || next === 'dark' || next === 'paper-mixed' || next === 'high-contrast') {
      mode.set(next);
    }
    if (data?.interactiveOverlay) {
      channelConfirming.set(true);
      overlayMenuOpen.set(true);
      anchorRequest.set({
        id: 'migrated-anchor-row',
        finish: () => {
          anchorRequest.set(null);
        },
      });
    } else {
      channelConfirming.set(false);
      overlayMenuOpen.set(false);
    }
    if (typeof data?.seq === 'number') {
      setTimeout(() => {
        void host.call('pr5.rendered', { seq: data.seq }).catch(() => {});
      }, 60);
    }
  });
  cleanup(stopHostMode);
  setTimeout(() => {
    void host.call('pr5.ready', {}).catch(() => {});
  }, 80);

  return (
    <ErrorBoundary fallback={(error) => <Text testID="migration-error">{String(error)}</Text>}>
      <MakaUiProvider runtime={ui}>
        <View
          testID="pr5-migration-root"
          style={{
            flex: 1,
            flexDirection: 'row',
            backgroundColor: resolved().surfaces.panel.background,
          }}
        >
          {/* Mixed-polarity sidebar preview demonstrating canvas surface polarity */}
          <View
            testID="pr5-sidebar"
            style={{
              width: 220,
              padding: 12,
              gap: 8,
              backgroundColor: resolved().surfaces.canvas.background,
              borderRightWidth: resolved().geometry.lineWidth,
              borderRightColor: resolved().surfaces.canvas.border,
            }}
          >
            <Text
              style={{
                fontSize: 13,
                fontWeight: '600',
                color: resolved().surfaces.canvas.foregrounds.text,
              }}
            >
              PR 5 Wave 1 Verification
            </Text>
            <Text
              testID="active-theme-readout"
              style={{
                fontSize: 12,
                color: resolved().surfaces.canvas.foregrounds.muted,
              }}
            >
              {`theme:${mode()}|dark:${resolved().dark ? '1' : '0'}|hc:${resolved().highContrast ? '1' : '0'}`}
            </Text>
            <Button
              testID="theme-light"
              label="Default Light"
              surface="canvas"
              emphasis={mode() === 'light' ? 'primary' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => mode.set('light')}
            />
            <Button
              testID="theme-dark"
              label="Default Dark"
              surface="canvas"
              emphasis={mode() === 'dark' ? 'primary' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => mode.set('dark')}
            />
            <Button
              testID="theme-paper-mixed"
              label="Paper Dark Sidebar"
              surface="canvas"
              emphasis={mode() === 'paper-mixed' ? 'primary' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => mode.set('paper-mixed')}
            />
            <Button
              testID="theme-high-contrast"
              label="High Contrast"
              surface="canvas"
              emphasis={mode() === 'high-contrast' ? 'primary' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => mode.set('high-contrast')}
            />
            <Button
              testID="trigger-anchor"
              label="Reveal Anchor"
              surface="canvas"
              emphasis="quiet"
              size="sm"
              fullWidth
              onPress={() =>
                anchorRequest.set({
                  id: 'migrated-anchor-row',
                  finish: () => {
                    anchorRequest.set(null);
                    anchorFinished.set(untracked(anchorFinished) + 1);
                  },
                })
              }
            />
            <Text
              testID="channel-event-readout"
              style={{ fontSize: 11, color: resolved().surfaces.canvas.foregrounds.secondary }}
            >
              {`channel:${channelEvent()}|enabled:${channelEnabled() ? '1' : '0'}`}
            </Text>
            <Text
              testID="preset-readout"
              style={{ fontSize: 11, color: resolved().surfaces.canvas.foregrounds.secondary }}
            >
              {`preset:${presetChoice()}|swatch:${screenshotPrefs().color}`}
            </Text>
            <Text
              testID="root-ui-readout"
              style={{ fontSize: 11, color: resolved().surfaces.canvas.foregrounds.secondary }}
            >
              {`rootui:${selectedUiKey()}|anchor:${anchorFinished()}`}
            </Text>
          </View>

          <View style={{ flex: 1, minWidth: 0, minHeight: 0 }}>
            <SettingsAnchorProvider value={anchorRequest}>
              <View
                style={{
                  ...settingsColumnStyle(),
                  paddingTop: 12,
                  paddingBottom: 4,
                  gap: 16,
                  flexShrink: 0,
                }}
              >
                <ChannelTestBanner
                  message={channelBanner}
                  connectedLabel="Connected"
                  errorLabel="Failed"
                />

                <SettingsSection title="Channels · Migrated ChannelSettingsKit">
                  <SettingsRow
                    strongLabel
                    label="Primary Slack Bot"
                    description="workspace-prod · DMs & mentions"
                    detail={
                      <Text
                        testID="channel-status-label"
                        style={{
                          fontSize: 13,
                          fontWeight: '500',
                          color: channelStatusMeta(
                            {
                              enabled: channelEnabled(),
                              status: channelEnabled() ? 'connected' : 'stopped',
                              credentialConfigured: true,
                            },
                            {
                              disabled: 'Disabled',
                              connected: 'Connected',
                              connecting: 'Connecting',
                              reconnecting: 'Reconnecting',
                              awaitingLogin: 'Awaiting login',
                              stopped: 'Stopped',
                              error: 'Error',
                              unknown: (s) => s,
                            },
                          ).color,
                        }}
                      >
                        {
                          channelStatusMeta(
                            {
                              enabled: channelEnabled(),
                              status: channelEnabled() ? 'connected' : 'stopped',
                              credentialConfigured: true,
                            },
                            {
                              disabled: 'Disabled',
                              connected: 'Connected',
                              connecting: 'Connecting',
                              reconnecting: 'Reconnecting',
                              awaitingLogin: 'Awaiting login',
                              stopped: 'Stopped',
                              error: 'Error',
                              unknown: (s) => s,
                            },
                          ).label
                        }
                      </Text>
                    }
                    trailing={
                      <ChannelAccountActions
                        confirming={channelConfirming}
                        busy={() => false}
                        primaryLabel="Edit"
                        onPrimary={() => channelEvent.set('edit')}
                        testLabel={() => 'Test connection'}
                        onTest={() => {
                          channelEvent.set('tested');
                          channelBanner.set({ ok: true, text: 'Connection check passed' });
                        }}
                        toggleLabel={() => (channelEnabled() ? 'Disable' : 'Enable')}
                        onToggle={() => {
                          channelEnabled.set(!channelEnabled());
                          channelEvent.set('toggled');
                        }}
                        removeLabel="Remove"
                        confirmRemoveLabel="Confirm remove"
                        cancelRemoveLabel="Cancel"
                        onRequestRemove={() => {
                          channelConfirming.set(true);
                          channelEvent.set('confirm-open');
                        }}
                        onConfirmRemove={() => {
                          channelConfirming.set(false);
                          channelEvent.set('removed');
                        }}
                        onCancelRemove={() => {
                          channelConfirming.set(false);
                          channelEvent.set('cancelled');
                        }}
                      />
                    }
                  />
                </SettingsSection>

                <SettingsSection title="Interface & Prompt Templates · Migrated Workbench Settings">
                  <RootUiSettings owner={rootUiOwner} />
                  <SettingsAnchor id="migrated-anchor-row">
                    <SettingsRow
                      label="/review"
                      description="Code review prompt template"
                      trailing={
                        <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                          <Pill icon="pin" size="sm" surface="group" label="Pinned · Insert" />
                          <Menu
                            open={overlayMenuOpen()}
                            onOpenChange={({ open }) => overlayMenuOpen.set(open)}
                            align="end"
                            offset={6}
                            margin={8}
                            trigger={
                              <IconButton
                                icon="more"
                                label="Template actions"
                                tooltip={overlayMenuOpen() ? false : undefined}
                                emphasis="quiet"
                                surface="group"
                                size="md"
                              />
                            }
                          >
                            <MenuItem
                              label="Test connection"
                              onSelect={() => overlayMenuOpen.set(false)}
                            />
                            <MenuItem label="Disable" onSelect={() => overlayMenuOpen.set(false)} />
                            <MenuSeparator />
                            <MenuItem
                              label="Remove"
                              destructive
                              onSelect={() => overlayMenuOpen.set(false)}
                            />
                          </Menu>
                        </View>
                      }
                    />
                  </SettingsAnchor>
                </SettingsSection>

                <SettingsSection title="Presets · Concentric SettingsPreset">
                  <SettingsPresetGrid>
                    <SettingsPreset
                      label="Default"
                      help="Standard balanced layout"
                      selected={presetChoice() === 'default'}
                      onPress={() => presetChoice.set('default')}
                    >
                      <View
                        style={{
                          flex: 1,
                          backgroundColor: resolved().surfaces.sheet.background,
                          padding: 8,
                        }}
                      >
                        <Text style={{ fontSize: 11, color: resolved().colors.text }}>Default</Text>
                      </View>
                    </SettingsPreset>
                    <SettingsPreset
                      label="Classic"
                      help="Compact classic layout"
                      selected={presetChoice() === 'classic'}
                      onPress={() => presetChoice.set('classic')}
                    >
                      <View
                        style={{
                          flex: 1,
                          backgroundColor: resolved().surfaces.inline.background,
                          padding: 8,
                        }}
                      >
                        <Text style={{ fontSize: 11, color: resolved().colors.text }}>Classic</Text>
                      </View>
                    </SettingsPreset>
                  </SettingsPresetGrid>
                </SettingsSection>
              </View>
              <View style={{ flex: 1, minHeight: 360 }}>
                <ScreenshotSettingsPage settings={screenshotSettings} />
              </View>
            </SettingsAnchorProvider>
          </View>
        </View>
      </MakaUiProvider>
    </ErrorBoundary>
  );
});
