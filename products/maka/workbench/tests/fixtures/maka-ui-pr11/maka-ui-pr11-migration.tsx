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
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  presetLooks,
  resolveFloatingElevation,
  resolveSidebarSelectedRowStyle,
  resolveTheme,
  sidebarSelectedUsesSheet,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  AgentSession,
  AgentWorkspaceAccess,
} from '../../../../../../packages/plugin-sdk/src/index.js';
import type {
  ComposerSession,
  PendingComposerPermissions,
} from '../../../../../../packages/plugin-sdk/src/composer-view.js';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

installWorkbenchLocaleCatalog();

import { BakaNavigationProvider } from '../../../app/bakaNavigation';
import { BakaHandoffCard, BakaNote } from '../../../app/BakaReply';
import { BakaSidebarAvatar } from '../../../app/BakaSidebarAvatar';
import { BakaTaskBoard, createSidebarWorkSection } from '../../../app/BakaTaskBoard';
import { BakaWorkerPills } from '../../../app/BakaWorkerPills';
import type { BakaWorkerPillItem } from '../../../app/bakaWorkerPillsCore';
import { defaultBakaAppearance } from '../../../app/bakaAppearance';
import type { BakaWorkbench, WorkItem } from '../../../app/bakaWorkbench';
import type { WorkBucket } from '../../../app/bakaWorkbenchCore';
import { CollapsedBakaNeedsYou } from '../../../app/CollapsedBakaNeedsYou';
import { BakaChoiceViewportStrip } from '../../../app/ComposerDetails';
import { ContextGauge } from '../../../app/ContextGauge';
import { HostProvider, type Host } from '../../../app/host';
import { Icon, isIconName } from '../../../app/Icon';
import { RoleSelect } from '../../../app/RoleSelect';
import type { RoleSummary } from '../../../app/roleSettingsState';
import { SessionFamilyTrigger } from '../../../app/SessionFamily';
import { SessionPermissionsSelect } from '../../../app/SessionPermissionsSelect';
import { SessionTree } from '../../../app/SessionTree';
import { SidebarStatusMark } from '../../../app/SidebarStatusMark';
import { StageFloatingComposer } from '../../../app/StageFloatingComposer';
import { StageLaunchpad } from '../../../app/StageLaunchpad';
import { WorktreePicker } from '../../../app/WorktreePicker';
import type { GitWorktreeEntry, ReviewStore } from '../../../app/reviewState';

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

const SAMPLE_WORKTREES: readonly GitWorktreeEntry[] = [
  {
    name: 'maka-ds-pr11-wave7',
    path: '/Users/dev/maka-ds-pr11-wave7',
    branch: 'feat/maka-ds-pr11-migration-wave7',
    isCurrent: true,
    isMain: false,
  },
  {
    name: 'maka-main',
    path: '/Users/dev/maka-main',
    branch: 'main',
    isCurrent: false,
    isMain: true,
  },
  {
    name: 'maka-voice-cascade',
    path: '/Users/dev/maka-voice-cascade',
    branch: 'feat/voice-cascade',
    isCurrent: false,
    isMain: false,
  },
];

