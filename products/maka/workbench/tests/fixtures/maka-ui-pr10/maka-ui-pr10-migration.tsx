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
  resolveComposerFieldStyle,
  resolveTheme,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  withAlpha,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import type { ComposerSendStatus } from '../../../../../../packages/plugin-sdk/src/composer-view.js';
import { AnswerSourceList, SourceChip, type AnswerSource } from '../../../app/AnswerSources';
import { ChoiceIndicator } from '../../../app/ChoiceIndicator';
import { CompactReplyFooter, LocalMessageCopy } from '../../../app/CompactReplyFooter';
import { ConversationSelectionBar } from '../../../../../../plugins/agent/conversations/ui/ForwardMessagesDialog';
import type { ForwardDestinations } from '../../../../../../plugins/agent/conversations/ui/forwardMessages';
import { ForwardedMessagesButton } from '../../../app/ForwardedMessages';
import { HostProvider, type Host } from '../../../app/host';
import { Icon, isIconName } from '../../../app/Icon';
import { installWorkbenchLocaleCatalog } from '../../../app/localeCatalog';
import { MarkdownToc } from '../../../app/MarkdownToc';
import type { TocHeadingItem } from '../../../app/markdownTocModel';
import { MessageQuotes } from '../../../app/MessageQuotes';
import {
  MessageSelectCheckbox,
  type MessageBatchExportController,
} from '../../../app/MessageSelectionBar';

installWorkbenchLocaleCatalog();
import { PendingMessage } from '../../../app/PendingMessage';
import { SideCardFrame, SideHeader, SideNotes, SideQuotes } from '../../../app/SideQuestionCard';
import { StreamText } from '../../../app/StreamText';
import { DayDivider, NewDivider } from '../../../app/TimelineDividers';
import { UserMessageBody } from '../../../app/UserMessageBody';
import { VoiceCallCard } from '../../../app/VoiceCallCard';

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

const SAMPLE_SOURCES: readonly AnswerSource[] = [
  {
    key: 'src-1',
    title: 'Maka Design System RFC #9112',
    site: 'github.com',
    url: 'https://github.com/apache/maka/issues/9112',
  },
  {
    key: 'src-2',
    title: 'WCAG 2.1 Contrast Guidelines',
    site: 'w3.org',
    url: 'https://www.w3.org/TR/WCAG21/',
  },
];

const SAMPLE_HEADINGS: readonly TocHeadingItem[] = [
  { id: 'h-overview', title: 'Wave 6 Overview', level: 1, blockIndex: 0 },
  { id: 'h-messages', title: 'Message & Reply Actions', level: 2, blockIndex: 1 },
  { id: 'h-cards', title: 'Tool Cards & Indicators', level: 2, blockIndex: 2 },
  { id: 'h-forwarding', title: 'Forwarding Dialog', level: 2, blockIndex: 3 },
];

const LONG_USER_MESSAGE = [
  'Line 1: Verify UserMessageBody preview clamping and expand/collapse toggle.',
  'Line 2: Ensure readingTextStyle maps cleanly to resolveReadingTextStyle.',
  'Line 3: Keep search highlights contrast-safe in light and dark themes.',
  'Line 4: Confirm DisclosureChevron flips smoothly on press.',
  'Line 5: Preserve full text selection once expanded.',
  'Line 6: Keep terminal mode flat without rounded box artifacts.',
  'Line 7: Confirm Wave 6 migration keeps all existing ergonomics.',
  'Line 8: Final verification line beyond the collapsed preview budget.',
].join('\n');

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

