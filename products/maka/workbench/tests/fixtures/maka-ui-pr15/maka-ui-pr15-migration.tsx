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
  resolveDisclosureContentInset,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSectionHeaderStyle,
  resolveSheetStyle,
  resolveSidebarSelectedRowInteractiveColors,
  resolveTheme,
  resolveThemeNominalRadius,
  resolveToolbarControlStyle,
  resolveViewSegmentRecipe,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  InteractionRecord,
  InteractionQuestion,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime.js';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

installWorkbenchLocaleCatalog();

import { Disclosure } from '../../../app/Disclosure';
import { HostProvider, type Host } from '../../../app/host';
import { Icon, isIconName } from '../../../app/Icon';
import { InteractionComposer } from '../../../app/InteractionComposer';
import { SessionInspector, type InspectorTab } from '../../../app/SessionInspector';
import type { SessionLink } from '../../../app/sessionLinks';
import { SidebarStatusMark } from '../../../app/SidebarStatusMark';
import { ViewSegment, ViewSegmentGroup } from '../../../app/ViewSegment';
import { WorkbenchTitleBar } from '../../../app/Workbench';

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
    icon: (name, props) => {
      if (isIconName(name)) {
        const color = () => {
          const raw = props?.color;
          return typeof raw === 'function' ? raw() : raw;
        };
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

const SAMPLE_QUESTIONS: InteractionQuestion[] = [
  {
    question: 'Choose Wave 11 rollout verification target',
    options: [
      {
        label: 'Full 40-theme WCAG matrix',
        description: 'Verify standard, HC, and Paper dark sidebar',
      },
      {
        label: 'Native AppKit 2x capture',
        description: 'Inspect Retina screenshots across three looks',
      },
    ],
  },
  {
    question: 'Confirm repository import guard scope',
    options: [
      {
        label: 'Lock all non-test production dirs',
        description: 'Zero legacy ./ui imports allowed',
      },
      {
        label: 'Preserve test compatibility shim',
        description: 'Keep historical fixtures passing',
      },
    ],
  },
];

const SAMPLE_INTERACTION: InteractionRecord = {
  requestId: 'req-wave11',
  execution: { sessionId: 'sess-wave11', turnId: 'turn-11', runId: 'run-11' },
  createdAt: 1700000000000,
  outcome: null,
  request: {
    kind: 'question',
    toolUseId: 'tool-wave11',
    questions: SAMPLE_QUESTIONS,
  },
};

const SAMPLE_LINKS: SessionLink[] = [
  {
    key: 'file:WorkspaceBrowser.tsx',
    target: '/repo/products/maka/workbench/app/WorkspaceBrowser.tsx',
    label: 'WorkspaceBrowser.tsx',
    kind: 'File',
    targetSessionId: 'sess-wave11',
    sessionId: 'sess-wave11',
    openTarget: '/repo/products/maka/workbench/app/WorkspaceBrowser.tsx',
    copyTarget: '/repo/products/maka/workbench/app/WorkspaceBrowser.tsx',
    at: 1700000001000,
    occurrenceCount: 3,
    firstAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-1',
      sourceKey: 'src-1',
      sourceKind: 'row',
      at: 1700000001000,
      order: 1,
    },
    latestAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-3',
      sourceKey: 'src-3',
      sourceKind: 'row',
      at: 1700000003000,
      order: 3,
    },
    anchorSessionId: 'sess-wave11',
    actors: ['assistant'],
  },
  {
    key: 'file:InteractionComposer.tsx',
    target: '/repo/products/maka/workbench/app/InteractionComposer.tsx',
    label: 'InteractionComposer.tsx',
    kind: 'File',
    targetSessionId: 'sess-wave11',
    sessionId: 'sess-wave11',
    openTarget: '/repo/products/maka/workbench/app/InteractionComposer.tsx',
    copyTarget: '/repo/products/maka/workbench/app/InteractionComposer.tsx',
    at: 1700000002000,
    occurrenceCount: 2,
    firstAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-2',
      sourceKey: 'src-2',
      sourceKind: 'row',
      at: 1700000002000,
      order: 2,
    },
    latestAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-2',
      sourceKey: 'src-2',
      sourceKind: 'row',
      at: 1700000002000,
      order: 2,
    },
    anchorSessionId: 'sess-wave11',
    actors: ['assistant'],
  },
  {
    key: 'web:wcag-contrast',
    target: 'https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html',
    label: 'WCAG 2.2 Contrast Minimum',
    kind: 'Web page',
    targetSessionId: 'sess-wave11',
    sessionId: 'sess-wave11',
    openTarget: 'https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html',
    copyTarget: 'https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html',
    at: 1700000004000,
    occurrenceCount: 1,
    firstAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-4',
      sourceKey: 'src-4',
      sourceKind: 'row',
      at: 1700000004000,
      order: 4,
    },
    latestAnchor: {
      anchorSessionId: 'sess-wave11',
      entryKey: 'entry-4',
      sourceKey: 'src-4',
      sourceKind: 'row',
      at: 1700000004000,
      order: 4,
    },
    anchorSessionId: 'sess-wave11',
    actors: ['assistant'],
  },
];

