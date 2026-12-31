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
  keymap,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type JSX,
} from 'nsh';
import type { RichEditorRef } from 'nsh/base';
import {
  command,
  createRichEditor,
  Editor,
  Input,
  insertContent,
  Popover,
  replaceSuggestion,
  RichEditor,
  setSuggestionOpen,
  TextView,
} from 'nsh/base';
import type {
  QuoteRef,
  StageFileRouteParams,
  StageViewProps,
  WorkspacePath,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host, Output } from '../../../../products/maka/workbench/app/host';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  dropdownMotionConfig,
  lookRadius,
  resolveButtonRecipe,
  resolveFloatingSurfaceStyle,
  resolveOpaqueLayer,
  resolveReadableToneForeground,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { buildNotesEditorConfig, SLASH_ITEMS, type SlashItem } from './editorExtensions';
import { buildNotesEditorStyles, NOTES_EDITOR_CLASSES } from './editorTheme';
import {
  buildStructuredQuoteLabel,
  computeLineHunks,
  locateSelectionLines,
  readSelectionBounds,
  revertHunkInMarkdown,
  revertHunksInMarkdown,
  shiftHunksAfterRevert,
  type NoteDiffHunk,
} from './noteDiff';
import {
  renderNotesBubbleMenu,
  type ActiveCaretLink,
  type WikiSuggestionItem,
} from './NotesBubbleMenu';
import {
  buildWikiSuggestionInsertText,
  computeCollectionBacklinks,
  createNoteLinkIndex,
  extractNoteLinks,
  findExternalLinkInSpans,
  findInlineNoteLinkAtPos,
  mergeHostAndLocalBacklinks,
  noteLinkDecorationSignature,
  planCreateNoteFromLinkTarget,
  resolveNoteLinkWithIndex,
  resolvePersonalUriTarget,
  scanDocLinks,
  stableLinkChipKey,
  type ExternalLinkSpan,
  type InlineNoteLinkSpan,
} from './noteLinks';
import { NotesOutlinePanel } from './NotesOutlinePanel';
import { NotesReviewBar } from './NotesReviewBar';
import {
  computeIncomingDiffHighlights,
  countDocumentStats,
  extractDocumentTitle,
  extractFrontmatterStatus,
  extractOutline,
  findTextRangesInDoc,
  formatTimestamp,
  hydrateLiveBlocks,
  parseFrontmatterMeta,
  preprocessDisplayMathMarkdown,
  serializeDocToMarkdown,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  type DiffSummary,
  type DocumentStats,
  type OutlineHeading,
  type RichDocNode,
  type TextMatchRange,
} from './markdownCodec';
import {
  buildNoteSessionPrompt,
  canAccessWorkspaceNotes,
  normalizeNoteStatus,
  resolveNotesStageRoute,
  truncateCodePoints,
  WORKFLOW_STATUSES,
} from './noteFilters.ts';
import {
  currentDaySnapshot,
  useLocalDayClock,
} from '../../../../products/maka/workbench/app/localDayClock';
import {
  readingPlace,
  type ReadingPlace,
} from '../../../../products/maka/workbench/app/readingPlace';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import { loadDiagramSvg } from '../../../../products/maka/workbench/app/MermaidView';
import { dailyNoteIdForDate, ensureDailyNote, formatLocalDate } from '../../../shared/dailyNote.ts';
import {
  countOpenTasks,
  createTasksSyncController,
  resolveFullTaskText,
  type AggregatedCheckboxTask,
  type AggregatedNoteTask,
} from '../../../shared/noteTasks.ts';
import { buildNoteExportHtml, extractExportImageAssetUris } from './noteExport';
import {
  formatNoteStatusLabel,
  NotesDocList,
  NotesFullscreenSidebar,
  type NotesDocListProps,
  type OutgoingLinkItem,
  type TreeEdit,
} from './NotesSidebar';
import { NotesTasksView } from './NotesTasksView';
import {
  createNotesDocSession,
  docKeyOf,
  renamedNoteId,
  type LoadedDoc,
  type NotesSessionSnapshot,
  type WorkspaceMarkdownFileTarget,
} from './noteSession.ts';
import {
  formatNoteUri,
  listWorkspaceMarkdownFiles,
  updateWorkspaceMarkdownCacheEntry,
  upsertWorkspaceMarkdownEntry,
  VIDEO_ASSET_EXT_RE,
  type CollectionDocSummary,
  type PersonalNotesStore,
  type WorkspaceMarkdownFile,
} from './store';

export type { WorkspaceMarkdownFileTarget };

export type NotesRouteParams =
  | StageFileRouteParams
  | { readonly kind: 'personal'; readonly noteId?: string }
  | { readonly uri: string }
  | undefined;

const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|svg|avif)(\?.*)?$/i;
const NOTE_ASSET_URI_RE = /note-asset:\/\/([a-f0-9]{64}\.[a-z0-9]+)/gi;

function parentPathOf(path: WorkspacePath): WorkspacePath | null {
  if (!('bytesBase64' in path) || typeof path.bytesBase64 !== 'string') return null;
  try {
    const raw = Buffer.from(path.bytesBase64, 'base64').toString('utf8');
    const slash = raw.lastIndexOf('/');
    if (slash <= 0) return null;
    return { bytesBase64: Buffer.from(raw.slice(0, slash), 'utf8').toString('base64') };
  } catch {
    return null;
  }
}

export type NoteLinkChipKind = 'resolved' | 'ambiguous' | 'missing';

export interface NoteLinkChipLook {
  readonly backgroundColor: string;
  readonly borderColor: string;
  readonly borderWidth: number;
  readonly borderRadius: number;
  readonly iconColor: string;
}

export function resolveNoteLinkChipLook(
  theme: ResolvedTheme,
  kind: NoteLinkChipKind,
): NoteLinkChipLook {
  const panelBg = theme.surfaces.panel.background;
  const accent = theme.surfaces.panel.foregrounds.accentText;
  const warn = resolveSurfaceStatusForeground(theme, 'panel', 'warning');
  const borderRadius = theme.terminal ? 0 : lookRadius(theme.look, 4);
  const borderWidth = theme.geometry.lineWidth;
  if (kind === 'resolved') {
    const backgroundColor = theme.states.selected;
    const chipBg = resolveOpaqueLayer(backgroundColor, panelBg);
    return {
      backgroundColor,
      borderColor: theme.dark ? `${accent}66` : theme.colors.line,
      borderWidth,
      borderRadius,
      iconColor: resolveReadableToneForeground(accent, chipBg, theme),
    };
  }
  if (kind === 'ambiguous') {
    const backgroundColor = `${warn}24`;
    const chipBg = resolveOpaqueLayer(backgroundColor, panelBg);
    return {
      backgroundColor,
      borderColor: `${warn}66`,
      borderWidth,
      borderRadius,
      iconColor: resolveReadableToneForeground(warn, chipBg, theme),
    };
  }
  const backgroundColor = theme.surfaces.group.background;
  const baseMissing = theme.dark
    ? theme.surfaces.group.foregrounds.secondary
    : theme.surfaces.group.foregrounds.muted;
  return {
    backgroundColor,
    borderColor: theme.colors.lineSoft,
    borderWidth,
    borderRadius,
    iconColor: resolveReadableToneForeground(baseMissing, backgroundColor, theme),
  };
}

