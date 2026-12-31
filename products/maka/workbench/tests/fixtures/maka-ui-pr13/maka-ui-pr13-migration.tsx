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
  COMPOSER_CORNER,
  createUiThemeAdapter,
  darkBackground,
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  presetLooks,
  resolveChartSeriesColors,
  resolveComposerFieldStyle,
  resolveComposerTrayStyle,
  resolveDisplayTextStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveRaisedControlStyle,
  resolveReadableToneAcross,
  resolveRichTooltipStyle,
  resolveSectionHeaderStyle,
  resolveSidebarLabelStyle,
  resolveSidebarSelectedRowInteractiveColors,
  resolveSidebarSelectedRowStyle,
  resolveTheme,
  resolveThemeNominalRadius,
  sidebarSelectedUsesSheet,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { QuoteRef } from '../../../../../../packages/plugin-sdk/src/index.js';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  AgentRoomMember,
  AgentRoomReaction,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';

installWorkbenchLocaleCatalog();

import { DraftQuotes } from '../../../../../../plugins/agent/composer/ui/DraftQuotes';
import { Icon, isIconName } from '../../../app/Icon';
import { ReviewBatchBar } from '../../../app/ReviewComposer';
import { createReviewStore } from '../../../app/reviewState';
import { RoomMembersModal } from '../../../app/RoomPanels';
import { RoomReactionStrip } from '../../../app/RoomReactions';
import { SidebarStatusMark } from '../../../app/SidebarStatusMark';
import { SpecProblem } from '../../../app/spec/SpecProblem';
import { SidebarToggle } from '../../../app/WorkbenchHeader';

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

const ROOM_ITEMS = [
  { id: 'room-ds', title: 'Design System Wave 9', status: 'working' as const, unread: 3 },
  { id: 'room-rel', title: 'Release Readiness', status: 'unread' as const, unread: 1 },
  { id: 'room-ops', title: 'Terminal & Accessibility', status: 'idle' as const, unread: 0 },
];

const INITIAL_REACTIONS: readonly AgentRoomReaction[] = [
  {
    emoji: '👍',
    actors: [{ kind: 'human' }, { kind: 'session', sessionId: 'reviewer' }],
  },
  {
    emoji: '🚀',
    actors: [{ kind: 'session', sessionId: 'verifier' }],
  },
];

const INITIAL_QUOTES: readonly QuoteRef[] = [
  {
    label: 'RoomWorkspace.tsx:1320',
    text: 'Keep selected sidebar rows on opaque sheet fills across rest, hover, and press.',
  },
  {
    label: 'DraftQuotes.tsx:206',
    text: 'Stack multi-child quote buttons vertically with explicit flexDirection: column.',
  },
];

