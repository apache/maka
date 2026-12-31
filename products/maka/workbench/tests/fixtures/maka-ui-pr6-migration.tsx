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
  ErrorBoundary,
  host,
  mount,
  platform,
  signal,
  Text,
  View,
  type JSX,
} from 'nsh';
import { Window } from 'nsh/desktop';
import {
  Button,
  createUiThemeAdapter,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  MakaUiProvider,
  PILL,
  presetLooks,
  resolveTheme,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { QuickNoteCapturePanel } from '../../../../../plugins/application/quick-notes/ui/capturePanel';
import {
  createEmptyCaptureDraft,
  type CaptureDraftState,
  type CaptureSaveAction,
} from '../../../../../plugins/application/quick-notes/notes';
import { SearchCapture } from '../../../../../plugins/workspace/workspace-files/ui/SearchCapture';
import { ChoiceIndicator } from '../../app/ChoiceIndicator';
import { ComposerToolbarSettings } from '../../app/ComposerToolbarSettings';
import type { Host } from '../../app/host';
import { Icon, isIconName } from '../../app/Icon';
import { SettingsField } from '../../app/SettingsField';
import {
  SettingsButton,
  SettingsConfirm,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSegmented,
  SettingsSelect,
  SettingsStepper,
  SettingsSwitch,
  SettingsTabs,
} from '../../app/SettingsPage';

type ThemePresetId = 'light' | 'dark' | 'paper-mixed' | 'high-contrast';

function paperMixedDarkSidebarLook(): Look {
  const base = presetLooks.paper;
  return {
    ...base,
    cssVars: {
      ...base.cssVars,
      light: {
        ...base.cssVars.light,
        card: '#101010',
      },
    },
  };
}

function presetConfig(id: ThemePresetId): {
  look: Look | null;
  scheme: 'light' | 'dark';
  highContrast: boolean;
} {
  switch (id) {
    case 'dark':
      return { look: presetLooks.default, scheme: 'dark', highContrast: false };
    case 'paper-mixed':
      return { look: paperMixedDarkSidebarLook(), scheme: 'light', highContrast: false };
    case 'high-contrast':
      return { look: presetLooks.contrast, scheme: 'light', highContrast: true };
    default:
      return { look: presetLooks.default, scheme: 'light', highContrast: false };
  }
}

function makeRuntime(mode: () => ThemePresetId): {
  ui: UiToolkit<JSX.Element>;
  resolved: () => ResolvedTheme;
} {
  const resolved = computed((): ResolvedTheme => {
    const cfg = presetConfig(mode());
    return resolveTheme({
      look: cfg.look,
      environment: {
        systemColorScheme: cfg.scheme,
        colorSchemePreference: cfg.scheme,
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: cfg.highContrast,
        reducedMotion: true,
      },
    });
  });
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  const ui: UiToolkit<JSX.Element> = {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon(name, props) {
      if (isIconName(name)) {
        const color = () => {
          const raw = props?.color;
          return typeof raw === 'function' ? raw() : raw;
        };
        return (
          <Icon name={name} size={props?.size ?? 14} color={color() ?? ''} filled={props?.filled} />
        );
      }
      return <Text style={{ fontSize: props?.size ?? 14 }}>•</Text>;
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
      isTouchIdiom: () => platform.idiom === 'phone' || platform.idiom === 'pad',
    },
  };
  return { ui, resolved };
}

mount(() => {
  const mode = signal<ThemePresetId>('light');
  const viewMode = signal<'kit' | 'pages'>('kit');
  const { ui, resolved } = makeRuntime(mode);

  // 1. SettingsPage kit interactive state
  const activeTab = signal<'general' | 'models' | 'plugins'>('general');
  const searchQuery = signal('');
  const autoUpdates = signal(true);
  const density = signal('balanced');
  const updateChannel = signal('stable');
  const maxConcurrency = signal(4);
  const endpointUrl = signal('https://api.example.com');
  const endpointError = signal('Endpoint requires HTTPS with a valid TLS certificate.');
  const problemRetried = signal(0);
  const profileSelected = signal(true);
  const highEffortChecked = signal(true);
  const confirmOpen = signal(false);
  const confirmResult = signal('idle');

  // 2. QuickNoteCapturePanel state
  const noteDraft = signal<CaptureDraftState>({
    ...createEmptyCaptureDraft(),
    title: 'Wave 2 migration checklist',
    body: 'Verify SettingsPage, SettingsField, ComposerToolbarSettings, SearchCapture, and QuickNoteCapturePanel across all looks.',
    folder: 'projects/design-system',
    tags: 'ui, wave2',
  });
  const noteSaving = signal<CaptureSaveAction>(null);
  const noteSavedCount = signal(0);
  const noteHost = {
    mutation: async () => {
      noteSavedCount.set(noteSavedCount() + 1);
      return { reply: { kind: 'completed', value: { note: { uri: 'note://wave2' } } } };
    },
  } as unknown as Host;

  const stopHostMode = host.on('pr6.setMode', (payload) => {
    const data = payload as {
      mode?: string;
      view?: string;
      seq?: number;
      interactiveOverlay?: boolean;
    } | null;
    const next = data?.mode;
    if (next === 'light' || next === 'dark' || next === 'paper-mixed' || next === 'high-contrast') {
      mode.set(next);
    }
    if (data?.view === 'pages' || data?.view === 'kit') {
      viewMode.set(data.view);
    }
    confirmOpen.set(Boolean(data?.interactiveOverlay));
    if (typeof data?.seq === 'number') {
      setTimeout(() => {
        void host.call('pr6.rendered', { seq: data.seq }).catch(() => {});
      }, 60);
    }
  });
  cleanup(stopHostMode);
  setTimeout(() => {
    void host.call('pr6.ready', {}).catch(() => {});
  }, 80);

  const content = (
    <ErrorBoundary fallback={(error) => <Text testID="migration-error">{String(error)}</Text>}>
      <MakaUiProvider runtime={ui}>
        <View
          testID="pr6-migration-root"
          style={{
            flex: 1,
            flexDirection: 'row',
            backgroundColor: resolved().surfaces.panel.background,
          }}
        >
          {/* Mixed-polarity sidebar preview demonstrating canvas surface polarity */}
          <View
            testID="pr6-sidebar"
            style={{
              width: 210,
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
              PR 6 Wave 2 Verification
            </Text>
            <Text
              testID="active-theme-readout"
              style={{
                fontSize: 12,
                color: resolved().surfaces.canvas.foregrounds.muted,
              }}
            >
              {`theme:${mode()}|dark:${resolved().dark ? '1' : '0'}|hc:${resolved().highContrast ? '1' : '0'}|term:${resolved().terminal ? '1' : '0'}|rad:${ui.theme.radius(8)}`}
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

            <View style={{ height: 4 }} />
            <Button
              testID="view-kit"
              label="Kit & Plugins"
              surface="canvas"
              emphasis={viewMode() === 'kit' ? 'default' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => viewMode.set('kit')}
            />
            <Button
              testID="view-pages"
              label="Migrated Layouts"
              surface="canvas"
              emphasis={viewMode() === 'pages' ? 'default' : 'subtle'}
              size="sm"
              fullWidth
              onPress={() => viewMode.set('pages')}
            />
            <View style={{ height: 6 }} />
            <Text
              testID="settings-state-readout"
              style={{
                fontSize: 11,
                color: resolved().surfaces.canvas.foregrounds.secondary,
              }}
            >
              {`tab:${activeTab()}|upd:${autoUpdates() ? '1' : '0'}|den:${density()}|ch:${updateChannel()}|step:${maxConcurrency()}|q:${searchQuery()}|retry:${problemRetried()}|sel:${profileSelected() ? '1' : '0'}|eff:${highEffortChecked() ? '1' : '0'}|confirm:${confirmResult()}|notes:${noteSavedCount()}`}
            </Text>
          </View>

          {/* Main Wave 2 verification canvas: kit/plugins or migrated page layout regressions */}
          <If
            when={viewMode() === 'kit'}
            else={
              <View
                testID="pr6-migrated-pages-view"
                style={{
                  flex: 1,
                  minWidth: 0,
                  padding: 18,
                  flexDirection: 'row',
                  gap: 18,
                  alignItems: 'flex-start',
                }}
              >
                {/* Left: ModelSettings sidebar + Clickable SettingsRow (RowLine + onPress+below) */}
                <View style={{ flex: 1, minWidth: 0, gap: 14 }}>
                  <View
                    style={{
                      width: 260,
                      padding: 10,
                      gap: 4,
                      borderRadius: resolved().terminal ? 0 : 12,
                      backgroundColor: resolved().surfaces.canvas.background,
                      borderWidth: resolved().geometry.lineWidth,
                      borderColor: resolved().surfaces.canvas.border,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolved().surfaces.canvas.foregrounds.muted,
                        paddingHorizontal: 8,
                        paddingBottom: 4,
                      }}
                    >
                      ModelSettings Sidebar (left-aligned fullWidth)
                    </Text>
                    <Button
                      emphasis="subtle"
                      surface="canvas"
                      fullWidth
                      accessibilityLabel="Back to app"
                      onPress={() => {}}
                      style={{
                        minHeight: 32,
                        height: 32,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolved().terminal ? 0 : resolved().geometry.controlRadius,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 8,
                        width: '100%',
                      }}
                    >
                      <Icon
                        name="back"
                        size={14}
                        color={resolved().surfaces.canvas.foregrounds.secondary}
                      />
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          color: resolved().surfaces.canvas.foregrounds.secondary,
                          flex: 1,
                          minWidth: 0,
                        }}
                      >
                        Back to app
                      </Text>
                    </Button>
                    <Button
                      emphasis="subtle"
                      surface="canvas"
                      fullWidth
                      selected
                      onPress={() => {}}
                      style={{
                        minHeight: 32,
                        flexDirection: 'column',
                        alignItems: 'stretch',
                        justifyContent: 'center',
                        paddingHorizontal: 8,
                        paddingVertical: 4,
                        borderRadius: resolved().terminal ? 0 : resolved().geometry.controlRadius,
                        backgroundColor: resolved().surfaces.canvas.states.selected,
                      }}
                    >
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          color: resolved().surfaces.canvas.foregrounds.text,
                        }}
                      >
                        {'Models › Catalog association'}
                      </Text>
                    </Button>
                    <Button
                      emphasis="subtle"
                      surface="canvas"
                      fullWidth
                      selected
                      onPress={() => {}}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 8,
                        minHeight: 32,
                        height: 32,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolved().terminal ? 0 : resolved().geometry.controlRadius,
                        backgroundColor: resolved().surfaces.canvas.states.selected,
                      }}
                    >
                      <Icon
                        name="settings"
                        size={14}
                        color={resolved().surfaces.canvas.foregrounds.text}
                        filled
                      />
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          fontWeight: FONT_WEIGHTS.medium,
                          color: resolved().surfaces.canvas.foregrounds.text,
                        }}
                      >
                        General Settings
                      </Text>
                    </Button>
                    <Button
                      emphasis="subtle"
                      surface="canvas"
                      fullWidth
                      onPress={() => {}}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 8,
                        minHeight: 32,
                        height: 32,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolved().terminal ? 0 : resolved().geometry.controlRadius,
                        backgroundColor: 'transparent',
                      }}
                    >
                      <Icon
                        name="globe"
                        size={14}
                        color={resolved().surfaces.canvas.foregrounds.secondary}
                      />
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          color: resolved().surfaces.canvas.foregrounds.secondary,
                        }}
                      >
                        Connections & Relay
                      </Text>
                    </Button>
                  </View>

                  <SettingsSection title="Clickable SettingsRow (RowLine + onPress + below)">
                    <SettingsRow
                      label="Standard clickable row"
                      description="RowLine sits at exact 16pt inset without extra Button wrapper indent."
                      opens
                      onPress={() => {}}
                    />
                    <SettingsRow
                      label="Clickable row with stacked below block"
                      description="With onPress + below (no leading), header and below stack vertically."
                      status="2 checks"
                      opens
                      onPress={() => {}}
                      below={
                        <View
                          style={{
                            marginTop: 6,
                            padding: 8,
                            borderRadius: resolved().terminal ? 0 : 8,
                            backgroundColor: resolved().surfaces.inline.background,
                          }}
                        >
                          <Text
                            style={{
                              fontSize: FONT_SIZES.small,
                              color: resolved().surfaces.group.foregrounds.secondary,
                            }}
                          >
                            Below content stacked vertically beneath header row
                          </Text>
                        </View>
                      }
                    />
                  </SettingsSection>

                  {/* CatalogModelAssociation picker rows */}
                  <View
                    style={{
                      padding: 12,
                      gap: 6,
                      borderRadius: resolved().terminal ? 0 : 12,
                      backgroundColor: resolved().surfaces.modal.background,
                      borderWidth: resolved().geometry.lineWidth,
                      borderColor: resolved().surfaces.modal.border,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolved().surfaces.modal.foregrounds.muted,
                      }}
                    >
                      CatalogModelAssociation Picker Rows (vertical stack)
                    </Text>
                    {[
                      {
                        label: 'Claude Opus 4.6',
                        sub: 'anthropic / claude-opus-4-6',
                        selected: true,
                      },
                      {
                        label: 'Gemini 2.5 Pro',
                        sub: 'google / gemini-2.5-pro',
                        selected: false,
                      },
                    ].map((entry) => (
                      <Button
                        emphasis="quiet"
                        surface="panel"
                        selected={entry.selected}
                        onPress={() => {}}
                        style={{
                          minHeight: 56,
                          height: 56,
                          paddingHorizontal: 10,
                          paddingVertical: 0,
                          gap: 2,
                          flexDirection: 'column',
                          alignItems: 'stretch',
                          justifyContent: 'center',
                          borderRadius: resolved().terminal ? 0 : lookRadius(resolved().look, 8),
                          backgroundColor: entry.selected
                            ? resolved().states.selected
                            : 'transparent',
                        }}
                      >
                        <Text
                          style={{
                            fontSize: FONT_SIZES.body,
                            lineHeight: 24,
                            color: resolved().surfaces.modal.foregrounds.text,
                          }}
                        >
                          {entry.label}
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            lineHeight: 20,
                            color: resolved().surfaces.modal.foregrounds.muted,
                          }}
                        >
                          {entry.sub}
                        </Text>
                      </Button>
                    ))}
                  </View>
                </View>

                {/* Right: ImportSettings 292px session list + 24px filter chips + folder filter popover */}
                <View style={{ width: 320, gap: 14 }}>
                  <View
                    style={{
                      width: 292,
                      padding: 12,
                      gap: 10,
                      borderRadius: resolved().terminal ? 0 : 12,
                      backgroundColor: resolved().surfaces.panel.background,
                      borderWidth: resolved().geometry.lineWidth,
                      borderColor: resolved().colors.lineSoft,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolved().surfaces.panel.foregrounds.muted,
                      }}
                    >
                      ImportSettings (292px list + 24px chips)
                    </Text>
                    <View
                      style={{
                        flexDirection: 'row',
                        flexWrap: 'wrap',
                        alignItems: 'center',
                        gap: 6,
                      }}
                    >
                      <Button
                        emphasis="default"
                        surface="panel"
                        size="sm"
                        onPress={() => {}}
                        style={{
                          minHeight: 24,
                          height: 24,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          borderRadius: resolved().terminal ? 0 : lookRadius(resolved().look, PILL),
                          backgroundColor: resolved().surfaces.group.background,
                          borderWidth: resolved().geometry.lineWidth,
                          borderColor: resolved().colors.lineSoft,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 5,
                        }}
                      >
                        <Icon
                          name="folder"
                          size={12}
                          color={resolved().surfaces.panel.foregrounds.secondary}
                        />
                        <Text
                          style={{
                            fontSize: FONT_SIZES.small,
                            color: resolved().surfaces.panel.foregrounds.secondary,
                          }}
                        >
                          maka-agent
                        </Text>
                        <Icon
                          name="close"
                          size={11}
                          color={resolved().surfaces.panel.foregrounds.muted}
                        />
                      </Button>
                      <Button
                        emphasis="default"
                        surface="panel"
                        size="sm"
                        onPress={() => {}}
                        style={{
                          minHeight: 24,
                          height: 24,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          borderRadius: resolved().terminal ? 0 : lookRadius(resolved().look, PILL),
                          backgroundColor: resolved().surfaces.group.background,
                          borderWidth: resolved().geometry.lineWidth,
                          borderColor: resolved().colors.lineSoft,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 5,
                        }}
                      >
                        <Text
                          style={{
                            fontSize: FONT_SIZES.small,
                            color: resolved().surfaces.panel.foregrounds.secondary,
                          }}
                        >
                          Include archived
                        </Text>
                        <Icon
                          name="close"
                          size={11}
                          color={resolved().surfaces.panel.foregrounds.muted}
                        />
                      </Button>
                      <Button
                        emphasis="subtle"
                        surface="panel"
                        size="sm"
                        onPress={() => {}}
                        style={{
                          minHeight: 24,
                          height: 24,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          borderRadius: resolved().terminal ? 0 : lookRadius(resolved().look, 6),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Text
                          style={{
                            fontSize: FONT_SIZES.small,
                            color: resolved().surfaces.panel.foregrounds.muted,
                          }}
                        >
                          Clear
                        </Text>
                      </Button>
                    </View>

                    {[
                      {
                        title: 'Migrate Settings domain to @maka-agent/ui',
                        sub: 'maka-agent · 18 messages',
                        time: '2m',
                        imported: true,
                        active: true,
                      },
                      {
                        title: 'Verify WCAG contrast matrix across 36 themes',
                        sub: 'design-system · 9 messages',
                        time: '1h',
                        imported: false,
                        active: false,
                      },
                    ].map((row) => (
                      <Button
                        emphasis="subtle"
                        surface="panel"
                        selected={row.active}
                        onPress={() => {}}
                        style={{
                          paddingHorizontal: 8,
                          paddingVertical: 8,
                          borderRadius: resolved().terminal ? 0 : lookRadius(resolved().look, 8),
                          flexDirection: 'column',
                          alignItems: 'stretch',
                          gap: 3,
                          ...(row.active ? { backgroundColor: resolved().states.selected } : {}),
                        }}
                      >
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            minWidth: 0,
                          }}
                        >
                          <Text
                            style={{
                              flex: 1,
                              minWidth: 0,
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                              fontSize: FONT_SIZES.secondary,
                              fontWeight: row.active ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                              color: resolved().surfaces.panel.foregrounds.text,
                            }}
                          >
                            {row.title}
                          </Text>
                          <If when={row.imported}>
                            <View
                              style={{
                                backgroundColor: resolved().surfaces.inline.background,
                                borderRadius: resolved().terminal
                                  ? 0
                                  : lookRadius(resolved().look, 4),
                                paddingHorizontal: 6,
                                paddingVertical: 1,
                                flexShrink: 0,
                              }}
                            >
                              <Text
                                style={{
                                  fontSize: FONT_SIZES.micro,
                                  color: resolved().surfaces.panel.foregrounds.muted,
                                  fontWeight: FONT_WEIGHTS.medium,
                                }}
                              >
                                Imported
                              </Text>
                            </View>
                          </If>
                        </View>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            minWidth: 0,
                          }}
                        >
                          <Text
                            style={{
                              flex: 1,
                              minWidth: 0,
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                              fontSize: FONT_SIZES.small,
                              color: resolved().surfaces.panel.foregrounds.muted,
                            }}
                          >
                            {row.sub}
                          </Text>
                          <Text
                            style={{
                              fontSize: FONT_SIZES.small,
                              color: resolved().surfaces.panel.foregrounds.muted,
                              flexShrink: 0,
                            }}
                          >
                            {row.time}
                          </Text>
                        </View>
                      </Button>
                    ))}
                  </View>

                  {/* ImportSettings Folder Filter Popover */}
                  <View
                    style={{
                      width: 280,
                      padding: 12,
                      gap: 6,
                      borderRadius: resolved().terminal ? 0 : 12,
                      backgroundColor: resolved().surfaces.floating.background,
                      borderWidth: resolved().geometry.lineWidth,
                      borderColor: resolved().surfaces.floating.border,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolved().surfaces.floating.foregrounds.muted,
                      }}
                    >
                      Project folder (popover rows)
                    </Text>
                    {[
                      { label: 'All folders', active: true },
                      { label: 'maka-agent', active: false },
                      { label: 'design-system', active: false },
                    ].map((folder) => (
                      <Button
                        emphasis="quiet"
                        surface="panel"
                        fullWidth
                        selected={folder.active}
                        onPress={() => {}}
                        style={{
                          minHeight: 30,
                          paddingHorizontal: 8,
                          paddingVertical: 4,
                          width: '100%',
                          justifyContent: 'space-between',
                          backgroundColor: 'transparent',
                        }}
                      >
                        <Text
                          style={{
                            flex: 1,
                            minWidth: 0,
                            fontSize: FONT_SIZES.secondary,
                            color: resolved().surfaces.floating.foregrounds.text,
                          }}
                        >
                          {folder.label}
                        </Text>
                        <If when={folder.active}>
                          <Icon
                            name="check"
                            size={14}
                            color={resolved().surfaces.floating.foregrounds.accentText}
                          />
                        </If>
                      </Button>
                    ))}
                  </View>
                </View>
              </View>
            }
          >
            <View
              style={{
                flex: 1,
                minWidth: 0,
                padding: 18,
                flexDirection: 'row',
                gap: 18,
                alignItems: 'flex-start',
              }}
            >
              {/* Column 1: Core SettingsPage kit + SettingsField + ComposerToolbarSettings */}
              <View style={{ flex: 1, minWidth: 0, gap: 14 }}>
                <SettingsTabs
                  accessibilityLabel="Settings categories"
                  constrained={false}
                  value={activeTab()}
                  items={[
                    { key: 'general', label: 'General', count: 4 },
                    { key: 'models', label: 'Models', count: 2 },
                    { key: 'plugins', label: 'Plugins', count: 7 },
                  ]}
                  onChange={(key) => activeTab.set(key)}
                />

                <SettingsSearch
                  label="Filter settings"
                  value={searchQuery()}
                  change={(v) => searchQuery.set(v)}
                />

                <SettingsSection
                  title="Core Workbench Settings"
                  titleTag="Wave 2 · 0 legacy ui.tsx"
                  note="Restart required for channel changes to take effect."
                  noteWarns
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <SettingsButton
                        label="Refresh settings"
                        icon="refresh"
                        iconOnly
                        tone="quiet"
                        onPress={() => problemRetried.set(problemRetried() + 1)}
                      />
                      <SettingsButton
                        label="Reset defaults"
                        tone="danger"
                        onPress={() => confirmOpen.set(true)}
                      />
                    </View>
                  }
                >
                  <SettingsSwitch
                    label="Automatic updates"
                    description="Download releases in the background."
                    checked={autoUpdates()}
                    onPress={() => autoUpdates.set(!autoUpdates())}
                  />
                  <SettingsSegmented
                    label="Interface density"
                    value={density()}
                    choices={[
                      { value: 'compact', title: 'Compact' },
                      { value: 'balanced', title: 'Balanced' },
                      { value: 'spacious', title: 'Spacious' },
                    ]}
                    change={(v) => density.set(v)}
                  />
                  <SettingsSelect
                    label="Release channel"
                    value={updateChannel()}
                    choices={[
                      { value: 'stable', title: 'Stable', detail: 'Recommended' },
                      { value: 'beta', title: 'Beta', detail: 'Early builds' },
                      { value: 'canary', title: 'Canary', detail: 'Daily' },
                    ]}
                    change={(v) => updateChannel.set(v)}
                  />
                  <SettingsStepper
                    label="Concurrent workers"
                    value={String(maxConcurrency())}
                    decrementLabel="Decrease workers"
                    incrementLabel="Increase workers"
                    decrementDisabled={maxConcurrency() <= 1}
                    incrementDisabled={maxConcurrency() >= 8}
                    onDecrement={() => maxConcurrency.set(Math.max(1, maxConcurrency() - 1))}
                    onIncrement={() => maxConcurrency.set(Math.min(8, maxConcurrency() + 1))}
                  />
                  <SettingsRow
                    label="Active workspace profile"
                    description="Selected clickable row keeps transparent rest fill without grey bar."
                    selected={profileSelected()}
                    leading={<ChoiceIndicator kind="radio" checked={profileSelected()} />}
                    onPress={() => profileSelected.set(!profileSelected())}
                  />
                  <SettingsRow
                    label="Remote relay certificate"
                    description="Verify TLS chain for external relay connections."
                    status="Expiring in 3 days"
                    opens
                    onPress={() => confirmOpen.set(true)}
                  />
                </SettingsSection>

                <SettingsSection title="Validated SettingsField & Recovery">
                  <View style={{ padding: 14, gap: 10 }}>
                    <SettingsField
                      label="Gateway endpoint"
                      value={endpointUrl()}
                      change={(v) => {
                        endpointUrl.set(v);
                        endpointError.set(
                          v.startsWith('https://')
                            ? ''
                            : 'Endpoint requires HTTPS with a valid TLS certificate.',
                        );
                      }}
                      error={endpointError()}
                      hint="Used for remote workspace synchronization."
                    />
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <Button
                        emphasis="quiet"
                        surface="group"
                        selected={highEffortChecked()}
                        accessibilityLabel="Support effort High"
                        onPress={() => highEffortChecked.set(!highEffortChecked())}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 6,
                          minHeight: 28,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          backgroundColor: 'transparent',
                          borderRadius: resolved().terminal ? 0 : 8,
                        }}
                      >
                        <ChoiceIndicator kind="checkbox" checked={highEffortChecked()} />
                        <Text
                          style={{
                            fontSize: 13,
                            color: resolved().surfaces.group.foregrounds.text,
                          }}
                        >
                          Support effort High
                        </Text>
                      </Button>
                    </View>
                    <SettingsProblem
                      surface="group"
                      message="Sync probe timed out after 5s."
                      retry={() => problemRetried.set(problemRetried() + 1)}
                    />
                  </View>
                </SettingsSection>

                <SettingsSection title="Workspace SearchCapture (Plugin UI)">
                  <View style={{ padding: 12, gap: 10 }}>
                    <SearchCapture
                      context={{} as never}
                      sessionId="pr6-demo"
                      through={0}
                      tool={{} as never}
                      userScroll={() => {}}
                      field="result"
                      matches="files"
                      value={{
                        kind: 'completed',
                        value: {
                          files: [
                            'products/maka/workbench/app/SettingsPage.tsx',
                            'products/maka/workbench/app/ModelSettings.tsx',
                            'plugins/application/screenshot/ui.tsx',
                          ],
                          complete: false,
                        },
                      }}
                    />
                    <SearchCapture
                      context={{} as never}
                      sessionId="pr6-demo"
                      through={0}
                      tool={{} as never}
                      userScroll={() => {}}
                      field="result"
                      matches="files"
                      value={{
                        kind: 'failed',
                        message: 'Permission denied reading protected directory.',
                      }}
                    />
                  </View>
                </SettingsSection>
              </View>

              {/* Column 2: ComposerToolbarSettings + QuickNoteCapturePanel (wider for unclipped toolbar layout) */}
              <View style={{ flex: 1.32, minWidth: 0, gap: 14 }}>
                <ComposerToolbarSettings />

                <View
                  style={{
                    borderRadius: 12,
                    borderWidth: resolved().geometry.lineWidth,
                    borderColor: resolved().colors.lineSoft,
                    overflow: 'hidden',
                  }}
                >
                  <QuickNoteCapturePanel
                    host={noteHost}
                    draft={noteDraft}
                    savingAction={noteSaving}
                    folders={() => ['inbox', 'projects/design-system', 'ops/runbooks']}
                    back={() => {}}
                    close={() => {}}
                  />
                </View>
              </View>
            </View>
          </If>

          <If when={confirmOpen()}>
            <SettingsConfirm
              title="Reset settings to defaults?"
              body="This clears custom toolbar layouts and reverts release channel preferences."
              note="Your conversations and saved notes are never affected."
              confirm="Reset settings"
              destructive
              onCancel={() => {
                confirmResult.set('cancelled');
                confirmOpen.set(false);
              }}
              onConfirm={() => {
                confirmResult.set('confirmed');
                confirmOpen.set(false);
              }}
            />
          </If>
        </View>
      </MakaUiProvider>
    </ErrorBoundary>
  );

  const params = (host?.params ?? {}) as Record<string, unknown>;
  if (params.windowed === true) {
    const width = typeof params.width === 'number' && params.width > 0 ? params.width : 1440;
    const height = typeof params.height === 'number' && params.height > 0 ? params.height : 1120;
    return (
      <Window
        id="pr6-main"
        title="PR 6 Wave 2 Visual Verification"
        defaultSize={{ width, height }}
        minSize={{ width: 1100, height: 860 }}
        defaultPosition="center"
      >
        {content}
      </Window>
    );
  }
  return content;
});
