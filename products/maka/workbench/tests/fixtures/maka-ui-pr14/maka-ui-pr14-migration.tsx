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
  computed,
  effect,
  ErrorBoundary,
  host,
  mount,
  platform,
  Scroll,
  setColorScheme,
  signal,
  Text,
  View,
  type JSX,
} from 'nsh';
import { Window } from 'nsh/desktop';
import {
  Button,
  createUiThemeAdapter,
  darkBackground,
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  PILL,
  presetLooks,
  resolveFeedbackSurfaceRecipe,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSelectedRowStyle,
  resolveSheetStyle,
  resolveTheme,
  resolveThemeNominalRadius,
  resolveTopHighlightStyle,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type { ModelShareSourceSummary } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

installWorkbenchLocaleCatalog();

import { StatusDot as AutomationStatusDot } from '../../../app/Automations';
import { DiscoveryDialog } from '../../../app/DiscoveryPanel';
import type { Host } from '../../../app/host';
import { CurrentDiff, type CurrentDiffModel } from '../../../app/CurrentDiff';
import { workspacePathFromUtf8 } from '../../../app/currentDiffState';
import {
  ComposerShelf,
  ComposerShelfRow,
  FloatingNoticeCapsule,
  InlineCallout,
  RegionEmptyError,
} from '../../../app/Feedback';
import { Icon, isIconName } from '../../../app/Icon';
import { DictationLivePreview } from '../../../app/InlineDictation';
import { SharedSourceRow } from '../../../app/ModelShareViews';
import { createReviewStore } from '../../../app/reviewState';

type PresetMode = 'light' | 'dark' | 'paper-mixed' | 'high-contrast';

const PAPER_DARK_SIDEBAR_LOOK: Look = {
  ...presetLooks.paper,
  cssVars: {
    ...presetLooks.paper.cssVars,
    light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
  },
};

const PRESETS: Record<
  PresetMode,
  { look: Look | null; scheme: 'light' | 'dark'; highContrast: boolean }
> = {
  light: { look: presetLooks.default, scheme: 'light', highContrast: false },
  dark: { look: presetLooks.default, scheme: 'dark', highContrast: false },
  'paper-mixed': { look: PAPER_DARK_SIDEBAR_LOOK, scheme: 'light', highContrast: false },
  'high-contrast': { look: presetLooks.contrast, scheme: 'light', highContrast: true },
};

function makeRuntime(theme: () => ResolvedTheme): UiToolkit<JSX.Element> {
  const toast: UiToolkit<JSX.Element>['toast'] = {
    show: () => 'toast-1',
    dismiss: () => {},
  };
  return {
    version: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(theme),
    icon: (name, props) => {
      const color = () =>
        props?.color ??
        (props?.tone === 'danger'
          ? theme().colors.danger
          : props?.tone === 'accent'
            ? theme().colors.accentText
            : props?.tone === 'muted'
              ? theme().colors.muted
              : theme().colors.secondary);
      if (isIconName(name)) {
        return (
          <Icon name={name} size={props?.size ?? 14} color={color() ?? ''} filled={props?.filled} />
        );
      }
      return <Text style={{ fontSize: props?.size ?? 14 }}>*</Text>;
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
    },
  };
}

function initialPresetFromParams(): PresetMode {
  const raw = (host.params as Record<string, unknown> | undefined)?.mode;
  if (raw === 'light' || raw === 'dark' || raw === 'paper-mixed' || raw === 'high-contrast') {
    return raw;
  }
  return 'light';
}

const SAMPLE_BEFORE = [
  'export function resolveTopHighlightStyle(theme: ResolvedTheme) {',
  '  if (theme.terminal) return {};',
  '  return { boxShadow: theme.colors.highlight };',
  '}',
].join('\n');

const SAMPLE_AFTER = [
  'export function resolveTopHighlightStyle(theme: ResolvedTheme) {',
  '  if (theme.terminal || theme.highContrast || theme.geometry.elevation !== "lifted") return {};',
  '  return { boxShadow: `inset 0 1px 0 ${theme.colors.highlight}` };',
  '}',
].join('\n');

const SAMPLE_PATCH = [
  'diff --git a/packages/maka-ui/src/components/recipes.ts b/packages/maka-ui/src/components/recipes.ts',
  '--- a/packages/maka-ui/src/components/recipes.ts',
  '+++ b/packages/maka-ui/src/components/recipes.ts',
  '@@ -1,4 +1,4 @@',
  ' export function resolveTopHighlightStyle(theme: ResolvedTheme) {',
  '-  if (theme.terminal) return {};',
  '-  return { boxShadow: theme.colors.highlight };',
  '+  if (theme.terminal || theme.highContrast || theme.geometry.elevation !== "lifted") return {};',
  '+  return { boxShadow: `inset 0 1px 0 ${theme.colors.highlight}` };',
  ' }',
].join('\n');

const AUTOMATION_ITEMS = [
  {
    id: 'auto-ci',
    title: 'Nightly Design System Audit',
    caption: 'Every weekday at 09:00 · 40 themes',
    status: 'active' as const,
  },
  {
    id: 'auto-pr',
    title: 'Release Checklist Digest',
    caption: 'Daily at 18:30 · Ready',
    status: 'paused' as const,
  },
];

const SAMPLE_SOURCE: ModelShareSourceSummary = {
  sourceId: 'src-pr14',
  shareId: 'sh-pr14',
  providerRootId: 'root-studio',
  providerPeerId: 'peer-studio',
  providerName: 'Studio Mac Mini',
  note: 'Shared Claude & Gemini pool',
  state: 'active',
  connectionStatus: 'online',
  needsReconnectTicket: false,
  alsoInSameServer: false,
  tokenLimit: 50_000_000,
  tokensUsed: 14_250_000,
  scopeSummary: {
    modelsMode: 'selected',
    connectionCount: 2,
    modelCount: 4,
    externalMode: 'all',
    externalCount: 0,
  },
  expiresAtMs: Date.now() + 72 * 3_600_000,
  createdAtMs: 1000,
  updatedAtMs: 2000,
};

function Pr14Wave10Harness() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const selectedAuto = signal<string>('auto-ci');
  const capsuleDismissed = signal(false);
  const retryCount = signal(0);
  const shareAction = signal<string>('none');
  const diffModel: CurrentDiffModel = {
    target: {
      sessionId: 'sess-pr14',
      title: 'packages/maka-ui/src/components/recipes.ts',
      path: workspacePathFromUtf8('packages/maka-ui/src/components/recipes.ts'),
      source: { kind: 'working', area: 'unstaged' },
      digest: 'pr14-digest-v1',
    },
    state: () => ({
      kind: 'text',
      patch: SAMPLE_PATCH,
      before: SAMPLE_BEFORE,
      after: SAMPLE_AFTER,
      digest: 'pr14-digest-v1',
    }),
    threads: () => [],
    setThreads: () => {},
    anchor: () => undefined,
    setAnchor: () => {},
    position: { x: 0, y: 0 },
    refresh: async () => {},
    dispose: () => {},
  };

  const reviewStore = createReviewStore();

  const resolvedTheme = computed(() => {
    const preset = PRESETS[mode()];
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: preset.scheme,
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: preset.highContrast,
        reducedMotion: Boolean((host.params as Record<string, unknown> | undefined)?.reducedMotion),
      },
    });
  });

  effect(() => {
    const preset = PRESETS[mode()];
    setColorScheme(preset.scheme);
  });

  if (windowed && typeof host?.on === 'function') {
    host.on<{ seq: number; mode: PresetMode }>('pr14.setMode', (cmd) => {
      if (cmd?.mode && cmd.mode in PRESETS) {
        mode.set(cmd.mode);
      }
      setTimeout(() => {
        try {
          host.post('pr14.rendered', { seq: cmd?.seq ?? 0 });
        } catch {
          // Ignore when host does not subscribe.
        }
      }, 60);
    });
    setTimeout(() => {
      try {
        host.post('pr14.ready', {});
      } catch {
        // Ignore when host does not subscribe.
      }
    }, 60);
  }

  const runtime = makeRuntime(resolvedTheme);

  const themeBadge = () => {
    const t = resolvedTheme();
    return `theme:${mode()}|dark:${t.dark ? 1 : 0}|hc:${t.highContrast ? 1 : 0}|term:${t.terminal ? 1 : 0}`;
  };

  const stateBadge = () =>
    `auto:${selectedAuto()}|retry:${retryCount()}|cap:${capsuleDismissed() ? 0 : 1}|share:${shareAction()}`;

  const styleProbe = () => {
    const t = resolvedTheme();
    const fbChrome = resolveFeedbackSurfaceRecipe(t, 'chrome', 'danger');
    const topHi = resolveTopHighlightStyle(t);
    const panelRow = resolveInteractiveSurfaceTextColors(t, 'panel', { includeSelected: true });
    return [
      `canvas:${t.surfaces.canvas.background}`,
      `sheet:${t.surfaces.sheet.background}`,
      `group:${t.surfaces.group.background}`,
      `fbChromeOpposite:${fbChrome.oppositePolarity ? 1 : 0}`,
      `fbChromeBg:${fbChrome.containerBg}`,
      `fbChromeDark:${darkBackground(fbChrome.containerBg) ? 1 : 0}`,
      `fbChromeHostText:${fbChrome.hostTextColor}`,
      `fbChromeMsg:${fbChrome.messageColor}`,
      `topHighlight:${topHi.boxShadow ? 'inset' : 'none'}`,
      `panelMuted:${panelRow.muted}`,
    ].join('|');
  };

  const dictationState = {
    phase: () => 'recording' as const,
    livePreview: () => ({
      hasText: true,
      stableText: 'Migrate remaining Wave 10 code, quick, and feedback surfaces',
      unstableTail: ' with full contrast isolation.',
    }),
  };

  return (
    <MakaUiProvider runtime={runtime}>
      <View
        testID="pr14-migration-root"
        style={{
          flex: 1,
          minHeight: 0,
          flexDirection: 'row',
          backgroundColor: resolvedTheme().surfaces.canvas.background,
        }}
      >
        {/* Left Sidebar Chrome: exercises opposite-polarity Paper Light #101010 Feedback chrome surfaces */}
        <Surface
          level="canvas"
          style={{
            width: 296,
            padding: 12,
            gap: 12,
            borderRightWidth: resolvedTheme().geometry.lineWidth,
            borderRightColor: resolvedTheme().surfaces.canvas.border,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Icon
              name="diff"
              size={15}
              color={resolvedTheme().surfaces.canvas.foregrounds.accentText}
            />
            <Text
              style={{
                fontSize: FONT_SIZES.body,
                fontWeight: FONT_WEIGHTS.semibold,
                color: resolvedTheme().surfaces.canvas.foregrounds.text,
              }}
            >
              Maka Wave 10
            </Text>
          </View>

          <InlineCallout
            surface="chrome"
            tone="warning"
            message="Sidebar chrome callout stays readable on dark #101010 rail."
            action={{
              label: 'Retry',
              onPress: () => retryCount.set(retryCount() + 1),
            }}
          />

          <View
            style={{
              flex: 1,
              minHeight: 160,
              borderRadius: resolveThemeNominalRadius(resolvedTheme(), 10),
              borderWidth: resolvedTheme().geometry.lineWidth,
              borderColor: resolvedTheme().surfaces.canvas.border,
            }}
          >
            <RegionEmptyError
              surface="chrome"
              tone="danger"
              compact
              title="Sync paused on remote host"
              detail="Reconnect or retry directly inside the dark sidebar chrome."
              retry={() => retryCount.set(retryCount() + 1)}
            />
          </View>

          {/* Compact QuickLauncher frameless popup preview */}
          <View
            style={{
              backgroundColor: resolvedTheme().surfaces.floating.background,
              borderRadius: resolveThemeNominalRadius(resolvedTheme(), 12),
              borderWidth: resolvedTheme().geometry.lineWidth,
              borderColor: resolvedTheme().colors.lineSoft,
              ...resolveTopHighlightStyle(resolvedTheme()),
              overflow: 'hidden',
            }}
          >
            <View style={{ padding: 10, gap: 6 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <Icon name="search" size={13} color={resolvedTheme().colors.muted} />
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(resolvedTheme()),
                    color: resolvedTheme().colors.text,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  Quick Launcher
                </Text>
              </View>
              <DictationLivePreview state={dictationState} compact />
            </View>
            <View
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                backgroundColor:
                  darkBackground(resolvedTheme().surfaces.canvas.background) !==
                  resolvedTheme().dark
                    ? resolvedTheme().surfaces.group.background
                    : resolvedTheme().surfaces.canvas.background,
                borderTopWidth: resolvedTheme().geometry.lineWidth,
                borderTopColor: resolvedTheme().colors.lineSoft,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.small,
                  lineHeight: 16,
                  color: resolvedTheme().colors.secondary,
                }}
              >
                Isolated light footer band
              </Text>
            </View>
          </View>
        </Surface>

        {/* Main Content Panel: Domain A CurrentDiff + Domain B Automations + Domain C Feedback & ModelShare */}
        <Surface
          level="panel"
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 0,
            padding: 16,
            gap: 12,
          }}
        >
          {/* Theme Switcher Header */}
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              flexWrap: 'wrap',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Button
                testID="theme-light"
                size="sm"
                emphasis={mode() === 'light' ? 'primary' : 'default'}
                label="Light"
                onPress={() => mode.set('light')}
              />
              <Button
                testID="theme-dark"
                size="sm"
                emphasis={mode() === 'dark' ? 'primary' : 'default'}
                label="Dark"
                onPress={() => mode.set('dark')}
              />
              <Button
                testID="theme-paper-mixed"
                size="sm"
                emphasis={mode() === 'paper-mixed' ? 'primary' : 'default'}
                label="Paper #101010"
                onPress={() => mode.set('paper-mixed')}
              />
              <Button
                testID="theme-high-contrast"
                size="sm"
                emphasis={mode() === 'high-contrast' ? 'primary' : 'default'}
                label="High Contrast"
                onPress={() => mode.set('high-contrast')}
              />
            </View>

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Text
                testID="pr14-theme-badge"
                style={{ fontSize: FONT_SIZES.caption, color: resolvedTheme().colors.muted }}
              >
                {themeBadge()}
              </Text>
              <Text
                testID="pr14-state-badge"
                style={{ fontSize: FONT_SIZES.caption, color: resolvedTheme().colors.muted }}
              >
                {stateBadge()}
              </Text>
            </View>
          </View>

          <Text
            testID="pr14-style-probe"
            style={{ fontSize: FONT_SIZES.micro, color: resolvedTheme().colors.muted }}
          >
            {styleProbe()}
          </Text>

          <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ gap: 14, paddingBottom: 16 }}>
            {/* Domain A: CurrentDiff production component */}
            <View
              style={{
                height: 250,
                padding: 12,
                ...resolveSheetStyle(resolvedTheme(), { radius: 12 }),
              }}
            >
              <CurrentDiff
                model={diffModel}
                review={{
                  sessionId: 'sess-pr14',
                  store: reviewStore,
                  canPrompt: () => true,
                  deliverPrompt: () => true,
                }}
              />
            </View>

            {/* Domain B: Automations multi-child vertical Button rows + danger action */}
            <View
              style={{
                padding: 12,
                gap: 8,
                ...resolveSheetStyle(resolvedTheme(), { radius: 12 }),
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                }}
              >
                <Text
                  style={{
                    ...resolveReadingTextStyle(resolvedTheme()),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: resolvedTheme().colors.text,
                  }}
                >
                  Automations Queue
                </Text>
                <View style={{ flexDirection: 'row', gap: 6 }}>
                  <Button
                    size="sm"
                    emphasis="default"
                    tone="danger"
                    icon="trash"
                    label="Clear finished"
                    onPress={() => retryCount.set(retryCount() + 1)}
                  />
                  <Button
                    size="sm"
                    emphasis="primary"
                    tone="danger"
                    label="Confirm delete"
                    onPress={() => retryCount.set(retryCount() + 1)}
                  />
                </View>
              </View>

              <View style={{ gap: 4 }}>
                <Each of={AUTOMATION_ITEMS} key={(item) => item.id}>
                  {(item) => {
                    const active = () => selectedAuto() === item().id;
                    const rowText = () =>
                      resolveInteractiveSurfaceTextColors(resolvedTheme(), 'panel', {
                        includeSelected: true,
                      });
                    return (
                      <View
                        style={{
                          borderRadius: resolveThemeNominalRadius(resolvedTheme(), 8),
                          ...(active()
                            ? resolveSelectedRowStyle(resolvedTheme())
                            : { backgroundColor: 'transparent' }),
                        }}
                      >
                        <Button
                          testID={`auto-row-${item().id}`}
                          emphasis={active() ? 'bare' : 'subtle'}
                          surface="panel"
                          accessibilityLabel={item().title}
                          selected={active()}
                          onPress={() => selectedAuto.set(item().id)}
                          style={{
                            minHeight: 0,
                            flexDirection: 'column',
                            alignItems: 'stretch',
                            paddingHorizontal: 10,
                            paddingVertical: 9,
                            borderRadius: resolveThemeNominalRadius(resolvedTheme(), 8),
                            gap: 3,
                          }}
                          focusStyle={resolveFocusRingStyle(resolvedTheme())}
                        >
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 7 }}>
                            <AutomationStatusDot status={item().status} />
                            <Text
                              style={{
                                ...resolveReadingTextStyle(resolvedTheme()),
                                fontWeight: FONT_WEIGHTS.medium,
                                color: rowText().text,
                              }}
                            >
                              {item().title}
                            </Text>
                          </View>
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(resolvedTheme()),
                              color: rowText().muted,
                            }}
                          >
                            {item().caption}
                          </Text>
                        </Button>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </View>

            {/* Domain C: Feedback Capsule + ComposerShelf + ModelShare SharedSourceRow */}
            <View
              style={{
                padding: 12,
                gap: 10,
                ...resolveSheetStyle(resolvedTheme(), { radius: 12 }),
              }}
            >
              <If when={!capsuleDismissed()}>
                <FloatingNoticeCapsule
                  tone="warning"
                  message="Terminal PTY session reconnecting automatically."
                  action={{
                    label: 'Reconnect',
                    onPress: () => retryCount.set(retryCount() + 1),
                  }}
                  onDismiss={() => capsuleDismissed.set(true)}
                />
              </If>

              <ComposerShelf accessibilityLabel="Composer notices">
                <ComposerShelfRow
                  tone="info"
                  message="Local Qwen3-ASR-1.7B dictation model ready."
                  detail="Hold shortcut or click microphone to dictate."
                />
              </ComposerShelf>

              <SharedSourceRow
                source={SAMPLE_SOURCE}
                onUpdateLink={() => shareAction.set('update')}
                onDisconnect={() => shareAction.set('disconnect')}
              />
            </View>
          </Scroll>
        </Surface>
      </View>
    </MakaUiProvider>
  );
}

