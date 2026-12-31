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
import type { RichEditorSession } from 'nsh/base';
import { Window } from 'nsh/desktop';
import {
  Button,
  createUiThemeAdapter,
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  presetLooks,
  resolveTheme,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../../packages/plugin-sdk/src/workbench.js';
import { buildNotesEditorStyles } from '../../../../../../plugins/application/notes/ui/editorTheme';
import type { OutlineHeading } from '../../../../../../plugins/application/notes/ui/markdownCodec';
import type { NoteDiffHunk } from '../../../../../../plugins/application/notes/ui/noteDiff';
import { renderNotesBubbleMenu } from '../../../../../../plugins/application/notes/ui/NotesBubbleMenu';
import { NotesOutlinePanel } from '../../../../../../plugins/application/notes/ui/NotesOutlinePanel';
import { NotesReviewBar } from '../../../../../../plugins/application/notes/ui/NotesReviewBar';
import {
  NotesFullscreenSidebar,
  type OutgoingLinkItem,
  type TreeEdit,
} from '../../../../../../plugins/application/notes/ui/NotesSidebar';
import {
  stableLinkChipKey,
  type InlineNoteLinkSpan,
} from '../../../../../../plugins/application/notes/ui/noteLinks';
import {
  NotesInlineLinkChip,
  resolveNoteLinkChipLook,
} from '../../../../../../plugins/application/notes/ui/NotesStageView';
import { NotesTasksView } from '../../../../../../plugins/application/notes/ui/NotesTasksView';
import { NotesToolCard } from '../../../../../../plugins/application/notes/ui/NotesToolCard';
import type {
  CollectionDocSummary,
  PersonalNote,
  PersonalNotesStore,
} from '../../../../../../plugins/application/notes/ui/store';
import type { ParsedMarkdownTask } from '../../../../../../plugins/shared/noteTasks.ts';
import { AttachmentPicker } from '../../../../web-nsh/src/webComponents';
import { BrandIcon } from '../../../app/BrandIcon';
import { CodeBlockAction, codeBlockStyles } from '../../../app/codeBlockLook';
import { Icon, isIconName } from '../../../app/Icon';
import { PluginIcon } from '../../../app/PluginIcon';
import { ProfileAvatar } from '../../../app/ProfileAvatar';
import { SourceText } from '../../../app/SourceText';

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

const SAMPLE_NOTES: readonly PersonalNote[] = [
  {
    id: '2026-12-31',
    title: 'Daily Plan 2026-12-31',
    uri: 'note://2026-12-31',
    tags: ['release', 'ds'],
    links: ['design/sheet-recipe'],
    status: 'in-progress',
    priority: 'high',
    revision: 'rev-1',
    updatedAt: 1_767_200_000_000,
  },
  {
    id: 'design/wave5-spec',
    title: 'Wave 5 Migration Spec',
    uri: 'note://design/wave5-spec',
    tags: ['maka-ui', 'notes'],
    links: [],
    status: 'todo',
    priority: 'medium',
    revision: 'rev-1',
    updatedAt: 1_767_190_000_000,
  },
  {
    id: 'design/sheet-recipe',
    title: 'Sheet Surface Recipe',
    uri: 'note://design/sheet-recipe',
    tags: ['tokens'],
    links: [],
    status: 'done',
    priority: 'low',
    revision: 'rev-1',
    updatedAt: 1_767_180_000_000,
  },
];

const SAMPLE_FOLDERS: readonly string[] = ['design'];

const SAMPLE_OUTLINE: readonly OutlineHeading[] = [
  { index: 0, pos: 12, level: 1, text: 'Wave 5 Architecture' },
  { index: 1, pos: 84, level: 2, text: 'Canvas Sidebar Polarity' },
  { index: 2, pos: 160, level: 2, text: 'Sheet Surface Recipe' },
];

const SAMPLE_SUMMARY: CollectionDocSummary = {
  key: 'personal:design/sheet-recipe',
  scope: 'personal',
  title: 'Sheet Surface Recipe',
  subtitle: 'design/sheet-recipe',
  links: [],
  personalId: 'design/sheet-recipe',
};

const SAMPLE_OUTGOING: readonly OutgoingLinkItem[] = [
  {
    key: 'out:sheet-recipe',
    target: 'design/sheet-recipe',
    displayTitle: 'Sheet Surface Recipe',
    subtitle: 'design/sheet-recipe',
    status: 'resolved',
    resolvedItem: SAMPLE_SUMMARY,
  },
];

const SAMPLE_BACKLINKS: readonly CollectionDocSummary[] = [
  {
    key: 'personal:2026-12-31',
    scope: 'personal',
    title: 'Daily Plan 2026-12-31',
    subtitle: '2026-12-31',
    links: ['design/sheet-recipe'],
    personalId: '2026-12-31',
  },
];

const SAMPLE_HUNKS: readonly NoteDiffHunk[] = [
  {
    id: 'hunk-1',
    beforeStart: 12,
    afterStart: 12,
    beforeLines: ['- borderColor: C.lineSoft', '- backgroundColor: C.sheet'],
    afterLines: [
      '+ borderColor: theme.colors.lineSoft',
      '+ ...resolveSheetStyle(theme, { radius: 12 })',
    ],
    beforeContext: ['const bubbleStyle = () => ({'],
    afterContext: ['});'],
  },
  {
    id: 'hunk-2',
    beforeStart: 40,
    afterStart: 40,
    beforeLines: ['- backgroundColor: C.chrome'],
    afterLines: ['+ backgroundColor: theme.surfaces.canvas.background'],
    beforeContext: ['<View style={{'],
    afterContext: ['}}>'],
  },
];

const SAMPLE_TASKS = new Map<string, readonly ParsedMarkdownTask[]>([
  [
    '2026-12-31',
    [
      {
        checkboxOffset: 2,
        lineIndex: 3,
        text: 'Audit Paper Light dark sidebar contrast',
        textTruncated: false,
        checked: false,
        depth: 0,
        rawLine: '- [ ] Audit Paper Light dark sidebar contrast',
        lineLength: 45,
        canonicalHash: 101,
      },
      {
        checkboxOffset: 2,
        lineIndex: 4,
        text: 'Verify translucent editor selection cell',
        textTruncated: false,
        checked: true,
        depth: 0,
        rawLine: '- [x] Verify translucent editor selection cell',
        lineLength: 46,
        canonicalHash: 102,
      },
    ],
  ],
  [
    'design/wave5-spec',
    [
      {
        checkboxOffset: 2,
        lineIndex: 6,
        text: 'Lock notes/** and web-nsh/** in ratchet',
        textTruncated: false,
        checked: false,
        depth: 0,
        rawLine: '- [ ] Lock notes/** and web-nsh/** in ratchet',
        lineLength: 45,
        canonicalHash: 103,
      },
    ],
  ],
]);

function createMockNotesStore(): PersonalNotesStore {
  const notesSig = signal<readonly PersonalNote[]>(SAMPLE_NOTES);
  const foldersSig = signal<readonly string[]>(SAMPLE_FOLDERS);
  const taskSnapSig = signal<ReadonlyMap<string, readonly ParsedMarkdownTask[]>>(SAMPLE_TASKS);
  return {
    notes: notesSig,
    folders: foldersSig,
    loading: signal(false),
    listError: signal<string | null>(null),
    taskSnapshot: taskSnapSig,
    taskIndexLoading: signal(false),
    taskIndexReady: signal(true),
    taskIndexFailedCount: signal(0),
    taskIndexError: signal<string | null>(null),
    refresh: async () => {},
    readNote: async () => null,
    writeNote: async () => ({ id: '2026-12-31', revision: 'rev-2' }),
    createFolder: async (p: string) => p,
    moveNote: async () => {},
    moveFolder: async () => {},
    deleteNote: async () => {},
    deleteFolder: async () => {},
  } as unknown as PersonalNotesStore;
}

function createFakeEditor(): RichEditorSession {
  return {
    isActive: (name: string) => name === 'bold',
    run: () => true,
  } as unknown as RichEditorSession;
}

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

const SAMPLE_LINK_SPAN: InlineNoteLinkSpan = {
  kind: 'wikilink',
  syntax: 'wikilink',
  from: 10,
  to: 32,
  raw: '[[design/sheet-recipe]]',
  target: 'design/sheet-recipe',
  label: 'Sheet Surface Recipe',
};

let inlineChipMountCount = 0;

function InlineLinkChipShowcase(props: { resolved(): ResolvedTheme; onOpen(): void }) {
  inlineChipMountCount += 1;
  const mountsAtCreate = inlineChipMountCount;
  const chipKey = stableLinkChipKey(SAMPLE_LINK_SPAN, 0, 'resolved:personal:design/sheet-recipe');
  const look = () => resolveNoteLinkChipLook(props.resolved(), 'resolved');
  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
      <NotesInlineLinkChip
        kind="resolved"
        label="Open linked page Sheet Surface Recipe"
        testID="notes-inline-link-chip-live"
        onPress={props.onOpen}
      />
      <Text
        testID="pr9-chip-probe"
        style={{
          fontSize: FONT_SIZES.caption,
          color: props.resolved().surfaces.panel.foregrounds.muted,
        }}
      >
        {`chipKey:${chipKey}|mounts:${mountsAtCreate}|icon:${look().iconColor}`}
      </Text>
    </View>
  );
}