const SAMPLE_WORKER_PILLS: readonly BakaWorkerPillItem[] = [
  {
    id: 'w-1',
    title: 'Audit WCAG 40-theme matrix',
    shortLabel: 'WCAG audit',
    detailTitle: 'Audit WCAG 40-theme contrast matrix',
    state: 'waiting',
    statusDetail: 'Awaiting contrast sign-off',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w1', kind: 'agent' },
  },
  {
    id: 'w-2',
    title: 'Compile workbench_ui tests',
    shortLabel: 'QuickJS tests',
    detailTitle: 'Compile workbench_ui QuickJS suite',
    state: 'working',
    statusDetail: 'Running cargo test',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w2', kind: 'agent' },
  },
  {
    id: 'w-3',
    title: 'Verify ratchet allowlist',
    shortLabel: 'Ratchet check',
    detailTitle: 'Verify ui-button-imports ratchet',
    state: 'failed',
    statusDetail: 'Found stale entry',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w3', kind: 'agent' },
  },
  {
    id: 'w-4',
    title: 'Capture 2x AppKit screenshots',
    shortLabel: '2x screenshots',
    detailTitle: 'Capture 2x Retina native AppKit renders',
    state: 'working',
    statusDetail: 'Rendering light & dark',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w4', kind: 'agent' },
  },
  {
    id: 'w-5',
    title: 'Prepare Wave 7 review notes',
    shortLabel: 'Review notes',
    detailTitle: 'Summarize Wave 7 changes for review',
    state: 'waiting',
    statusDetail: 'Ready to inspect',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w5', kind: 'agent' },
  },
  {
    id: 'w-6',
    title: 'Check terminal retheme hooks',
    shortLabel: 'Terminal check',
    detailTitle: 'Verify terminal live retheme hooks',
    state: 'working',
    statusDetail: 'Checking reactive getters',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w6', kind: 'agent' },
  },
  {
    id: 'w-7',
    title: 'Run CI gates and oracle check',
    shortLabel: 'CI gates',
    detailTitle: 'Run full CI verification gates',
    state: 'waiting',
    statusDetail: 'Queued after screenshots',
    canOpen: true,
    target: { rootId: 'local', sessionId: 'sess-w7', kind: 'agent' },
  },
];

const SAMPLE_ROLES: readonly RoleSummary[] = [
  {
    slug: 'design-reviewer',
    name: 'Design Reviewer',
    scope: 'project',
    location: '/workspace/.maka/roles/design-reviewer.md',
    description: 'Audits WCAG contrast, dark sidebar polarity, and terminal degradation.',
    availability: { kind: 'available' },
    permissions: 'read_only',
    workspace: 'same',
    skills: ['maka-design'],
  },
  {
    slug: 'ui-migrator',
    name: 'UI Migrator',
    scope: 'personal',
    location: '/home/.maka/roles/ui-migrator.md',
    description: 'Migrates legacy workbench modules onto @maka-agent/ui primitives.',
    availability: { kind: 'available' },
    permissions: 'workspace_write',
    workspace: 'worktree',
    skills: ['maka-design', 'workbench-qa'],
  },
];

const SAMPLE_WORK_ITEMS: readonly WorkItem[] = [
  {
    id: 'task-1',
    title: 'Approve Paper Light dark sidebar check',
    bucket: 'needs_you',
    mode: 'delegated',
    mutedNeedsYou: false,
    openChoices: [],
    updatedAt: '2027-01-01T00:10:00Z',
    members: [
      {
        rootId: 'local',
        sessionId: 'sess-task-1',
        kind: 'agent',
        archived: false,
        waiting: true,
        failed: false,
        preview: 'Waiting for visual verification',
      },
    ],
  } as unknown as WorkItem,
  {
    id: 'task-2',
    title: 'Migrate Stage & Session controls',
    bucket: 'in_progress',
    mode: 'delegated',
    mutedNeedsYou: false,
    openChoices: [],
    updatedAt: '2027-01-01T00:08:00Z',
    members: [
      {
        rootId: 'local',
        sessionId: 'sess-task-2',
        kind: 'agent',
        archived: false,
        waiting: false,
        failed: false,
        preview: 'All 25 Wave 7 files migrated',
      },
    ],
  } as unknown as WorkItem,
  {
    id: 'task-3',
    title: 'Verify 40-theme WCAG matrix',
    bucket: 'done',
    mode: 'direct',
    mutedNeedsYou: false,
    openChoices: [],
    updatedAt: '2027-01-01T00:05:00Z',
    members: [
      {
        rootId: 'local',
        sessionId: 'sess-task-3',
        kind: 'agent',
        archived: false,
        waiting: false,
        failed: false,
        preview: '0 contrast violations',
      },
    ],
  } as unknown as WorkItem,
];