function Pr10Wave6Workbench() {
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

  const userExpanded = signal(false);
  const selectedIds = signal<ReadonlySet<string>>(new Set(['msg-1']));
  const selectionActive = signal(true);
  const activeHeading = signal<string | null>('h-overview');
  const activeSideId = signal<string | null>('side-1');
  const retryCount = signal(0);
  const dismissCount = signal(0);
  const forwardCount = signal(0);
  const switchOn = signal(true);

  const mockHost = {
    query: async (plugin: string, method: string) => {
      if (plugin === 'agent' && method === 'source') {
        const body = 'Audit Paper Light contrast';
        return {
          kind: 'ready',
          through: 1,
          source: {
            position: { kind: 'live', index: 0 },
            field: 'body',
            role: 'assistant',
            format: 'text',
            offset: 0,
            totalBytes: body.length,
            text: body,
          },
        };
      }
      if (plugin === 'agent' && method === 'list') {
        return {
          revision: 1,
          after: null,
          sessions: [
            {
              id: 'sess-target-1',
              kind: 'agent',
              archived: false,
              title: 'Target Review Session',
              workspace: { path: '/workspace/maka', projectId: 'proj-1' },
              backend: { kind: 'model', modelId: 'gemini-neon' },
            },
          ],
        };
      }
      return {};
    },
  } as unknown as Host;

  const forwardDestinations: ForwardDestinations = {
    projects: () => [
      {
        reference: { id: 'proj-1', kind: 'directory' },
        name: 'Maka',
        path: '/workspace/maka',
        archived: false,
        available: true,
      } as ReturnType<ForwardDestinations['projects']>[number],
    ],
    bakaSession: () => null,
    target: (sessionId: string) => {
      if (sessionId === 'sess-target-1') {
        return {
          // Keep saving in-flight across the 300ms delayed spinner window to prove
          // multi-column row buttons never hide children or stack a duplicate spinner.
          forwardDraftQuotes: () => {
            forwardCount.set(forwardCount() + 1);
            return new Promise<'saved'>(() => {});
          },
          focus: () => {},
        };
      }
      return null;
    },
    create: async () => ({ id: 'sess-new', kind: 'agent', archived: false }),
    open: () => {},
  };

  const selectionController: MessageBatchExportController = {
    selection: {
      active: selectionActive,
      selectedIds,
      isSelected: (id: string) => selectedIds().has(id),
      toggle: (id: string) => {
        const next = new Set(selectedIds());
        if (next.has(id)) next.delete(id);
        else next.add(id);
        selectedIds.set(next);
      },
      clear: () => selectedIds.set(new Set()),
      enter: () => selectionActive.set(true),
      exit: () => selectionActive.set(false),
    } as unknown as MessageBatchExportController['selection'],
    active: selectionActive,
    busy: () => false,
    selectedCount: () => selectedIds().size,
    clear: () => selectedIds.set(new Set()),
    exit: () => selectionActive.set(false),
    run: async () => {},
    cancelRef: () => {},
  };

  const pendingSend: ComposerSendStatus = {
    id: 'send-1',
    state: 'failed',
    busy: false,
    retryable: true,
    detail: 'Connection interrupted while sending.',
    text: 'Draft follow-up pending retry',
    attachments: [],
    quotes: [],
  };

  const themeProbe = () => {
    const t = resolvedTheme();
    return `theme:${mode()}|dark:${t.dark ? 1 : 0}|hc:${t.highContrast ? 1 : 0}|term:${t.terminal ? 1 : 0}`;
  };

  const styleProbe = () => {
    const t = resolvedTheme();
    const field = resolveComposerFieldStyle(t, { focused: false, standalone: true });
    return `sel:${t.states.selected}|group:${t.surfaces.group.background}|canvas:${t.surfaces.canvas.background}|shadow:${field.boxShadow ? 1 : 0}`;
  };

  const stateProbe = () =>
    `exp:${userExpanded() ? 1 : 0}|sel:${selectedIds().size}|toc:${activeHeading()}|side:${activeSideId()}|retry:${retryCount()}|dismiss:${dismissCount()}|fwd:${forwardCount()}`;

  const body = (
    <ErrorBoundary
      fallback={(err) => (
        <View testID="pr10-error" style={{ padding: 16 }}>
          <Text>{String(err)}</Text>
        </View>
      )}
    >
      <HostProvider value={mockHost}>
        <MakaUiProvider runtime={runtime}>
          <Surface
            level="panel"
            testID="pr10-migration-root"
            style={{
              flex: 1,
              width: '100%',
              height: '100%',
              flexDirection: 'row',
              backgroundColor: resolvedTheme().surfaces.panel.background,
            }}
          >
            {/* Left Canvas Sidebar proving Paper Light #101010 dark sidebar isolation */}
            <Surface
              level="canvas"
              testID="pr10-canvas-sidebar"
              style={{
                width: 220,
                padding: 12,
                gap: 10,
                borderRightWidth: resolvedTheme().geometry.lineWidth,
                borderRightColor: resolvedTheme().colors.lineSoft,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  fontWeight: FONT_WEIGHTS.semibold,
                  color: resolvedTheme().surfaces.canvas.foregrounds.text,
                }}
              >
                Maka DS Wave 6
              </Text>
              <Text
                testID="pr10-theme-probe"
                style={{
                  fontSize: FONT_SIZES.caption,
                  color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {themeProbe()}
              </Text>
              <Text
                testID="pr10-style-probe"
                style={{
                  fontSize: FONT_SIZES.caption,
                  color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {styleProbe()}
              </Text>
              <Text
                testID="pr10-state-probe"
                style={{
                  fontSize: FONT_SIZES.caption,
                  color: resolvedTheme().surfaces.canvas.foregrounds.secondary,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {stateProbe()}
              </Text>
              <View style={{ gap: 4 }}>
                {(
                  [
                    ['light', 'Light'],
                    ['dark', 'Dark'],
                    ['paper-mixed', 'Paper #101010'],
                    ['high-contrast', 'High Contrast'],
                  ] as const
                ).map(([presetId, label]) => (
                  <Button
                    testID={`theme-${presetId}`}
                    emphasis="quiet"
                    surface="canvas"
                    size="sm"
                    selected={mode() === presetId}
                    label={label}
                    onPress={() => mode.set(presetId)}
                    style={{ justifyContent: 'flex-start' }}
                  />
                ))}
              </View>
              <View style={{ marginTop: 8, gap: 6 }}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: resolvedTheme().surfaces.canvas.foregrounds.secondary,
                  }}
                >
                  Choice Indicators
                </Text>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                  <ChoiceIndicator kind="checkbox" checked />
                  <ChoiceIndicator kind="checkbox" checked={false} mixed />
                  <ChoiceIndicator kind="radio" checked />
                  <ChoiceIndicator kind="switch" checked={switchOn()} />
                </View>
              </View>
            </Surface>

            {/* Main Conversation Column */}
            <View style={{ flex: 1, minWidth: 0, flexDirection: 'row' }}>
              <Scroll style={{ flex: 1, minWidth: 0 }}>
                <View style={{ padding: 16, gap: 14, maxWidth: 760 }}>
                  <DayDivider label={() => ({ short: '22:00', long: 'Thu, Dec 31 · 22:00' })} />
                  <NewDivider />

                  {/* Selectable message row: selected fill lives BELOW content while zIndex:1 hit area stays transparent */}
                  <View
                    testID="pr10-selectable-row"
                    style={{
                      position: 'relative',
                      flexDirection: 'row',
                      alignItems: 'flex-start',
                      gap: 10,
                      padding: 10,
                      borderRadius: resolvedTheme().terminal ? 0 : 12,
                      borderWidth: resolvedTheme().geometry.lineWidth,
                      borderColor: resolvedTheme().colors.lineSoft,
                      backgroundColor: selectedIds().has('msg-1')
                        ? withAlpha(resolvedTheme().colors.accent, 0.07)
                        : undefined,
                    }}
                  >
                    <MessageSelectCheckbox
                      selected={() => selectedIds().has('msg-1')}
                      onToggle={() => {
                        const next = new Set(selectedIds());
                        if (next.has('msg-1')) next.delete('msg-1');
                        else next.add('msg-1');
                        selectedIds.set(next);
                      }}
                    />
                    <View style={{ flex: 1, minWidth: 0, gap: 6 }}>
                      <MessageQuotes
                        quotes={() => [
                          {
                            label: 'spec.md',
                            text: 'Selection hit area stays transparent over quotes.',
                          },
                        ]}
                      />
                      <StreamText
                        text={() =>
                          'Wave 6 migrates message actions, tool cards, and Markdown readers cleanly to @maka-agent/ui.'
                        }
                      />
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <SourceChip source={() => SAMPLE_SOURCES[0]} openLink={async () => {}} />
                        <ForwardedMessagesButton
                          card={{
                            id: 'tr-1',
                            source: { sessionId: 's-1', sessionName: 'Design Review' },
                            items: [
                              {
                                role: 'user',
                                text: 'Audit Paper Light contrast',
                                totalBytes: 26,
                                through: 1,
                                position: { kind: 'live', index: 0 },
                              },
                            ],
                          }}
                        />
                      </View>
                    </View>
                  </View>

                  {/* UserMessageBody expand/collapse */}
                  <View
                    testID="pr10-user-body"
                    style={{
                      padding: 12,
                      borderRadius: resolvedTheme().terminal ? 0 : 12,
                      backgroundColor: resolvedTheme().surfaces.group.background,
                    }}
                  >
                    <UserMessageBody
                      text={() => LONG_USER_MESSAGE}
                      expanded={userExpanded}
                      maxLines={3}
                    >
                      <Text style={{ color: resolvedTheme().colors.text }}>
                        {LONG_USER_MESSAGE}
                      </Text>
                    </UserMessageBody>
                  </View>

                  {/* AnswerSourceList & CompactReplyFooter */}
                  <AnswerSourceList sources={() => SAMPLE_SOURCES} openLink={async () => {}} />
                  <CompactReplyFooter
                    copy={<LocalMessageCopy text={() => 'Sample reply text'} />}
                    at={1_767_200_000_000}
                    metrics={() => ({ elapsed: 1420, name: 'Gemini Neon' })}
                  />

                  {/* VoiceCallCard */}
                  <VoiceCallCard
                    call={() => ({
                      callId: 'call-1',
                      startedAt: 1_767_200_000_000,
                      endedAt: 1_767_200_095_000,
                      count: 2,
                    })}
                    load={async () => [
                      { sequence: 1, speaker: 'user', text: 'Check Paper Light sidebar polarity.' },
                      { sequence: 2, speaker: 'agent', text: 'Verified across all 40 themes.' },
                    ]}
                  />

                  {/* PendingMessage with failed warning state */}
                  <View
                    style={{
                      borderRadius: resolvedTheme().terminal ? 0 : 12,
                      borderWidth: resolvedTheme().geometry.lineWidth,
                      borderColor: resolvedTheme().colors.lineSoft,
                      backgroundColor: resolvedTheme().surfaces.group.background,
                    }}
                  >
                    <PendingMessage
                      session={{
                        connected: () => true,
                        retrySend: () => retryCount.set(retryCount() + 1),
                        editSend: () => {},
                        checkSend: () => {},
                        dismissSend: () => dismissCount.set(dismissCount() + 1),
                      }}
                      message={pendingSend}
                    />
                  </View>

                  {/* SideNotes */}
                  <SideNotes
                    questions={() => [
                      {
                        id: 'side-1',
                        title: 'Verify SideCardFrame on Paper Light',
                        activity: 'waiting',
                        hasUnread: false,
                      },
                      {
                        id: 'side-2',
                        title: 'Check unread dot contrast',
                        activity: 'idle',
                        hasUnread: true,
                      },
                    ]}
                    shown={activeSideId}
                    open={(id) => activeSideId.set(id)}
                  />

                  {/* ConversationSelectionBar + real ForwardMessagesDialog */}
                  <ConversationSelectionBar
                    controller={selectionController}
                    enabled
                    sessionId="sess-source"
                    title={() => 'Wave 6 Review'}
                    through={() => 1}
                    collect={(ids) =>
                      ids.has('msg-1')
                        ? [
                            {
                              kind: 'row',
                              rowId: 'msg-1',
                              row: {
                                key: 'msg-1',
                                role: 'assistant',
                                finalOutput: true,
                                field: 'body',
                                text: 'Audit Paper Light contrast',
                                position: { kind: 'live', index: 0 },
                                totalBytes: 26,
                              },
                            },
                          ]
                        : []
                    }
                    destinations={forwardDestinations}
                  />
                </View>
              </Scroll>

              {/* Right Column: SideCardFrame + MarkdownToc */}
              <View style={{ width: 290, padding: 14, gap: 14, flexShrink: 0 }}>
                <View testID="pr10-side-card-wrap">
                  <SideCardFrame>
                    <SideHeader title={() => 'Side Question Card'} close={() => {}} />
                    <View style={{ padding: 12, gap: 8 }}>
                      <SideQuotes
                        quotes={[
                          {
                            text: 'SideCardFrame uses surfaces.group so Paper Light #101010 dark sidebars stay crisp.',
                          },
                        ]}
                      />
                    </View>
                  </SideCardFrame>
                </View>

                <View testID="pr10-toc-docked" style={{ height: 140 }}>
                  <MarkdownToc
                    turnKey={() => 'turn-1'}
                    items={() => SAMPLE_HEADINGS}
                    active={activeHeading}
                    mode={() => ({ kind: 'docked', left: 0, width: 240 })}
                    select={(item) => activeHeading.set(item.id)}
                  />
                </View>

                <View testID="pr10-toc-rail" style={{ height: 80 }}>
                  <MarkdownToc
                    turnKey={() => 'turn-1'}
                    items={() => SAMPLE_HEADINGS}
                    active={activeHeading}
                    mode={() => ({ kind: 'compact', railLeft: 4, popoverWidth: 220 })}
                    select={(item) => activeHeading.set(item.id)}
                  />
                </View>
              </View>
            </View>
          </Surface>
        </MakaUiProvider>
      </HostProvider>
    </ErrorBoundary>
  );

  if (isTerminal) return body;
  return (
    <Window
      id="pr10-wave6"
      title="Maka Design System PR 10 Wave 6"
      defaultSize={{ width: 1360, height: 900 }}
    >
      {body}
    </Window>
  );
}

mount(() => <Pr10Wave6Workbench />);