function Pr13Wave9Harness() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const activeRoom = signal<string>('room-ds');
  const sidebarExpanded = signal(true);
  const reactions = signal<readonly AgentRoomReaction[]>(INITIAL_REACTIONS);
  const quotes = signal<readonly QuoteRef[]>(INITIAL_QUOTES);
  const focusedQuote = signal<number | null>(null);
  const jumpedQuote = signal<string>('none');
  const deliveredCount = signal(0);
  const jumpedNote = signal<string>('none');
  const membersOpen = signal(false);

  const sampleMembers: readonly AgentRoomMember[] = [
    {
      sessionId: 'agent-reviewer',
      title: 'Design Reviewer',
      roleName: 'Reviewer',
      backendLabel: 'Claude',
      workspacePath: '/workspace',
      activity: 'idle',
      sharedRooms: [
        { sessionId: 'room-rel', title: 'Release Readiness' },
        { sessionId: 'room-ops', title: 'Terminal & Accessibility' },
      ],
    },
  ];

  const stubHost = {
    query: async () => ({ roles: [] }) as never,
    control: async () => ({ reply: {} }) as never,
  };

  const reviewStore = createReviewStore();
  reviewStore.upsertNote({
    sessionId: 'sess-pr13',
    path: { bytesBase64: 'cGFja2FnZXMvbWFrYS11aS9zcmMvY29tcG9uZW50cy9yZWNpcGVzLnRz' },
    pathLabel: 'packages/maka-ui/src/components/recipes.ts',
    side: 'new',
    startLine: 2170,
    endLine: 2170,
    excerpt: 'const trayBg = darkBackground(canvas) !== theme.dark ? group : canvas;',
    comment: 'Verify opposite-polarity dark sidebar isolation on composer tray.',
  });

  const theme = computed<ResolvedTheme>(() => {
    const preset = PRESETS[mode()];
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: preset.scheme,
        colorSchemePreference: preset.scheme,
        os: 'macos',
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: preset.highContrast,
      },
    });
  });

  effect(() => {
    const preset = PRESETS[mode()];
    setColorScheme(preset.scheme);
  });

  const runtime = makeRuntime(theme);

  const toggleReaction = (emoji: string) => {
    reactions.set(
      reactions().map((item) => {
        if (item.emoji !== emoji) return item;
        const hasHuman = item.actors.some((a) => a.kind === 'human');
        const actors = hasHuman
          ? item.actors.filter((a) => a.kind !== 'human')
          : [...item.actors, { kind: 'human' as const }];
        return { ...item, actors };
      }),
    );
  };

  const quoteOwner = {
    quotes: () => quotes(),
    editable: () => true,
    removeQuote(index: number) {
      quotes.set(quotes().filter((_, i) => i !== index));
    },
    setQuoteNote(index: number, note: string) {
      quotes.set(quotes().map((q, i) => (i === index ? { ...q, note } : q)));
    },
    focusedQuote: () => focusedQuote(),
    focusQuote(index: number | null) {
      focusedQuote.set(index);
    },
    jumpToQuote(quote: QuoteRef) {
      jumpedQuote.set(quote.label ?? quote.text);
    },
  };

  const statusLine = computed(
    () =>
      'room:' +
      activeRoom() +
      '|sb:' +
      (sidebarExpanded() ? '1' : '0') +
      '|rx:' +
      reactions()
        .map((r) => (r.actors.some((a) => a.kind === 'human') ? '1' : '0') + ':' + r.actors.length)
        .join(',') +
      '|q:' +
      quotes().length +
      '|fq:' +
      String(focusedQuote() ?? 'none') +
      '|del:' +
      deliveredCount() +
      '|jn:' +
      jumpedNote(),
  );

  const themeLine = computed(() => {
    const t = theme();
    return (
      'theme:' +
      mode() +
      '|dark:' +
      (t.dark ? '1' : '0') +
      '|hc:' +
      (t.highContrast ? '1' : '0') +
      '|term:' +
      (t.terminal ? '1' : '0')
    );
  });

  const styleProbe = computed(() => {
    const t = theme();
    const sbSel = resolveSidebarSelectedRowInteractiveColors(t);
    const unselCanvas = t.surfaces.canvas;
    const unselFg = resolveReadableToneAcross(
      unselCanvas.foregrounds.text,
      [
        unselCanvas.background,
        resolveOpaqueLayer(unselCanvas.states.quiet, unselCanvas.background),
        resolveOpaqueLayer(unselCanvas.states.press, unselCanvas.background),
      ],
      { dark: darkBackground(unselCanvas.background), highContrast: t.highContrast },
    );
    const tray = resolveComposerTrayStyle(t, COMPOSER_CORNER, true);
    const rich = resolveRichTooltipStyle(t);
    const raised = resolveRaisedControlStyle(t);
    const display = resolveDisplayTextStyle(t);
    return [
      'canvas:' + t.surfaces.canvas.background,
      'sheet:' + t.surfaces.sheet.background,
      'group:' + t.surfaces.group.background,
      'trayBg:' + (tray.backgroundColor ?? 'none'),
      'sbSelRest:' + sbSel.restBg,
      'sbSelHover:' + sbSel.hoverBg,
      'sbSelPress:' + sbSel.pressBg,
      'sbSelText:' + sbSel.textColor,
      'sbUnselText:' + unselFg,
      'usesSheet:' + (sidebarSelectedUsesSheet(t) ? '1' : '0'),
      'richRadius:' + rich.borderRadius,
      'richShadow:' + (rich.boxShadow ? 'set' : 'none'),
      'raisedShadow:' + (raised.boxShadow ? 'set' : 'none'),
      'displayLh:' + display.lineHeight,
    ].join('|');
  });

  return (
    <ErrorBoundary
      fallback={(err) => (
        <View style={{ flex: 1, padding: 16 }}>
          <Text testID="pr13-error">{String(err)}</Text>
        </View>
      )}
    >
      <MakaUiProvider runtime={runtime}>
        <Surface
          level="panel"
          style={{ flex: 1, width: '100%', height: '100%', minHeight: 0, flexDirection: 'row' }}
        >
          {/* Left sidebar rail on canvas surface (dark #101010 in Paper Light dark sidebar) */}
          <Surface
            level="canvas"
            testID="pr13-sidebar"
            style={{
              width: 248,
              minHeight: 0,
              padding: 12,
              gap: 10,
              borderRightWidth: theme().geometry.lineWidth,
              borderRightColor: theme().surfaces.canvas.border,
            }}
          >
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
                  ...resolveSectionHeaderStyle(theme(), 'canvas'),
                  flex: 1,
                }}
              >
                Rooms
              </Text>
              <SidebarToggle
                surface="canvas"
                expanded={sidebarExpanded()}
                toggle={() => sidebarExpanded.set(!sidebarExpanded())}
              />
            </View>

            <View style={{ gap: 4 }}>
              {ROOM_ITEMS.map((item) => {
                const active = () => activeRoom() === item.id;
                const sbSel = () => resolveSidebarSelectedRowInteractiveColors(theme());
                const unselText = () => {
                  const t = theme();
                  const c = t.surfaces.canvas;
                  return resolveReadableToneAcross(
                    c.foregrounds.text,
                    [
                      c.background,
                      resolveOpaqueLayer(c.states.quiet, c.background),
                      resolveOpaqueLayer(c.states.press, c.background),
                    ],
                    { dark: darkBackground(c.background), highContrast: t.highContrast },
                  );
                };
                return (
                  <Button
                    surface="canvas"
                    emphasis="quiet"
                    selected={active()}
                    accessibilityLabel={item.title}
                    onPress={() => activeRoom.set(item.id)}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      paddingHorizontal: 8,
                      paddingVertical: 0,
                      minHeight: 30,
                      height: 30,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      ...(active()
                        ? resolveSidebarSelectedRowStyle(theme())
                        : { backgroundColor: 'transparent' }),
                    }}
                    hoverStyle={{
                      backgroundColor: active()
                        ? sbSel().hoverBg
                        : theme().surfaces.canvas.states.quiet,
                    }}
                    activeStyle={{
                      backgroundColor: active()
                        ? sbSel().pressBg
                        : theme().surfaces.canvas.states.press,
                    }}
                    focusStyle={resolveFocusRingStyle(theme())}
                  >
                    <SidebarStatusMark
                      kind={() => item.status}
                      surface="canvas"
                      selected={active}
                    />
                    <Text
                      style={{
                        ...resolveSidebarLabelStyle(theme()),
                        flex: 1,
                        minWidth: 0,
                        numberOfLines: 1,
                        color: active() ? sbSel().textColor : unselText(),
                        fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                      }}
                    >
                      {item.title}
                    </Text>
                    {item.unread > 0 ? (
                      <Text
                        style={{
                          fontSize: FONT_SIZES.micro,
                          fontVariant: ['tabular-nums'],
                          color: active()
                            ? sbSel().mutedColor
                            : theme().surfaces.canvas.foregrounds.muted,
                        }}
                      >
                        {String(item.unread)}
                      </Text>
                    ) : null}
                  </Button>
                );
              })}
            </View>

            <View style={{ marginTop: 'auto', gap: 6 }}>
              <Text style={resolveSectionHeaderStyle(theme(), 'canvas')}>Theme Switcher</Text>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                {(
                  [
                    ['light', 'Light', 'theme-light'],
                    ['dark', 'Dark', 'theme-dark'],
                    ['paper-mixed', 'Paper #101010', 'theme-paper-mixed'],
                    ['high-contrast', 'High Contrast', 'theme-high-contrast'],
                  ] as const
                ).map(([id, label, testID]) => (
                  <Button
                    testID={testID}
                    surface="canvas"
                    emphasis={mode() === id ? 'primary' : 'subtle'}
                    size="sm"
                    label={label}
                    onPress={() => mode.set(id)}
                  />
                ))}
              </View>
            </View>
          </Surface>

          {/* Main content panel */}
          <View
            testID="pr13-migration-root"
            style={{ flex: 1, minHeight: 0, minWidth: 0, padding: 16, gap: 12 }}
          >
            {/* Header & telemetry */}
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 12,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <SidebarToggle
                  surface="panel"
                  expanded={false}
                  toggle={() => sidebarExpanded.set(!sidebarExpanded())}
                />
                <Button
                  size="sm"
                  emphasis="quiet"
                  label="Open room members"
                  onPress={() => membersOpen.set(true)}
                />
                <Text style={{ ...resolveDisplayTextStyle(theme()), color: theme().colors.text }}>
                  Maka Design System PR 13 (Wave 9)
                </Text>
              </View>
              <Text
                testID="pr13-theme-line"
                style={{ fontSize: FONT_SIZES.small, color: theme().colors.muted }}
              >
                {themeLine()}
              </Text>
            </View>

            <Text
              testID="pr13-status-line"
              style={{ fontSize: FONT_SIZES.small, color: theme().colors.secondary }}
            >
              {statusLine()}
            </Text>
            <Text
              testID="pr13-style-probe"
              style={{ fontSize: FONT_SIZES.micro, color: theme().colors.muted }}
            >
              {styleProbe()}
            </Text>

            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ gap: 14, paddingBottom: 16 }}>
                {/* Row 1: Room Reactions + Chart Series Swatches */}
                <View style={{ flexDirection: 'row', gap: 12, alignItems: 'flex-start' }}>
                  <Surface
                    level="sheet"
                    testID="pr13-reactions-card"
                    style={{
                      flex: 1,
                      padding: 12,
                      gap: 8,
                      borderRadius: resolveThemeNominalRadius(theme(), 12),
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Text style={resolveSectionHeaderStyle(theme(), 'sheet')}>
                      Room Reactions (RoomReactions.tsx)
                    </Text>
                    <RoomReactionStrip
                      messageId={() => 'msg-1'}
                      reactions={() => reactions()}
                      burstFor={() => 0}
                      name={(id) =>
                        id === 'human'
                          ? 'You'
                          : id === 'reviewer'
                            ? 'Design Reviewer'
                            : 'Rust Verifier'
                      }
                      onToggle={toggleReaction}
                      onOpenAgent={() => {}}
                    />
                  </Surface>

                  <Surface
                    level="sheet"
                    testID="pr13-charts-card"
                    style={{
                      flex: 1,
                      padding: 12,
                      gap: 8,
                      borderRadius: resolveThemeNominalRadius(theme(), 12),
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Text style={resolveSectionHeaderStyle(theme(), 'sheet')}>
                      Semantic Chart Series (6-Color Token Palette)
                    </Text>
                    <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
                      {resolveChartSeriesColors(theme(), 'sheet').map((color, idx) => (
                        <View
                          style={{
                            flex: 1,
                            height: 22,
                            borderRadius: resolveThemeNominalRadius(theme(), 6),
                            backgroundColor: color,
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <Text
                            style={{
                              fontSize: FONT_SIZES.micro,
                              fontVariant: ['tabular-nums'],
                              color: theme().surfaces.sheet.background,
                            }}
                          >
                            {'S' + String(idx + 1)}
                          </Text>
                        </View>
                      ))}
                    </View>
                  </Surface>
                </View>

                {/* Row 2: Composer Tray + DraftQuotes (vertical multi-child Button check) */}
                <View
                  testID="pr13-composer-tray"
                  style={resolveComposerTrayStyle(theme(), COMPOSER_CORNER, true)}
                >
                  <View style={{ paddingHorizontal: 8, paddingVertical: 6, gap: 6 }}>
                    <Text style={resolveSectionHeaderStyle(theme(), 'group')}>
                      Composer Shelf & Draft Quotes (DraftQuotes.tsx)
                    </Text>
                    <DraftQuotes owner={quoteOwner} focusEditor={() => {}} />
                  </View>
                  <View
                    style={{
                      ...resolveComposerFieldStyle(theme(), true),
                      borderRadius: resolveThemeNominalRadius(theme(), COMPOSER_CORNER),
                      paddingHorizontal: 14,
                      paddingVertical: 10,
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                    }}
                  >
                    <Text style={{ fontSize: FONT_SIZES.body, color: theme().colors.muted }}>
                      Message Design System Wave 9...
                    </Text>
                    <Button emphasis="primary" size="sm" label="Send" onPress={() => {}} />
                  </View>
                </View>

                {/* Row 3: ReviewBatchBar (vertical button + compact 24px controls) + SpecProblem */}
                <View style={{ flexDirection: 'row', gap: 12, alignItems: 'flex-start' }}>
                  <View testID="pr13-review-card" style={{ flex: 1, minWidth: 0 }}>
                    <ReviewBatchBar
                      sessionId="sess-pr13"
                      store={reviewStore}
                      canPrompt={true}
                      onJumpToNote={(note) => jumpedNote.set(note.pathLabel)}
                      onDeliver={() => {
                        deliveredCount.set(deliveredCount() + 1);
                        return false;
                      }}
                    />
                  </View>

                  <View testID="pr13-spec-card" style={{ flex: 1, minWidth: 0 }}>
                    <SpecProblem
                      title="Spec validation warning"
                      reason="Unexpected token in card layout block at line 14."
                      source={() => (
                        <Text
                          style={{
                            fontFamily: 'monospace',
                            fontSize: FONT_SIZES.small,
                            color: theme().surfaces.group.foregrounds.secondary,
                          }}
                        >
                          {'{"type":"Card","props":{"title":"Wave 9"}}'}
                        </Text>
                      )}
                    />
                  </View>
                </View>
              </View>
            </Scroll>
          </View>
        </Surface>
        {membersOpen() ? (
          <RoomMembersModal
            sessionId="room-ds"
            workspacePath="/workspace"
            host={stubHost}
            name={(id) => (id === 'agent-reviewer' ? 'Design Reviewer' : id)}
            members={() => sampleMembers}
            defaultResponder={() => 'agent-reviewer'}
            searchSessions={async () => []}
            onOpenAgent={() => {}}
            onChanged={async () => {}}
            onClose={() => membersOpen.set(false)}
          />
        ) : null}
      </MakaUiProvider>
    </ErrorBoundary>
  );
}

mount(() => {
  const windowed = Boolean((host.params as Record<string, unknown> | undefined)?.windowed);
  if (windowed) {
    return (
      <Window
        id="main"
        title="Maka Design System PR 13 (Wave 9)"
        defaultSize={{ width: 1360, height: 880 }}
        minSize={{ width: 960, height: 640 }}
        defaultPosition="center"
      >
        <Pr13Wave9Harness />
      </Window>
    );
  }
  return <Pr13Wave9Harness />;
});
