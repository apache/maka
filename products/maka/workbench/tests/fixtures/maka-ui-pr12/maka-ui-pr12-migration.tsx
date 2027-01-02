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
  presetLooks,
  resolveFloatingElevation,
  resolveInputBorderRadius,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSidebarSelectedRowStyle,
  resolveTheme,
  sidebarSelectedUsesSheet,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type { AgentScheduledSummary } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

installWorkbenchLocaleCatalog();

import { BakaChoiceCard } from '../../../app/BakaChoiceCard';
import type { BakaChoicePromptLike } from '../../../app/bakaChoicesCore';
import { BakaRestart } from '../../../app/BakaRestart';
import { BakaMemberStrip, BakaTaskActions } from '../../../app/BakaTaskHeader';
import { defaultBakaAppearance } from '../../../app/bakaAppearance';
import type { BakaWorkbench, WorkItem } from '../../../app/bakaWorkbench';
import { ComputerSwitcher } from '../../../app/ComputerFilterPopover';
import { SidebarNavRow, WslActivationPanel } from '../../../app/ComputerModals';
import { HostProvider, type Host } from '../../../app/host';
import { Icon, isIconName } from '../../../app/Icon';
import { HeroMark, QuickFooter, QuickRow, QuickSectionTitle } from '../../../app/QuickBar';
import { RoomHomeLabel } from '../../../app/RoomAgentLabels';
import { RoomAvatar } from '../../../app/RoomAvatar';
import { RoomInviteCard } from '../../../app/RoomInviteCard';
import { RoomScheduledPanel } from '../../../app/RoomSchedules';
import type { RootInfo, WslEnvironmentInfo } from '../../../app/scopedRoots';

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
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(theme),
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

const SAMPLE_ROOTS: readonly RootInfo[] = [
  {
    rootId: 'local',
    name: 'MacBook Pro',
    kind: 'local',
    connected: true,
    connecting: false,
    endpoints: ['agent'],
    mirrored: false,
    updateSupported: false,
    hostFs: 'posix',
  },
  {
    rootId: 'remote-dev',
    name: 'Linux Build Box',
    kind: 'remote',
    connected: true,
    connecting: false,
    endpoints: ['agent'],
    mirrored: false,
    updateSupported: false,
    hostFs: 'posix',
    state: 'direct',
    rttMs: 14,
  },
  {
    rootId: 'remote-reconnecting',
    name: 'Studio Mac',
    kind: 'remote',
    connected: false,
    connecting: true,
    endpoints: ['agent'],
    mirrored: true,
    updateSupported: false,
    hostFs: 'posix',
    state: 'reconnecting',
  },
  {
    rootId: 'remote-no-route',
    name: 'Windows PC',
    kind: 'remote',
    connected: false,
    connecting: false,
    endpoints: ['agent'],
    mirrored: true,
    updateSupported: false,
    hostFs: 'posix',
    state: 'offline',
    serverConnectFailure: 'noNativeRoute',
  },
  {
    rootId: 'remote-unreachable',
    name: 'Office Workstation',
    kind: 'remote',
    connected: false,
    connecting: false,
    endpoints: ['agent'],
    mirrored: true,
    updateSupported: false,
    hostFs: 'posix',
    state: 'offline',
    serverConnectFailure: 'timedOut',
  },
  {
    rootId: 'remote-denied',
    name: 'Locked Host',
    kind: 'remote',
    connected: false,
    connecting: false,
    endpoints: ['agent'],
    mirrored: true,
    updateSupported: false,
    hostFs: 'posix',
    state: 'offline',
    serverConnectFailure: 'accessDenied',
  },
  {
    rootId: 'remote-offline',
    name: 'Sleeping Laptop',
    kind: 'remote',
    connected: false,
    connecting: false,
    endpoints: ['agent'],
    mirrored: true,
    updateSupported: false,
    hostFs: 'posix',
    state: 'offline',
  },
];

const SAMPLE_WSL: readonly WslEnvironmentInfo[] = [];