function Pr15WorkbenchShowcase() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const selectedSession = signal<'sess-wave11' | 'sess-audit' | 'automations'>('sess-wave11');
  const moreOpen = signal(false);
  const activeView = signal<'conversation' | 'transcript' | 'changes'>('conversation');
  const disclosureOpen = signal(true);
  const inspectorTab = signal<InspectorTab>('assets');
  const openedTarget = signal('none');
  const submittedCount = signal(0);

  const theme = computed(() => {
    const preset = PRESETS[mode()];
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: preset.scheme,
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: { highContrast: preset.highContrast },
    });
  });

  effect(() => {
    const preset = PRESETS[mode()];
    setColorScheme(preset.scheme);
  });

  const runtime = makeRuntime(theme);

  const mockHost = {
    query: async (_endpoint: string, method: string) => {
      if (method === 'interaction') return SAMPLE_INTERACTION;
      if (method === 'attachmentIsImage') return { isImage: false };
      if (method === 'gitStatus' || method === 'gitRevisions') return null;
      return { entries: [{ requestId: SAMPLE_INTERACTION.requestId }] };
    },
    pendingControls: async () => [],
    call: async () => ({ ok: true }),
    openExternal: async () => {},
  } as unknown as Host;

  const sidebarSel = computed(() => resolveSidebarSelectedRowInteractiveColors(theme()));
  const canvasText = computed(() => resolveInteractiveSurfaceTextColors(theme(), 'canvas'));
  const panelText = computed(() => resolveInteractiveSurfaceTextColors(theme(), 'panel'));
  const viewSegRecipe = computed(() => resolveViewSegmentRecipe(theme(), 'panel'));

  const styleProbe = computed(() => {
    const t = theme();
    const sel = sidebarSel();
    const canvasDark = darkBackground(t.surfaces.canvas.background);
    const selRestDark = darkBackground(sel.restBg);
    const selHoverDark = darkBackground(sel.hoverBg);
    const selPressDark = darkBackground(sel.pressBg);
    return [
      `canvas:${t.surfaces.canvas.background}`,
      `canvasDark:${canvasDark ? 1 : 0}`,
      `selUsesSheet:${sel.usesSheet ? 1 : 0}`,
      `selRestDark:${selRestDark ? 1 : 0}`,
      `selHoverDark:${selHoverDark ? 1 : 0}`,
      `selPressDark:${selPressDark ? 1 : 0}`,
      `selText:${sel.textColor}`,
      `segSelected:${viewSegRecipe().selectedTextColor}`,
    ].join('|');
  });

  const content = (
    <ErrorBoundary
      fallback={(err) => <Text>{err instanceof Error && err.stack ? err.stack : String(err)}</Text>}
    >
      <HostProvider value={mockHost}>
        <MakaUiProvider runtime={runtime}>
          <View
            testID="pr15-migration-root"
            style={{
              flex: 1,
              flexDirection: 'row',
              backgroundColor: theme().surfaces.canvas.background,
            }}
          >
            {/* Left Sidebar (canvas surface: tests Paper Light #101010 dark sidebar isolation) */}
            <Surface
              level="canvas"
              style={{
                width: 268,
                flexShrink: 0,
                borderRightWidth: theme().geometry.lineWidth,
                borderRightColor: theme().surfaces.canvas.border,
                flexDirection: 'column',
                paddingBottom: 12,
              }}
            >
              <WorkbenchTitleBar
                showToggle={false}
                expanded={true}
                peeking={false}
                toggle={() => {}}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.body,
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: theme().surfaces.canvas.foregrounds.text,
                  }}
                >
                  Maka Workbench
                </Text>
              </WorkbenchTitleBar>

              <View style={{ paddingHorizontal: 10, paddingTop: 4, gap: 6 }}>
                <Button
                  testID="sidebar-new-session"
                  emphasis="default"
                  surface="canvas"
                  onPress={() => selectedSession.set('sess-wave11')}
                  style={{
                    justifyContent: 'flex-start',
                    paddingHorizontal: 10,
                    minHeight: 30,
                    gap: 8,
                  }}
                >
                  <Icon name="plus" size={14} color={canvasText().secondary} />
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: canvasText().text,
                    }}
                  >
                    New session
                  </Text>
                </Button>

                <Text
                  style={{
                    ...resolveSectionHeaderStyle(theme(), 'canvas'),
                    paddingHorizontal: 8,
                    paddingTop: 8,
                  }}
                >
                  SESSIONS
                </Text>

                {/* Row 1: Selected multi-child stacked session row + '...' action button */}
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                  }}
                >
                  <Button
                    testID="sidebar-row-wave11"
                    emphasis={selectedSession() === 'sess-wave11' ? 'bare' : 'subtle'}
                    surface="canvas"
                    selected={selectedSession() === 'sess-wave11'}
                    onPress={() => selectedSession.set('sess-wave11')}
                    style={{
                      flex: 1,
                      minWidth: 0,
                      flexDirection: 'column',
                      alignItems: 'stretch',
                      justifyContent: 'center',
                      paddingHorizontal: 8,
                      paddingVertical: 6,
                      minHeight: 44,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor:
                        selectedSession() === 'sess-wave11' ? sidebarSel().restBg : 'transparent',
                    }}
                    hoverStyle={
                      selectedSession() === 'sess-wave11'
                        ? { backgroundColor: sidebarSel().hoverBg }
                        : undefined
                    }
                    activeStyle={
                      selectedSession() === 'sess-wave11'
                        ? { backgroundColor: sidebarSel().pressBg }
                        : undefined
                    }
                    focusVisibleStyle={resolveFocusRingStyle(theme())}
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <SidebarStatusMark
                        kind={() => 'working'}
                        selected={() => selectedSession() === 'sess-wave11'}
                      />
                      <Text
                        style={{
                          flex: 1,
                          fontSize: FONT_SIZES.secondary,
                          fontWeight: FONT_WEIGHTS.medium,
                          color:
                            selectedSession() === 'sess-wave11'
                              ? sidebarSel().textColor
                              : canvasText().text,
                        }}
                      >
                        Wave 11 Zero-Legacy Migration
                      </Text>
                    </View>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.caption,
                        color:
                          selectedSession() === 'sess-wave11'
                            ? sidebarSel().mutedColor
                            : canvasText().muted,
                        paddingLeft: 18,
                      }}
                    >
                      10 core workbench files · 40 themes
                    </Text>
                  </Button>

                  <Button
                    testID="sidebar-row-more"
                    emphasis="bare"
                    surface="canvas"
                    accessibilityLabel="Session actions"
                    onPress={() => moreOpen.set(!moreOpen())}
                    style={{
                      width: 24,
                      height: 24,
                      minHeight: 24,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      backgroundColor:
                        selectedSession() === 'sess-wave11'
                          ? moreOpen()
                            ? sidebarSel().hoverBg
                            : sidebarSel().restBg
                          : 'transparent',
                    }}
                    hoverStyle={{
                      backgroundColor:
                        selectedSession() === 'sess-wave11'
                          ? sidebarSel().hoverBg
                          : theme().surfaces.canvas.states.hover,
                    }}
                    activeStyle={{
                      backgroundColor:
                        selectedSession() === 'sess-wave11'
                          ? sidebarSel().pressBg
                          : theme().surfaces.canvas.states.press,
                    }}
                  >
                    <Icon
                      name="more"
                      size={14}
                      color={
                        selectedSession() === 'sess-wave11'
                          ? sidebarSel().secondaryColor
                          : canvasText().secondary
                      }
                    />
                  </Button>
                </View>

                {/* Row 2: Unselected session row */}
                <Button
                  testID="sidebar-row-audit"
                  emphasis={selectedSession() === 'sess-audit' ? 'bare' : 'subtle'}
                  surface="canvas"
                  selected={selectedSession() === 'sess-audit'}
                  onPress={() => selectedSession.set('sess-audit')}
                  style={{
                    flexDirection: 'column',
                    alignItems: 'stretch',
                    justifyContent: 'center',
                    paddingHorizontal: 8,
                    paddingVertical: 6,
                    minHeight: 44,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor:
                      selectedSession() === 'sess-audit' ? sidebarSel().restBg : 'transparent',
                  }}
                  hoverStyle={
                    selectedSession() === 'sess-audit'
                      ? { backgroundColor: sidebarSel().hoverBg }
                      : undefined
                  }
                  activeStyle={
                    selectedSession() === 'sess-audit'
                      ? { backgroundColor: sidebarSel().pressBg }
                      : undefined
                  }
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <SidebarStatusMark
                      kind={() => 'unread'}
                      selected={() => selectedSession() === 'sess-audit'}
                    />
                    <Text
                      style={{
                        flex: 1,
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.medium,
                        color:
                          selectedSession() === 'sess-audit'
                            ? sidebarSel().textColor
                            : canvasText().text,
                      }}
                    >
                      WCAG Contrast Audit Report
                    </Text>
                  </View>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.caption,
                      color:
                        selectedSession() === 'sess-audit'
                          ? sidebarSel().mutedColor
                          : canvasText().muted,
                      paddingLeft: 18,
                    }}
                  >
                    71/71 unit tests passing
                  </Text>
                </Button>

                {/* Row 3: Automations */}
                <Button
                  testID="sidebar-row-automations"
                  emphasis={selectedSession() === 'automations' ? 'bare' : 'subtle'}
                  surface="canvas"
                  selected={selectedSession() === 'automations'}
                  onPress={() => selectedSession.set('automations')}
                  style={{
                    justifyContent: 'flex-start',
                    paddingHorizontal: 8,
                    paddingVertical: 6,
                    minHeight: 32,
                    gap: 8,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor:
                      selectedSession() === 'automations' ? sidebarSel().restBg : 'transparent',
                  }}
                  hoverStyle={
                    selectedSession() === 'automations'
                      ? { backgroundColor: sidebarSel().hoverBg }
                      : undefined
                  }
                  activeStyle={
                    selectedSession() === 'automations'
                      ? { backgroundColor: sidebarSel().pressBg }
                      : undefined
                  }
                >
                  <Icon
                    name="activity"
                    size={14}
                    color={
                      selectedSession() === 'automations'
                        ? sidebarSel().secondaryColor
                        : canvasText().secondary
                    }
                  />
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      fontWeight: FONT_WEIGHTS.medium,
                      color:
                        selectedSession() === 'automations'
                          ? sidebarSel().textColor
                          : canvasText().text,
                    }}
                  >
                    Automations
                  </Text>
                </Button>
              </View>
            </Surface>

            {/* Center Conversation Panel */}
            <Surface
              level="panel"
              style={{
                flex: 1,
                minWidth: 0,
                flexDirection: 'column',
              }}
            >
              {/* Header with ViewSegmentGroup + Theme controls */}
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  paddingHorizontal: 16,
                  paddingVertical: 10,
                  borderBottomWidth: theme().geometry.lineWidth,
                  borderBottomColor: theme().surfaces.panel.border,
                  gap: 8,
                }}
              >
                <ViewSegmentGroup accessibilityLabel="Conversation view mode" surface="panel">
                  <ViewSegment
                    testID="seg-conversation"
                    label="Conversation"
                    surface="panel"
                    selected={activeView() === 'conversation'}
                    onPress={() => activeView.set('conversation')}
                  />
                  <ViewSegment
                    testID="seg-transcript"
                    label="Transcript"
                    surface="panel"
                    selected={activeView() === 'transcript'}
                    onPress={() => activeView.set('transcript')}
                  />
                  <ViewSegment
                    testID="seg-changes"
                    label="Changes"
                    surface="panel"
                    selected={activeView() === 'changes'}
                    onPress={() => activeView.set('changes')}
                  />
                </ViewSegmentGroup>

                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  {(['light', 'dark', 'paper-mixed', 'high-contrast'] as PresetMode[]).map((m) => (
                    <Button
                      testID={`theme-${m}`}
                      emphasis={mode() === m ? 'primary' : 'default'}
                      surface="panel"
                      onPress={() => mode.set(m)}
                      style={{
                        ...resolveToolbarControlStyle(theme()),
                        height: 26,
                        minHeight: 26,
                        paddingVertical: 0,
                        paddingHorizontal: 8,
                      }}
                    >
                      <Text
                        style={{
                          fontSize: FONT_SIZES.caption,
                          fontWeight: FONT_WEIGHTS.medium,
                          color: mode() === m ? theme().colors.onAction : panelText().text,
                        }}
                      >
                        {m}
                      </Text>
                    </Button>
                  ))}
                </View>
              </View>

              {/* Probe bar for deterministic QuickJS verification */}
              <View style={{ paddingHorizontal: 16, paddingTop: 8, gap: 2 }}>
                <Text
                  testID="pr15-theme-probe"
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: theme().surfaces.panel.foregrounds.muted,
                  }}
                >
                  {`theme:${mode()}|dark:${theme().dark ? 1 : 0}|hc:${theme().highContrast ? 1 : 0}|term:${theme().terminal ? 1 : 0}`}
                </Text>
                <Text
                  testID="pr15-state-probe"
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: theme().surfaces.panel.foregrounds.muted,
                  }}
                >
                  {`sel:${selectedSession()}|view:${activeView()}|disc:${disclosureOpen() ? 1 : 0}|more:${moreOpen() ? 1 : 0}|tab:${inspectorTab()}|open:${openedTarget()}|sub:${submittedCount()}`}
                </Text>
                <Text
                  testID="pr15-style-probe"
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: theme().surfaces.panel.foregrounds.muted,
                  }}
                >
                  {styleProbe()}
                </Text>
              </View>

              <Scroll style={{ flex: 1 }}>
                <View style={{ padding: 16, gap: 14 }}>
                  {/* Assistant reading block */}
                  <Text
                    style={{
                      ...resolveReadingTextStyle(theme()),
                      color: theme().surfaces.panel.foregrounds.text,
                    }}
                  >
                    Wave 11 completes the Maka Design System migration across all 10 remaining
                    workbench shell and conversation files, bringing repository-wide non-test legacy
                    ui.tsx imports to zero.
                  </Text>

                  {/* Real migrated Disclosure component */}
                  <View style={{ gap: 6 }}>
                    <Disclosure
                      label="Inspect Wave 11 verification results"
                      open={disclosureOpen()}
                      icon="terminal"
                      onPress={() => disclosureOpen.set(!disclosureOpen())}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <Text
                          style={{
                            ...resolveSecondaryTextStyle(theme()),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: panelText().text,
                          }}
                        >
                          Verified 10 production files
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            color: panelText().muted,
                            fontVariant: ['tabular-nums'],
                          }}
                        >
                          0 legacy imports · 40 themes
                        </Text>
                      </View>
                    </Disclosure>

                    {disclosureOpen() ? (
                      <View
                        testID="disclosure-details"
                        style={{
                          marginLeft: resolveDisclosureContentInset(theme()),
                          padding: 12,
                          gap: 4,
                          ...resolveSheetStyle(theme(), { radius: 10 }),
                        }}
                      >
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            fontWeight: FONT_WEIGHTS.medium,
                            color: theme().surfaces.sheet.foregrounds.text,
                          }}
                        >
                          Legacy import ratchet locked to 100% of production directories
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            color: theme().surfaces.sheet.foregrounds.secondary,
                          }}
                        >
                          Workbench, WorkspaceBrowser, Conversation, SessionSurface,
                          SessionInspector, MessageRow, ToolCard, TurnPanel, InteractionComposer,
                          App
                        </Text>
                      </View>
                    ) : null}
                  </View>

                  {/* Real migrated InteractionComposer */}
                  <InteractionComposer
                    sessionId="sess-wave11"
                    requestId={SAMPLE_INTERACTION.requestId}
                    control={async () => {
                      submittedCount.set(submittedCount() + 1);
                      return {
                        kind: 'recorded',
                        record: SAMPLE_INTERACTION,
                      };
                    }}
                    focusComposer={() => {}}
                    confirming={() => false}
                  />
                </View>
              </Scroll>
            </Surface>

            {/* Right Inspector Column (real migrated SessionInspector) */}
            <Surface
              level="sheet"
              style={{
                width: 320,
                flexShrink: 0,
                borderLeftWidth: theme().geometry.lineWidth,
                borderLeftColor: theme().surfaces.sheet.border,
              }}
            >
              <SessionInspector
                embedded={true}
                sessionId="sess-wave11"
                floating={false}
                answerSources={() => []}
                links={() => SAMPLE_LINKS}
                openSessionLink={async (target) => {
                  openedTarget.set(target);
                }}
                openLink={async (target) => {
                  openedTarget.set(target);
                }}
                onTabChange={(tab) => inspectorTab.set(tab)}
              />
            </Surface>
          </View>
        </MakaUiProvider>
      </HostProvider>
    </ErrorBoundary>
  );

  const windowed = Boolean((host.params as Record<string, unknown> | undefined)?.windowed);
  if (platform.idiom === 'terminal' || !windowed) {
    return content;
  }

  return (
    <Window
      id="main"
      title="Maka UI PR 15 Wave 11"
      defaultSize={{ width: 1360, height: 900 }}
      defaultPosition="center"
    >
      {content}
    </Window>
  );
}

mount(() => <Pr15WorkbenchShowcase />);