function DiscoveryWatchDisconnectHarness() {
  const theme = computed(() =>
    resolveTheme({
      look: presetLooks.default,
      environment: { systemColorScheme: 'light', os: platform.os, idiom: platform.idiom },
    }),
  );
  const runtime = makeRuntime(theme);
  const watchCount = signal(0);
  const controlLog = signal<string[]>([]);
  let currentRevision = 1;
  let currentStatus: 'active' | 'paused' = 'active';
  let liveStreamNotify: (() => void) | null = null;

  let deleted = false;
  const buildSummary = () => ({
    id: 'plan-1',
    revision: currentRevision,
    title: 'Nightly Discovery',
    sessionId: 'sess-disc',
    workspacePath: '/workspace',
    schedule: { kind: 'interval', everySeconds: 1800, cadence: 'fixed' },
    timezone: 'UTC',
    startsNewSession: true,
    script: false,
    approved: true,
    status: currentStatus,
    backgroundFollowup: false,
    nextFireAt: null,
    lastFireAt: null,
    lastOutcome: null,
    fireCount: 0,
    createdAt: 1000,
    updatedAt: 1000,
    pendingFire: null,
    lastError: null,
  });

  const buildDetail = () => ({
    revision: currentRevision,
    timezone: 'UTC',
    misfire: 'skip',
    approved: true,
    pendingFire: null,
    task: {
      id: 'plan-1',
      title: 'Nightly Discovery',
      intent: { kind: 'text', body: 'Scan build regressions' },
      schedule: { kind: 'interval', everySeconds: 1800, startAt: 1000, cadence: 'fixed' },
      effect: {
        kind: 'discovery',
        target: {
          sessionId: 'sess-disc',
          workspace: '/workspace',
          permissions: { access: 'workspace' },
          boundaryRevision: 1,
          binding: null,
        },
        model: { connectionId: 'conn-1', modelId: 'claude-sonnet' },
        thinkingLevel: null,
        workerTools: 'read_only',
      },
      status: currentStatus,
      nextFireAt: null,
      lastFireAt: null,
      fireCount: 0,
      createdBy: { kind: 'user' },
      createdAt: 1000,
      updatedAt: 1000,
      runs: [],
      lastError: null,
    },
  });

  const buildPage = () => ({
    kind: 'page',
    revision: currentRevision,
    tasks: deleted ? [] : [buildSummary()],
    nextCursor: null,
    counts: {
      active: !deleted && currentStatus === 'active' ? 1 : 0,
      paused: !deleted && currentStatus === 'paused' ? 1 : 0,
      finished: 0,
      clearableFinished: 0,
      total: deleted ? 0 : 1,
    },
  });

  const stubHost = {
    rootId: 'local',
    subscribe: async (_domain: string, method: string) => {
      if (method !== 'watchSchedules') {
        return { next: async () => null, close: async () => {} };
      }
      const attempt = watchCount() + 1;
      watchCount.set(attempt);
      let step = 0;
      let closed = false;
      return {
        next: async () => {
          if (closed) return null;
          if (attempt === 1) {
            // First stream delivers initial revision 1 and immediately disconnects on next poll.
            if (step === 0) {
              step = 1;
              return buildPage();
            }
            return null;
          }
          // Restarted watch stream delivers current revision immediately and waits for future updates.
          if (step === 0) {
            step = 1;
            return buildPage();
          }
          await new Promise<void>((resolve) => {
            liveStreamNotify = resolve;
          });
          if (closed) return null;
          return buildPage();
        },
        close: async () => {
          closed = true;
          liveStreamNotify?.();
        },
      };
    },
    query: async (_domain: string, method: string, input?: Record<string, unknown>) => {
      if (method === 'schedules' && input?.kind === 'get') {
        return { kind: 'task', detail: deleted ? null : buildDetail() };
      }
      if (method === 'schedules' && input?.kind === 'preview_discovery') {
        return { kind: 'discovery_tools', names: [], groups: {}, approvedNames: [] };
      }
      if (method === 'schedules') {
        return buildPage();
      }
      if (method === 'model') {
        return {
          kind: 'ready',
          choice: {
            label: 'Claude Sonnet',
            providerId: 'anthropic',
            sourceName: 'Direct',
            selection: { connectionId: 'conn-1', modelId: 'claude-sonnet' },
            thinkingLevels: [],
          },
        };
      }
      return {};
    },
    control: async (_kind: string, input?: Record<string, unknown>) => {
      const action = String(input?.kind ?? '');
      controlLog.set([...controlLog(), action]);
      if (action === 'pause') {
        currentStatus = 'paused';
        currentRevision += 1;
      } else if (action === 'resume') {
        currentStatus = 'active';
        currentRevision += 1;
      } else if (action === 'delete') {
        deleted = true;
        currentRevision += 1;
      }
      liveStreamNotify?.();
      liveStreamNotify = null;
      return {
        operationId: 'op-' + currentRevision,
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: { kind: 'success', value: { kind: 'ok' } },
            },
          },
        },
      };
    },
  } as unknown as Host;

  return (
    <MakaUiProvider runtime={runtime}>
      <View
        testID="discovery-watch-root"
        style={{
          flex: 1,
          minHeight: 0,
          padding: 12,
          gap: 8,
          backgroundColor: theme().surfaces.panel.background,
        }}
      >
        <Text testID="discovery-watch-probe">
          {`watches:${watchCount()}|controls:${controlLog().join(',') || 'none'}`}
        </Text>
        <DiscoveryDialog
          host={stubHost}
          sessionId="sess-disc"
          openWorker={() => {}}
          chooseModel={() => {}}
          close={() => {}}
          attach={() => {}}
          header={(action) => <View style={{ flexDirection: 'row' }}>{action}</View>}
          workspace
        />
      </View>
    </MakaUiProvider>
  );
}

const params = (host.params as Record<string, unknown> | undefined) ?? {};
const windowed = Boolean(params.windowed);
const scenario = params.scenario;

mount(() => (
  <ErrorBoundary
    fallback={(reason) => (
      <View style={{ padding: 16 }}>
        <Text>{String(reason)}</Text>
      </View>
    )}
  >
    <If
      when={scenario === 'discovery-watch'}
      else={
        <If when={windowed} else={<Pr14Wave10Harness />}>
          <Window
            id="main"
            title="Maka Wave 10 Migration Harness"
            defaultSize={{ width: 1360, height: 900 }}
            defaultPosition="center"
          >
            <Pr14Wave10Harness />
          </Window>
        </If>
      }
    >
      <DiscoveryWatchDisconnectHarness />
    </If>
  </ErrorBoundary>
));