const SAMPLE_TASKS: readonly AgentScheduledSummary[] = [
  {
    id: 'sched-1',
    sessionId: 'room-1',
    title: 'Morning design triage digest',
    status: 'active',
    revision: 1,
    schedule: { kind: 'interval', everySeconds: 3600 },
    timezone: 'UTC',
    room: true,
    pendingFire: false,
    nextFireAt: Date.now() + 3_600_000,
    updatedAt: Date.now() - 60_000,
  } as AgentScheduledSummary,
];

function Pr12MigrationApp() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const navTab = signal<'conversations' | 'rooms' | 'automations'>('conversations');
  const activeRootId = signal<string | null>('local');
  const selectedMember = signal('worker-1');
  const taskMode = signal<'delegated' | 'direct'>('delegated');
  const choiceConfirmed = signal(0);
  const choicePrompt = signal<BakaChoicePromptLike>({
    id: 'ch-12',
    prompt: 'Select release rollout lane for Wave 8',
    mode: 'single',
    allowOther: true,
    options: [
      {
        id: 'opt-canary',
        label: 'Canary desktop channel',
        description: 'Ship to internal macOS and Linux testers first',
      },
      {
        id: 'opt-stable',
        label: 'Stable release channel',
        description: 'Promote directly after AppKit visual review',
      },
    ],
    resolution: null,
  });
  const selectedQuick = signal<'q1' | 'q2'>('q1');
  const quickRan = signal(0);
  const restartCount = signal(0);
  const scheduleNewCount = signal(0);
  const wslRetryCount = signal(0);

  const theme = computed(() => {
    const preset = PRESETS[mode()];
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: preset.scheme,
        os: platform.os === 'windows' || platform.os === 'linux' ? platform.os : 'macos',
        idiom:
          platform.idiom === 'terminal' || platform.idiom === 'phone' || platform.idiom === 'pad'
            ? platform.idiom
            : 'desktop',
      },
      accessibility: {
        highContrast: preset.highContrast,
        reducedMotion: true,
      },
    });
  });

  effect(() => {
    if (platform.idiom !== 'terminal') {
      setColorScheme(PRESETS[mode()].scheme);
    }
  });

  const runtime = makeRuntime(theme);

  const fakeHost = {
    rootId: 'local',
    query: async () => ({ kind: 'empty' }),
    control: async () => ({ reply: { ok: true, value: { kind: 'ok' } } }),
    assetUri: () => '',
  } as unknown as Host;

  const workItem = computed<WorkItem>(
    () =>
      ({
        key: 'work-1',
        title: 'Design System Wave 8',
        bucket: 'active',
        mode: taskMode(),
        updatedAt: Date.now(),
        members: [
          {
            rootId: 'local',
            sessionId: 'worker-1',
            title: 'UI Reviewer',
            working: true,
            waiting: false,
            failed: false,
            archived: false,
          },
          {
            rootId: 'remote-dev',
            sessionId: 'worker-2',
            title: 'Rust Verifier',
            working: false,
            waiting: true,
            failed: false,
            archived: false,
          },
        ],
      }) as unknown as WorkItem,
  );

  const fakeWork = {
    enabled: () => true,
    managerRootId: () => 'local',
    online: () => true,
    computerName: (rootId: string) => (rootId === 'local' ? 'MacBook Pro' : 'Linux Build Box'),
    computers: () => SAMPLE_ROOTS,
    appearance: () => defaultBakaAppearance,
    selected: () => ({
      rootId: selectedMember() === 'worker-1' ? 'local' : 'remote-dev',
      sessionId: selectedMember(),
    }),
    setMode: (_item: WorkItem, next: 'delegated' | 'direct') => {
      taskMode.set(next);
    },
    openMember: (ref: { sessionId: string }) => {
      selectedMember.set(ref.sessionId);
    },
  } as unknown as BakaWorkbench;

  const styleProbe = () => {
    const t = theme();
    const sbSel = resolveSidebarSelectedRowStyle(t);
    const usesSheet = sidebarSelectedUsesSheet(t);
    const canvasBg = t.surfaces.canvas.background;
    const selBg = usesSheet
      ? t.surfaces.sheet.background
      : resolveOpaqueLayer(sbSel.backgroundColor, canvasBg);
    const unselFg = resolveReadableToneAcross(
      t.terminal ? t.surfaces.canvas.foregrounds.text : t.surfaces.canvas.foregrounds.secondary,
      [
        canvasBg,
        resolveOpaqueLayer(t.surfaces.canvas.states.hover, canvasBg),
        resolveOpaqueLayer(t.surfaces.canvas.states.press, canvasBg),
      ],
      { dark: darkBackground(canvasBg), highContrast: t.highContrast },
    );
    const selStates = usesSheet
      ? [
          t.surfaces.sheet.background,
          resolveOpaqueLayer(t.surfaces.sheet.states.hover, t.surfaces.sheet.background),
          resolveOpaqueLayer(t.surfaces.sheet.states.press, t.surfaces.sheet.background),
        ]
      : [
          selBg,
          resolveOpaqueLayer(t.surfaces.canvas.states.selected, canvasBg),
          resolveOpaqueLayer(t.surfaces.canvas.states.press, canvasBg),
        ];
    const selFg = resolveReadableToneAcross(
      usesSheet ? t.surfaces.sheet.foregrounds.text : t.surfaces.canvas.foregrounds.text,
      selStates,
      { dark: darkBackground(selStates[0]!), highContrast: t.highContrast },
    );
    return [
      `canvas:${canvasBg}`,
      `sheet:${t.surfaces.sheet.background}`,
      `group:${t.surfaces.group.background}`,
      `sbSelBg:${sbSel.backgroundColor}`,
      `usesSheet:${usesSheet ? 1 : 0}`,
      `selNavFg:${selFg}`,
      `unselNavFg:${unselFg}`,
      `floatShadow:${resolveFloatingElevation(t) ? 'yes' : 'none'}`,
      `inputRadius:${resolveInputBorderRadius(t)}`,
    ].join('|');
  };

  const stateProbe = () =>
    `nav:${navTab()}|mode:${taskMode()}|mem:${selectedMember()}|ch:${choiceConfirmed()}|q:${selectedQuick()}|qran:${quickRan()}|rst:${restartCount()}|snew:${scheduleNewCount()}|wsl:${wslRetryCount()}`;

  return (
    <ErrorBoundary fallback={(err) => <Text testID="pr12-error">{String(err)}</Text>}>
      <HostProvider value={fakeHost}>
        <MakaUiProvider runtime={runtime}>
          <View
            testID="pr12-migration-root"
            style={{
              flex: 1,
              flexDirection: 'row',
              backgroundColor: theme().surfaces.panel.background,
            }}
          >
            {/* Left Sidebar (surfaces.canvas) */}
            <View
              testID="pr12-sidebar"
              style={{
                width: 248,
                flexShrink: 0,
                backgroundColor: theme().surfaces.canvas.background,
                borderRightWidth: theme().geometry.lineWidth,
                borderRightColor: theme().colors.lineSoft,
                padding: 12,
                gap: 8,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <HeroMark size={20} />
                <Text
                  style={{
                    fontSize: FONT_SIZES.body,
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: theme().surfaces.canvas.foregrounds.text,
                  }}
                >
                  Maka DS Wave 8
                </Text>
              </View>
              <ComputerSwitcher
                sidebar
                testID="pr12-computer-switcher"
                title="Computers"
                roots={() => SAMPLE_ROOTS}
                wslEnvs={() => SAMPLE_WSL}
                activeRootId={activeRootId}
                activatingDistro={() => null}
                onSelectRoot={(id) => activeRootId.set(id)}
                onActivateWsl={() => {}}
              />
              <View testID="pr12-sidebar-nav" style={{ gap: 2 }}>
                <SidebarNavRow
                  icon="conversation"
                  label="Conversations"
                  selected={navTab() === 'conversations'}
                  onPress={() => navTab.set('conversations')}
                />
                <SidebarNavRow
                  icon="rooms"
                  label="Rooms"
                  selected={navTab() === 'rooms'}
                  onPress={() => navTab.set('rooms')}
                />
                <SidebarNavRow
                  icon="activity"
                  label="Automations"
                  selected={navTab() === 'automations'}
                  onPress={() => navTab.set('automations')}
                />
              </View>
              <View
                style={{
                  marginTop: 'auto',
                  paddingTop: 8,
                  borderTopWidth: theme().geometry.lineWidth,
                  borderTopColor: theme().colors.lineSoft,
                  gap: 6,
                }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: theme().surfaces.canvas.foregrounds.muted,
                  }}
                >
                  Theme presets
                </Text>
                <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                  <Button
                    testID="theme-light"
                    size="sm"
                    surface="canvas"
                    emphasis={mode() === 'light' ? 'primary' : 'subtle'}
                    label="Light"
                    onPress={() => mode.set('light')}
                  />
                  <Button
                    testID="theme-dark"
                    size="sm"
                    surface="canvas"
                    emphasis={mode() === 'dark' ? 'primary' : 'subtle'}
                    label="Dark"
                    onPress={() => mode.set('dark')}
                  />
                  <Button
                    testID="theme-paper-mixed"
                    size="sm"
                    surface="canvas"
                    emphasis={mode() === 'paper-mixed' ? 'primary' : 'subtle'}
                    label="Paper #101010"
                    onPress={() => mode.set('paper-mixed')}
                  />
                  <Button
                    testID="theme-high-contrast"
                    size="sm"
                    surface="canvas"
                    emphasis={mode() === 'high-contrast' ? 'primary' : 'subtle'}
                    label="HC"
                    onPress={() => mode.set('high-contrast')}
                  />
                </View>
              </View>
            </View>

            {/* Main Panel (surfaces.panel) */}
            <Scroll style={{ flex: 1, minWidth: 0 }} contentStyle={{ padding: 16, gap: 14 }}>
              {/* Status & style probes */}
              <View
                style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, alignItems: 'center' }}
              >
                <Text
                  testID="pr12-theme-probe"
                  style={{ fontSize: FONT_SIZES.caption, color: theme().colors.muted }}
                >
                  {`theme:${mode()}|dark:${theme().dark ? 1 : 0}|hc:${theme().highContrast ? 1 : 0}|term:${theme().terminal ? 1 : 0}`}
                </Text>
                <Text
                  testID="pr12-state-probe"
                  style={{ fontSize: FONT_SIZES.caption, color: theme().colors.muted }}
                >
                  {stateProbe()}
                </Text>
                <Text
                  testID="pr12-style-probe"
                  style={{ fontSize: FONT_SIZES.caption, color: theme().colors.muted }}
                >
                  {styleProbe()}
                </Text>
              </View>

              {/* Domain 1: Baka Task Header, Member Strip, Restart & Choice Card */}
              <Surface level="sheet" radius={12} bordered style={{ padding: 12, gap: 10 }}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                  }}
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <RoomAvatar id="baka-lead" name="Baka Lead" size={26} />
                    <Text
                      style={{
                        fontSize: FONT_SIZES.body,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: theme().colors.text,
                      }}
                    >
                      Baka Companion & Choices
                    </Text>
                    <RoomHomeLabel title={() => 'Design Review'} />
                  </View>
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <BakaTaskActions work={fakeWork} item={workItem} />
                    <BakaRestart
                      restart={async () => {
                        restartCount.set(restartCount() + 1);
                      }}
                    />
                  </View>
                </View>
                <BakaMemberStrip work={fakeWork} item={workItem} />
                <View testID="pr12-choice-card-wrap">
                  <BakaChoiceCard
                    sessionId="s-wave8"
                    sequence={1}
                    choices={choicePrompt}
                    onSubmit={async (input) => {
                      choiceConfirmed.set(choiceConfirmed() + 1);
                      const picked = choicePrompt().options.filter((o) =>
                        input.selectedOptionIds.includes(o.id),
                      );
                      choicePrompt.set({
                        ...choicePrompt(),
                        resolution: {
                          kind: 'answered',
                          selectedOptionIds: input.selectedOptionIds,
                          selectedLabels: picked.map((o) => o.label),
                          note: input.note,
                          resolvedAt: Date.now(),
                        },
                      });
                      return { ok: true };
                    }}
                  />
                </View>
              </Surface>

              {/* Two-column lower section: Room Surfaces + Quick Launcher Preview */}
              <View style={{ flexDirection: 'row', gap: 14, alignItems: 'flex-start' }}>
                {/* Domain 3: Room Invite Card + Scheduled Messages Panel */}
                <Surface
                  level="sheet"
                  radius={12}
                  bordered
                  style={{ flex: 1, minWidth: 0, padding: 12, gap: 12 }}
                >
                  <View testID="pr12-invite-card-wrap">
                    <RoomInviteCard uri="maka://room-invite/v1?payload=wave8preview" />
                  </View>
                  <View testID="pr12-schedules-wrap">
                    <RoomScheduledPanel
                      host={fakeHost}
                      tasks={() => SAMPLE_TASKS}
                      loading={() => false}
                      error={() => ''}
                      onRetry={() => {}}
                      onNew={() => scheduleNewCount.set(scheduleNewCount() + 1)}
                      onEdit={() => {}}
                    />
                  </View>
                </Surface>

                {/* Domain 4 & 2: QuickBar Preview + WSL Activation Error */}
                <View style={{ flex: 1, minWidth: 0, gap: 12 }}>
                  <View
                    testID="pr12-quick-card"
                    style={{
                      borderRadius: 12,
                      overflow: 'hidden',
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                      backgroundColor: theme().surfaces.floating.background,
                    }}
                  >
                    <View style={{ padding: 8, gap: 2 }}>
                      <QuickSectionTitle title="Quick Actions" />
                      <QuickRow
                        label="Open Design System Checklist"
                        title="Design System Checklist"
                        detail="Wave 8 migration verification"
                        tag="DS"
                        keycap="⌘1"
                        icon="maka"
                        pinned
                        unread
                        selected={selectedQuick() === 'q1'}
                        onPress={() => selectedQuick.set('q1')}
                      />
                      <QuickRow
                        label="Switch Workspace Branch"
                        title="Switch Workspace Branch"
                        pluginName="Git"
                        detail="feat/maka-ds-pr12-migration-wave8"
                        keycap="⌘2"
                        icon="folder"
                        unread={false}
                        selected={selectedQuick() === 'q2'}
                        onPress={() => selectedQuick.set('q2')}
                      />
                    </View>
                    <QuickFooter
                      title="Quick Launcher"
                      action="Run command"
                      onAction={() => quickRan.set(quickRan() + 1)}
                    />
                  </View>
                  <Surface level="sheet" radius={12} bordered style={{ minHeight: 160 }}>
                    <WslActivationPanel
                      distro="Ubuntu-24.04"
                      environment={() => undefined}
                      error={() => 'WSL bridge timed out waiting for socket'}
                      retry={() => wslRetryCount.set(wslRetryCount() + 1)}
                      backToWindows={() => {}}
                    />
                  </Surface>
                </View>
              </View>
            </Scroll>
          </View>
        </MakaUiProvider>
      </HostProvider>
    </ErrorBoundary>
  );
}

mount(() =>
  platform.idiom === 'terminal' ? (
    <Pr12MigrationApp />
  ) : (
    <Window
      id="pr12-migration"
      title="Maka DS PR 12 (Wave 8)"
      defaultSize={{ width: 1360, height: 900 }}
      defaultPosition="center"
    >
      <Pr12MigrationApp />
    </Window>
  ),
);