export function NotesInlineLinkChip(props: {
  readonly kind: NoteLinkChipKind;
  readonly canCreate?: boolean;
  readonly label: string;
  readonly testID?: string;
  onPress(): void;
}) {
  const look = () => resolveNoteLinkChipLook(useResolvedTheme(), props.kind);
  return (
    <Button
      emphasis="quiet"
      surface="panel"
      size="sm"
      testID={props.testID}
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      onPress={props.onPress}
      style={{
        minHeight: 0,
        paddingVertical: 0,
        height: 16,
        minWidth: 16,
        paddingHorizontal: 4,
        marginLeft: 3,
        transform: [{ translateY: 2.5 }],
        borderRadius: look().borderRadius,
        backgroundColor: look().backgroundColor,
        borderWidth: look().borderWidth,
        borderColor: look().borderColor,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={
          props.kind === 'resolved'
            ? 'right'
            : props.kind === 'ambiguous'
              ? 'info'
              : props.canCreate
                ? 'plus'
                : 'info'
        }
        size={10}
        color={look().iconColor}
      />
    </Button>
  );
}

export function NotesStageView(props: {
  stageProps: StageViewProps<NotesRouteParams, JSX.Element>;
  host: Host;
  store: PersonalNotesStore;
}) {
  const { stageProps, host, store } = props;
  const sessionId = stageProps.sessionId;
  const workspaceAllowed = () =>
    canAccessWorkspaceNotes(sessionId, stageProps.workspaceAvailable?.());

  const sessionState = signal<NotesSessionSnapshot>({
    doc: null,
    loading: false,
    openError: null,
  });
  // A note opens where it was last read, also after its tab was left.
  let editorView: RichEditorRef | undefined;
  let place: ReadingPlace | null = null;
  let returning: { x: number; y: number } | undefined;
  const shownNote = computed(() => {
    const target = sessionState().doc?.target;
    return target ? docKeyOf(target) : null;
  });
  effect(() => {
    const note = shownNote();
    place = note === null ? null : readingPlace(store, note);
    returning = place?.start();
  });
  // The first frames lay out only a part of the note, too short to scroll that far.
  const returnTo = async (to: { x: number; y: number }) => {
    for (let frame = 0; frame < 20 && alive && returning === to; frame++) {
      editorView?.setScrollOffset(to);
      await new Promise(requestAnimationFrame);
      const at = await editorView?.scrollOffset();
      if (at && Math.abs(at.y - to.y) < 1) break;
    }
    if (returning === to) returning = undefined;
  };
  const docMode = computed<'personal' | 'workspace'>(() =>
    sessionState().doc?.target.kind === 'workspace' ? 'workspace' : 'personal',
  );
  const activePersonalId = computed<string | null>(() => {
    const target = sessionState().doc?.target;
    return target?.kind === 'personal' ? target.id : null;
  });
  const workspaceTarget = computed<WorkspaceMarkdownFileTarget | null>(() => {
    const target = sessionState().doc?.target;
    return target?.kind === 'workspace' ? target.target : null;
  });
  const activeVersion = computed<string | null>(() => sessionState().doc?.version ?? null);
  const frontmatter = computed(() => sessionState().doc?.frontmatter ?? '');
  const diskText = computed(() => sessionState().doc?.diskText ?? '');
  const dirty = computed(() => {
    const save = sessionState().doc?.save;
    return Boolean(save && save.kind !== 'clean');
  });
  const loading = computed(() => sessionState().loading);
  const saveError = computed(() => sessionState().openError ?? sessionState().doc?.error ?? null);
  const incomingReview = computed(() => {
    const save = sessionState().doc?.save;
    return save?.kind === 'conflict'
      ? { text: save.externalText, version: save.externalVersion, diff: save.diff }
      : null;
  });

  const stageMode = signal<'doc' | 'tasks'>('doc');
  const openingToday = signal(false);
  const switcherOpen = signal(false);
  const treeEdit = signal<TreeEdit | null>(null);
  const collapsedFolders = signal<ReadonlySet<string>>(new Set());
  const linksPopoverOpen = signal(false);
  const exportMenuOpen = signal(false);
  const sendMenuOpen = signal(false);

  useLocalDayClock(() => stageProps.active());
  const todayDate = computed(() => {
    const snap = currentDaySnapshot();
    return formatLocalDate(new Date(snap.now), snap.timeZone);
  });
  const todayNoteId = computed(() => dailyNoteIdForDate(todayDate()));
  const openTaskCount = computed(() => countOpenTasks(store.notes(), store.taskSnapshot()));
  const visibleOpenTaskCount = computed(() =>
    store.taskIndexReady() && store.listError() === null ? openTaskCount() : 0,
  );
  const sendingToSession = signal(false);
  const statusMenuOpen = signal(false);
  const statusSaving = signal(false);
  const exporting = signal(false);
  const inTable = signal(false);
  const docStats = signal<DocumentStats>({ words: 0, chars: 0 });
  const findOpen = signal(false);
  const findQuery = signal('');
  const findMatches = signal<readonly TextMatchRange[]>([]);
  const findIndex = signal(0);
  const sourceMode = signal(false);
  const sourceDraft = signal('');
  const linkEditing = signal(false);
  const linkDraft = signal('');
  const askEditing = signal(false);
  const askDraft = signal('');
  let pendingAskQuote: QuoteRef | null = null;
  let agentReviewDoc: LoadedDoc | null = null;
  let localRenameRevision: string | null = null;
  const agentReviewHunks = signal<readonly NoteDiffHunk[]>([]);
  const agentReviewBefore = signal<string | null>(null);
  const agentReviewIndex = signal(0);
  const reviewApplying = signal(false);
  const sidebarOpen = signal(true);
  const outlineOpen = signal(false);
  const activeHeadingPos = signal<number | null>(null);
  const selectionTick = signal(0);
  const workspaceDocs = signal<readonly WorkspaceMarkdownFile[]>([]);
  const outline = signal<readonly OutlineHeading[]>([]);
  const slashQuery = signal<string | null>(null);
  const slashIndex = signal(0);
  const wikiQuery = signal<string | null>(null);
  const wikiIndex = signal(0);
  const inlineNoteLinks = signal<readonly InlineNoteLinkSpan[]>([]);
  const externalLinksInDoc = signal<readonly ExternalLinkSpan[]>([]);
  const activeCaretLink = signal<ActiveCaretLink | null>(null);
  const hostBacklinkIds = signal<readonly string[] | null>(null);
  const expandedAmbiguousKey = signal<string | null>(null);
  const pendingUriDisambiguation = signal<{
    target: string;
    candidates: readonly CollectionDocSummary[];
  } | null>(null);
  let lastLinkDecoSignature = '';
  let backlinksReqSeq = 0;
  let lastBacklinksTargetId: string | null = null;

  const selectionNonEmpty = signal(false);
  const editorTick = signal(0);
  const confirmDelete = signal(false);
  const addingTag = signal(false);
  const tagDraft = signal('');
  const propertiesExpanded = signal(false);
  const docMeta = computed(() => {
    const fm = frontmatter();
    const parsed = parseFrontmatterMeta(fm ?? '');
    const rawStatus = extractFrontmatterStatus(fm ?? '');
    const status = normalizeNoteStatus(rawStatus);
    const hasExplicitStatus = status !== null;
    const hasAnyProp = hasExplicitStatus || Boolean(parsed.priority) || parsed.tags.length > 0;
    return { ...parsed, status, rawStatus, hasExplicitStatus, hasAnyProp };
  });

  const statusPickerOptions = computed<readonly string[]>(() => {
    const cur = docMeta().status;
    const options: string[] = [...WORKFLOW_STATUSES];
    if (cur && !options.includes(cur)) options.push(cur);
    return options;
  });

  // Maps runtime display/playback URLs (data:image/..., blob:..., or local file://...)
  // back to canonical note-asset://<sha256>.<ext> URIs on save and quote.
  const runtimeUrlToAssetUri = new Map<string, string>();
  const ownedBlobUrls = new Set<string>();

  let alive = true;
  let suppressChange = false;
  let lastSlashKeyCount = -1;
  let lastWikiKeyCount = -1;

  const currentDocUri = (): string | undefined =>
    docMode() === 'workspace'
      ? workspaceTarget()
        ? `file://${workspaceTarget()!.title}`
        : undefined
      : activePersonalId()
        ? formatNoteUri(activePersonalId()!)
        : undefined;

  const quoteToSession = (
    quote: QuoteRef,
    mode: 'insert' | 'send' = 'insert',
    files?: readonly { readonly name: string; readonly mime: string; readonly data: Uint8Array }[],
  ): boolean => {
    const delivered = stageProps.stage.prompt({
      quotes: [quote],
      ...(files?.length ? { files } : {}),
      mode,
    });
    if (!delivered) {
      docSession.setError(tr('No conversations'));
    }
    return delivered;
  };

  const currentTitle = computed(() => {
    editorTick();
    if (docMode() === 'workspace') {
      const target = workspaceTarget();
      const bodyTitle = extractDocumentTitle(diskText(), target?.title ?? 'Markdown');
      return bodyTitle || target?.title || 'Markdown';
    }
    const id = activePersonalId();
    const note = id ? store.notes().find((n) => n.id === id) : undefined;
    return note?.title || extractDocumentTitle(diskText(), tr('Untitled'));
  });

  const collectionItems = computed<readonly CollectionDocSummary[]>(() => {
    const personal: CollectionDocSummary[] = store.notes().map((note) => {
      const slash = note.id.lastIndexOf('/');
      return {
        key: `note:${note.id}`,
        scope: 'personal',
        title: note.title,
        subtitle: slash > 0 ? note.id.slice(0, slash) : tr('Personal note'),
        links: note.links,
        ...(note.linkRefs !== undefined ? { linkRefs: note.linkRefs } : {}),
        personalId: note.id,
      };
    });
    const ws: CollectionDocSummary[] = workspaceDocs().map((file) => ({
      key: `ws:${file.label}`,
      scope: 'workspace',
      title: file.title,
      subtitle: file.label,
      links: file.links,
      linkRefs: file.linkRefs,
      workspacePath: file.path,
      workspaceLabel: file.label,
    }));
    return [...ws, ...personal];
  });

  const noteLinkIndex = computed(() => createNoteLinkIndex(collectionItems()));

  const backlinksVisible = computed(
    () => stageProps.active() && (linksPopoverOpen() || (stageProps.fullscreen() && sidebarOpen())),
  );

  const currentOutgoingLinks = computed<readonly OutgoingLinkItem[]>(() => {
    editorTick();
    const index = noteLinkIndex();
    const extracted = extractNoteLinks(diskText());
    const out: OutgoingLinkItem[] = [];
    const seen = new Set<string>();
    for (const link of extracted) {
      const dedupKey = `${link.syntax}:${link.target.toLowerCase()}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      const resolution = resolveNoteLinkWithIndex(index, link.target, link.syntax);
      if (resolution.kind === 'resolved') {
        out.push({
          key: dedupKey,
          target: link.target,
          displayTitle: resolution.item.title,
          subtitle: resolution.item.personalId ?? resolution.item.subtitle,
          status: 'resolved',
          resolvedItem: resolution.item,
        });
      } else if (resolution.kind === 'ambiguous') {
        out.push({
          key: dedupKey,
          target: link.target,
          displayTitle: link.target,
          subtitle: tr('{count} matches', { count: resolution.candidates.length }),
          status: 'ambiguous',
          candidates: resolution.candidates,
        });
      } else {
        const linkKind = link.syntax === 'note_uri' ? 'note-uri' : 'wikilink';
        const canCreate = planCreateNoteFromLinkTarget(link.target, undefined, linkKind) !== null;
        out.push({
          key: dedupKey,
          target: link.target,
          displayTitle: link.target,
          subtitle: canCreate ? tr('Create note') : undefined,
          status: 'missing',
          canCreate,
        });
      }
    }
    return out;
  });

  const currentBacklinks = computed<readonly CollectionDocSummary[]>(() => {
    const items = collectionItems();
    const index = noteLinkIndex();
    const mode = docMode();
    const hostIds = mode === 'personal' ? hostBacklinkIds() : null;
    const local = computeCollectionBacklinks(
      {
        scope: mode,
        personalId: mode === 'personal' ? activePersonalId() : null,
        title: currentTitle().trim(),
        workspaceLabel: mode === 'workspace' ? (workspaceTarget()?.title ?? null) : null,
      },
      items,
      {
        scopeFilter: hostIds !== null ? 'workspace' : 'all',
        index,
      },
    );
    return mergeHostAndLocalBacklinks(hostIds, local, items, index);
  });

  const filteredSlashItems = computed(() => {
    const q = (slashQuery() ?? '').trim().toLowerCase();
    if (!q) return SLASH_ITEMS;
    return SLASH_ITEMS.filter(
      (item) =>
        tr(item.label).toLowerCase().includes(q) ||
        item.label.toLowerCase().includes(q) ||
        item.keywords.includes(q) ||
        tr(item.detail).toLowerCase().includes(q) ||
        item.detail.toLowerCase().includes(q),
    );
  });

  const filteredWikiItems = computed<readonly WikiSuggestionItem[]>(() => {
    const raw = (wikiQuery() ?? '').trim();
    const q = raw.toLowerCase();
    const matches: WikiSuggestionItem[] = collectionItems()
      .filter(
        (item) =>
          !q ||
          item.title.toLowerCase().includes(q) ||
          item.subtitle.toLowerCase().includes(q) ||
          (item.personalId?.toLowerCase().includes(q) ?? false),
      )
      .slice(0, 8)
      .map((item) => ({
        key: item.key,
        title: item.title,
        subtitle: item.personalId ?? item.subtitle,
        scope: item.scope,
        personalId: item.personalId,
        workspaceLabel: item.workspaceLabel,
      }));
    if (raw && !matches.some((m) => m.title.toLowerCase() === q)) {
      return [
        ...matches,
        { key: `new:${raw.toLowerCase()}`, title: raw, subtitle: tr('Insert link'), isNew: true },
      ];
    }
    return matches;
  });

  const editorConfig = buildNotesEditorConfig({
    video: {
      resolveAssetSrc: async (assetUri: string) => {
        if (!assetUri.startsWith('note-asset://')) return assetUri;
        return store.resolveAssetPlaybackUrl(assetUri);
      },
      quoteVideo: ({ src, time, duration, markers, frame }) => {
        const canonicalSrc =
          runtimeUrlToAssetUri.get(src) ?? (src.startsWith('data:') ? 'embedded-video' : src);
        const ts = formatTimestamp(time);
        const safeTs = ts.replace(/:/g, '-');
        const markerSummary = markers.length
          ? `\nMarkers: ${markers.map((m) => `@${formatTimestamp(m.time)} ${m.label}`).join(', ')}`
          : '';
        const frameInfo = frame
          ? `\nFrame attached: video-frame-${safeTs}.png (${Math.round(frame.width)}×${Math.round(frame.height)})`
          : '';
        quoteToSession(
          {
            label: `Video @${ts}`,
            text: `Video: ${canonicalSrc}\nTimestamp: @${ts}${duration ? ` / ${formatTimestamp(duration)}` : ''}${frameInfo}${markerSummary}`,
          },
          'insert',
          frame
            ? [
                {
                  name: `video-frame-${safeTs}.png`,
                  mime: 'image/png',
                  data: frame.bytes,
                },
              ]
            : undefined,
        );
      },
      insertFrameImage: async ({ time, dataBase64, bytes }, getInsertAfterPos) => {
        const targetDoc = docSession.current;
        const ts = formatTimestamp(time);
        const safeTs = ts.replace(/:/g, '-');
        const filename = `video-frame-${safeTs}.png`;
        try {
          const stored = await store.storeAssetBytes('image/png', bytes, filename);
          if (!docSession.isCurrent(targetDoc)) return;
          const insertAfterPos = getInsertAfterPos ? getInsertAfterPos() : undefined;
          if (getInsertAfterPos && insertAfterPos === undefined) return;
          const displayUri = `data:${stored.mimeType};base64,${dataBase64}`;
          runtimeUrlToAssetUri.set(displayUri, stored.uri);
          const imageBlock = {
            type: 'paragraph',
            content: [{ type: 'image', attrs: { src: displayUri, alt: `Frame @${ts}` } }],
          };
          if (typeof insertAfterPos === 'number') {
            editor.run(
              command('insertContentAt', { position: insertAfterPos, content: imageBlock }),
            );
          } else {
            editor.run(command('setImage', { src: displayUri, alt: `Frame @${ts}` }));
          }
        } catch (reason) {
          if (docSession.isCurrent(targetDoc)) {
            docSession.setError(
              reason instanceof Error ? reason.message : 'Unable to save captured video frame.',
            );
          }
        }
      },
    },
    codeRef: {
      host,
      sessionId: workspaceAllowed() ? sessionId : null,
      openCodeLink(target) {
        stageProps.stage.open(target);
      },
      quoteCode({ path, startLine, endLine, snippet }) {
        quoteToSession({
          label: `${path}:${startLine}-${endLine}`,
          text: snippet,
        });
      },
    },
    mermaid: {
      quoteDiagram(source) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title: tr('Mermaid diagram'),
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `\`\`\`mermaid\n${source}\n\`\`\``,
        });
      },
    },
    math: {
      quoteFormula(source) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title: tr('Math Formula'),
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `$$\n${source}\n$$`,
        });
      },
    },
    canvas: {
      quoteSketch({ title, strokeCount, svg }) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title: `${title} (${strokeCount})`,
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `Sketch: ${title}\n\`\`\`svg\n${svg}\n\`\`\``,
        });
      },
    },
    webEmbed: {
      quoteWeb({ url, title }) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title,
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `[${title}](${url})`,
        });
      },
    },
    spec: {
      quoteSpec(source) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title: tr('Live Chart / Spec'),
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `\`\`\`maka-spec\n${source}\n\`\`\``,
        });
      },
    },
    callout: {
      quoteCallout({ tone, text }) {
        quoteToSession({
          label: buildStructuredQuoteLabel({
            title: tr('Callout'),
            uri: currentDocUri(),
            revision: activeVersion() ?? undefined,
          }),
          text: `> [!${tone.toUpperCase()}] ${text}`,
        });
      },
    },
  });

  const editor = createRichEditor({
    extensions: editorConfig.extensions,
    plugins: editorConfig.plugins,
    content: '',
    format: 'markdown',
  });

  const paintFindDecorations = (matches: readonly TextMatchRange[], activeIdx: number) => {
    try {
      if (matches.length === 0) {
        editor.setDecorations('notes-find', []);
        return;
      }
      editor.setDecorations(
        'notes-find',
        matches.map((m, i) => ({
          from: m.from,
          to: m.to,
          kind: 'inline' as const,
          attrs: {
            class: i === activeIdx ? 'bg-amber-500/40 rounded-sm' : 'bg-amber-500/20 rounded-sm',
          },
        })),
      );
    } catch {
      // Non-fatal if doc changed mid-search.
    }
  };

  const jumpToMatch = (index: number) => {
    const matches = findMatches();
    if (matches.length === 0) {
      findIndex.set(0);
      paintFindDecorations([], 0);
      return;
    }
    const nextIdx = ((index % matches.length) + matches.length) % matches.length;
    findIndex.set(nextIdx);
    paintFindDecorations(matches, nextIdx);
    const hit = matches[nextIdx]!;
    editor.run(command('setTextSelection', { position: hit }));
    editor.run(command('scrollIntoView'));
  };

  const runFind = (query: string) => {
    findQuery.set(query);
    findMatches.set(
      query.trim() ? findTextRangesInDoc(editor.getJSON() as RichDocNode, query) : [],
    );
    jumpToMatch(0);
  };

  const closeFind = () => {
    findOpen.set(false);
    findQuery.set('');
    findMatches.set([]);
    findIndex.set(0);
    paintFindDecorations([], 0);
    editor.focus();
  };

  const toggleSourceMode = () => {
    if (!sessionState().doc) return;
    if (sourceMode()) {
      void docSession.exitRawMarkdown().then((switched) => {
        if (!alive || !switched) return;
        sourceMode.set(false);
        editor.focus();
      });
    } else {
      closeFind();
      const initial = docSession.enterRawMarkdown();
      sourceDraft.set(initial);
      sourceMode.set(true);
    }
  };

  const paintReviewDecorations = (diff: DiffSummary | null) => {
    try {
      if (!diff || diff.highlights.length === 0) {
        editor.setDecorations('agent-review', []);
        return;
      }
      editor.setDecorations(
        'agent-review',
        diff.highlights.map((h) => ({
          from: h.from,
          to: h.to,
          kind: 'inline' as const,
          attrs: {
            class: 'bg-amber-500/20 rounded-sm',
          },
        })),
      );
    } catch {
      // Guard against transient out-of-range positions while document reloads.
    }
  };

  /** Map runtime display/playback URLs back to canonical note-asset://<id> before saving. */
  const dehydrateNoteAssets = (markdown: string): string => {
    let out = markdown;
    for (const [runtimeUrl, assetUri] of runtimeUrlToAssetUri.entries()) {
      if (out.includes(runtimeUrl)) {
        out = out.split(runtimeUrl).join(assetUri);
      }
    }
    return out;
  };

  const revokeBlobUrls = (urls: Iterable<string>) => {
    if (typeof URL === 'undefined' || typeof URL.revokeObjectURL !== 'function') return;
    for (const blobUrl of urls) URL.revokeObjectURL(blobUrl);
  };

  /**
   * Resolve note-asset://<id> links for runtime display without mutating persisted Markdown:
   * - Local desktop: videos stream directly via Host-local file:// URLs.
   * - Remote desktop: videos and large images stream into content-addressed local cache (file://).
   * - Web: videos and large images stream via readAssetChunk into doc-owned Blob URLs.
   * - Regular images resolve to data: URIs for cross-platform <Image> rendering.
   */
  const hydrateNoteAssets = async (
    markdown: string,
  ): Promise<{ markdown: string; urlMap: Map<string, string>; blobUrls: string[] }> => {
    const matches = [...markdown.matchAll(NOTE_ASSET_URI_RE)];
    const urlMap = new Map<string, string>();
    const blobUrls: string[] = [];
    if (matches.length === 0) return { markdown, urlMap, blobUrls };
    let out = markdown;
    const uniqueUris = new Set(matches.map((m) => m[0]));
    await Promise.all(
      [...uniqueUris].map(async (assetUri) => {
        const isVideo = VIDEO_ASSET_EXT_RE.test(assetUri);
        // On Web, keep note-asset:// videos unhydrated during open so large videos
        // load on demand inside VideoBlockView rather than blocking note open and RAM.
        if (isVideo && platform.os === 'web') return;
        const resolved = isVideo
          ? await store.resolveAssetPlaybackUrl(assetUri)
          : await store.resolveAssetDataUri(assetUri);
        if (resolved) {
          if (resolved.startsWith('blob:')) blobUrls.push(resolved);
          urlMap.set(resolved, assetUri);
          out = out.split(assetUri).join(resolved);
        }
      }),
    );
    return { markdown: out, urlMap, blobUrls };
  };

  const publishMetaAndContext = () => {
    const title = currentTitle();
    const file = workspaceTarget();
    stageProps.stage.setTabMeta({
      title,
      ...(file ? { workspaceFile: { sessionId: file.sessionId, path: file.path } } : {}),
      icon: docMode() === 'workspace' ? 'markdown' : 'note',
      dirty: dirty(),
    });
    const { from, to, empty } = readSelectionBounds(editor.selection);
    const selectionText = !empty ? editor.textBetween(from, to, '\n').trim().slice(0, 1800) : '';
    const uri =
      docMode() === 'workspace'
        ? workspaceTarget()
          ? `file://${workspaceTarget()!.title}`
          : undefined
        : activePersonalId()
          ? formatNoteUri(activePersonalId()!)
          : undefined;
    stageProps.stage.publishActiveContext({
      kind: 'note',
      id:
        docMode() === 'workspace'
          ? (workspaceTarget()?.title ?? 'markdown')
          : (activePersonalId() ?? 'note'),
      title,
      scope: docMode(),
      revision: activeVersion() ?? undefined,
      uri,
      ...(selectionText ? { selection: selectionText } : {}),
    });
  };

  const docSession = createNotesDocSession({
    backend: {
      vault: () => store.vault(),
      readPersonal: (id) => store.readNote(id),
      createPersonal: async (title, content, folder, explicitId) => {
        const created = await store.createNote(title, content, folder, explicitId);
        return {
          id: created.id,
          content: created.content ?? content,
          revision: created.revision,
        };
      },
      savePersonal: async (id, content, expectedRevision) => {
        const res = await store.editNote(id, content, expectedRevision);
        if (res.kind === 'updated') {
          return { kind: 'saved', version: res.note.revision, diskText: res.note.content };
        }
        if (res.kind === 'conflict') {
          return {
            kind: 'conflict',
            externalText: res.current.content,
            externalVersion: res.current.revision,
          };
        }
        return { kind: 'not_found' };
      },
      deletePersonal: (id) => store.deleteNote(id),
      firstPersonalId: () => store.notes()[0]?.id,
      readWorkspace: async (target) => {
        const sub = await host.readFile({ sessionId: target.sessionId, path: target.path });
        try {
          const view = await sub.readFile();
          if (view.kind === 'text') {
            return { kind: 'text', text: view.rows.originalText(), version: view.version };
          }
          if (view.kind === 'absent') return { kind: 'absent' };
          const label =
            view.kind === 'binary'
              ? tr('binary file')
              : view.kind === 'image'
                ? tr('image file')
                : view.kind === 'changed'
                  ? tr('file changed while reading')
                  : tr('unsupported file');
          return { kind: 'unsupported', label };
        } finally {
          await sub.close().catch(() => undefined);
        }
      },
      saveWorkspace: async (target, content, expectedVersion) => {
        const { reply } = await host.saveFile(
          { sessionId: target.sessionId, path: target.path, expectedVersion },
          content,
        );
        const result = settingsValue(reply) as Output<'agent', 'saveFile'>;
        if (result.kind === 'saved') {
          const updated = updateWorkspaceMarkdownCacheEntry(
            target.sessionId,
            target.path,
            target.title,
            content,
          );
          if (alive && sessionId === target.sessionId) {
            workspaceDocs.set(upsertWorkspaceMarkdownEntry(workspaceDocs(), updated));
          }
          return { kind: 'saved', version: result.version, diskText: content };
        }
        if (result.kind === 'conflict') {
          const sub = await host.readFile({ sessionId: target.sessionId, path: target.path });
          try {
            const latest = await sub.readFile();
            if (latest.kind === 'text') {
              return {
                kind: 'conflict',
                externalText: latest.rows.originalText(),
                externalVersion: latest.version,
              };
            }
          } finally {
            await sub.close().catch(() => undefined);
          }
        }
        return { kind: 'not_found' };
      },
      watchWorkspace: (target, isActive, onExternal) => {
        let sub: Awaited<ReturnType<Host['subscribe']>> | null = null;
        let stopped = false;
        void (async () => {
          try {
            const watched = await host.subscribe('agent', 'watchFiles', {
              sessionId: target.sessionId,
              path: target.path,
            });
            if (stopped || !isActive()) {
              void watched.close().catch(() => undefined);
              return;
            }
            sub = watched;
            while (!stopped && isActive() && sub === watched) {
              const event = await watched.next();
              if (!event || stopped || !isActive() || sub !== watched) break;
              const latestSub = await host.readFile({
                sessionId: target.sessionId,
                path: target.path,
              });
              try {
                const latest = await latestSub.readFile();
                if (!stopped && isActive() && latest.kind === 'text') {
                  onExternal(latest.rows.originalText(), latest.version);
                }
              } finally {
                await latestSub.close().catch(() => undefined);
              }
            }
          } catch {
            // Watch stream ended cleanly.
          }
        })();
        return () => {
          stopped = true;
          const active = sub;
          sub = null;
          if (active) void active.close().catch(() => undefined);
        };
      },
    },
    editor: {
      loadMarkdown: async (fullMarkdown, isValid) => {
        const { frontmatter: fm, body } = splitFrontmatter(fullMarkdown);
        const hydratedAssets = await hydrateNoteAssets(body);
        if (!alive || !isValid()) {
          revokeBlobUrls(hydratedAssets.blobUrls);
          return { applied: false, frontmatter: fm, docJson: '' };
        }
        revokeBlobUrls(ownedBlobUrls);
        ownedBlobUrls.clear();
        for (const url of hydratedAssets.blobUrls) ownedBlobUrls.add(url);
        runtimeUrlToAssetUri.clear();
        for (const [runtimeUrl, assetUri] of hydratedAssets.urlMap.entries()) {
          runtimeUrlToAssetUri.set(runtimeUrl, assetUri);
        }
        let settledJson = '';
        suppressChange = true;
        try {
          editor.setContent(preprocessDisplayMathMarkdown(hydratedAssets.markdown), 'markdown');
          const parsed = editor.getJSON() as RichDocNode;
          const hydrated = hydrateLiveBlocks(parsed);
          if (JSON.stringify(hydrated) !== JSON.stringify(parsed)) {
            editor.setContent(hydrated, 'json');
          }
          const settledDoc = editor.getJSON() as RichDocNode;
          settledJson = JSON.stringify(settledDoc);
          confirmDelete.set(false);
          propertiesExpanded.set(false);
          sourceMode.set(false);
          outline.set(extractOutline(settledDoc));
          docStats.set(countDocumentStats(settledDoc));
          pendingUriDisambiguation.set(null);
          lastLinkDecoSignature = '';
          paintNoteLinkDecorations(settledDoc);
          if (findOpen() && findQuery().trim()) {
            const nextMatches = findTextRangesInDoc(settledDoc, findQuery());
            findMatches.set(nextMatches);
            findIndex.set(0);
            paintFindDecorations(nextMatches, 0);
          } else {
            findMatches.set([]);
            findIndex.set(0);
            paintFindDecorations([], 0);
          }
          editorTick.set(editorTick() + 1);
        } finally {
          suppressChange = false;
        }
        return { applied: true, frontmatter: fm, docJson: settledJson };
      },
      clear: () => {
        revokeBlobUrls(ownedBlobUrls);
        ownedBlobUrls.clear();
        runtimeUrlToAssetUri.clear();
        suppressChange = true;
        try {
          editor.setContent('', 'markdown');
          confirmDelete.set(false);
          propertiesExpanded.set(false);
          sourceMode.set(false);
          outline.set([]);
          inlineNoteLinks.set([]);
          externalLinksInDoc.set([]);
          activeCaretLink.set(null);
          expandedAmbiguousKey.set(null);
          lastBacklinksTargetId = null;
          hostBacklinkIds.set(null);
          lastLinkDecoSignature = '';
          try {
            editor.setDecorations('notes-links', []);
          } catch {
            // Non-fatal during teardown.
          }
          editorTick.set(editorTick() + 1);
        } finally {
          suppressChange = false;
        }
      },
      getDocNode: () => editor.getJSON() as RichDocNode,
      getDocJson: () => JSON.stringify(editor.getJSON()),
      serializeBody: () =>
        dehydrateNoteAssets(serializeDocToMarkdown(editor.getJSON() as RichDocNode)),
      paintHighlights: paintReviewDecorations,
      onExternalApplied: (doc, beforeText, afterText) => {
        const ownRename = doc.version === localRenameRevision;
        localRenameRevision = null;
        if (ownRename) return;
        const base =
          agentReviewDoc === doc && agentReviewBefore() !== null
            ? agentReviewBefore()!
            : beforeText;
        const hunks = computeLineHunks(base, afterText);
        if (hunks.length === 0) {
          clearAgentReview();
          return;
        }
        agentReviewDoc = doc;
        agentReviewBefore.set(base);
        agentReviewHunks.set(hunks);
        agentReviewIndex.set(0);
        const diff = computeIncomingDiffHighlights(
          editor.getJSON() as RichDocNode,
          base,
          afterText,
        );
        paintReviewDecorations(diff);
      },
      onUserEdited: () => {
        if (agentReviewDoc !== null) clearAgentReview();
      },
    },
    onChange: (snapshot) => {
      const prevDoc = untracked(sessionState).doc;
      if (snapshot.doc !== prevDoc) {
        localRenameRevision = null;
        if (agentReviewDoc !== null && snapshot.doc !== agentReviewDoc) {
          clearAgentReview();
        }
        askEditing.set(false);
        askDraft.set('');
        pendingAskQuote = null;
      }
      sessionState.set({ ...snapshot });
      publishMetaAndContext();
    },
    translate: (key, values) => tr(key, values),
  });

  let modeSwitchSeq = 0;

  const loadWorkspaceFile = async (target: WorkspaceMarkdownFileTarget) => {
    modeSwitchSeq += 1;
    stageMode.set('doc');
    return docSession.openWorkspace(target);
  };
  const openPersonalNote = async (id?: string) => {
    modeSwitchSeq += 1;
    stageMode.set('doc');
    return docSession.openPersonal(id);
  };
  const createNewPersonalNote = async (
    title = tr('Untitled'),
    folder?: string,
    explicitId?: string,
  ) => {
    modeSwitchSeq += 1;
    switcherOpen.set(false);
    stageMode.set('doc');
    const ok = await docSession.createPersonal(title, folder, explicitId);
    if (ok && alive) {
      editor.focus();
    }
  };
  const openTodayNote = async () => {
    switcherOpen.set(false);
    linksPopoverOpen.set(false);
    exportMenuOpen.set(false);
    sendMenuOpen.set(false);
    statusMenuOpen.set(false);
    if (openingToday()) return;
    const seq = ++modeSwitchSeq;
    openingToday.set(true);
    try {
      const { note, created } = await ensureDailyNote(store.dailyNoteClient, todayDate());
      if (!alive || seq !== modeSwitchSeq) return;
      stageMode.set('doc');
      await docSession.openPersonal(note.id);
      if (created && alive) {
        editor.focus();
      }
    } catch (reason) {
      if (alive) {
        toast.show({
          tone: 'danger',
          message: reason instanceof Error ? reason.message : tr('Unable to open note.'),
        });
      }
    } finally {
      if (alive) openingToday.set(false);
    }
  };
  const openTasksView = async () => {
    switcherOpen.set(false);
    linksPopoverOpen.set(false);
    exportMenuOpen.set(false);
    sendMenuOpen.set(false);
    statusMenuOpen.set(false);
    if (incomingReview() !== null) {
      toast.show({
        tone: 'warning',
        message: tr('Note changed externally — review conflict before saving'),
      });
      return;
    }
    const seq = ++modeSwitchSeq;
    const targetDoc = docSession.current;
    if (dirty()) {
      const saved = await docSession.flushSave();
      if (
        !alive ||
        seq !== modeSwitchSeq ||
        (targetDoc !== null && !docSession.isCurrent(targetDoc))
      ) {
        return;
      }
      if (!saved) {
        if (incomingReview() !== null) {
          toast.show({
            tone: 'warning',
            message: tr('Note changed externally — review conflict before saving'),
          });
        } else {
          toast.show({
            tone: 'danger',
            message: saveError() ?? tr('Unable to save note.'),
          });
        }
        return;
      }
    }
    if (!alive || seq !== modeSwitchSeq) return;
    stageMode.set('tasks');
  };

  const updateCollapsedFolders = (from: string, to?: string) => {
    const next = new Set<string>();
    for (const path of collapsedFolders()) {
      if (path === from || path.startsWith(from + '/')) {
        if (to) next.add(to + path.slice(from.length));
      } else next.add(path);
    }
    collapsedFolders.set(next);
  };

  const handleMoveNote = async (id: string, targetId: string, title?: string) => {
    const renaming = title && id === activePersonalId() ? docSession.current : null;
    if (renaming && !(await docSession.flushSave())) {
      throw new Error(renaming.error ?? tr('Unable to save note.'));
    }
    const previousRevision = renaming?.version;
    const moved = await store.moveNote(id, targetId, title);
    if (!alive) return;
    if (renaming && docSession.current === renaming && previousRevision !== moved.revision) {
      if (renaming.version === moved.revision) clearAgentReview();
      else localRenameRevision = moved.revision;
    }
    if (id === moved.id) docSession.handlePersonalWatchChanged(id, moved.revision);
    else docSession.handlePersonalWatchMoved(id, moved.id, moved.revision);
  };

  const handleMoveFolder = async (from: string, to: string) => {
    const out = await store.moveFolder(from, to);
    if (!alive) return;
    updateCollapsedFolders(from, out.path);
    for (const moved of out.movedNotes) {
      docSession.handlePersonalWatchMoved(moved.fromId, moved.toId, moved.revision);
    }
  };

  const openCollectionItem = (item: CollectionDocSummary) => {
    switcherOpen.set(false);
    linksPopoverOpen.set(false);
    pendingUriDisambiguation.set(null);
    if (item.scope === 'personal' && item.personalId) {
      void openPersonalNote(item.personalId);
    } else if (
      item.scope === 'workspace' &&
      item.workspacePath &&
      workspaceAllowed() &&
      sessionId
    ) {
      void loadWorkspaceFile({
        sessionId,
        path: item.workspacePath,
        parent: parentPathOf(item.workspacePath),
        title: item.workspaceLabel ?? item.title,
      });
    }
  };

  const createNoteFromLinkTarget = (
    target: string,
    preferredLabel?: string,
    kind: 'wikilink' | 'note-uri' = 'wikilink',
  ) => {
    const plan = planCreateNoteFromLinkTarget(target, preferredLabel, kind);
    if (!plan) return;
    void createNewPersonalNote(plan.title, plan.folder, plan.explicitId);
  };

  const activateInlineNoteLink = (span: InlineNoteLinkSpan) => {
    const index = untracked(noteLinkIndex);
    const resolution = resolveNoteLinkWithIndex(index, span.target, span.syntax);
    if (resolution.kind === 'resolved') {
      activeCaretLink.set(null);
      openCollectionItem(resolution.item);
    } else if (resolution.kind === 'ambiguous') {
      editor.run(command('setTextSelection', { position: span.from }));
      editor.focus();
      activeCaretLink.set({
        kind: 'note-ambiguous',
        span,
        candidates: resolution.candidates,
      });
    } else {
      const preferredLabel = span.label !== span.target ? span.label : undefined;
      const plan = planCreateNoteFromLinkTarget(span.target, preferredLabel, span.kind);
      if (!plan) {
        editor.run(command('setTextSelection', { position: span.from }));
        editor.focus();
        activeCaretLink.set({ kind: 'note-missing', span, canCreate: false });
        return;
      }
      activeCaretLink.set(null);
      void createNewPersonalNote(plan.title, plan.folder, plan.explicitId);
    }
  };

  const openOutgoingLink = (entry: OutgoingLinkItem) => {
    if (entry.status === 'resolved' && entry.resolvedItem) {
      expandedAmbiguousKey.set(null);
      openCollectionItem(entry.resolvedItem);
      return;
    }
    if (entry.status === 'ambiguous') {
      expandedAmbiguousKey.set(expandedAmbiguousKey() === entry.key ? null : entry.key);
      if (!stageProps.fullscreen() && !linksPopoverOpen()) {
        linksPopoverOpen.set(true);
      }
      return;
    }
    if (entry.canCreate === false) return;
    linksPopoverOpen.set(false);
    expandedAmbiguousKey.set(null);
    const linkKind = entry.key.startsWith('note_uri:') ? 'note-uri' : 'wikilink';
    createNoteFromLinkTarget(entry.target, undefined, linkKind);
  };

  const paintNoteLinkDecorations = (docNode?: RichDocNode) => {
    try {
      const doc = docNode ?? (editor.getJSON() as RichDocNode);
      const scanned = scanDocLinks(doc);
      const spans = scanned.noteLinks;
      inlineNoteLinks.set(spans);
      externalLinksInDoc.set(scanned.externalLinks);
      const index = untracked(noteLinkIndex);
      const resolutions = spans.map((span) =>
        resolveNoteLinkWithIndex(index, span.target, span.syntax),
      );
      const canCreateFlags = spans.map((span, idx) =>
        resolutions[idx]!.kind === 'missing'
          ? planCreateNoteFromLinkTarget(
              span.target,
              span.label !== span.target ? span.label : undefined,
              span.kind,
            ) !== null
          : false,
      );
      const stateKeys = resolutions.map((res, idx) =>
        res.kind === 'resolved'
          ? `resolved:${res.item.key}`
          : res.kind === 'ambiguous'
            ? `ambiguous:${res.candidates.map((c) => c.key).join(',')}`
            : canCreateFlags[idx]
              ? 'missing:create'
              : 'missing:invalid',
      );
      const t = useResolvedTheme();
      const dark = t.dark;
      const accent = t.surfaces.panel.foregrounds.accentText;
      const warn = resolveSurfaceStatusForeground(t, 'panel', 'warning');
      const muted = t.surfaces.panel.foregrounds.muted;
      const sig = `${dark ? 'd' : 'l'}|${accent}|${warn}|${muted}|${noteLinkDecorationSignature(spans, stateKeys)}`;
      if (sig === lastLinkDecoSignature) return;
      lastLinkDecoSignature = sig;
      if (spans.length === 0) {
        editor.setDecorations('notes-links', []);
        return;
      }
      const occurrenceCounts = new Map<string, number>();
      const decorations = spans.flatMap((span, idx) => {
        const res = resolutions[idx]!;
        const stateKey = stateKeys[idx]!;
        const canCreate = canCreateFlags[idx]!;
        const occKey = `${span.kind}:${span.target.toLowerCase()}`;
        const occ = occurrenceCounts.get(occKey) ?? 0;
        occurrenceCounts.set(occKey, occ + 1);
        const chipKey = stableLinkChipKey(span, occ, stateKey);
        const entries: Parameters<typeof editor.setDecorations>[1] = [];
        if (span.kind === 'wikilink') {
          const textColor =
            res.kind === 'resolved' ? accent : res.kind === 'ambiguous' ? warn : muted;
          entries.push({
            from: span.from,
            to: span.to,
            kind: 'inline',
            attrs: {
              style: `color: ${textColor}; text-decoration: underline;`,
            },
          });
        } else if (res.kind !== 'resolved') {
          const textColor = res.kind === 'ambiguous' ? warn : muted;
          entries.push({
            from: span.from,
            to: span.to,
            kind: 'inline',
            attrs: {
              style: `color: ${textColor};`,
            },
          });
        }
        const label =
          res.kind === 'resolved'
            ? tr('Open linked page {title}', { title: res.item.title })
            : res.kind === 'ambiguous'
              ? tr('Multiple pages match {target}', { target: span.target })
              : tr('Page not found: {title}', { title: span.target });
        entries.push({
          from: span.to,
          kind: 'view',
          side: 1,
          spec: { key: chipKey },
          view: () => (
            <NotesInlineLinkChip
              kind={res.kind}
              canCreate={canCreate}
              label={label}
              testID={`notes-inline-link-chip-${idx}`}
              onPress={() => activateInlineNoteLink(span)}
            />
          ),
        });
        return entries;
      });
      editor.setDecorations('notes-links', decorations);
    } catch {
      // Non-fatal while editor is initializing or tearing down.
    }
  };

  const exportCurrentNote = async (format: 'html' | 'pdf') => {
    exportMenuOpen.set(false);
    if (exporting() || !sessionState().doc) return;
    const g = globalThis as unknown as {
      document?: {
        createElement: (tag: string) => { href: string; download: string; click: () => void };
      };
      window?: {
        open: (
          u: string,
          t: string,
        ) => {
          document: { write: (s: string) => void; close: () => void };
          focus: () => void;
          print: () => void;
          close: () => void;
        } | null;
      };
    };
    // Acquire the print popup synchronously within the click gesture before any async awaits
    // so browser pop-up blockers do not swallow the print window on slow assets or cold math fonts.
    let webPrintPopup: ReturnType<NonNullable<typeof g.window>['open']> = null;
    if (format === 'pdf' && !host.exportNoteDocument && g.window) {
      webPrintPopup = g.window.open('', '_blank');
      if (!webPrintPopup) {
        docSession.setError(tr('Pop-up blocked — allow pop-ups to print or save as PDF.'));
        return;
      }
    }
    exporting.set(true);
    try {
      const markdown = docSession.serializeCurrentMarkdown();
      const title = currentTitle();
      const assetDataUris = new Map<string, string>();
      const uniqueUris = extractExportImageAssetUris(markdown);
      await Promise.all(
        uniqueUris.map(async (assetUri) => {
          if (VIDEO_ASSET_EXT_RE.test(assetUri)) return;
          const dataUri = await store.readAssetAsDataUri(assetUri);
          assetDataUris.set(assetUri, dataUri);
        }),
      );

      let renderMermaidSvg: ((src: string) => string | null) | undefined;
      if (/^[ \t>]*(`{3,}|~{3,})\s*mermaid\b/im.test(markdown)) {
        try {
          const mod = await loadDiagramSvg();
          renderMermaidSvg = (src: string) => {
            try {
              const out = mod.diagramSvg(
                src,
                {
                  background: '#ffffff',
                  text: '#1f2328',
                  muted: '#57606a',
                  secondary: '#57606a',
                  surface: '#f6f8fa',
                  raised: '#ffffff',
                  line: '#d0d7de',
                  accent: '#0969da',
                  danger: '#cf222e',
                },
                760,
              );
              return out.svg;
            } catch {
              return null;
            }
          };
        } catch {
          // Export falls back to literal Mermaid code block when diagram chunk is unavailable.
        }
      }

      if (
        typeof TextView.prepareMath === 'function' &&
        /\$\$|(?<!\\)\$(?!\$)[^\s$]|^[ \t>]*(`{3,}|~{3,})\s*(math|latex|tex)\b/im.test(markdown)
      ) {
        await TextView.prepareMath();
      }
      const renderMathSvg =
        typeof TextView.renderMathSvg === 'function'
          ? (tex: string, display: boolean) =>
              TextView.renderMathSvg(tex, display, display ? 18 : 14) ?? null
          : undefined;

      const html = buildNoteExportHtml({
        markdown,
        title,
        assetDataUris,
        renderMermaidSvg,
        renderMathSvg,
      });

      if (host.exportNoteDocument) {
        const res = await host.exportNoteDocument(format, title, html);
        if (!alive) return;
        if (res.saved) {
          toast.show({
            tone: 'info',
            message:
              format === 'pdf'
                ? tr('Exported PDF to {path}', { path: res.path ?? '' })
                : tr('Exported HTML to {path}', { path: res.path ?? '' }),
          });
        } else if (res.openedPrintPreview) {
          toast.show({
            tone: 'info',
            message: tr('Opened print-ready HTML in browser — use Print to save as PDF.'),
          });
        }
      } else if (typeof Blob !== 'undefined') {
        if (format === 'html' && g.document) {
          const blob = new Blob([html], { type: 'text/html;charset=utf-8' });
          const url = URL.createObjectURL(blob);
          const a = g.document.createElement('a');
          a.href = url;
          a.download = `${title || 'note'}.html`;
          a.click();
          setTimeout(() => URL.revokeObjectURL(url), 1000);
          toast.show({ tone: 'info', message: tr('Exported HTML file.') });
        } else if (webPrintPopup) {
          webPrintPopup.document.write(html);
          webPrintPopup.document.close();
          webPrintPopup.focus();
          webPrintPopup.print();
          webPrintPopup = null;
        }
      }
    } catch (reason) {
      if (webPrintPopup) {
        try {
          webPrintPopup.close();
        } catch {
          // Ignore close errors.
        }
        webPrintPopup = null;
      }
      if (alive) {
        docSession.setError(
          reason instanceof Error ? reason.message : tr('Unable to export note.'),
        );
      }
    } finally {
      if (alive) exporting.set(false);
    }
  };

  const jumpToHeading = (heading: OutlineHeading) => {
    if (sourceMode()) return;
    editor.run(command('setTextSelection', { position: heading.pos }));
    editor.run(command('scrollIntoView'));
    editor.focus();
  };

  const runSlashItem = (item: SlashItem) => {
    editor.run(replaceSuggestion('', 'slash'));
    item.run(editor);
    slashQuery.set(null);
    editor.focus();
  };

  const runWikiItem = (item: WikiSuggestionItem) => {
    const token = item.isNew
      ? `[[${item.title}]]`
      : buildWikiSuggestionInsertText(
          {
            key: item.key,
            scope: item.scope,
            title: item.title,
            personalId: item.personalId,
            workspaceLabel: item.workspaceLabel,
          },
          untracked(collectionItems),
          untracked(noteLinkIndex),
        );
    editor.run(replaceSuggestion(`${token} `, 'wikilink'));
    editor.run(setSuggestionOpen(false, 'wikilink'));
    wikiQuery.set(null);
    editor.focus();
  };

  const handleFileUris = (uris: readonly string[]) => {
    const targetDoc = docSession.current;
    void (async () => {
      for (const raw of uris) {
        if (!docSession.isCurrent(targetDoc)) return;
        const uri = raw.trim();
        if (!uri) continue;
        const isLocal =
          uri.startsWith('file://') ||
          uri.startsWith('/') ||
          uri.startsWith('\\\\') ||
          /^[a-zA-Z]:[\\/]/.test(uri);
        if (VIDEO_ASSET_EXT_RE.test(uri)) {
          let src = uri;
          if (isLocal) {
            try {
              const imported = await store.importLocalAsset(uri);
              if (!docSession.isCurrent(targetDoc)) return;
              const playable =
                imported.playbackUrl ?? (await store.resolveAssetPlaybackUrl(imported.uri));
              if (!docSession.isCurrent(targetDoc)) return;
              if (playable) {
                if (playable.startsWith('blob:')) ownedBlobUrls.add(playable);
                runtimeUrlToAssetUri.set(playable, imported.uri);
                src = playable;
              } else {
                src = imported.uri;
              }
            } catch (reason) {
              if (docSession.isCurrent(targetDoc)) {
                docSession.setError(
                  reason instanceof Error
                    ? reason.message
                    : tr('Unable to import dropped video asset.'),
                );
              }
              continue;
            }
          }
          editor.run(
            insertContent({
              type: 'makaVideo',
              attrs: {
                src,
                title: decodeURIComponent(uri.split(/[\\/]/).at(-1) ?? 'Video'),
                poster: '',
                markersJson: '[]',
              },
            }),
          );
        } else if (IMAGE_EXT_RE.test(uri)) {
          if (isLocal) {
            try {
              const imported = await store.importLocalAsset(uri);
              const displayUri = await store.resolveAssetDataUri(imported.uri);
              if (!docSession.isCurrent(targetDoc)) return;
              if (displayUri) {
                if (displayUri.startsWith('blob:')) ownedBlobUrls.add(displayUri);
                runtimeUrlToAssetUri.set(displayUri, imported.uri);
                editor.run(
                  command('setImage', {
                    src: displayUri,
                    alt: decodeURIComponent(uri.split(/[\\/]/).at(-1) ?? 'image'),
                  }),
                );
              }
            } catch (reason) {
              if (docSession.isCurrent(targetDoc)) {
                docSession.setError(
                  reason instanceof Error
                    ? reason.message
                    : tr('Unable to import dropped image asset.'),
                );
              }
            }
          } else {
            editor.run(command('setImage', { src: uri }));
          }
        }
      }
    })();
  };

  const handlePastedFiles = async (
    files: readonly { mime?: string; data?: Uint8Array | string; name?: string }[],
    targetDoc = docSession.current,
  ) => {
    for (const file of files) {
      if (!docSession.isCurrent(targetDoc)) return;
      if (!file.mime || !file.data) continue;
      if (file.mime.startsWith('image/')) {
        try {
          // Persist content-addressed binary to Host managed assets — never dump base64 into .md!
          const stored =
            typeof file.data === 'string'
              ? await store.storeAsset(file.mime, file.data, file.name)
              : await store.storeAssetBytes(file.mime, file.data, file.name);
          if (!docSession.isCurrent(targetDoc)) return;
          const displayUri =
            typeof file.data === 'string'
              ? `data:${stored.mimeType};base64,${file.data}`
              : await store.resolveAssetDataUri(stored.uri);
          if (!docSession.isCurrent(targetDoc) || !displayUri) continue;
          if (displayUri.startsWith('blob:')) ownedBlobUrls.add(displayUri);
          runtimeUrlToAssetUri.set(displayUri, stored.uri);
          editor.run(command('setImage', { src: displayUri, alt: file.name ?? 'image' }));
        } catch (reason) {
          if (docSession.isCurrent(targetDoc)) {
            docSession.setError(
              reason instanceof Error ? reason.message : tr('Unable to store pasted image asset.'),
            );
          }
        }
      } else if (file.mime.startsWith('video/')) {
        try {
          const stored =
            typeof file.data === 'string'
              ? await store.storeAsset(file.mime, file.data, file.name)
              : await store.storeAssetBytes(file.mime, file.data, file.name);
          if (!docSession.isCurrent(targetDoc)) return;
          let playable: string | null = null;
          if (
            platform.os === 'web' &&
            typeof URL !== 'undefined' &&
            typeof URL.createObjectURL === 'function' &&
            typeof Blob !== 'undefined' &&
            file.data instanceof Uint8Array
          ) {
            const blobBytes = new Uint8Array(file.data.byteLength);
            blobBytes.set(file.data);
            const blobUrl = URL.createObjectURL(new Blob([blobBytes], { type: file.mime }));
            ownedBlobUrls.add(blobUrl);
            playable = blobUrl;
          } else {
            playable = await store.resolveAssetPlaybackUrl(stored.uri);
            if (!docSession.isCurrent(targetDoc)) return;
          }
          const finalSrc = playable ?? stored.uri;
          if (finalSrc !== stored.uri) runtimeUrlToAssetUri.set(finalSrc, stored.uri);
          editor.run(
            insertContent({
              type: 'makaVideo',
              attrs: {
                src: finalSrc,
                title: file.name ?? 'Video',
                poster: '',
                markersJson: '[]',
              },
            }),
          );
        } catch (reason) {
          if (docSession.isCurrent(targetDoc)) {
            docSession.setError(
              reason instanceof Error ? reason.message : tr('Unable to store dropped video asset.'),
            );
          }
        }
      }
    }
  };

  const buildSelectionQuote = (noteInstruction?: string): QuoteRef | null => {
    const { from, to, empty } = readSelectionBounds(editor.selection);
    const selectedText = !empty ? editor.textBetween(from, to, '\n').trim() : '';
    const title = currentTitle();
    const fallbackText = editor.getText().trim().slice(0, 600);
    const body = selectedText || fallbackText;
    if (!body) return null;
    const uri =
      docMode() === 'workspace'
        ? workspaceTarget()
          ? `file://${workspaceTarget()!.title}`
          : undefined
        : activePersonalId()
          ? formatNoteUri(activePersonalId()!)
          : undefined;
    const headings = untracked(outline);
    let section: string | undefined;
    for (const h of headings) {
      if (h.pos <= from) section = h.text;
      else break;
    }
    const lineRange = selectedText
      ? locateSelectionLines(docSession.serializeCurrentMarkdown(), selectedText, section)
      : null;
    const label = buildStructuredQuoteLabel({
      title:
        docMode() === 'workspace'
          ? (workspaceTarget()?.title ?? title)
          : tr('Note: {title}', { title }),
      uri,
      section,
      lineRange,
      revision: activeVersion() ?? undefined,
    });
    const cleanNote = noteInstruction?.trim();
    return cleanNote ? { label, text: body, note: cleanNote } : { label, text: body };
  };

  const quoteSelectionToAgent = () => {
    const quote = buildSelectionQuote();
    if (!quote) return;
    quoteToSession(quote, 'insert');
  };

  const applyNoteStatus = async (nextStatus: string | null) => {
    statusMenuOpen.set(false);
    if (statusSaving() || !docSession.current) return;
    if (incomingReview() !== null) {
      toast.show({
        tone: 'warning',
        message: tr('Resolve the conflict before updating status'),
      });
      return;
    }
    const currentMd = docSession.serializeCurrentMarkdown();
    const updatedMd = updateFrontmatterStatus(currentMd, nextStatus);
    if (updatedMd === currentMd) return;
    statusSaving.set(true);
    try {
      const outcome = await docSession.applyFrontmatterMarkdown(updatedMd);
      if (!alive) return;
      if (
        sourceMode() &&
        docSession.current?.rawDraft !== null &&
        docSession.current?.rawDraft !== undefined
      ) {
        sourceDraft.set(docSession.current.rawDraft);
      }
      if (outcome === 'conflict') {
        toast.show({
          tone: 'warning',
          message: tr('Note changed externally — review conflict before saving'),
        });
      } else if (outcome === 'failed') {
        toast.show({
          tone: 'danger',
          message: saveError() ?? tr('Unable to save note.'),
        });
      }
    } finally {
      if (alive) statusSaving.set(false);
    }
  };

  const sendCurrentNoteToSession = async (mode: 'insert' | 'send') => {
    sendMenuOpen.set(false);
    const targetDoc = docSession.current;
    if (!targetDoc || sendingToSession()) return;
    sendingToSession.set(true);
    try {
      if (mode === 'send') {
        if (incomingReview() !== null) {
          toast.show({
            tone: 'warning',
            message: tr('Note changed externally — review conflict before saving'),
          });
          return;
        }
        if (dirty()) {
          const saved = await docSession.flushSave();
          if (!alive || !docSession.isCurrent(targetDoc)) return;
          if (!saved) {
            if (incomingReview() !== null) {
              toast.show({
                tone: 'warning',
                message: tr('Note changed externally — review conflict before saving'),
              });
            } else {
              toast.show({
                tone: 'danger',
                message: saveError() ?? tr('Unable to save note.'),
              });
            }
            return;
          }
        }
      }
      if (!alive || !docSession.isCurrent(targetDoc)) return;
      const title = currentTitle();
      const uri = currentDocUri();
      const quoteTitle =
        docMode() === 'workspace'
          ? (workspaceTarget()?.title ?? title)
          : tr('Note: {title}', { title });
      const rawExcerpt = sourceMode()
        ? splitFrontmatter(sourceDraft()).body.trim()
        : editor.getText().trim();
      const excerpt = truncateCodePoints(rawExcerpt, 400);
      const promptText =
        mode === 'send'
          ? uri
            ? tr(
                'Start working on note "{title}" ({uri}). Please read the full note and proceed with the next steps.',
                { title, uri },
              )
            : tr(
                'Start working on note "{title}". Please review the note and proceed with the next steps.',
                { title },
              )
          : uri
            ? tr('Refer to note "{title}" ({uri})', { title, uri })
            : tr('Refer to note "{title}"', { title });
      const payload = buildNoteSessionPrompt({
        title,
        uri,
        revision: activeVersion() ?? undefined,
        excerpt,
        mode,
        quoteTitle,
        promptText,
      });
      const delivered = stageProps.stage.prompt(payload);
      if (delivered) {
        toast.show({
          tone: 'info',
          message:
            mode === 'send'
              ? tr('Handed off note to conversation')
              : tr('Added note to conversation'),
        });
      } else {
        toast.show({
          tone: 'warning',
          message:
            stageProps.sessionId === null
              ? tr('Open a conversation to send this note')
              : tr('Current conversation cannot accept input right now'),
        });
      }
    } finally {
      if (alive) sendingToSession.set(false);
    }
  };

  const sendCheckboxTaskToSession = async (task: AggregatedCheckboxTask) => {
    let taskText = task.text;
    let taskRawLine = task.rawLine;
    if (task.textTruncated) {
      try {
        const resolved = await resolveFullTaskText({ read: store.readNoteForTaskIndex }, task);
        if (!alive) return;
        if (!resolved.ok) {
          toast.show({
            tone: 'warning',
            message:
              resolved.reason === 'conflict'
                ? tr('Note changed externally — refresh and try again.')
                : tr('Task line changed in the note — list refreshed.'),
          });
          tasksSync.start(true);
          return;
        }
        taskText = resolved.text;
        taskRawLine = resolved.rawLine;
      } catch (reason) {
        if (alive) {
          toast.show({
            tone: 'danger',
            message: reason instanceof Error ? reason.message : tr('Unable to open note.'),
          });
        }
        return;
      }
    }
    const payload = buildNoteSessionPrompt({
      title: task.noteTitle,
      uri: task.noteUri,
      revision: task.noteRevision,
      excerpt: truncateCodePoints(taskRawLine, 400),
      mode: 'send',
      quoteTitle: tr('Note: {title}', { title: task.noteTitle }),
      promptText: tr(
        'Work on task "{task}" from note "{title}" ({uri}). Please review the note and help move it forward.',
        { task: taskText, title: task.noteTitle, uri: task.noteUri },
      ),
    });
    const delivered = stageProps.stage.prompt(payload);
    if (delivered) {
      toast.show({ tone: 'info', message: tr('Handed off task to conversation') });
    } else {
      toast.show({
        tone: 'warning',
        message:
          stageProps.sessionId === null
            ? tr('Open a conversation to send this note')
            : tr('Current conversation cannot accept input right now'),
      });
    }
  };

  const sendTaskNoteToSession = (note: AggregatedNoteTask) => {
    const payload = buildNoteSessionPrompt({
      title: note.title,
      uri: note.uri,
      revision: note.revision,
      excerpt: note.title,
      mode: 'send',
      quoteTitle: tr('Note: {title}', { title: note.title }),
      promptText: tr(
        'Start working on note "{title}" ({uri}). Please read the full note and proceed with the next steps.',
        { title: note.title, uri: note.uri },
      ),
    });
    const delivered = stageProps.stage.prompt(payload);
    if (delivered) {
      toast.show({ tone: 'info', message: tr('Handed off note to conversation') });
    } else {
      toast.show({
        tone: 'warning',
        message:
          stageProps.sessionId === null
            ? tr('Open a conversation to send this note')
            : tr('Current conversation cannot accept input right now'),
      });
    }
  };

  const openInlineAsk = () => {
    const base = buildSelectionQuote();
    if (!base) return;
    pendingAskQuote = base;
    linkEditing.set(false);
    askDraft.set('');
    askEditing.set(true);
  };

  const submitInlineAsk = () => {
    const instruction = askDraft().trim();
    if (!instruction) return;
    const base = pendingAskQuote ?? buildSelectionQuote();
    pendingAskQuote = null;
    askEditing.set(false);
    askDraft.set('');
    if (!base) return;
    quoteToSession({ ...base, note: instruction }, 'send');
  };

  const clearAgentReview = () => {
    agentReviewDoc = null;
    agentReviewHunks.set([]);
    agentReviewBefore.set(null);
    agentReviewIndex.set(0);
    paintReviewDecorations(null);
  };

  const acceptAgentHunk = (hunk: NoteDiffHunk) => {
    if (reviewApplying() || !agentReviewDoc || sessionState().doc !== agentReviewDoc) return;
    const remaining = agentReviewHunks().filter((item) => item.id !== hunk.id);
    if (remaining.length === 0) {
      clearAgentReview();
      return;
    }
    const foldedBase = revertHunksInMarkdown(
      docSession.serializeCurrentMarkdown(),
      remaining,
    ).markdown;
    agentReviewBefore.set(foldedBase);
    agentReviewHunks.set(remaining);
    agentReviewIndex.set(Math.min(agentReviewIndex(), remaining.length - 1));
  };

  const rejectAgentHunk = async (hunk: NoteDiffHunk) => {
    const owner = agentReviewDoc;
    if (reviewApplying() || !owner || sessionState().doc !== owner) return;
    const currentMd = docSession.serializeCurrentMarkdown();
    const reverted = revertHunkInMarkdown(currentMd, hunk);
    if (reverted === null) {
      docSession.setError(tr('File changed on disk.'));
      return;
    }
    reviewApplying.set(true);
    try {
      const ok = await docSession.replaceMarkdown(reverted, owner);
      if (!alive || !ok || agentReviewDoc !== owner) return;
      const baseText = agentReviewBefore();
      const remaining =
        baseText !== null
          ? computeLineHunks(baseText, reverted)
          : shiftHunksAfterRevert(agentReviewHunks(), hunk);
      if (remaining.length === 0) clearAgentReview();
      else {
        agentReviewHunks.set(remaining);
        agentReviewIndex.set(Math.min(agentReviewIndex(), remaining.length - 1));
      }
    } finally {
      if (alive) reviewApplying.set(false);
    }
  };

  const rejectAllAgentReview = async () => {
    const owner = agentReviewDoc;
    if (reviewApplying() || !owner || sessionState().doc !== owner) return;
    const pending = agentReviewHunks();
    if (pending.length === 0) {
      clearAgentReview();
      return;
    }
    const { markdown, failedHunks } = revertHunksInMarkdown(
      docSession.serializeCurrentMarkdown(),
      pending,
    );
    if (markdown === null) {
      docSession.setError(tr('File changed on disk.'));
      return;
    }
    reviewApplying.set(true);
    try {
      const ok = await docSession.replaceMarkdown(markdown, owner);
      if (!alive || !ok || agentReviewDoc !== owner) return;
      agentReviewBefore.set(null);
      if (failedHunks.length === 0) {
        clearAgentReview();
      } else {
        agentReviewHunks.set(failedHunks);
        agentReviewIndex.set(0);
        docSession.setError(tr('File changed on disk.'));
      }
    } finally {
      if (alive) reviewApplying.set(false);
    }
  };

  const sameCaretLink = (a: ActiveCaretLink | null, b: ActiveCaretLink | null): boolean => {
    if (a === b) return true;
    if (!a || !b || a.kind !== b.kind) return false;
    if (a.span.from !== b.span.from || a.span.to !== b.span.to) return false;
    if (a.kind === 'external' && b.kind === 'external') {
      return a.span.href === b.span.href;
    }
    if (a.kind === 'note-resolved' && b.kind === 'note-resolved') {
      return (
        a.span.target === b.span.target &&
        a.item.key === b.item.key &&
        a.item.title === b.item.title
      );
    }
    if (a.kind === 'note-missing' && b.kind === 'note-missing') {
      return a.span.target === b.span.target && a.canCreate === b.canCreate;
    }
    if (a.kind === 'note-ambiguous' && b.kind === 'note-ambiguous') {
      return (
        a.span.target === b.span.target &&
        a.candidates.length === b.candidates.length &&
        a.candidates.every((c, idx) => c.key === b.candidates[idx]?.key)
      );
    }
    return false;
  };

  const syncCaretLink = (pos: number, empty: boolean) => {
    const prev = untracked(activeCaretLink);
    let next: ActiveCaretLink | null = null;
    if (empty) {
      const noteSpan = findInlineNoteLinkAtPos(untracked(inlineNoteLinks), pos);
      if (noteSpan) {
        const resolution = resolveNoteLinkWithIndex(
          untracked(noteLinkIndex),
          noteSpan.target,
          noteSpan.syntax,
        );
        if (resolution.kind === 'resolved') {
          next = { kind: 'note-resolved', span: noteSpan, item: resolution.item };
        } else if (resolution.kind === 'ambiguous') {
          next = {
            kind: 'note-ambiguous',
            span: noteSpan,
            candidates: resolution.candidates,
          };
        } else {
          const canCreate =
            planCreateNoteFromLinkTarget(
              noteSpan.target,
              noteSpan.label !== noteSpan.target ? noteSpan.label : undefined,
              noteSpan.kind,
            ) !== null;
          next = { kind: 'note-missing', span: noteSpan, canCreate };
        }
      } else {
        const extSpan = findExternalLinkInSpans(untracked(externalLinksInDoc), pos);
        if (extSpan) {
          next = { kind: 'external', span: extSpan };
        }
      }
    }
    if (!sameCaretLink(prev, next)) {
      activeCaretLink.set(next);
    }
  };

  const syncSelectionState = () => {
    const { from, empty } = readSelectionBounds(editor.selection);
    selectionNonEmpty.set(!empty);
    selectionTick.set(untracked(selectionTick) + 1);
    syncCaretLink(from, empty);
    const headings = untracked(outline);
    if (headings.length > 0) {
      let currentPos: number | null = headings[0]!.pos;
      for (const h of headings) {
        if (h.pos <= from) currentPos = h.pos;
        else break;
      }
      if (untracked(activeHeadingPos) !== currentPos) activeHeadingPos.set(currentPos);
    } else if (untracked(activeHeadingPos) !== null) {
      activeHeadingPos.set(null);
    }
  };

  const stopTx = editor.on('transaction', () => {
    syncSelectionState();

    // Slash "/" command menu
    const s = editor.suggestion('slash');
    if (s?.active) {
      const prevQuery = untracked(slashQuery);
      const q = s.query ?? '';
      slashQuery.set(q);
      const matches = untracked(filteredSlashItems);
      editor.run(setSuggestionOpen(matches.length > 0, 'slash'));
      if (prevQuery !== q) slashIndex.set(0);
      if (s.keyCount !== lastSlashKeyCount && matches.length > 0) {
        lastSlashKeyCount = s.keyCount;
        if (s.lastKey === 'ArrowDown') {
          slashIndex.set((slashIndex() + 1) % matches.length);
        } else if (s.lastKey === 'ArrowUp') {
          slashIndex.set((slashIndex() - 1 + matches.length) % matches.length);
        } else if (s.lastKey === 'Enter') {
          const picked = matches[Math.min(slashIndex(), matches.length - 1)];
          if (picked) runSlashItem(picked);
        }
      }
    } else if (untracked(slashQuery) !== null) {
      slashQuery.set(null);
    }

    // Inline "[[" WikiLink autocomplete menu
    const w = editor.suggestion('wikilink');
    if (w?.active && !(w.query ?? '').includes(']]')) {
      const prevW = untracked(wikiQuery);
      const q = w.query ?? '';
      wikiQuery.set(q);
      const matches = untracked(filteredWikiItems);
      editor.run(setSuggestionOpen(matches.length > 0, 'wikilink'));
      if (prevW !== q) wikiIndex.set(0);
      if (w.keyCount !== lastWikiKeyCount && matches.length > 0) {
        lastWikiKeyCount = w.keyCount;
        if (w.lastKey === 'ArrowDown') {
          wikiIndex.set((wikiIndex() + 1) % matches.length);
        } else if (w.lastKey === 'ArrowUp') {
          wikiIndex.set((wikiIndex() - 1 + matches.length) % matches.length);
        } else if (w.lastKey === 'Enter') {
          const picked = matches[Math.min(wikiIndex(), matches.length - 1)];
          if (picked) runWikiItem(picked);
        }
      }
    } else if (untracked(wikiQuery) !== null) {
      wikiQuery.set(null);
    }

    try {
      inTable.set(editor.isActive('table'));
    } catch {
      inTable.set(false);
    }
    if (!selectionNonEmpty() && untracked(linkEditing)) {
      linkEditing.set(false);
      linkDraft.set('');
    }
    if (!selectionNonEmpty() && !untracked(askEditing)) {
      pendingAskQuote = null;
    }
    publishMetaAndContext();
  });

  const stopUpdate = editor.on('update', () => {
    if (suppressChange || !docSession.current) return;
    const query = untracked(findOpen) ? untracked(findQuery) : '';
    const searching = query.trim().length > 0;
    if (docSession.loading && !searching) return;
    const currentDoc = editor.getJSON() as RichDocNode;
    if (searching) {
      const refreshed = findTextRangesInDoc(currentDoc, query);
      findMatches.set(refreshed);
      const clamped =
        refreshed.length > 0 ? Math.min(untracked(findIndex), refreshed.length - 1) : 0;
      findIndex.set(clamped);
      paintFindDecorations(refreshed, clamped);
    }
    // A pending load can leave the current note visible. Keep its matches fresh, but don't save it.
    if (docSession.loading) return;
    outline.set(extractOutline(currentDoc));
    docStats.set(countDocumentStats(currentDoc));
    paintNoteLinkDecorations(currentDoc);
    editorTick.set(editorTick() + 1);
    docSession.markEditorUpdated(JSON.stringify(currentDoc));
  });

  // Live sync Personal Notes edited by Agent tools (NotePatch) via Host watch stream
  const stopHostWatch = store.onWatch((event) => {
    if (event.kind === 'changed') {
      docSession.handlePersonalWatchChanged(event.id, event.revision);
    } else if (event.kind === 'moved') {
      docSession.handlePersonalWatchMoved(event.fromId, event.toId, event.revision);
    } else if (event.kind === 'folder_deleted') {
      updateCollapsedFolders(event.path);
      docSession.handlePersonalWatchDeleted(event.path, true);
    } else if (event.kind === 'folder_moved') {
      updateCollapsedFolders(event.fromPath, event.toPath);
      for (const moved of event.movedNotes) {
        docSession.handlePersonalWatchMoved(moved.fromId, moved.toId, moved.revision);
      }
    } else if (event.kind === 'deleted') {
      docSession.handlePersonalWatchDeleted(event.id);
    }
  });

  effect(() => {
    const params = stageProps.params();
    const tabKey = stageProps.tabKey;
    void store.ready.then(() => {
      if (!alive) return;
      const remembered = tabKey ? store.vault().getTab(tabKey) : undefined;
      if (remembered && remembered.params === params) {
        store.vault().deleteTab(tabKey!);
        if (remembered.target.kind === 'workspace') {
          if (workspaceAllowed()) {
            void loadWorkspaceFile(remembered.target.target);
          } else if (stageProps.stage.openRawFile?.(remembered.target.target)) {
            stageProps.stage.close();
          }
        } else {
          void openPersonalNote(remembered.target.id);
        }
        return;
      }
      const decision = resolveNotesStageRoute(params, {
        workspaceAllowed: workspaceAllowed(),
        hasCurrentDoc: Boolean(docSession.current),
      });
      if (
        decision.kind === 'workspace-file' &&
        params &&
        'kind' in params &&
        params.kind === 'file'
      ) {
        void loadWorkspaceFile(params.fileTarget as WorkspaceMarkdownFileTarget);
      } else if (decision.kind === 'blocked-file') {
        if (
          params &&
          'kind' in params &&
          params.kind === 'file' &&
          stageProps.stage.openRawFile?.(params.fileTarget)
        ) {
          stageProps.stage.close();
        }
      } else if (decision.kind === 'personal-uri') {
        const resolved = resolvePersonalUriTarget(decision.uri, untracked(collectionItems));
        if (resolved.kind === 'personal') {
          pendingUriDisambiguation.set(null);
          void openPersonalNote(resolved.id);
        } else if (resolved.kind === 'missing') {
          pendingUriDisambiguation.set(null);
          void openPersonalNote(resolved.target);
        } else if (resolved.kind === 'ambiguous') {
          pendingUriDisambiguation.set({
            target: decision.uri,
            candidates: resolved.candidates,
          });
        } else {
          pendingUriDisambiguation.set(null);
          void openPersonalNote();
        }
      } else if (decision.kind === 'personal-id') {
        pendingUriDisambiguation.set(null);
        void openPersonalNote(decision.noteId);
      } else if (decision.kind === 'default-personal') {
        pendingUriDisambiguation.set(null);
        void openPersonalNote();
      }
    });
  });

  const tasksSync = createTasksSyncController({
    isActive: () => alive && stageProps.active() && stageMode() === 'tasks',
    getNotes: () => store.notes(),
    refreshList: () => store.refresh(),
    syncTasks: (signal) => store.syncTasks({ signal }),
  });

  // Separate lifecycle abort from notes-change trigger so store.refresh() cannot abort Retry.
  effect(() => {
    if (!stageProps.active() || stageMode() !== 'tasks') {
      tasksSync.abort();
      return;
    }
    return () => {
      tasksSync.abort();
    };
  });

  effect(() => {
    if (!stageProps.active() || stageMode() !== 'tasks') return;
    tasksSync.onNotesChanged(store.notes());
  });

  // Sync authoritative Host backlinks index only while a backlinks panel is visible.
  effect(() => {
    const visible = backlinksVisible();
    const mode = docMode();
    const id = activePersonalId();
    if (mode !== 'personal' || !id) {
      backlinksReqSeq += 1;
      lastBacklinksTargetId = null;
      hostBacklinkIds.set(null);
      return;
    }
    if (id !== lastBacklinksTargetId) {
      lastBacklinksTargetId = id;
      hostBacklinkIds.set(null);
    }
    if (!visible) {
      backlinksReqSeq += 1;
      lastBacklinksTargetId = null;
      hostBacklinkIds.set(null);
      return;
    }
    // Subscribe to personal vault list revisions so edits/moves refresh backlinks live.
    const _revisions = store
      .notes()
      .map((n) => `${n.id}:${n.revision}`)
      .join('|');
    void _revisions;
    const seq = ++backlinksReqSeq;
    void store
      .getBacklinks(id)
      .then((out) => {
        if (!alive || seq !== backlinksReqSeq) return;
        hostBacklinkIds.set((out?.backlinks ?? []).map((entry) => entry.note.id));
      })
      .catch(() => {
        if (!alive || seq !== backlinksReqSeq) return;
        hostBacklinkIds.set(null);
      });
  });

  // Refresh inline link chips and active caret link bar when the note catalog or theme changes.
  effect(() => {
    void collectionItems();
    void useResolvedTheme();
    if (stageMode() !== 'doc' || sourceMode() || !docSession.current) return;
    paintNoteLinkDecorations();
    try {
      const { from, empty } = readSelectionBounds(editor.selection);
      syncCaretLink(from, empty);
    } catch {
      // Editor may not be mounted yet.
    }
  });

  effect(() => {
    const sid = sessionId;
    if (!canAccessWorkspaceNotes(sid, stageProps.workspaceAvailable?.())) {
      workspaceDocs.set([]);
      return;
    }
    const needsList =
      switcherOpen() || linksPopoverOpen() || stageProps.fullscreen() || wikiQuery() !== null;
    if (!needsList) return;
    void listWorkspaceMarkdownFiles(host, sid)
      .then((files) => {
        if (alive) workspaceDocs.set(files);
      })
      .catch(() => undefined);
  });

  effect(() => {
    if (!stageProps.active() || stageMode() !== 'doc' || !sessionState().doc) return;
    const unbindSource = keymap.bind('mod+shift+m', () => toggleSourceMode());
    return () => {
      unbindSource();
    };
  });

  effect(() => {
    if (!stageProps.active() || stageMode() !== 'doc' || !sessionState().doc || sourceMode())
      return;
    const unbindQuote = keymap.bind('mod+l', () => quoteSelectionToAgent());
    const unbindFind = keymap.bind('mod+f', () => findOpen.set(true));
    const sidebarShowsOutline = stageProps.fullscreen() && sidebarOpen();
    const unbindOutline = sidebarShowsOutline
      ? null
      : keymap.bind('mod+shift+o', () => outlineOpen.set(!outlineOpen()));
    const unbindAsk = selectionNonEmpty() ? keymap.bind('mod+k', () => openInlineAsk()) : null;
    return () => {
      unbindQuote();
      unbindFind();
      unbindOutline?.();
      unbindAsk?.();
    };
  });

  cleanup(() => {
    docSession.dispose(stageProps.tabKey, untracked(stageProps.params));
    alive = false;
    tasksSync.abort();
    stopHostWatch();
    stopTx();
    stopUpdate();
    stageProps.stage.publishActiveContext(null);
    revokeBlobUrls(ownedBlobUrls);
    ownedBlobUrls.clear();
    runtimeUrlToAssetUri.clear();
    editor.dispose();
  });

  const switchToRawSource = () => {
    const target = workspaceTarget();
    if (!target) return;
    void docSession.flushSave().then((ok) => {
      if (ok && alive) stageProps.stage.openRawFile?.(target);
    });
  };

  const activeBubbleMenu = (): JSX.Element | undefined =>
    renderNotesBubbleMenu({
      editor,
      slashItems: filteredSlashItems,
      slashQuery,
      slashIndex,
      onRunSlashItem: runSlashItem,
      wikiItems: filteredWikiItems,
      wikiQuery,
      wikiIndex,
      onRunWikiItem: runWikiItem,
      activeCaretLink,
      onOpenCaretLink: () => {
        const current = untracked(activeCaretLink);
        if (!current) return;
        if (current.kind === 'external') {
          openUrl(current.span.href);
          return;
        }
        if (current.kind === 'note-resolved') {
          activeCaretLink.set(null);
          openCollectionItem(current.item);
        }
      },
      onCreateCaretLink: () => {
        const current = untracked(activeCaretLink);
        if (!current || current.kind !== 'note-missing' || !current.canCreate) return;
        activeCaretLink.set(null);
        createNoteFromLinkTarget(
          current.span.target,
          current.span.label !== current.span.target ? current.span.label : undefined,
          current.span.kind,
        );
      },
      onSelectAmbiguousCandidate: (item) => {
        activeCaretLink.set(null);
        openCollectionItem(item);
      },
      selectionNonEmpty,
      selectionTick,
      linkEditing,
      linkDraft,
      onStartLinkEdit: () => {
        linkDraft.set('');
        linkEditing.set(true);
      },
      onLinkDraftChange: (value) => linkDraft.set(value),
      onSubmitLink: () => {
        const raw = linkDraft().trim();
        linkEditing.set(false);
        linkDraft.set('');
        if (!raw) {
          editor.run(command('unsetLink'));
        } else {
          const href =
            /^https?:\/\//i.test(raw) || raw.startsWith('note://') ? raw : `https://${raw}`;
          editor.run(command('setLink', { href }));
        }
      },
      askEditing,
      askDraft,
      onStartAsk: openInlineAsk,
      onAskDraftChange: (value) => askDraft.set(value),
      onCancelAsk: () => {
        pendingAskQuote = null;
        askEditing.set(false);
        askDraft.set('');
      },
      onSubmitAsk: submitInlineAsk,
      onQuoteSelection: quoteSelectionToAgent,
    });

  const tree: NotesDocListProps = {
    notes: store.notes,
    folders: store.folders,
    workspaceDocs,
    todayDate,
    isTodaySelected: () => stageMode() === 'doc' && activePersonalId() === todayNoteId(),
    isTasksSelected: () => stageMode() === 'tasks',
    openTaskCount: visibleOpenTaskCount,
    onOpenToday: () => void openTodayNote(),
    onOpenTasks: () => void openTasksView(),
    isPersonalSelected: (id) => stageMode() === 'doc' && activePersonalId() === id,
    isWorkspaceSelected: (label) => stageMode() === 'doc' && workspaceTarget()?.title === label,
    edit: treeEdit,
    collapsed: collapsedFolders,
    onCreateNew: (folder) => void createNewPersonalNote(tr('Untitled'), folder),
    onCreateFolder: store.createFolder,
    onDeleteFolder: async (path, recursive) => {
      await store.deleteFolder(path, recursive);
      if (!alive) return;
      updateCollapsedFolders(path);
      docSession.handlePersonalWatchDeleted(path, true);
    },
    onMoveFolder: handleMoveFolder,
    onMoveNote: handleMoveNote,
    onRenameNote: async (id, title) => {
      const target = renamedNoteId(id, title);
      if (!target) throw new Error(tr('Invalid file name.'));
      await handleMoveNote(id, target, title);
    },
    onDeleteNote: async (id) => {
      if (activePersonalId() === id) await docSession.deleteCurrentPersonal();
      else await store.deleteNote(id);
    },
    onOpenPersonal: (id) => {
      switcherOpen.set(false);
      void openPersonalNote(id);
    },
    onOpenWorkspace: (file) =>
      openCollectionItem({
        key: 'ws:' + file.label,
        scope: 'workspace',
        title: file.title,
        subtitle: file.label,
        links: file.links,
        workspacePath: file.path,
        workspaceLabel: file.label,
      }),
  };

  const totalLinksCount = () => currentOutgoingLinks().length + currentBacklinks().length;
  const theme = () => useResolvedTheme();
  const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
  const caption = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const body = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const pFg = () => theme().surfaces.panel.foregrounds;
  const gFg = () => theme().surfaces.group.foregrounds;
  const fFg = () => theme().surfaces.floating.foregrounds;
  const primaryPanelBtn = () =>
    resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'panel' });
  const primaryGroupBtn = () =>
    resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'group' });
  const selectedQuietBtn = (surface: 'panel' | 'group' | 'floating') =>
    resolveButtonRecipe(theme(), { emphasis: 'quiet', size: 'sm', surface, selected: true });
  const dangerFloatingBtn = () =>
    resolveButtonRecipe(theme(), {
      emphasis: 'primary',
      tone: 'danger',
      size: 'sm',
      surface: 'floating',
    });

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: theme().surfaces.panel.background }}>
      {/* Clean Minimal Header Bar */}
      <View
        style={{
          height: 36,
          paddingHorizontal: 10,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          flexShrink: 0,
        }}
      >
        <If
          when={stageProps.fullscreen()}
          else={
            <Popover
              open={switcherOpen()}
              closeOnEscape={!treeEdit()}
              closeOnPressOutside={!treeEdit()}
              onCancel={() => treeEdit.set(null)}
              onOpenChange={({ open }) => {
                switcherOpen.set(open);
                if (open) {
                  linksPopoverOpen.set(false);
                  exportMenuOpen.set(false);
                  sendMenuOpen.set(false);
                  statusMenuOpen.set(false);
                }
              }}
              placement="bottom"
              align="start"
              offset={6}
              margin={8}
              {...dropdownMotionConfig(theme(), 'bottom', 'start')}
              style={{ flexShrink: 1, minWidth: 0 }}
              popupStyle={{
                ...resolveFloatingSurfaceStyle(theme()),
                width: 280,
                maxHeight: 360,
                padding: 8,
              }}
              trigger={
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  selected={switcherOpen()}
                  accessibilityLabel={tr('Switch document')}
                  style={{
                    minHeight: 0,
                    height: 26,
                    paddingHorizontal: 6,
                    paddingVertical: 0,
                    borderRadius: r(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 4,
                    flexShrink: 1,
                    minWidth: 0,
                  }}
                >
                  <Icon
                    name={
                      stageMode() === 'tasks'
                        ? 'statusSuccess'
                        : docMode() === 'workspace'
                          ? 'markdown'
                          : 'note'
                    }
                    size={14}
                    color={
                      switcherOpen()
                        ? selectedQuietBtn('panel').iconColor
                        : stageMode() === 'tasks'
                          ? pFg().accentText
                          : pFg().secondary
                    }
                  />
                  <Text
                    style={[
                      {
                        ...caption(),
                        color: pFg().text,
                        fontWeight: FONT_WEIGHTS.medium,
                        flexShrink: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {stageMode() === 'tasks' ? tr('Tasks') : currentTitle()}
                  </Text>
                  <Icon name="down" size={12} color={pFg().muted} />
                </Button>
              }
            >
              <NotesDocList {...tree} />
            </Popover>
          }
        >
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            accessibilityLabel={tr('Toggle sidebar')}
            onPress={() => sidebarOpen.set(!sidebarOpen())}
            style={{
              minHeight: 0,
              height: 26,
              paddingHorizontal: 6,
              paddingVertical: 0,
              borderRadius: r(6),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'flex-start',
              gap: 4,
              flexShrink: 1,
              minWidth: 0,
            }}
          >
            <Icon
              name={
                stageMode() === 'tasks'
                  ? 'statusSuccess'
                  : docMode() === 'workspace'
                    ? 'markdown'
                    : 'note'
              }
              size={14}
              color={stageMode() === 'tasks' ? pFg().accentText : pFg().secondary}
            />
            <Text
              style={[
                {
                  ...caption(),
                  color: pFg().text,
                  fontWeight: FONT_WEIGHTS.medium,
                  flexShrink: 1,
                },
                { numberOfLines: 1 },
              ]}
            >
              {stageMode() === 'tasks' ? tr('Tasks') : currentTitle()}
            </Text>
          </Button>
        </If>

        <View style={{ flex: 1 }} />

        <If when={!(stageProps.fullscreen() && sidebarOpen())}>
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            selected={stageMode() === 'tasks'}
            accessibilityLabel={tr('Tasks')}
            tooltip={<Tooltip content={tr('Tasks')} />}
            onPress={() => {
              if (stageMode() === 'tasks') {
                modeSwitchSeq += 1;
                stageMode.set('doc');
              } else {
                void openTasksView();
              }
            }}
            style={{
              minHeight: 0,
              height: 24,
              minWidth: 24,
              paddingHorizontal: visibleOpenTaskCount() > 0 ? 6 : 4,
              paddingVertical: 0,
              borderRadius: r(6),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 4,
            }}
          >
            <Icon
              name="statusSuccess"
              size={13}
              color={
                stageMode() === 'tasks' ? selectedQuietBtn('panel').iconColor : pFg().secondary
              }
            />
            <If when={visibleOpenTaskCount() > 0}>
              <Text
                style={{
                  ...caption(),
                  fontSize: 10,
                  color:
                    stageMode() === 'tasks'
                      ? selectedQuietBtn('panel').foregroundColor
                      : pFg().muted,
                }}
              >
                {String(visibleOpenTaskCount())}
              </Text>
            </If>
          </Button>
        </If>

        {/* Docked Links/Backlinks Popover (when links exist) */}
        <If when={stageMode() === 'doc' && !stageProps.fullscreen() && totalLinksCount() > 0}>
          <Popover
            open={linksPopoverOpen()}
            onOpenChange={({ open }) => {
              linksPopoverOpen.set(open);
              if (open) {
                switcherOpen.set(false);
                exportMenuOpen.set(false);
                sendMenuOpen.set(false);
                statusMenuOpen.set(false);
              }
            }}
            placement="bottom"
            align="end"
            offset={6}
            margin={8}
            {...dropdownMotionConfig(theme(), 'bottom', 'end')}
            popupStyle={{
              ...resolveFloatingSurfaceStyle(theme()),
              width: 260,
              maxHeight: 320,
              padding: 8,
            }}
            trigger={
              <Button
                emphasis={linksPopoverOpen() ? 'quiet' : 'subtle'}
                surface="panel"
                size="sm"
                selected={linksPopoverOpen()}
                accessibilityLabel={tr('Linked pages & backlinks')}
                tooltip={<Tooltip content={tr('Linked pages & backlinks')} />}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 3,
                }}
              >
                <Icon
                  name="link"
                  size={11}
                  color={
                    linksPopoverOpen() ? selectedQuietBtn('panel').iconColor : pFg().accentText
                  }
                />
                <Text
                  style={{
                    ...caption(),
                    color: linksPopoverOpen()
                      ? selectedQuietBtn('panel').foregroundColor
                      : pFg().secondary,
                  }}
                >
                  {totalLinksCount()}
                </Text>
              </Button>
            }
          >
            <Scroll style={{ maxHeight: 300 }} contentStyle={{ gap: 10 }}>
              <If when={currentOutgoingLinks().length > 0}>
                <View style={{ gap: 2 }}>
                  <Text
                    style={{
                      ...caption(),
                      color: fFg().muted,
                      fontWeight: FONT_WEIGHTS.medium,
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                    }}
                  >
                    {tr('Linked Pages')}
                  </Text>
                  <Each of={currentOutgoingLinks()} key={(entry) => entry.key}>
                    {(entry) => (
                      <View style={{ gap: 2 }}>
                        <Button
                          emphasis="quiet"
                          surface="floating"
                          size="sm"
                          disabled={entry().status === 'missing' && entry().canCreate === false}
                          accessibilityLabel={
                            entry().status === 'missing'
                              ? entry().canCreate === false
                                ? tr('Page not found: {title}', { title: entry().displayTitle })
                                : tr('Create note')
                              : tr('Open linked page {title}', { title: entry().displayTitle })
                          }
                          onPress={() => openOutgoingLink(entry())}
                          style={{
                            minHeight: 28,
                            paddingHorizontal: 6,
                            paddingVertical: 3,
                            borderRadius: r(6),
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'flex-start',
                            gap: 6,
                          }}
                        >
                          <Icon
                            name={
                              entry().status === 'missing'
                                ? entry().canCreate === false
                                  ? 'info'
                                  : 'plus'
                                : entry().status === 'ambiguous'
                                  ? 'info'
                                  : 'right'
                            }
                            size={11}
                            color={
                              entry().status === 'missing'
                                ? fFg().muted
                                : entry().status === 'ambiguous'
                                  ? resolveSurfaceStatusForeground(theme(), 'floating', 'warning')
                                  : fFg().accentText
                            }
                          />
                          <View style={{ flex: 1, minWidth: 0 }}>
                            <Text
                              style={[
                                {
                                  ...caption(),
                                  color:
                                    entry().status === 'missing' ? fFg().secondary : fFg().text,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {entry().displayTitle}
                            </Text>
                            <If when={Boolean(entry().subtitle)}>
                              <Text
                                style={[
                                  { ...caption(), color: fFg().muted },
                                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                                ]}
                              >
                                {entry().subtitle}
                              </Text>
                            </If>
                          </View>
                        </Button>
                        <If
                          when={
                            entry().status === 'ambiguous' &&
                            expandedAmbiguousKey() === entry().key &&
                            (entry().candidates?.length ?? 0) > 0
                          }
                        >
                          <View style={{ paddingLeft: 18, gap: 2 }}>
                            <Each of={entry().candidates ?? []} key={(c) => c.key}>
                              {(candidate) => (
                                <Button
                                  emphasis="quiet"
                                  surface="floating"
                                  size="sm"
                                  accessibilityLabel={tr('Open linked page {title}', {
                                    title: candidate().title,
                                  })}
                                  onPress={() => {
                                    expandedAmbiguousKey.set(null);
                                    openCollectionItem(candidate());
                                  }}
                                  style={{
                                    minHeight: 24,
                                    paddingHorizontal: 6,
                                    paddingVertical: 2,
                                    borderRadius: r(6),
                                    flexDirection: 'row',
                                    alignItems: 'center',
                                    justifyContent: 'flex-start',
                                    gap: 6,
                                  }}
                                >
                                  <Icon name="note" size={10} color={fFg().accentText} />
                                  <Text
                                    style={[
                                      { ...caption(), color: fFg().secondary, flex: 1 },
                                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                                    ]}
                                  >
                                    {candidate().personalId ?? candidate().subtitle}
                                  </Text>
                                </Button>
                              )}
                            </Each>
                          </View>
                        </If>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
              <If when={currentBacklinks().length > 0}>
                <View style={{ gap: 2 }}>
                  <Text
                    style={{
                      ...caption(),
                      color: fFg().muted,
                      fontWeight: FONT_WEIGHTS.medium,
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                    }}
                  >
                    {tr('Backlinks')}
                  </Text>
                  <Each of={currentBacklinks()} key={(item) => item.key}>
                    {(item) => (
                      <Button
                        emphasis="quiet"
                        surface="floating"
                        size="sm"
                        accessibilityLabel={tr('Open backlink {title}', { title: item().title })}
                        onPress={() => {
                          linksPopoverOpen.set(false);
                          openCollectionItem(item());
                        }}
                        style={{
                          minHeight: 28,
                          paddingHorizontal: 6,
                          paddingVertical: 3,
                          borderRadius: r(6),
                          flexDirection: 'row',
                          alignItems: 'center',
                          justifyContent: 'flex-start',
                          gap: 6,
                        }}
                      >
                        <Icon name="back" size={11} color={fFg().muted} />
                        <View style={{ flex: 1, minWidth: 0 }}>
                          <Text
                            style={[
                              { ...caption(), color: fFg().text },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {item().title}
                          </Text>
                          <If when={Boolean(item().personalId ?? item().subtitle)}>
                            <Text
                              style={[
                                { ...caption(), color: fFg().muted },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {item().personalId ?? item().subtitle}
                            </Text>
                          </If>
                        </View>
                      </Button>
                    )}
                  </Each>
                </View>
              </If>
            </Scroll>
          </Popover>
        </If>

        <Button
          emphasis="quiet"
          surface="panel"
          size="sm"
          accessibilityLabel={tr('New note')}
          tooltip={<Tooltip content={tr('New note')} />}
          onPress={() => void createNewPersonalNote()}
          style={{
            minHeight: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            width: 26,
            height: 26,
            borderRadius: r(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="squarePen" size={14} color={pFg().secondary} />
        </Button>

        <If when={stageMode() === 'doc' && sessionState().doc !== null && !sourceMode()}>
          <If when={!(stageProps.fullscreen() && sidebarOpen())}>
            <Button
              emphasis="quiet"
              surface="panel"
              size="sm"
              selected={outlineOpen()}
              accessibilityLabel={tr('Outline')}
              tooltip={<Tooltip content={tr('Outline')} />}
              onPress={() => outlineOpen.set(!outlineOpen())}
              style={{
                minHeight: 0,
                paddingHorizontal: 0,
                paddingVertical: 0,
                width: 26,
                height: 26,
                borderRadius: r(6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon
                name="queue"
                size={14}
                color={outlineOpen() ? selectedQuietBtn('panel').iconColor : pFg().secondary}
              />
            </Button>
          </If>
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            selected={findOpen()}
            accessibilityLabel={tr('Find in note')}
            tooltip={<Tooltip content={tr('Find in note · ⌘F')} />}
            onPress={() => {
              if (findOpen()) closeFind();
              else findOpen.set(true);
            }}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 26,
              height: 26,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon
              name="search"
              size={14}
              color={findOpen() ? selectedQuietBtn('panel').iconColor : pFg().secondary}
            />
          </Button>
        </If>

        <If when={stageMode() === 'doc' && sessionState().doc !== null}>
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            selected={sourceMode()}
            accessibilityLabel={
              sourceMode() ? tr('Switch to rich editor') : tr('Edit Markdown source')
            }
            tooltip={
              <Tooltip
                content={sourceMode() ? tr('Rich editor · ⌘⇧M') : tr('Markdown source · ⌘⇧M')}
              />
            }
            onPress={toggleSourceMode}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 26,
              height: 26,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon
              name="code"
              size={14}
              color={sourceMode() ? selectedQuietBtn('panel').iconColor : pFg().secondary}
            />
          </Button>
        </If>

        <If when={stageMode() === 'doc' && sessionState().doc !== null}>
          <Popover
            open={exportMenuOpen()}
            onOpenChange={({ open }) => {
              exportMenuOpen.set(open);
              if (open) {
                switcherOpen.set(false);
                linksPopoverOpen.set(false);
                sendMenuOpen.set(false);
                statusMenuOpen.set(false);
              }
            }}
            placement="bottom"
            align="end"
            offset={6}
            margin={8}
            {...dropdownMotionConfig(theme(), 'bottom', 'end')}
            popupStyle={{
              ...resolveFloatingSurfaceStyle(theme()),
              width: 184,
              padding: 6,
              gap: 2,
            }}
            trigger={
              <Button
                emphasis="quiet"
                surface="panel"
                size="sm"
                selected={exportMenuOpen()}
                accessibilityLabel={tr('Export note')}
                tooltip={<Tooltip content={tr('Export HTML / PDF')} />}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 26,
                  height: 26,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="download" size={14} color={pFg().secondary} />
              </Button>
            }
          >
            <Button
              emphasis="quiet"
              surface="floating"
              size="sm"
              accessibilityLabel={tr('Export as HTML')}
              disabled={exporting()}
              onPress={() => void exportCurrentNote('html')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: r(6),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-start',
                gap: 8,
              }}
            >
              <Icon name="globe" size={13} color={fFg().secondary} />
              <Text style={{ ...caption(), color: fFg().text }}>{tr('Export as HTML')}</Text>
            </Button>
            <Button
              emphasis="quiet"
              surface="floating"
              size="sm"
              accessibilityLabel={tr('Export as PDF')}
              disabled={exporting()}
              onPress={() => void exportCurrentNote('pdf')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: r(6),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-start',
                gap: 8,
              }}
            >
              <Icon name="file" size={13} color={fFg().secondary} />
              <Text style={{ ...caption(), color: fFg().text }}>{tr('Export as PDF')}</Text>
            </Button>
          </Popover>
        </If>

        <If when={stageMode() === 'doc' && sessionState().doc !== null}>
          <Popover
            open={sendMenuOpen()}
            onOpenChange={({ open }) => {
              sendMenuOpen.set(open);
              if (open) {
                switcherOpen.set(false);
                linksPopoverOpen.set(false);
                exportMenuOpen.set(false);
                statusMenuOpen.set(false);
              }
            }}
            placement="bottom"
            align="end"
            offset={6}
            margin={8}
            {...dropdownMotionConfig(theme(), 'bottom', 'end')}
            popupStyle={{
              ...resolveFloatingSurfaceStyle(theme()),
              width: 210,
              padding: 6,
              gap: 2,
            }}
            trigger={
              <Button
                emphasis="quiet"
                surface="panel"
                size="sm"
                selected={sendMenuOpen()}
                accessibilityLabel={tr('Send to conversation')}
                tooltip={<Tooltip content={tr('Send to conversation')} />}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 26,
                  height: 26,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon
                  name="send"
                  size={14}
                  color={sendMenuOpen() ? selectedQuietBtn('panel').iconColor : pFg().accentText}
                />
              </Button>
            }
          >
            <Button
              emphasis="quiet"
              surface="floating"
              size="sm"
              accessibilityLabel={tr('Insert into conversation')}
              disabled={sendingToSession()}
              onPress={() => void sendCurrentNoteToSession('insert')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: r(6),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-start',
                gap: 8,
              }}
            >
              <Icon name="conversation" size={13} color={fFg().secondary} />
              <Text style={{ ...caption(), color: fFg().text }}>
                {tr('Insert into conversation')}
              </Text>
            </Button>
            <Button
              emphasis="quiet"
              surface="floating"
              size="sm"
              accessibilityLabel={tr('Start task from note')}
              disabled={sendingToSession()}
              onPress={() => void sendCurrentNoteToSession('send')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: r(6),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-start',
                gap: 8,
              }}
            >
              <Icon name="send" size={13} color={fFg().accentText} />
              <Text style={{ ...caption(), color: fFg().text }}>{tr('Start task from note')}</Text>
            </Button>
          </Popover>
        </If>

        <If when={stageMode() === 'doc'}>
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            accessibilityLabel={tr('Quote to Session')}
            tooltip={<Tooltip content={tr('Quote to Session · ⌘L')} />}
            onPress={quoteSelectionToAgent}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 26,
              height: 26,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="ask" size={14} color={pFg().accentText} />
          </Button>
        </If>

        <If when={stageMode() === 'doc' && docMode() === 'personal' && activePersonalId() !== null}>
          <Popover
            open={confirmDelete()}
            onOpenChange={({ open }) => confirmDelete.set(open)}
            placement="bottom"
            align="end"
            offset={6}
            margin={8}
            {...dropdownMotionConfig(theme(), 'bottom', 'end')}
            popupStyle={{
              ...resolveFloatingSurfaceStyle(theme()),
              padding: 10,
              gap: 8,
            }}
            trigger={
              <Button
                emphasis="quiet"
                surface="panel"
                size="sm"
                selected={confirmDelete()}
                accessibilityLabel={tr('Delete note')}
                tooltip={<Tooltip content={tr('Delete note')} />}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  height: 26,
                  width: 26,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon
                  name="trash"
                  size={14}
                  color={
                    confirmDelete()
                      ? resolveSurfaceStatusForeground(theme(), 'panel', 'danger')
                      : pFg().muted
                  }
                />
              </Button>
            }
          >
            <Text style={{ ...caption(), color: fFg().text, fontWeight: FONT_WEIGHTS.medium }}>
              {tr('Delete?')}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Button
                emphasis="subtle"
                surface="floating"
                size="sm"
                accessibilityLabel={tr('Cancel')}
                onPress={() => confirmDelete.set(false)}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: fFg().secondary }}>{tr('Cancel')}</Text>
              </Button>
              <Button
                emphasis="primary"
                tone="danger"
                surface="floating"
                size="sm"
                accessibilityLabel={tr('Confirm delete note')}
                onPress={() => {
                  confirmDelete.set(false);
                  void docSession.deleteCurrentPersonal();
                }}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: dangerFloatingBtn().foregroundColor,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('Delete')}
                </Text>
              </Button>
            </View>
          </Popover>
        </If>

        <If when={docMode() === 'workspace' && workspaceTarget() !== null}>
          <Button
            emphasis="quiet"
            surface="panel"
            size="sm"
            accessibilityLabel={tr('View raw Markdown source')}
            tooltip={<Tooltip content={tr('View raw Markdown source')} />}
            onPress={switchToRawSource}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 26,
              height: 26,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="code" size={14} color={pFg().secondary} />
          </Button>
        </If>
      </View>

      {/* Agent Hunk-by-Hunk Diff Review Bar */}
      <If when={incomingReview() === null && agentReviewHunks().length > 0}>
        <NotesReviewBar
          hunks={agentReviewHunks}
          activeIndex={agentReviewIndex}
          busy={reviewApplying}
          onSelectIndex={(idx) => agentReviewIndex.set(idx)}
          onAcceptHunk={acceptAgentHunk}
          onRejectHunk={(h) => void rejectAgentHunk(h)}
          onAcceptAll={clearAgentReview}
          onRejectAll={() => void rejectAllAgentReview()}
        />
      </If>

      {/* Incoming External / Agent Edit Review Bar (paired with inline editor decorations) */}
      <If when={incomingReview() !== null}>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 8,
            backgroundColor: theme().surfaces.group.background,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.accent,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Icon name="ask" size={14} color={gFg().accentText} />
          <Text style={{ ...caption(), color: gFg().text, flex: 1 }}>
            {(() => {
              const rev = incomingReview();
              if (!rev) return '';
              const d = rev.diff;
              if (d.addedLines === 0 && d.removedLines === 0) {
                return tr('Updated externally (frontmatter / formatting)');
              }
              return tr(
                'Updated externally (+{added} / -{removed} lines) · changed sections highlighted',
                { added: d.addedLines, removed: d.removedLines },
              );
            })()}
          </Text>
          <Button
            emphasis="primary"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Accept incoming edit')}
            onPress={() => docSession.resolveConflict(true)}
            style={{
              minHeight: 0,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: r(6),
              justifyContent: 'center',
            }}
          >
            <Text
              style={{
                ...caption(),
                color: primaryGroupBtn().foregroundColor,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Accept')}
            </Text>
          </Button>
          <Button
            emphasis="subtle"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Keep local edits')}
            onPress={() => docSession.resolveConflict(false)}
            style={{
              minHeight: 0,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: r(6),
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...caption(), color: gFg().text }}>{tr('Keep mine')}</Text>
          </Button>
        </View>
      </If>

      {/* Error Notice */}
      <If when={saveError() !== null}>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            backgroundColor: theme().surfaces.group.background,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.danger,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <Text
            style={{
              ...caption(),
              color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
              flex: 1,
            }}
          >
            {saveError()!}
          </Text>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Dismiss error')}
            onPress={() => docSession.setError(null)}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 22,
              height: 22,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="close" size={12} color={gFg().muted} />
          </Button>
        </View>
      </If>

      {/* Main Content Area */}
      <View style={{ flex: 1, minHeight: 0, flexDirection: 'row', position: 'relative' }}>
        {/* Fullscreen Collapsible Sidebar */}
        <If when={stageProps.fullscreen() && sidebarOpen()}>
          <NotesFullscreenSidebar
            {...tree}
            outline={() => (stageMode() === 'doc' && !sourceMode() ? outline() : [])}
            outgoingLinks={() => (stageMode() === 'doc' ? currentOutgoingLinks() : [])}
            backlinks={() => (stageMode() === 'doc' ? currentBacklinks() : [])}
            expandedAmbiguousKey={expandedAmbiguousKey}
            onJumpToHeading={jumpToHeading}
            onOpenOutgoingLink={openOutgoingLink}
            onSelectAmbiguousCandidate={(item) => {
              expandedAmbiguousKey.set(null);
              openCollectionItem(item);
            }}
            onOpenBacklink={openCollectionItem}
          />
        </If>

        <If when={stageMode() === 'tasks'}>
          <NotesTasksView
            store={store}
            todayDate={todayDate}
            canSendToSession={() => stageProps.sessionId !== null}
            onRequestRefresh={() => tasksSync.start(true)}
            onOpenNote={(id) => void openPersonalNote(id)}
            onOpenToday={() => void openTodayNote()}
            onSendCheckboxTaskToSession={(task) => void sendCheckboxTaskToSession(task)}
            onSendTaskNoteToSession={sendTaskNoteToSession}
          />
        </If>
        <View
          style={{
            flex: 1,
            flexDirection: 'column',
            minHeight: 0,
            minWidth: 0,
            display: stageMode() === 'doc' ? 'flex' : 'none',
          }}
        >
          <If when={pendingUriDisambiguation() !== null}>
            <View
              testID="notes-uri-disambiguation-banner"
              style={{
                paddingHorizontal: 14,
                paddingVertical: 10,
                gap: 8,
                backgroundColor: theme().surfaces.group.background,
                borderBottomWidth: theme().geometry.lineWidth,
                borderBottomColor: theme().colors.line,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Icon
                  name="info"
                  size={14}
                  color={resolveSurfaceStatusForeground(theme(), 'group', 'warning')}
                />
                <Text
                  style={[
                    {
                      ...caption(),
                      color: gFg().text,
                      fontWeight: FONT_WEIGHTS.medium,
                      flex: 1,
                    },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {tr('Multiple pages match {target}', {
                    target: pendingUriDisambiguation()?.target ?? '',
                  })}
                </Text>
                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Dismiss')}
                  onPress={() => pendingUriDisambiguation.set(null)}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 22,
                    height: 22,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="close" size={12} color={gFg().muted} />
                </Button>
              </View>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <Each of={pendingUriDisambiguation()?.candidates ?? []} key={(c) => c.key}>
                  {(candidate) => (
                    <Button
                      emphasis="quiet"
                      surface="group"
                      size="sm"
                      selected
                      accessibilityLabel={tr('Open linked page {title}', {
                        title: candidate().title,
                      })}
                      onPress={() => openCollectionItem(candidate())}
                      style={{
                        minHeight: 28,
                        paddingHorizontal: 10,
                        paddingVertical: 4,
                        borderRadius: r(6),
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: theme().colors.line,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 6,
                      }}
                    >
                      <Icon name="note" size={12} color={selectedQuietBtn('group').iconColor} />
                      <Text
                        style={{
                          ...caption(),
                          color: selectedQuietBtn('group').foregroundColor,
                          fontWeight: FONT_WEIGHTS.medium,
                        }}
                      >
                        {candidate().title}
                      </Text>
                      <Text style={{ ...caption(), color: gFg().muted }}>
                        {candidate().personalId ?? candidate().subtitle}
                      </Text>
                    </Button>
                  )}
                </Each>
              </View>
            </View>
          </If>
          <If when={sessionState().doc !== null}>
            <If
              when={docMode() === 'personal' || docMeta().hasAnyProp || propertiesExpanded()}
              else={
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    paddingHorizontal: 14,
                    paddingVertical: 4,
                    borderBottomWidth: theme().geometry.lineWidth,
                    borderBottomColor: theme().colors.lineSoft,
                  }}
                >
                  <Button
                    emphasis="quiet"
                    surface="panel"
                    size="sm"
                    accessibilityLabel={tr('Add document properties')}
                    onPress={() => propertiesExpanded.set(true)}
                    style={{
                      minHeight: 0,
                      height: 20,
                      paddingHorizontal: 6,
                      paddingVertical: 0,
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...caption(), color: pFg().muted }}>{tr('+ Properties')}</Text>
                  </Button>
                </View>
              }
            >
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 14,
                  paddingVertical: 6,
                  borderBottomWidth: theme().geometry.lineWidth,
                  borderBottomColor: theme().colors.lineSoft,
                }}
              >
                <Popover
                  open={statusMenuOpen()}
                  onOpenChange={({ open }) => {
                    statusMenuOpen.set(open);
                    if (open) {
                      switcherOpen.set(false);
                      linksPopoverOpen.set(false);
                      exportMenuOpen.set(false);
                      sendMenuOpen.set(false);
                    }
                  }}
                  placement="bottom"
                  align="start"
                  offset={4}
                  margin={8}
                  {...dropdownMotionConfig(theme(), 'bottom', 'start')}
                  popupStyle={{
                    ...resolveFloatingSurfaceStyle(theme()),
                    width: 168,
                    padding: 6,
                    gap: 2,
                  }}
                  trigger={
                    <Button
                      emphasis={statusMenuOpen() ? 'quiet' : 'subtle'}
                      surface="panel"
                      size="sm"
                      selected={statusMenuOpen()}
                      accessibilityLabel={tr('Change note status')}
                      disabled={statusSaving()}
                      style={{
                        minHeight: 0,
                        height: 22,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: r(PILL),
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: statusMenuOpen()
                          ? theme().colors.accent
                          : theme().colors.lineSoft,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'center',
                        gap: 4,
                      }}
                    >
                      <Text
                        style={{
                          ...caption(),
                          color: docMeta().hasExplicitStatus ? pFg().text : pFg().muted,
                        }}
                      >
                        {docMeta().status ? formatNoteStatusLabel(docMeta().status!) : tr('Status')}
                      </Text>
                      <Icon name="down" size={10} color={pFg().muted} />
                    </Button>
                  }
                >
                  <Each of={statusPickerOptions()} key={(s) => s}>
                    {(statusOption) => {
                      const active = () => docMeta().status === statusOption();
                      return (
                        <Button
                          emphasis="quiet"
                          surface="floating"
                          size="sm"
                          selected={active()}
                          accessibilityLabel={formatNoteStatusLabel(statusOption())}
                          onPress={() => void applyNoteStatus(statusOption())}
                          style={{
                            minHeight: 28,
                            paddingHorizontal: 8,
                            paddingVertical: 0,
                            borderRadius: r(6),
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 8,
                          }}
                        >
                          <Text
                            style={{
                              ...caption(),
                              color: active()
                                ? selectedQuietBtn('floating').foregroundColor
                                : fFg().text,
                              fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                            }}
                          >
                            {formatNoteStatusLabel(statusOption())}
                          </Text>
                          <If when={active()}>
                            <Icon
                              name="check"
                              size={12}
                              color={selectedQuietBtn('floating').iconColor}
                            />
                          </If>
                        </Button>
                      );
                    }}
                  </Each>
                  <If when={docMeta().hasExplicitStatus}>
                    <View
                      style={{
                        height: theme().geometry.lineWidth,
                        backgroundColor: theme().colors.lineSoft,
                        marginVertical: 2,
                      }}
                    />
                    <Button
                      emphasis="quiet"
                      surface="floating"
                      size="sm"
                      accessibilityLabel={tr('Clear status')}
                      onPress={() => void applyNoteStatus(null)}
                      style={{
                        minHeight: 26,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: r(6),
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 6,
                      }}
                    >
                      <Icon name="close" size={11} color={fFg().muted} />
                      <Text style={{ ...caption(), color: fFg().muted }}>{tr('Clear status')}</Text>
                    </Button>
                  </If>
                </Popover>
                <Button
                  emphasis="subtle"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={tr('Cycle note priority')}
                  onPress={() => {
                    const order = [null, 'low', 'medium', 'high'] as const;
                    const cur = docMeta().priority?.toLowerCase() ?? null;
                    const next =
                      order[(order.indexOf(cur as (typeof order)[number]) + 1) % order.length];
                    docSession.applyFrontmatterMarkdown(
                      updateFrontmatterPriority(docSession.serializeCurrentMarkdown(), next),
                    );
                  }}
                  style={{
                    minHeight: 0,
                    height: 22,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: r(PILL),
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{ ...caption(), color: docMeta().priority ? pFg().text : pFg().muted }}
                  >
                    {(() => {
                      const raw = docMeta().priority;
                      if (!raw) return tr('Priority');
                      const lower = raw.toLowerCase();
                      const localized =
                        lower === 'low'
                          ? tr('Low')
                          : lower === 'medium'
                            ? tr('Medium')
                            : lower === 'high'
                              ? tr('High')
                              : raw;
                      return tr('Priority: {priority}', { priority: localized });
                    })()}
                  </Text>
                </Button>
                <Each of={docMeta().tags} key={(tag) => tag}>
                  {(tag) => (
                    <View
                      style={{
                        height: 22,
                        paddingLeft: 8,
                        paddingRight: 4,
                        borderRadius: r(PILL),
                        backgroundColor: theme().surfaces.inline.background,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 3,
                      }}
                    >
                      <Text
                        style={{
                          ...caption(),
                          color: theme().surfaces.inline.foregrounds.secondary,
                        }}
                      >
                        #{tag()}
                      </Text>
                      <Button
                        emphasis="quiet"
                        surface="group"
                        size="sm"
                        accessibilityLabel={tr('Remove tag {tag}', { tag: tag() })}
                        onPress={() => {
                          const target = tag();
                          docSession.applyTags(docMeta().tags.filter((t) => t !== target));
                        }}
                        style={{
                          minHeight: 0,
                          paddingHorizontal: 0,
                          paddingVertical: 0,
                          width: 14,
                          height: 14,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon
                          name="close"
                          size={9}
                          color={theme().surfaces.inline.foregrounds.muted}
                        />
                      </Button>
                    </View>
                  )}
                </Each>
                <If
                  when={addingTag()}
                  else={
                    <Button
                      emphasis="quiet"
                      surface="panel"
                      size="sm"
                      accessibilityLabel={tr('Add tag')}
                      onPress={() => addingTag.set(true)}
                      style={{
                        minHeight: 0,
                        height: 22,
                        paddingHorizontal: 7,
                        paddingVertical: 0,
                        borderRadius: r(PILL),
                        justifyContent: 'center',
                      }}
                    >
                      <Text style={{ ...caption(), color: pFg().muted }}>{tr('+ Tag')}</Text>
                    </Button>
                  }
                >
                  <Input
                    value={tagDraft()}
                    onChange={({ value }) => tagDraft.set(value)}
                    onSubmit={() => {
                      const clean = tagDraft().trim().replace(/,/g, '');
                      tagDraft.set('');
                      addingTag.set(false);
                      if (!clean) return;
                      docSession.applyTags([...docMeta().tags, clean]);
                    }}
                    onBlur={() => {
                      const clean = tagDraft().trim().replace(/,/g, '');
                      tagDraft.set('');
                      addingTag.set(false);
                      if (!clean) return;
                      docSession.applyTags([...docMeta().tags, clean]);
                    }}
                    placeholder={tr('tag…')}
                    autoFocus
                    style={{
                      ...caption(),
                      width: 88,
                      height: 22,
                      color: pFg().text,
                    }}
                  />
                </If>
              </View>
            </If>
          </If>
          <If when={sessionState().doc === null && !loading()}>
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                justifyContent: 'center',
                gap: 10,
                padding: 24,
              }}
            >
              <Text style={{ ...body(), color: pFg().muted }}>{tr('No note open')}</Text>
              <Button
                emphasis="primary"
                surface="panel"
                size="sm"
                accessibilityLabel={tr('New note')}
                onPress={() => void createNewPersonalNote()}
                style={{
                  minHeight: 0,
                  height: 30,
                  paddingHorizontal: 12,
                  paddingVertical: 0,
                  borderRadius: r(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: primaryPanelBtn().foregroundColor,
                    fontWeight: FONT_WEIGHTS.semibold,
                  }}
                >
                  {tr('New note')}
                </Text>
              </Button>
            </View>
          </If>
          {/* Find in Note Bar */}
          <If when={findOpen() && !sourceMode() && sessionState().doc !== null}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                paddingHorizontal: 12,
                paddingVertical: 6,
                borderBottomWidth: theme().geometry.lineWidth,
                borderBottomColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
              }}
            >
              <Icon name="search" size={13} color={gFg().muted} />
              <Input
                value={findQuery()}
                onChange={({ value }) => runFind(value)}
                onSubmit={() => jumpToMatch(findIndex() + 1)}
                placeholder={tr('Find in note…')}
                autoFocus
                style={{
                  ...caption(),
                  flex: 1,
                  minWidth: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: r(6),
                  backgroundColor: theme().surfaces.panel.background,
                  color: pFg().text,
                }}
              />
              <Text
                style={{
                  ...caption(),
                  color: gFg().muted,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {findMatches().length > 0
                  ? `${findIndex() + 1} / ${findMatches().length}`
                  : findQuery().trim()
                    ? tr('0 matches')
                    : ''}
              </Text>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Previous match')}
                disabled={findMatches().length === 0}
                onPress={() => jumpToMatch(findIndex() - 1)}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 22,
                  height: 22,
                  borderRadius: r(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="up" size={12} color={gFg().secondary} />
              </Button>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Next match')}
                disabled={findMatches().length === 0}
                onPress={() => jumpToMatch(findIndex() + 1)}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 22,
                  height: 22,
                  borderRadius: r(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="down" size={12} color={gFg().secondary} />
              </Button>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Close find bar')}
                onPress={closeFind}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 22,
                  height: 22,
                  borderRadius: r(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="close" size={12} color={gFg().muted} />
              </Button>
            </View>
          </If>

          {/* Contextual Table Editing Toolbar */}
          <If when={inTable() && !sourceMode() && sessionState().doc !== null}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                flexWrap: 'wrap',
                gap: 4,
                paddingHorizontal: 12,
                paddingVertical: 5,
                borderBottomWidth: theme().geometry.lineWidth,
                borderBottomColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
              }}
            >
              <Icon name="mosaic" size={12} color={gFg().accentText} />
              <Text style={{ ...caption(), color: gFg().muted, marginRight: 4 }}>
                {tr('Table')}
              </Text>
              <Button
                emphasis="default"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Add row below')}
                onPress={() => editor.run(command('addRowAfter'))}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(5),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: gFg().text }}>{tr('+ Row')}</Text>
              </Button>
              <Button
                emphasis="default"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Delete row')}
                onPress={() => editor.run(command('deleteRow'))}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(5),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: gFg().secondary }}>{tr('- Row')}</Text>
              </Button>
              <Button
                emphasis="default"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Add column right')}
                onPress={() => editor.run(command('addColumnAfter'))}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(5),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: gFg().text }}>{tr('+ Col')}</Text>
              </Button>
              <Button
                emphasis="default"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Delete column')}
                onPress={() => editor.run(command('deleteColumn'))}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(5),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: gFg().secondary }}>{tr('- Col')}</Text>
              </Button>
              <Button
                emphasis="quiet"
                tone="danger"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Delete table')}
                onPress={() => editor.run(command('deleteTable'))}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(5),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                  }}
                >
                  {tr('Delete table')}
                </Text>
              </Button>
            </View>
          </If>

          {/* Raw Markdown Source Editor */}
          <If when={sourceMode() && sessionState().doc !== null}>
            <View style={{ flex: 1, minHeight: 0 }}>
              <Editor
                language="markdown"
                softWrap
                value={sessionState().doc?.rawDraft ?? sourceDraft()}
                onChange={({ value }) => {
                  sourceDraft.set(value);
                  docSession.setRawMarkdown(value);
                }}
                style={{
                  flex: 1,
                  minHeight: 0,
                  backgroundColor: theme().surfaces.panel.background,
                }}
              />
            </View>
          </If>

          <RichEditor
            ref={(node) => {
              editorView = node;
            }}
            onLayout={({ bounds }) => {
              // The editor has no size until its note is loaded, and cannot scroll before.
              if (returning && bounds.size.height > 0) void returnTo(returning);
            }}
            onScroll={({ offset }) => {
              if (alive && !returning) place?.keep(offset);
            }}
            editor={editor}
            placeholder={tr('Write something, type / for live blocks, or [[ to link a page…')}
            bubbleMenu={activeBubbleMenu()}
            bubbleMenuPlacement={slashQuery() !== null || wikiQuery() !== null ? 'bottom' : 'top'}
            onCompositionChange={({ composing: active }) => {
              docSession.setComposing(active);
            }}
            onFileDrop={(event) => {
              if (event.uris.length > 0) handleFileUris(event.uris);
              const droppedFiles = (
                event as {
                  files?: readonly {
                    file?: File | null;
                    name?: string;
                    type?: string;
                    status?: string;
                    mime?: string;
                    data?: Uint8Array | string;
                  }[];
                }
              ).files;
              if (droppedFiles && droppedFiles.length > 0) {
                const targetDoc = docSession.current;
                void (async () => {
                  const normalized: {
                    mime?: string;
                    data?: Uint8Array | string;
                    name?: string;
                  }[] = [];
                  for (const entry of droppedFiles) {
                    if (!docSession.isCurrent(targetDoc)) return;
                    if (entry.status === 'tooLarge') {
                      docSession.setError(
                        entry.name
                          ? tr('{name} is too large to drop directly.', { name: entry.name })
                          : tr('Dropped file is too large.'),
                      );
                      continue;
                    }
                    if (entry.file && typeof entry.file.arrayBuffer === 'function') {
                      try {
                        const buf = await entry.file.arrayBuffer();
                        normalized.push({
                          mime: entry.type || entry.file.type,
                          data: new Uint8Array(buf),
                          name: entry.name || entry.file.name,
                        });
                      } catch (reason) {
                        if (docSession.isCurrent(targetDoc)) {
                          docSession.setError(
                            reason instanceof Error
                              ? reason.message
                              : tr('Unable to read dropped file.'),
                          );
                        }
                      }
                    } else if (entry.mime && entry.data) {
                      normalized.push({
                        mime: entry.mime,
                        data: entry.data,
                        name: entry.name,
                      });
                    }
                  }
                  if (normalized.length > 0 && docSession.isCurrent(targetDoc)) {
                    await handlePastedFiles(normalized, targetDoc);
                  }
                })();
              }
            }}
            onPasteFiles={({ paste }) => {
              if (paste.uris.length > 0) handleFileUris(paste.uris);
              if (paste.files.length > 0) void handlePastedFiles(paste.files);
            }}
            classes={NOTES_EDITOR_CLASSES}
            styles={buildNotesEditorStyles(stageProps.fullscreen())}
            style={{
              display: sessionState().doc === null || sourceMode() ? 'none' : 'flex',
              flexDirection: 'column',
              flex: 1,
              minHeight: 0,
              backgroundColor: theme().surfaces.panel.background,
            }}
          />
          <If when={sessionState().doc !== null}>
            <View
              style={{
                height: 24,
                paddingHorizontal: 14,
                borderTopWidth: theme().geometry.lineWidth,
                borderTopColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <Text style={[{ ...caption(), color: gFg().muted }, { numberOfLines: 1 }]}>
                {docMode() === 'personal' && activePersonalId()?.includes('/')
                  ? activePersonalId()!.slice(0, activePersonalId()!.lastIndexOf('/'))
                  : docMode() === 'workspace'
                    ? (workspaceTarget()?.title ?? '')
                    : ''}
              </Text>
              <Text style={{ ...caption(), color: gFg().muted }}>
                {tr('{words} words · {chars} chars', {
                  words: docStats().words,
                  chars: docStats().chars,
                })}
              </Text>
            </View>
          </If>
        </View>

        <If
          when={
            stageMode() === 'doc' &&
            outlineOpen() &&
            !sourceMode() &&
            sessionState().doc !== null &&
            !(stageProps.fullscreen() && sidebarOpen())
          }
        >
          <NotesOutlinePanel
            outline={outline}
            activeHeadingPos={activeHeadingPos}
            onJumpToHeading={jumpToHeading}
            onClose={() => outlineOpen.set(false)}
          />
        </If>
      </View>
    </View>
  );
}