function Pr11Wave7Workbench() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const isTerminal = platform.idiom === 'terminal';

  const resolvedTheme = computed<ResolvedTheme>(() => {
    const preset = PRESETS[mode()];
    const base = resolveTheme({
      look: preset.look,
      environment: {
        os: 'macos',
        idiom: isTerminal ? 'terminal' : 'desktop',
        systemColorScheme: preset.scheme,
        colorSchemePreference: preset.scheme,
      },
      accessibility: {
        highContrast: preset.highContrast,
        reducedMotion: false,
      },
    });
    if (isTerminal && mode() === 'paper-mixed') {
      const paperAccent = '#d97757';
      return {
        ...base,
        colors: {
          ...base.colors,
          accent: paperAccent,
          accentText: paperAccent,
          warning: '#e0a040',
        },
      };
    }
    return base;
  });

  effect(() => {
    if (!isTerminal) {
      setColorScheme(PRESETS[mode()].scheme);
    }
  });

  const runtime = makeRuntime(resolvedTheme);

  const selectedWorkId = signal('sess-task-1');
  const collapsedBuckets = signal<ReadonlySet<WorkBucket>>(new Set());
  const sidebarOpenBuckets = signal<ReadonlySet<WorkBucket>>(new Set(['needs_you', 'in_progress']));
  const sidebarShown = signal(0);
  const workerOpened = signal('');
  const choiceJumps = signal(0);
  const choiceDismissed = signal(0);
  const accessState = signal<AgentWorkspaceAccess>('workspace_write');
  const requestApprovals = signal<boolean | null>(true);
  const selectedRole = signal<RoleSummary | null>(SAMPLE_ROLES[0]!);
  const activeWorktree = signal<string | null>(null);
  const floatingDraft = signal('Follow up on Wave 7 contrast audit');
  const floatingSent = signal(0);
  const launchpadOpened = signal('');
  const paramsObj = (host.params as Record<string, unknown> | undefined) ?? {};
  const launchpadFocus = paramsObj.view === 'launchpad';
  const sessionTreeOpen = signal(paramsObj.showTree === true);

  const mockWork = {
    active: () => true,
    enabled: () => true,
    isBakaSelected: () => true,
    panel: { current: () => 'tasks' },
    managerRootId: () => 'local',
    computers: () => [{ id: 'local', name: 'MacBook Pro', online: true }],
    online: () => true,
    computerName: () => 'MacBook Pro',
    appearance: () => defaultBakaAppearance,
    items: () => SAMPLE_WORK_ITEMS,
    selected: () => ({ rootId: 'local', sessionId: selectedWorkId(), kind: 'agent' as const }),
    boardCollapsedBuckets: () => collapsedBuckets(),
    sidebarOpenBuckets: () => sidebarOpenBuckets(),
    toggleBoardBucket: (bucket: WorkBucket) => {
      const next = new Set(collapsedBuckets());
      if (next.has(bucket)) next.delete(bucket);
      else next.add(bucket);
      collapsedBuckets.set(next);
    },
    toggleSidebarBucket: (bucket: WorkBucket) => {
      const next = new Set(sidebarOpenBuckets());
      if (next.has(bucket)) next.delete(bucket);
      else next.add(bucket);
      sidebarOpenBuckets.set(next);
    },
    openItem: (item: WorkItem) => {
      const first = item.members[0];
      if (first) selectedWorkId.set(first.sessionId);
    },
    openMember: (ref: { sessionId: string }) => {
      selectedWorkId.set(ref.sessionId);
    },
    openBeside: () => {},
    besideTarget: () => null,
    openBoard: () => {},
    setMode: () => {},
    detach: () => {},
    mute: () => {},
    archive: () => {},
  } as unknown as BakaWorkbench;

  const sidebarSection = createSidebarWorkSection(mockWork, () => true);

  let started = 0;
  let closed = 0;
  const mockHost = {
    subscribe: async (_plugin: string, method: string) => {
      if (method !== 'fileCandidates') throw new Error(method);
      started++;
      launchpadOpened.set(`streams-${started}-${closed}`);
      return {
        next: () => new Promise(() => {}),
        close: async () => launchpadOpened.set(`streams-${started}-${++closed}`),
      };
    },
    rootId: 'local',
    pathLabel: (p: { display?: string; path?: string }) => p.display ?? p.path ?? 'file.ts',
    query: async (plugin: string, method: string) => {
      if (plugin === 'agent' && method === 'roles') {
        return { roles: SAMPLE_ROLES };
      }
      if (plugin === 'agent' && method === 'list') {
        return {
          revision: 1,
          after: null,
          sessions: [
            {
              id: 'sess-tree-child-1',
              revision: 1,
              title: 'Subagent Contrast Audit',
              labels: [],
              archived: false,
              pinned: false,
              activity: 'waiting',
              workspace: { path: '/Users/dev/maka-ds-pr11-wave7' },
              appliedRole: { slug: 'design-reviewer', name: 'Design Reviewer' },
              backend: null,
            },
            {
              id: 'sess-tree-child-2',
              revision: 1,
              title: 'Stage Launchpad Grid Verification',
              labels: [],
              archived: false,
              pinned: false,
              activity: 'working',
              workspace: { path: '/Users/dev/maka-ds-pr11-wave7' },
              appliedRole: null,
              backend: null,
            },
          ],
        };
      }
      if (plugin === 'agent' && method === 'gitRevisions') {
        return {
          remotes: [{ host: 'github.com', remote: 'origin', owner: 'apache', repo: 'maka' }],
          worktrees: SAMPLE_WORKTREES,
        };
      }
      if (plugin === 'agent' && method === 'githubPullRequests') {
        return {
          kind: 'ready',
          pulls: [
            {
              number: 9233,
              title: 'feat(ui,workbench): Wave 6 migration to Maka Design System',
              state: 'closed',
              draft: false,
            },
            {
              number: 9240,
              title: 'feat(ui,workbench): Wave 7 Baka, Session & Stage migration',
              state: 'open',
              draft: false,
            },
          ],
        };
      }
      return {};
    },
  } as unknown as Host;

  const mockPermissions: PendingComposerPermissions = {
    access: () => accessState(),
    requestPermissions: () => requestApprovals(),
    pending: () => false,
    error: () => '',
    host: () => ({
      hostCapabilities: { desktop: true, browser: false },
      hostCapabilityCeiling: { desktop: true, browser: true },
    }),
    selectAccess: (next) => accessState.set(next),
    selectRequests: (next) => requestApprovals.set(next),
    selectHost: () => {},
  };

  const mockSubagents: readonly AgentSession[] = [
    {
      id: 'sub-1',
      kind: 'agent',
      archived: false,
      title: 'Contrast Auditor',
      activity: 'waiting',
      workspace: { path: '/Users/dev/maka-ds-pr11-wave7' },
      appliedRole: { slug: 'design-reviewer', name: 'Design Reviewer' },
    } as unknown as AgentSession,
    {
      id: 'sub-2',
      kind: 'agent',
      archived: false,
      title: 'QuickJS Runner',
      activity: 'working',
      workspace: { path: '/Users/dev/maka-ds-pr11-wave7' },
    } as unknown as AgentSession,
  ];

  const mockFloatingSession = {
    draft: () => floatingDraft(),
    changeDraft: (v: string) => floatingDraft.set(v),
    editable: () => true,
    run: () => null,
    attachments: { files: () => [] },
    quotes: () => [],
    sendBlock: () => null,
    submit: () => {
      floatingSent.set(floatingSent() + 1);
      floatingDraft.set('');
    },
  } as unknown as ComposerSession<JSX.Element>;

  const mockReviewStore = {
    subscribe: () => () => {},
    activeWorktree: () => null,
    worktrees: () => SAMPLE_WORKTREES,
    loadWorktrees: async () => SAMPLE_WORKTREES,
    revisions: async () => null,
    githubRepo: async () => ({ owner: 'apache', name: 'maka' }),
    pulls: async () => [
      {
        number: 9233,
        title: 'feat(ui,workbench): Wave 6 migration to Maka Design System',
        state: 'closed',
        draft: false,
      },
      {
        number: 9240,
        title: 'feat(ui,workbench): Wave 7 Baka, Session & Stage migration',
        state: 'open',
        draft: false,
      },
    ],
  } as unknown as ReviewStore;

  const stateProbe = computed(
    () =>
      `sb:${sidebarShown()}|wk:${workerOpened() || 'none'}|acc:${accessState()}|role:${selectedRole()?.slug ?? 'none'}|wt:${activeWorktree() ? 'custom' : 'cur'}|jmp:${choiceJumps()}|dism:${choiceDismissed()}|sent:${floatingSent()}|lp:${launchpadOpened() || 'none'}`,
  );

  const styleProbe = computed(() => {
    const t = resolvedTheme();
    const usesSheet = sidebarSelectedUsesSheet(t) ? 1 : 0;
    const sbSel = resolveSidebarSelectedRowStyle(t);
    const hasShadow = resolveFloatingElevation(t) ? 1 : 0;
    const selMarkFg = usesSheet
      ? t.surfaces.sheet.foregrounds.secondary
      : t.surfaces.canvas.foregrounds.secondary;
    const unselMarkFg = t.surfaces.canvas.foregrounds.secondary;
    return `canvas:${t.surfaces.canvas.background}|sheet:${t.surfaces.sheet.background}|group:${t.surfaces.group.background}|sbSelBg:${sbSel.backgroundColor}|selMarkFg:${selMarkFg}|unselMarkFg:${unselMarkFg}|usesSheet:${usesSheet}|shadow:${hasShadow}`;
  });

  return (
    <ErrorBoundary
      fallback={(err) => (
        <View testID="pr11-error" style={{ padding: 16 }}>
          <Text>{err instanceof Error ? `${err.message}\n${err.stack ?? ''}` : String(err)}</Text>
        </View>
      )}
    >
      <HostProvider value={mockHost}>
        <MakaUiProvider runtime={runtime}>
          <BakaNavigationProvider
            value={{
              board: () => <View />,
              ownsDiscovery: () => false,
              work: mockWork,
              canOpenBeside: () => true,
              needsYou: () => true,
              showSidebar: () => sidebarShown.set(sidebarShown() + 1),
            }}
          >
            <Surface
              level="panel"
              testID="pr11-migration-root"
              style={{ flex: 1, flexDirection: 'column', minHeight: 0 }}
            >
              {/* Top Theme Control & Probes Bar */}
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                  borderBottomWidth: resolvedTheme().geometry.lineWidth,
                  borderBottomColor: resolvedTheme().colors.lineSoft,
                  gap: 10,
                }}
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.body,
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: resolvedTheme().colors.text,
                    }}
                  >
                    PR 11 Wave 7 Migration
                  </Text>
                  <Text
                    testID="pr11-theme-probe"
                    style={{ fontSize: FONT_SIZES.caption, color: resolvedTheme().colors.muted }}
                  >
                    {`theme:${mode()}|dark:${resolvedTheme().dark ? 1 : 0}|hc:${resolvedTheme().highContrast ? 1 : 0}|term:${resolvedTheme().terminal ? 1 : 0}`}
                  </Text>
                </View>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <Button
                    testID="theme-light"
                    emphasis={mode() === 'light' ? 'primary' : 'quiet'}
                    size="sm"
                    label="Light"
                    onPress={() => mode.set('light')}
                  />
                  <Button
                    testID="theme-dark"
                    emphasis={mode() === 'dark' ? 'primary' : 'quiet'}
                    size="sm"
                    label="Dark"
                    onPress={() => mode.set('dark')}
                  />
                  <Button
                    testID="theme-paper-mixed"
                    emphasis={mode() === 'paper-mixed' ? 'primary' : 'quiet'}
                    size="sm"
                    label="Paper #101010"
                    onPress={() => mode.set('paper-mixed')}
                  />
                  <Button
                    testID="theme-high-contrast"
                    emphasis={mode() === 'high-contrast' ? 'primary' : 'quiet'}
                    size="sm"
                    label="HC"
                    onPress={() => mode.set('high-contrast')}
                  />
                </View>
              </View>

              {/* Main Split Showcase: Dark Sidebar Canvas (left) + Panel Content (right) */}
              <View style={{ flex: 1, flexDirection: 'row', minHeight: 0 }}>
                {/* Left Sidebar Surface (surfaces.canvas - becomes #101010 in Paper #101010) */}
                <Surface
                  level="canvas"
                  testID="pr11-sidebar-canvas"
                  style={{
                    width: 268,
                    borderRightWidth: resolvedTheme().geometry.lineWidth,
                    borderRightColor: resolvedTheme().surfaces.canvas.border,
                    padding: 12,
                    gap: 12,
                    flexShrink: 0,
                  }}
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <BakaSidebarAvatar
                      appearance={defaultBakaAppearance}
                      state={() => 'waiting-for-you'}
                      selected={() => false}
                      size={() => 24}
                      cutoutColor={() => resolvedTheme().surfaces.canvas.background}
                    />
                    <Text
                      style={{
                        flex: 1,
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolvedTheme().surfaces.canvas.foregrounds.text,
                      }}
                    >
                      Baka Sidebar
                    </Text>
                    {sidebarSection.boardButton()}
                  </View>

                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                    <SidebarStatusMark testID="pr11-mark-unread" kind={() => 'unread'} />
                    <SidebarStatusMark testID="pr11-mark-blocked" kind={() => 'blocked'} />
                    <SidebarStatusMark kind={() => 'asking'} />
                    <SidebarStatusMark kind={() => 'failed'} />
                    <SidebarStatusMark kind={() => 'done'} />
                  </View>

                  {sidebarSection.render(() => 180)}

                  {/* Selected & unselected conversation rows for dark-sidebar SidebarStatusMark check */}
                  <View style={{ gap: 4 }}>
                    <View
                      testID="pr11-selected-conv-row"
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                        paddingHorizontal: 8,
                        height: 32,
                        borderRadius: 8,
                        ...resolveSidebarSelectedRowStyle(resolvedTheme()),
                      }}
                    >
                      <Text
                        style={[
                          {
                            flex: 1,
                            minWidth: 0,
                            fontSize: FONT_SIZES.secondary,
                            fontWeight: FONT_WEIGHTS.medium,
                            color: sidebarSelectedUsesSheet(resolvedTheme())
                              ? resolvedTheme().surfaces.sheet.foregrounds.text
                              : resolvedTheme().surfaces.canvas.foregrounds.text,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        Selected Wave 7 Chat
                      </Text>
                      <SidebarStatusMark
                        testID="pr11-selected-conv-mark"
                        kind={() => 'working'}
                        selected={() => true}
                      />
                    </View>
                    <View
                      testID="pr11-unselected-conv-row"
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                        paddingHorizontal: 8,
                        height: 32,
                        borderRadius: 8,
                      }}
                    >
                      <Text
                        style={[
                          {
                            flex: 1,
                            minWidth: 0,
                            fontSize: FONT_SIZES.secondary,
                            color: resolvedTheme().surfaces.canvas.foregrounds.text,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        Background Audit Chat
                      </Text>
                      <SidebarStatusMark
                        testID="pr11-unselected-conv-mark"
                        kind={() => 'working'}
                        selected={() => false}
                      />
                    </View>
                  </View>

                  <Button
                    testID="pr11-open-session-tree"
                    emphasis="quiet"
                    size="sm"
                    surface="canvas"
                    label="Open Session Tree"
                    onPress={() => sessionTreeOpen.set(true)}
                  />

                  <View style={{ gap: 4, marginTop: 'auto' }}>
                    <Text
                      testID="pr11-state-probe"
                      style={{
                        fontSize: FONT_SIZES.micro,
                        color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                      }}
                    >
                      {stateProbe()}
                    </Text>
                    <Text
                      testID="pr11-style-probe"
                      style={{
                        fontSize: FONT_SIZES.micro,
                        color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                      }}
                    >
                      {styleProbe()}
                    </Text>
                  </View>
                </Surface>

                {/* Right Main Panel */}
                <Scroll style={{ flex: 1, minWidth: 0, minHeight: 0 }}>
                  <View style={{ padding: 16, gap: 16 }}>
                    <If when={launchpadFocus}>
                      <Surface level="group" style={{ padding: 12, borderRadius: 12, gap: 12 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            fontWeight: FONT_WEIGHTS.semibold,
                            color: resolvedTheme().surfaces.group.foregrounds.text,
                          }}
                        >
                          Domain 3 · Stage Launchpad & Session Tree Showcase
                        </Text>
                        <View style={{ height: 540 }}>
                          <StageLaunchpad
                            sessionId="sess-stage-focus"
                            reviewStore={mockReviewStore}
                            openTerminals={() => launchpadOpened.set('terminals')}
                            openAgentTerminals={() => launchpadOpened.set('agent-terminals')}
                            openChanges={() => launchpadOpened.set('changes')}
                            openFiles={() => launchpadOpened.set('files')}
                            openFile={() => launchpadOpened.set('file')}
                            openPullRequest={(pr) => launchpadOpened.set(`pr-${pr.number}`)}
                          />
                        </View>
                      </Surface>
                    </If>

                    <If when={!launchpadFocus}>
                      {/* Domain 1: Baka Companion Surfaces */}
                      <Surface level="group" style={{ padding: 12, borderRadius: 12, gap: 10 }}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 8,
                          }}
                        >
                          <Text
                            style={{
                              fontSize: FONT_SIZES.secondary,
                              fontWeight: FONT_WEIGHTS.semibold,
                              color: resolvedTheme().surfaces.group.foregrounds.text,
                            }}
                          >
                            Domain 1 · Baka Companion Surfaces
                          </Text>
                          <CollapsedBakaNeedsYou />
                        </View>
                        <BakaWorkerPills
                          pills={() => SAMPLE_WORKER_PILLS}
                          onOpen={(pill) => workerOpened.set(pill.id)}
                        />
                        <BakaHandoffCard
                          handoff={{
                            sessionId: 'sess-handoff-1',
                            title: 'Verify Wave 7 visual polish',
                            summary: '25 files migrated across Baka, Session/Composer, and Stage.',
                          }}
                        />
                        <View style={{ height: 180 }}>
                          <BakaTaskBoard work={mockWork} />
                        </View>
                        <BakaNote
                          text={() =>
                            'Baka finished auditing all 40 themes with 0 contrast violations.'
                          }
                        />
                      </Surface>

                      {/* Domain 2: Session, Workspace & Composer Controls */}
                      <Surface level="group" style={{ padding: 12, borderRadius: 12, gap: 10 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            fontWeight: FONT_WEIGHTS.semibold,
                            color: resolvedTheme().surfaces.group.foregrounds.text,
                          }}
                        >
                          Domain 2 · Session, Workspace & Composer Controls
                        </Text>
                        <View
                          style={{
                            flexDirection: 'row',
                            flexWrap: 'wrap',
                            alignItems: 'center',
                            gap: 8,
                          }}
                        >
                          <SessionPermissionsSelect owner={null} pending={mockPermissions} />
                          <RoleSelect
                            workspace={() => null}
                            selected={() => selectedRole()}
                            select={(role) => selectedRole.set(role)}
                            clear={() => selectedRole.set(null)}
                          />
                          <ContextGauge
                            usage={() => ({
                              tokens: 142_800,
                              window: 200_000,
                              approximate: false,
                              outputTokensPerSecond: 64.2,
                            })}
                          />
                          <SessionFamilyTrigger
                            children={() => mockSubagents}
                            workspacePath={() => '/Users/dev/maka-ds-pr11-wave7'}
                            openSession={() => {}}
                          />
                          <BakaChoiceViewportStrip
                            openChoices={() => []}
                            visibility={() => null}
                            strip={() => ({
                              visible: true,
                              openCount: 3,
                              activeChoice: { sequence: 1, choiceId: 'c1' },
                              prevTarget: { sequence: 1, choiceId: 'c1' },
                              nextTarget: { sequence: 2, choiceId: 'c2' },
                            })}
                            onJumpChoice={() => choiceJumps.set(choiceJumps() + 1)}
                            onDismissAll={() => choiceDismissed.set(choiceDismissed() + 1)}
                          />
                        </View>
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                          <View style={{ width: 260 }}>
                            <WorktreePicker
                              variant="card"
                              worktrees={() => SAMPLE_WORKTREES}
                              activeWorktree={() => activeWorktree()}
                              onSelect={(path) => activeWorktree.set(path)}
                            />
                          </View>
                          <WorktreePicker
                            variant="pill"
                            worktrees={() => SAMPLE_WORKTREES}
                            activeWorktree={() => activeWorktree()}
                            onSelect={(path) => activeWorktree.set(path)}
                          />
                        </View>
                      </Surface>

                      {/* Domain 3: Stage Surfaces */}
                      <Surface level="group" style={{ padding: 12, borderRadius: 12, gap: 12 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            fontWeight: FONT_WEIGHTS.semibold,
                            color: resolvedTheme().surfaces.group.foregrounds.text,
                          }}
                        >
                          Domain 3 · Stage Surfaces
                        </Text>
                        <StageFloatingComposer
                          title={() => 'Wave 7 Design System Session'}
                          session={() => mockFloatingSession}
                          stop={() => {}}
                          exitFullscreen={() => {}}
                          transcript={() => (
                            <View style={{ padding: 8 }}>
                              <Text style={{ color: resolvedTheme().colors.text }}>
                                Expanded live mini-transcript preview.
                              </Text>
                            </View>
                          )}
                        />
                        <View style={{ height: 540 }}>
                          <StageLaunchpad
                            sessionId="sess-stage-1"
                            reviewStore={mockReviewStore}
                            openTerminals={() => launchpadOpened.set('terminals')}
                            openAgentTerminals={() => launchpadOpened.set('agent-terminals')}
                            openChanges={() => launchpadOpened.set('changes')}
                            openFiles={() => launchpadOpened.set('files')}
                            openFile={() => launchpadOpened.set('file')}
                            openPullRequest={(pr) => launchpadOpened.set(`pr-${pr.number}`)}
                          />
                        </View>
                      </Surface>
                    </If>
                  </View>
                </Scroll>
              </View>
              <If when={sessionTreeOpen()}>
                <SessionTree
                  session={{
                    id: 'sess-tree-root',
                    revision: 1,
                    title: 'Wave 7 Root Conversation',
                    labels: [],
                    archived: false,
                    pinned: false,
                    workspace: { path: '/Users/dev/maka-ds-pr11-wave7' },
                    appliedRole: null,
                    backend: null,
                  }}
                  current={() => sessionTreeOpen()}
                  close={() => sessionTreeOpen.set(false)}
                  openSession={() => sessionTreeOpen.set(false)}
                  renderActions={() => <View />}
                />
              </If>
            </Surface>
          </BakaNavigationProvider>
        </MakaUiProvider>
      </HostProvider>
    </ErrorBoundary>
  );
}

mount(() =>
  platform.idiom === 'terminal' ? (
    <Pr11Wave7Workbench />
  ) : (
    <Window
      id="pr11-migration"
      title="Maka UI PR 11 Wave 7"
      defaultSize={{ width: 1360, height: 900 }}
      defaultPosition="center"
    >
      <Pr11Wave7Workbench />
    </Window>
  ),
);