function Pr9Probes(props: { mode(): PresetMode; resolved(): ResolvedTheme }) {
  const editorStyles = () => buildNotesEditorStyles(false);
  const codeStyles = () => codeBlockStyles(props.resolved().surfaces.group.foregrounds.text, 8);
  const selectedCellBg = () =>
    (editorStyles().selectedCell as { backgroundColor?: string } | undefined)?.backgroundColor ??
    '';
  const highlightBg = () =>
    (editorStyles().marks?.highlight as { backgroundColor?: string } | undefined)
      ?.backgroundColor ?? '';
  const codeRadius = () =>
    (codeStyles().codeBlock as { borderRadius?: number } | undefined)?.borderRadius ?? -1;
  return (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12 }}>
      <Text
        testID="pr9-theme-probe"
        style={{
          fontSize: FONT_SIZES.caption,
          color: props.resolved().surfaces.panel.foregrounds.muted,
        }}
      >
        {`theme:${props.mode()}|dark:${props.resolved().dark ? 1 : 0}|hc:${props.resolved().highContrast ? 1 : 0}|term:${props.resolved().terminal ? 1 : 0}`}
      </Text>
      <Text
        testID="pr9-editor-probe"
        style={{
          fontSize: FONT_SIZES.caption,
          color: props.resolved().surfaces.panel.foregrounds.muted,
        }}
      >
        {`cell:${selectedCellBg()}|hl:${highlightBg()}|codeR:${codeRadius()}`}
      </Text>
    </View>
  );
}

