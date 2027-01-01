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
  MakaUiProvider,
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
      seq?: number;
      interactiveOverlay?: boolean;
    } | null;
    const next = data?.mode;
    if (next === 'light' || next === 'dark' || next === 'paper-mixed' || next === 'high-contrast') {
      mode.set(next);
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

          {/* Main Wave 2 verification canvas: real SettingsPage kit & migrated plugin UI */}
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