function BubbleMenuShowcase(props: { onAsk(): void; onQuote(): void }) {
  const editor = createFakeEditor();
  const bubbleEl = () =>
    renderNotesBubbleMenu({
      editor,
      slashItems: () => [],
      slashQuery: () => null,
      slashIndex: () => 0,
      onRunSlashItem: () => {},
      wikiItems: () => [],
      wikiQuery: () => null,
      wikiIndex: () => 0,
      onRunWikiItem: () => {},
      selectionNonEmpty: () => true,
      selectionTick: () => 1,
      linkEditing: () => false,
      linkDraft: () => '',
      onStartLinkEdit: () => {},
      onLinkDraftChange: () => {},
      onSubmitLink: () => {},
      askEditing: () => false,
      askDraft: () => '',
      onStartAsk: props.onAsk,
      onAskDraftChange: () => {},
      onCancelAsk: () => {},
      onSubmitAsk: () => {},
      onQuoteSelection: props.onQuote,
    });
  return <View testID="pr9-bubble-menu-box">{bubbleEl()}</View>;
}

function Pr9MigrationHarness() {
  const mode = signal<PresetMode>(initialPresetFromParams());
  const selectedNoteId = signal('design/wave5-spec');
  const outlineOpen = signal(true);
  const activeHeadingPos = signal<number | null>(84);
  const reviewIndex = signal(0);
  const acceptedCount = signal(0);
  const rejectedCount = signal(0);
  const askCount = signal(0);
  const openedNoteCount = signal(0);
  const collapsed = signal<ReadonlySet<string>>(new Set());
  const treeEdit = signal<TreeEdit | null>(null);
  const store = createMockNotesStore();

  const resolved = computed<ResolvedTheme>(() => {
    const preset = PRESETS[mode()];
    const isTerminal = platform.idiom === 'terminal';
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: isTerminal ? 'dark' : preset.scheme,
        os: 'macos',
        idiom: isTerminal ? 'terminal' : 'desktop',
      },
      accessibility: {
        highContrast: preset.highContrast,
        reducedMotion: true,
      },
    });
  });

  effect(() => {
    const preset = PRESETS[mode()];
    const isTerminal = platform.idiom === 'terminal';
    setColorScheme(isTerminal ? 'dark' : preset.scheme);
  });

  const runtime = makeRuntime(resolved);

  const content = (
    <ErrorBoundary fallback={(err) => <Text>Error: {String(err)}</Text>}>
      <MakaUiProvider runtime={runtime}>
        <View
          testID="pr9-migration-root"
          style={{
            flex: 1,
            flexDirection: 'row',
            backgroundColor: resolved().surfaces.canvas.background,
          }}
        >
          {/* Real Migrated NotesFullscreenSidebar on canvas surface */}
          <NotesFullscreenSidebar
            notes={() => SAMPLE_NOTES}
            folders={() => SAMPLE_FOLDERS}
            workspaceDocs={() => []}
            collapsed={collapsed}
            edit={treeEdit}
            todayDate={() => '2026-12-31'}
            openTaskCount={() => 2}
            isTodaySelected={() => selectedNoteId() === '2026-12-31'}
            isTasksSelected={() => false}
            onOpenToday={() => {
              selectedNoteId.set('2026-12-31');
              openedNoteCount.set(openedNoteCount() + 1);
            }}
            onOpenTasks={() => {}}
            isPersonalSelected={(id) => selectedNoteId() === id}
            isWorkspaceSelected={() => false}
            onOpenPersonal={(id) => {
              selectedNoteId.set(id);
              openedNoteCount.set(openedNoteCount() + 1);
            }}
            onOpenWorkspace={() => {}}
            onCreateNew={() => {}}
            onCreateFolder={async (p) => p}
            onRenameNote={async () => {}}
            onMoveNote={async () => {}}
            onMoveFolder={async () => {}}
            onDeleteNote={async () => {}}
            onDeleteFolder={async () => {}}
            outline={() => SAMPLE_OUTLINE}
            outgoingLinks={() => SAMPLE_OUTGOING}
            backlinks={() => SAMPLE_BACKLINKS}
            expandedAmbiguousKey={() => null}
            onJumpToHeading={(h) => activeHeadingPos.set(h.pos)}
            onOpenOutgoingLink={() => openedNoteCount.set(openedNoteCount() + 1)}
            onSelectAmbiguousCandidate={() => {}}
            onOpenBacklink={() => openedNoteCount.set(openedNoteCount() + 1)}
          />

          {/* Main Panel Surface */}
          <View
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: 0,
              backgroundColor: resolved().surfaces.panel.background,
            }}
          >
            {/* Theme switcher & telemetry header */}
            <View
              style={{
                paddingHorizontal: 14,
                paddingVertical: 8,
                borderBottomWidth: resolved().geometry.lineWidth,
                borderBottomColor: resolved().colors.lineSoft,
                flexDirection: 'row',
                alignItems: 'center',
                flexWrap: 'wrap',
                gap: 8,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.title,
                  fontWeight: FONT_WEIGHTS.semibold,
                  color: resolved().surfaces.panel.foregrounds.text,
                }}
              >
                Maka DS PR 9 (Wave 5)
              </Text>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <Button
                  testID="theme-light"
                  emphasis={mode() === 'light' ? 'primary' : 'default'}
                  size="sm"
                  label="Light"
                  onPress={() => mode.set('light')}
                />
                <Button
                  testID="theme-dark"
                  emphasis={mode() === 'dark' ? 'primary' : 'default'}
                  size="sm"
                  label="Dark"
                  onPress={() => mode.set('dark')}
                />
                <Button
                  testID="theme-paper-mixed"
                  emphasis={mode() === 'paper-mixed' ? 'primary' : 'default'}
                  size="sm"
                  label="Paper #101010"
                  onPress={() => mode.set('paper-mixed')}
                />
                <Button
                  testID="theme-high-contrast"
                  emphasis={mode() === 'high-contrast' ? 'primary' : 'default'}
                  size="sm"
                  label="High Contrast"
                  onPress={() => mode.set('high-contrast')}
                />
              </View>
              <View style={{ flex: 1 }} />
              <Text
                testID="pr9-state-probe"
                style={{
                  fontSize: FONT_SIZES.caption,
                  color: resolved().surfaces.panel.foregrounds.muted,
                }}
              >
                {`note:${selectedNoteId()}|outline:${outlineOpen() ? 1 : 0}|heading:${activeHeadingPos() ?? -1}|acc:${acceptedCount()}|rej:${rejectedCount()}|ask:${askCount()}|open:${openedNoteCount()}`}
              </Text>
            </View>

            {/* Real Migrated NotesReviewBar */}
            <NotesReviewBar
              hunks={() => SAMPLE_HUNKS}
              activeIndex={reviewIndex}
              onSelectIndex={(idx) => reviewIndex.set(idx)}
              onAcceptHunk={() => acceptedCount.set(acceptedCount() + 1)}
              onRejectHunk={() => rejectedCount.set(rejectedCount() + 1)}
              onAcceptAll={() => acceptedCount.set(acceptedCount() + 2)}
              onRejectAll={() => rejectedCount.set(rejectedCount() + 2)}
            />

            <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
              <Scroll style={{ flex: 1, minWidth: 0 }} contentStyle={{ padding: 14, gap: 12 }}>
                <Pr9Probes mode={mode} resolved={resolved} />
                <InlineLinkChipShowcase
                  resolved={resolved}
                  onOpen={() => openedNoteCount.set(openedNoteCount() + 1)}
                />

                {/* Row 1: Real NotesBubbleMenu + Real Leaf Primitives + Web-NSH FileUploadButton */}
                <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12 }}>
                  <Surface
                    level="group"
                    bordered
                    style={{ flex: 1.25, minWidth: 440, padding: 12, gap: 8 }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: resolved().surfaces.group.foregrounds.secondary,
                      }}
                    >
                      NotesBubbleMenu (resolveSheetStyle)
                    </Text>
                    <BubbleMenuShowcase
                      onAsk={() => askCount.set(askCount() + 1)}
                      onQuote={() => askCount.set(askCount() + 1)}
                    />
                  </Surface>

                  <Surface
                    level="group"
                    bordered
                    style={{ flex: 1, minWidth: 320, padding: 12, gap: 8 }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: resolved().surfaces.group.foregrounds.secondary,
                      }}
                    >
                      Migrated Leaves & Web-NSH Controls
                    </Text>
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        flexWrap: 'wrap',
                        gap: 10,
                      }}
                    >
                      <ProfileAvatar name="Maka Agent" avatar="blue" size={28} />
                      <ProfileAvatar name="Paper Theme" avatar="amber" size={28} />
                      <ProfileAvatar name="No Avatar" size={28} />
                      <BrandIcon id="anthropic" size={18} />
                      <PluginIcon icon="note" muted={false} />
                      <CodeBlockAction action={{ id: 'copy', label: 'Copy code block' }} />
                      <AttachmentPicker
                        uploadLabel="Attach file"
                        borderColor={resolved().colors.line}
                      />
                    </View>
                    <View
                      style={
                        codeBlockStyles(resolved().surfaces.group.foregrounds.text, 8).codeBlock
                      }
                    >
                      <View style={{ paddingHorizontal: 10, paddingVertical: 6 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            color: resolved().surfaces.group.foregrounds.text,
                          }}
                        >
                          <SourceText
                            row={() =>
                              ({
                                text: 'resolveSheetStyle(theme, { radius: 12 })',
                              }) as never
                            }
                            sourceId="pr9-src"
                            highlight={() => ({
                              ranges: [{ start: 0, end: 17 }],
                              current: 0,
                            })}
                          />
                        </Text>
                      </View>
                    </View>
                  </Surface>
                </View>

                {/* Row 2: Real NotesTasksView + Real NotesToolCard */}
                <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12 }}>
                  <Surface
                    testID="pr9-tasks-card"
                    level="panel"
                    bordered
                    style={{ flex: 1, minWidth: 400, height: 390, overflow: 'hidden' }}
                  >
                    <NotesTasksView
                      store={store}
                      todayDate={() => '2026-12-31'}
                      canSendToSession={() => true}
                      onRequestRefresh={() => {}}
                      onOpenNote={(id) => {
                        selectedNoteId.set(id);
                        openedNoteCount.set(openedNoteCount() + 1);
                      }}
                      onOpenToday={() => {
                        selectedNoteId.set('2026-12-31');
                        openedNoteCount.set(openedNoteCount() + 1);
                      }}
                      onSendCheckboxTaskToSession={() => askCount.set(askCount() + 1)}
                      onSendTaskNoteToSession={() => askCount.set(askCount() + 1)}
                    />
                  </Surface>

                  <Surface
                    level="group"
                    bordered
                    style={{ flex: 1, minWidth: 340, padding: 12, gap: 8 }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: resolved().surfaces.group.foregrounds.secondary,
                      }}
                    >
                      NotesToolCard (list result)
                    </Text>
                    <NotesToolCard
                      context={{} as never}
                      through={1}
                      method="list"
                      field="result"
                      sessionId="s1"
                      tool={
                        {
                          id: 't1',
                          name: 'NoteList',
                          arguments: {},
                          result: { output: {}, isError: false },
                        } as never
                      }
                      value={{
                        notes: [
                          {
                            id: 'design/wave5-spec',
                            title: 'Wave 5 Migration Spec',
                            uri: 'note://design/wave5-spec',
                            status: 'todo',
                            tags: ['maka-ui', 'notes'],
                          },
                          {
                            id: 'design/sheet-recipe',
                            title: 'Sheet Surface Recipe',
                            uri: 'note://design/sheet-recipe',
                            status: 'done',
                            tags: ['tokens'],
                          },
                        ],
                        folders: ['design'],
                      }}
                      userScroll={() => {}}
                      openNote={() => openedNoteCount.set(openedNoteCount() + 1)}
                    />
                  </Surface>
                </View>
              </Scroll>

              {/* Real Migrated NotesOutlinePanel on canvas surface */}
              <If when={outlineOpen()}>
                <View testID="pr9-outline-wrap" style={{ flexDirection: 'row' }}>
                  <NotesOutlinePanel
                    outline={() => SAMPLE_OUTLINE}
                    activeHeadingPos={activeHeadingPos}
                    onJumpToHeading={(h) => activeHeadingPos.set(h.pos)}
                    onClose={() => outlineOpen.set(false)}
                  />
                </View>
              </If>
            </View>
          </View>
        </View>
      </MakaUiProvider>
    </ErrorBoundary>
  );

  if (platform.idiom === 'terminal') return content;

  return (
    <Window
      id="pr9-migration"
      title="Maka Design System PR 9 - Wave 5 Real Components"
      defaultSize={{ width: 1360, height: 900 }}
      backgroundColor={resolved().surfaces.panel.background}
    >
      {content}
    </Window>
  );
}

mount(() => <Pr9MigrationHarness />);
