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
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type ViewRef,
} from 'nsh';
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
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
  textTooltip,
} from '../../../../products/maka/workbench/app/ui';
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
import { renderNotesBubbleMenu } from './NotesBubbleMenu';
import { NotesOutlinePanel } from './NotesOutlinePanel';
import { NotesReviewBar } from './NotesReviewBar';
import {
  computeIncomingDiffHighlights,
  countDocumentStats,
  extractDocumentTitle,
  extractFrontmatterStatus,
  extractOutline,
  extractWikiLinks,
  findTextRangesInDoc,
  formatTimestamp,
  hydrateLiveBlocks,
  parseFrontmatterMeta,
  preprocessDisplayMathMarkdown,
  serializeDocToMarkdown,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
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
import { formatNoteStatusLabel, NotesDocList, NotesFullscreenSidebar } from './NotesSidebar';
import { NotesTasksView } from './NotesTasksView';
import {
  createNotesDocSession,
  type LoadedDoc,
  type NotesSessionSnapshot,
  type WorkspaceMarkdownFileTarget,
} from './noteSession.ts';
import {
  formatNoteUri,
  listWorkspaceMarkdownFiles,
  parseNoteUri,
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
    const personal: CollectionDocSummary[] = store.notes().map((note) => ({
      key: `note:${note.id}`,
      scope: 'personal',
      title: note.title,
      subtitle: tr('Personal note'),
      links: note.links,
      personalId: note.id,
    }));
    const ws: CollectionDocSummary[] = workspaceDocs().map((file) => ({
      key: `ws:${file.label}`,
      scope: 'workspace',
      title: file.title,
      subtitle: file.label,
      links: file.links,
      workspacePath: file.path,
      workspaceLabel: file.label,
    }));
    return [...ws, ...personal];
  });

  const currentOutgoingLinks = computed<readonly string[]>(() => {
    editorTick();
    return extractWikiLinks(diskText());
  });

  const currentBacklinks = computed<readonly CollectionDocSummary[]>(() => {
    const title = currentTitle().trim().toLowerCase();
    const wsLabel = workspaceTarget()?.title?.trim().toLowerCase();
    const wsStem = wsLabel
      ?.replace(/\.(md|markdown|mdx)$/i, '')
      .split('/')
      .at(-1);
    if (!title) return [];
    return collectionItems().filter((item) => {
      if (docMode() === 'personal' && item.personalId === activePersonalId()) return false;
      if (docMode() === 'workspace' && item.workspaceLabel === workspaceTarget()?.title) {
        return false;
      }
      return item.links.some((link) => {
        const l = link.toLowerCase();
        return l === title || (wsLabel && l === wsLabel) || (wsStem && l === wsStem);
      });
    });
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

  const filteredWikiItems = computed<
    readonly { title: string; subtitle: string; isNew?: boolean }[]
  >(() => {
    const raw = (wikiQuery() ?? '').trim();
    const q = raw.toLowerCase();
    const matches = collectionItems()
      .filter(
        (item) =>
          !q || item.title.toLowerCase().includes(q) || item.subtitle.toLowerCase().includes(q),
      )
      .slice(0, 8)
      .map((item) => ({ title: item.title, subtitle: item.subtitle }));
    if (raw && !matches.some((m) => m.title.toLowerCase() === q)) {
      return [...matches, { title: raw, subtitle: tr('Insert link'), isNew: true }];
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

  const runFind = (query: string, jumpToIndex?: number) => {
    findQuery.set(query);
    if (!query.trim()) {
      findMatches.set([]);
      findIndex.set(0);
      paintFindDecorations([], 0);
      return;
    }
    const matches = findTextRangesInDoc(editor.getJSON() as RichDocNode, query);
    findMatches.set(matches);
    if (matches.length === 0) {
      findIndex.set(0);
      paintFindDecorations([], 0);
      return;
    }
    const nextIdx =
      jumpToIndex !== undefined
        ? ((jumpToIndex % matches.length) + matches.length) % matches.length
        : Math.min(findIndex(), matches.length - 1);
    findIndex.set(nextIdx);
    paintFindDecorations(matches, nextIdx);
    const hit = matches[nextIdx]!;
    editor.run(command('setTextSelection', { position: hit }));
    editor.run(command('scrollIntoView'));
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
      createPersonal: async (title, content, folder) => {
        const created = await store.createNote(title, content, folder);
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
          outline.set([]);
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
  const createNewPersonalNote = async (title = tr('Untitled'), folder?: string) => {
    modeSwitchSeq += 1;
    switcherOpen.set(false);
    stageMode.set('doc');
    const ok = await docSession.createPersonal(title, folder);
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

  const handleCreateFolder = async (path: string) => {
    try {
      await store.createFolder(path);
    } catch (reason) {
      if (alive) {
        docSession.setError(
          reason instanceof Error ? reason.message : tr('Unable to create folder.'),
        );
      }
    }
  };

  const handleDeleteFolder = async (path: string) => {
    try {
      await store.deleteFolder(path);
    } catch (reason) {
      if (alive) {
        docSession.setError(
          reason instanceof Error ? reason.message : tr('Unable to delete folder.'),
        );
      }
    }
  };

  const handleMoveNote = async (id: string, targetFolder: string) => {
    const leaf = id.split('/').at(-1) ?? id;
    const cleanFolder = targetFolder.trim().replace(/^\/+|\/+$/g, '');
    const targetId = cleanFolder ? `${cleanFolder}/${leaf}` : leaf;
    if (targetId === id) return;
    try {
      const moved = await store.moveNote(id, targetId);
      if (alive) {
        docSession.handlePersonalWatchMoved(id, moved.id, moved.revision);
      }
    } catch (reason) {
      if (alive) {
        docSession.setError(reason instanceof Error ? reason.message : tr('Unable to save note.'));
      }
    }
  };

  const handleMoveFolder = async (fromPath: string, targetFolder: string) => {
    const cleanFrom = fromPath.trim().replace(/^\/+|\/+$/g, '');
    const cleanTarget = targetFolder.trim().replace(/^\/+|\/+$/g, '');
    if (!cleanFrom) return;
    const leaf = cleanFrom.split('/').at(-1) ?? cleanFrom;
    const dstPath = cleanTarget ? `${cleanTarget}/${leaf}` : leaf;
    if (dstPath === cleanFrom || dstPath.startsWith(`${cleanFrom}/`)) return;
    try {
      const out = await store.moveFolder(cleanFrom, dstPath);
      if (alive) {
        for (const moved of out.movedNotes) {
          docSession.handlePersonalWatchMoved(moved.fromId, moved.toId, moved.revision);
        }
      }
    } catch (reason) {
      if (alive) {
        docSession.setError(
          reason instanceof Error ? reason.message : tr('Unable to create folder.'),
        );
      }
    }
  };

  const openCollectionItem = (item: CollectionDocSummary) => {
    switcherOpen.set(false);
    linksPopoverOpen.set(false);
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

  const openOrCreateWikiLink = (targetName: string) => {
    const lower = targetName.trim().toLowerCase();
    const match = collectionItems().find(
      (item) =>
        item.title.toLowerCase() === lower ||
        (item.workspaceLabel?.toLowerCase().endsWith(`${lower}.md`) ?? false) ||
        item.workspaceLabel?.toLowerCase() === lower,
    );
    if (match) {
      openCollectionItem(match);
    } else {
      void createNewPersonalNote(targetName.trim());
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

  const runWikiItem = (item: { title: string; isNew?: boolean }) => {
    editor.run(replaceSuggestion(`[[${item.title}]] `, 'wikilink'));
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

  const syncSelectionState = () => {
    const { from, empty } = readSelectionBounds(editor.selection);
    selectionNonEmpty.set(!empty);
    selectionTick.set(untracked(selectionTick) + 1);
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
    if (suppressChange || docSession.loading || !docSession.current) return;
    const currentDoc = editor.getJSON() as RichDocNode;
    outline.set(extractOutline(currentDoc));
    docStats.set(countDocumentStats(currentDoc));
    editorTick.set(editorTick() + 1);
    if (untracked(findOpen) && untracked(findQuery).trim()) {
      const refreshed = findTextRangesInDoc(currentDoc, untracked(findQuery));
      findMatches.set(refreshed);
      const clamped =
        refreshed.length > 0 ? Math.min(untracked(findIndex), refreshed.length - 1) : 0;
      findIndex.set(clamped);
      paintFindDecorations(refreshed, clamped);
    }
    docSession.markEditorUpdated(JSON.stringify(currentDoc));
  });

  // Live sync Personal Notes edited by Agent tools (NotePatch) via Host watch stream
  const stopHostWatch = store.onWatch((event) => {
    if (event.kind === 'changed') {
      docSession.handlePersonalWatchChanged(event.id, event.revision);
    } else if (event.kind === 'moved') {
      docSession.handlePersonalWatchMoved(event.fromId, event.toId, event.revision);
    } else if (event.kind === 'folder_moved') {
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
        const id = parseNoteUri(decision.uri);
        void openPersonalNote(id || undefined);
      } else if (decision.kind === 'personal-id') {
        void openPersonalNote(decision.noteId);
      } else if (decision.kind === 'default-personal') {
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

  const totalLinksCount = () => currentOutgoingLinks().length + currentBacklinks().length;

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.panel }}>
      {/* Clean Minimal Header Bar */}
      <View
        style={{
          height: 36,
          paddingHorizontal: 10,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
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
              style={{ flexShrink: 1, minWidth: 0 }}
              popupStyle={{ ...floatingStyle(), width: 280, maxHeight: 360, padding: 8 }}
              trigger={
                <Button
                  accessibilityLabel={tr('Switch document')}
                  style={{
                    height: 26,
                    paddingHorizontal: 6,
                    borderRadius: radius(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    flexShrink: 1,
                    minWidth: 0,
                    backgroundColor: switcherOpen() ? stateLayer('selected') : 'transparent',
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
                    color={stageMode() === 'tasks' ? C.accentText : C.secondary}
                  />
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        color: C.text,
                        fontWeight: fontWeights.medium,
                        flexShrink: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {stageMode() === 'tasks' ? tr('Tasks') : currentTitle()}
                  </Text>
                  <Icon name="down" size={12} color={C.muted} />
                </Button>
              }
            >
              {(() => {
                const switcherScrollViewport = signal<ViewRef | null>(null);
                const switcherScrollTick = signal(0);
                return (
                  <Scroll
                    ref={(node) => switcherScrollViewport.set(node)}
                    onScroll={() => switcherScrollTick.set(switcherScrollTick() + 1)}
                    style={{ maxHeight: 340 }}
                  >
                    <NotesDocList
                      scrollViewport={switcherScrollViewport}
                      scrollTick={switcherScrollTick}
                      notes={store.notes}
                      folders={store.folders}
                      workspaceDocs={workspaceDocs}
                      todayDate={todayDate}
                      isTodaySelected={() =>
                        stageMode() === 'doc' &&
                        docMode() === 'personal' &&
                        activePersonalId() === todayNoteId()
                      }
                      isTasksSelected={() => stageMode() === 'tasks'}
                      openTaskCount={visibleOpenTaskCount}
                      onOpenToday={() => void openTodayNote()}
                      onOpenTasks={() => void openTasksView()}
                      isPersonalSelected={(id) =>
                        stageMode() === 'doc' &&
                        docMode() === 'personal' &&
                        activePersonalId() === id
                      }
                      isWorkspaceSelected={(label) =>
                        stageMode() === 'doc' &&
                        docMode() === 'workspace' &&
                        workspaceTarget()?.title === label
                      }
                      onCreateNew={(folder) => void createNewPersonalNote(tr('Untitled'), folder)}
                      onCreateFolder={handleCreateFolder}
                      onDeleteFolder={handleDeleteFolder}
                      onMoveNote={handleMoveNote}
                      onMoveFolder={handleMoveFolder}
                      onOpenPersonal={(id) => {
                        switcherOpen.set(false);
                        void openPersonalNote(id);
                      }}
                      onOpenWorkspace={(file) => {
                        switcherOpen.set(false);
                        openCollectionItem({
                          key: `ws:${file.label}`,
                          scope: 'workspace',
                          title: file.title,
                          subtitle: file.label,
                          links: file.links,
                          workspacePath: file.path,
                          workspaceLabel: file.label,
                        });
                      }}
                    />
                  </Scroll>
                );
              })()}
            </Popover>
          }
        >
          <Button
            accessibilityLabel={tr('Toggle sidebar')}
            onPress={() => sidebarOpen.set(!sidebarOpen())}
            style={{
              height: 26,
              paddingHorizontal: 6,
              borderRadius: radius(6),
              flexDirection: 'row',
              alignItems: 'center',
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
              color={stageMode() === 'tasks' ? C.accentText : C.secondary}
            />
            <Text
              style={[
                {
                  ...captionTextStyle,
                  color: C.text,
                  fontWeight: fontWeights.medium,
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
            accessibilityLabel={tr('Tasks')}
            tooltip={textTooltip(() => tr('Tasks'))}
            onPress={() => {
              if (stageMode() === 'tasks') {
                modeSwitchSeq += 1;
                stageMode.set('doc');
              } else {
                void openTasksView();
              }
            }}
            style={{
              height: 24,
              minWidth: 24,
              paddingHorizontal: visibleOpenTaskCount() > 0 ? 6 : 4,
              borderRadius: radius(6),
              backgroundColor: stageMode() === 'tasks' ? stateLayer('selected') : 'transparent',
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 4,
            }}
          >
            <Icon
              name="statusSuccess"
              size={13}
              color={stageMode() === 'tasks' ? C.accentText : C.secondary}
            />
            <If when={visibleOpenTaskCount() > 0}>
              <Text
                style={{
                  ...captionTextStyle,
                  fontSize: 10,
                  color: stageMode() === 'tasks' ? C.accentText : C.muted,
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
            popupStyle={{ ...floatingStyle(), width: 260, maxHeight: 320, padding: 8 }}
            trigger={
              <Button
                accessibilityLabel={tr('Linked pages & backlinks')}
                tooltip={textTooltip(() => tr('Linked pages & backlinks'))}
                style={{
                  height: 24,
                  paddingHorizontal: 7,
                  borderRadius: radius(6),
                  backgroundColor: linksPopoverOpen() ? stateLayer('selected') : C.card,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 3,
                }}
              >
                <Icon name="link" size={11} color={C.accentText} />
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{totalLinksCount()}</Text>
              </Button>
            }
          >
            <Scroll style={{ maxHeight: 300 }} contentStyle={{ gap: 10 }}>
              <If when={currentOutgoingLinks().length > 0}>
                <View style={{ gap: 2 }}>
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: C.muted,
                      fontWeight: fontWeights.medium,
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                    }}
                  >
                    {tr('Linked Pages')}
                  </Text>
                  <Each of={currentOutgoingLinks()} key={(t) => t}>
                    {(target) => (
                      <Button
                        accessibilityLabel={tr('Open linked page {title}', { title: target() })}
                        onPress={() => {
                          linksPopoverOpen.set(false);
                          openOrCreateWikiLink(target());
                        }}
                        style={{
                          minHeight: 28,
                          paddingHorizontal: 6,
                          borderRadius: radius(6),
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 6,
                        }}
                      >
                        <Icon name="right" size={11} color={C.accentText} />
                        <Text
                          style={[
                            { ...captionTextStyle, color: C.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {target()}
                        </Text>
                      </Button>
                    )}
                  </Each>
                </View>
              </If>
              <If when={currentBacklinks().length > 0}>
                <View style={{ gap: 2 }}>
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: C.muted,
                      fontWeight: fontWeights.medium,
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                    }}
                  >
                    {tr('Backlinks')}
                  </Text>
                  <Each of={currentBacklinks()} key={(item) => item.key}>
                    {(item) => (
                      <Button
                        accessibilityLabel={tr('Open backlink {title}', { title: item().title })}
                        onPress={() => {
                          linksPopoverOpen.set(false);
                          openCollectionItem(item());
                        }}
                        style={{
                          minHeight: 28,
                          paddingHorizontal: 6,
                          borderRadius: radius(6),
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 6,
                        }}
                      >
                        <Icon name="back" size={11} color={C.muted} />
                        <Text
                          style={[
                            { ...captionTextStyle, color: C.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {item().title}
                        </Text>
                      </Button>
                    )}
                  </Each>
                </View>
              </If>
            </Scroll>
          </Popover>
        </If>

        <Button
          accessibilityLabel={tr('New note')}
          tooltip={textTooltip(() => tr('New note'))}
          onPress={() => void createNewPersonalNote()}
          style={{
            width: 26,
            height: 26,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="squarePen" size={14} color={C.secondary} />
        </Button>

        <If when={stageMode() === 'doc' && sessionState().doc !== null && !sourceMode()}>
          <If when={!(stageProps.fullscreen() && sidebarOpen())}>
            <Button
              accessibilityLabel={tr('Outline')}
              tooltip={textTooltip(() => tr('Outline'))}
              onPress={() => outlineOpen.set(!outlineOpen())}
              style={{
                width: 26,
                height: 26,
                borderRadius: radius(6),
                backgroundColor: outlineOpen() ? stateLayer('selected') : 'transparent',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="queue" size={14} color={outlineOpen() ? C.accentText : C.secondary} />
            </Button>
          </If>
          <Button
            accessibilityLabel={tr('Find in note')}
            tooltip={textTooltip(() => tr('Find in note · ⌘F'))}
            onPress={() => {
              if (findOpen()) closeFind();
              else findOpen.set(true);
            }}
            style={{
              width: 26,
              height: 26,
              borderRadius: radius(6),
              backgroundColor: findOpen() ? stateLayer('selected') : 'transparent',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="search" size={14} color={findOpen() ? C.accentText : C.secondary} />
          </Button>
        </If>

        <If when={stageMode() === 'doc' && sessionState().doc !== null}>
          <Button
            accessibilityLabel={
              sourceMode() ? tr('Switch to rich editor') : tr('Edit Markdown source')
            }
            tooltip={textTooltip(() =>
              sourceMode() ? tr('Rich editor · ⌘⇧M') : tr('Markdown source · ⌘⇧M'),
            )}
            onPress={toggleSourceMode}
            style={{
              width: 26,
              height: 26,
              borderRadius: radius(6),
              backgroundColor: sourceMode() ? stateLayer('selected') : 'transparent',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="code" size={14} color={sourceMode() ? C.accentText : C.secondary} />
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
            popupStyle={{ ...floatingStyle(), width: 184, padding: 6, gap: 2 }}
            trigger={
              <Button
                accessibilityLabel={tr('Export note')}
                tooltip={textTooltip(() => tr('Export HTML / PDF'))}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  backgroundColor: exportMenuOpen() ? stateLayer('selected') : 'transparent',
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="download" size={14} color={C.secondary} />
              </Button>
            }
          >
            <Button
              accessibilityLabel={tr('Export as HTML')}
              disabled={exporting()}
              onPress={() => void exportCurrentNote('html')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                borderRadius: radius(6),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Icon name="globe" size={13} color={C.secondary} />
              <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Export as HTML')}</Text>
            </Button>
            <Button
              accessibilityLabel={tr('Export as PDF')}
              disabled={exporting()}
              onPress={() => void exportCurrentNote('pdf')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                borderRadius: radius(6),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Icon name="file" size={13} color={C.secondary} />
              <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Export as PDF')}</Text>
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
            popupStyle={{ ...floatingStyle(), width: 210, padding: 6, gap: 2 }}
            trigger={
              <Button
                accessibilityLabel={tr('Send to conversation')}
                tooltip={textTooltip(() => tr('Send to conversation'))}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  backgroundColor: sendMenuOpen() ? stateLayer('selected') : 'transparent',
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="send" size={14} color={C.accentText} />
              </Button>
            }
          >
            <Button
              accessibilityLabel={tr('Insert into conversation')}
              disabled={sendingToSession()}
              onPress={() => void sendCurrentNoteToSession('insert')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                borderRadius: radius(6),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Icon name="conversation" size={13} color={C.secondary} />
              <Text style={{ ...captionTextStyle, color: C.text }}>
                {tr('Insert into conversation')}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Start task from note')}
              disabled={sendingToSession()}
              onPress={() => void sendCurrentNoteToSession('send')}
              style={{
                minHeight: 30,
                paddingHorizontal: 10,
                borderRadius: radius(6),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Icon name="send" size={13} color={C.accentText} />
              <Text style={{ ...captionTextStyle, color: C.text }}>
                {tr('Start task from note')}
              </Text>
            </Button>
          </Popover>
        </If>

        <If when={stageMode() === 'doc'}>
          <Button
            accessibilityLabel={tr('Quote to Session')}
            tooltip={textTooltip(() => tr('Quote to Session · ⌘L'))}
            onPress={quoteSelectionToAgent}
            style={{
              width: 26,
              height: 26,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="ask" size={14} color={C.accentText} />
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
            popupStyle={{
              ...floatingStyle(),
              padding: 10,
              gap: 8,
            }}
            trigger={
              <Button
                accessibilityLabel={tr('Delete note')}
                tooltip={textTooltip(() => tr('Delete note'))}
                style={{
                  height: 26,
                  width: 26,
                  borderRadius: radius(6),
                  backgroundColor: confirmDelete() ? stateLayer('selected') : 'transparent',
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={14} color={confirmDelete() ? C.danger : C.muted} />
              </Button>
            }
          >
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Delete?')}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Button
                accessibilityLabel={tr('Cancel')}
                onPress={() => confirmDelete.set(false)}
                style={{
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: stateLayer('hover'),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Cancel')}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Confirm delete note')}
                onPress={() => {
                  confirmDelete.set(false);
                  void docSession.deleteCurrentPersonal();
                }}
                style={{
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: C.danger,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{ ...captionTextStyle, color: C.onAccent, fontWeight: fontWeights.medium }}
                >
                  {tr('Delete')}
                </Text>
              </Button>
            </View>
          </Popover>
        </If>

        <If when={docMode() === 'workspace' && workspaceTarget() !== null}>
          <Button
            accessibilityLabel={tr('View raw Markdown source')}
            tooltip={textTooltip(() => tr('View raw Markdown source'))}
            onPress={switchToRawSource}
            style={{
              width: 26,
              height: 26,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="code" size={14} color={C.secondary} />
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
            backgroundColor: C.card,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.accent,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Icon name="ask" size={14} color={C.accentText} />
          <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>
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
            accessibilityLabel={tr('Accept incoming edit')}
            onPress={() => docSession.resolveConflict(true)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.accent,
              justifyContent: 'center',
            }}
          >
            <Text
              style={{ ...captionTextStyle, color: C.onAccent, fontWeight: fontWeights.medium }}
            >
              {tr('Accept')}
            </Text>
          </Button>
          <Button
            accessibilityLabel={tr('Keep local edits')}
            onPress={() => docSession.resolveConflict(false)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.raised,
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Keep mine')}</Text>
          </Button>
        </View>
      </If>

      {/* Error Notice */}
      <If when={saveError() !== null}>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            backgroundColor: C.card,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.danger,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.danger, flex: 1 }}>{saveError()!}</Text>
          <Button
            accessibilityLabel={tr('Dismiss error')}
            onPress={() => docSession.setError(null)}
            style={{ width: 22, height: 22, alignItems: 'center', justifyContent: 'center' }}
          >
            <Icon name="close" size={12} color={C.muted} />
          </Button>
        </View>
      </If>

      {/* Main Content Area */}
      <View style={{ flex: 1, minHeight: 0, flexDirection: 'row', position: 'relative' }}>
        {/* Fullscreen Collapsible Sidebar */}
        <If when={stageProps.fullscreen() && sidebarOpen()}>
          <NotesFullscreenSidebar
            notes={store.notes}
            folders={store.folders}
            workspaceDocs={workspaceDocs}
            todayDate={todayDate}
            isTodaySelected={() =>
              stageMode() === 'doc' &&
              docMode() === 'personal' &&
              activePersonalId() === todayNoteId()
            }
            isTasksSelected={() => stageMode() === 'tasks'}
            openTaskCount={visibleOpenTaskCount}
            onOpenToday={() => void openTodayNote()}
            onOpenTasks={() => void openTasksView()}
            outline={() => (stageMode() === 'doc' && !sourceMode() ? outline() : [])}
            outgoingLinks={() => (stageMode() === 'doc' ? currentOutgoingLinks() : [])}
            backlinks={() => (stageMode() === 'doc' ? currentBacklinks() : [])}
            isPersonalSelected={(id) =>
              stageMode() === 'doc' && docMode() === 'personal' && activePersonalId() === id
            }
            isWorkspaceSelected={(label) =>
              stageMode() === 'doc' &&
              docMode() === 'workspace' &&
              workspaceTarget()?.title === label
            }
            onCreateNew={(folder) => void createNewPersonalNote(tr('Untitled'), folder)}
            onCreateFolder={handleCreateFolder}
            onDeleteFolder={handleDeleteFolder}
            onMoveNote={handleMoveNote}
            onMoveFolder={handleMoveFolder}
            onOpenPersonal={(id) => {
              switcherOpen.set(false);
              void openPersonalNote(id);
            }}
            onOpenWorkspace={(file) =>
              openCollectionItem({
                key: `ws:${file.label}`,
                scope: 'workspace',
                title: file.title,
                subtitle: file.label,
                links: file.links,
                workspacePath: file.path,
                workspaceLabel: file.label,
              })
            }
            onJumpToHeading={jumpToHeading}
            onOpenWikiLink={openOrCreateWikiLink}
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
                    borderBottomWidth: lineWidth(),
                    borderBottomColor: C.lineSoft,
                  }}
                >
                  <Button
                    accessibilityLabel={tr('Add document properties')}
                    onPress={() => propertiesExpanded.set(true)}
                    style={{ height: 20, paddingHorizontal: 6, justifyContent: 'center' }}
                  >
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {tr('+ Properties')}
                    </Text>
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
                  borderBottomWidth: lineWidth(),
                  borderBottomColor: C.lineSoft,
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
                  popupStyle={{ ...floatingStyle(), width: 168, padding: 6, gap: 2 }}
                  trigger={
                    <Button
                      accessibilityLabel={tr('Change note status')}
                      disabled={statusSaving()}
                      style={{
                        height: 22,
                        paddingHorizontal: 8,
                        borderRadius: radius(999),
                        backgroundColor: statusMenuOpen() ? stateLayer('selected') : C.card,
                        borderWidth: lineWidth(),
                        borderColor: statusMenuOpen() ? C.accent : C.lineSoft,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                      }}
                    >
                      <Text
                        style={{
                          ...captionTextStyle,
                          color: docMeta().hasExplicitStatus ? C.text : C.muted,
                        }}
                      >
                        {docMeta().status ? formatNoteStatusLabel(docMeta().status!) : tr('Status')}
                      </Text>
                      <Icon name="down" size={10} color={C.muted} />
                    </Button>
                  }
                >
                  <Each of={statusPickerOptions()} key={(s) => s}>
                    {(statusOption) => {
                      const active = () => docMeta().status === statusOption();
                      return (
                        <Button
                          accessibilityLabel={formatNoteStatusLabel(statusOption())}
                          onPress={() => void applyNoteStatus(statusOption())}
                          style={{
                            minHeight: 28,
                            paddingHorizontal: 8,
                            borderRadius: radius(6),
                            backgroundColor: active() ? stateLayer('selected') : 'transparent',
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 8,
                          }}
                        >
                          <Text
                            style={{
                              ...captionTextStyle,
                              color: active() ? C.accentText : C.text,
                              fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                            }}
                          >
                            {formatNoteStatusLabel(statusOption())}
                          </Text>
                          <If when={active()}>
                            <Icon name="check" size={12} color={C.accentText} />
                          </If>
                        </Button>
                      );
                    }}
                  </Each>
                  <If when={docMeta().hasExplicitStatus}>
                    <View
                      style={{
                        height: lineWidth(),
                        backgroundColor: C.lineSoft,
                        marginVertical: 2,
                      }}
                    />
                    <Button
                      accessibilityLabel={tr('Clear status')}
                      onPress={() => void applyNoteStatus(null)}
                      style={{
                        minHeight: 26,
                        paddingHorizontal: 8,
                        borderRadius: radius(6),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                      }}
                    >
                      <Icon name="close" size={11} color={C.muted} />
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {tr('Clear status')}
                      </Text>
                    </Button>
                  </If>
                </Popover>
                <Button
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
                    height: 22,
                    paddingHorizontal: 8,
                    borderRadius: radius(999),
                    backgroundColor: C.card,
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{ ...captionTextStyle, color: docMeta().priority ? C.text : C.muted }}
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
                        borderRadius: radius(999),
                        backgroundColor: C.raised,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 3,
                      }}
                    >
                      <Text style={{ ...captionTextStyle, color: C.secondary }}>#{tag()}</Text>
                      <Button
                        accessibilityLabel={tr('Remove tag {tag}', { tag: tag() })}
                        onPress={() => {
                          const target = tag();
                          docSession.applyFrontmatterMarkdown(
                            updateFrontmatterTags(
                              docSession.serializeCurrentMarkdown(),
                              docMeta().tags.filter((t) => t !== target),
                            ),
                          );
                        }}
                        style={{
                          width: 14,
                          height: 14,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="close" size={9} color={C.muted} />
                      </Button>
                    </View>
                  )}
                </Each>
                <If
                  when={addingTag()}
                  else={
                    <Button
                      accessibilityLabel={tr('Add tag')}
                      onPress={() => addingTag.set(true)}
                      style={{
                        height: 22,
                        paddingHorizontal: 7,
                        borderRadius: radius(999),
                        justifyContent: 'center',
                      }}
                    >
                      <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('+ Tag')}</Text>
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
                      docSession.applyFrontmatterMarkdown(
                        updateFrontmatterTags(docSession.serializeCurrentMarkdown(), [
                          ...docMeta().tags,
                          clean,
                        ]),
                      );
                    }}
                    onBlur={() => {
                      const clean = tagDraft().trim().replace(/,/g, '');
                      tagDraft.set('');
                      addingTag.set(false);
                      if (!clean) return;
                      docSession.applyFrontmatterMarkdown(
                        updateFrontmatterTags(docSession.serializeCurrentMarkdown(), [
                          ...docMeta().tags,
                          clean,
                        ]),
                      );
                    }}
                    placeholder={tr('tag…')}
                    autoFocus
                    style={{
                      ...captionTextStyle,
                      width: 88,
                      height: 22,
                      color: C.text,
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
              <Text style={{ ...bodyTextStyle, color: C.muted }}>{tr('No note open')}</Text>
              <Button
                accessibilityLabel={tr('New note')}
                onPress={() => void createNewPersonalNote()}
                style={{
                  height: 30,
                  paddingHorizontal: 12,
                  borderRadius: radius(8),
                  backgroundColor: C.accent,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.onAccent,
                    fontWeight: fontWeights.semibold,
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
                borderBottomWidth: lineWidth(),
                borderBottomColor: C.lineSoft,
                backgroundColor: C.chrome,
              }}
            >
              <Icon name="search" size={13} color={C.muted} />
              <Input
                value={findQuery()}
                onChange={({ value }) => runFind(value, 0)}
                onSubmit={() => runFind(findQuery(), findIndex() + 1)}
                placeholder={tr('Find in note…')}
                autoFocus
                style={{
                  ...captionTextStyle,
                  flex: 1,
                  minWidth: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: C.card,
                  color: C.text,
                }}
              />
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {findMatches().length > 0
                  ? `${findIndex() + 1} / ${findMatches().length}`
                  : findQuery().trim()
                    ? tr('0 matches')
                    : ''}
              </Text>
              <Button
                accessibilityLabel={tr('Previous match')}
                disabled={findMatches().length === 0}
                onPress={() => runFind(findQuery(), findIndex() - 1)}
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: radius(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="up" size={12} color={C.secondary} />
              </Button>
              <Button
                accessibilityLabel={tr('Next match')}
                disabled={findMatches().length === 0}
                onPress={() => runFind(findQuery(), findIndex() + 1)}
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: radius(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="down" size={12} color={C.secondary} />
              </Button>
              <Button
                accessibilityLabel={tr('Close find bar')}
                onPress={closeFind}
                style={{
                  width: 22,
                  height: 22,
                  borderRadius: radius(5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="close" size={12} color={C.muted} />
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
                borderBottomWidth: lineWidth(),
                borderBottomColor: C.lineSoft,
                backgroundColor: C.chrome,
              }}
            >
              <Icon name="mosaic" size={12} color={C.accentText} />
              <Text style={{ ...captionTextStyle, color: C.muted, marginRight: 4 }}>
                {tr('Table')}
              </Text>
              <Button
                accessibilityLabel={tr('Add row below')}
                onPress={() => editor.run(command('addRowAfter'))}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: radius(5),
                  backgroundColor: C.card,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('+ Row')}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Delete row')}
                onPress={() => editor.run(command('deleteRow'))}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: radius(5),
                  backgroundColor: C.card,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('- Row')}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Add column right')}
                onPress={() => editor.run(command('addColumnAfter'))}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: radius(5),
                  backgroundColor: C.card,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('+ Col')}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Delete column')}
                onPress={() => editor.run(command('deleteColumn'))}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: radius(5),
                  backgroundColor: C.card,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('- Col')}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Delete table')}
                onPress={() => editor.run(command('deleteTable'))}
                style={{
                  height: 22,
                  paddingHorizontal: 7,
                  borderRadius: radius(5),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.danger }}>{tr('Delete table')}</Text>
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
                  backgroundColor: C.panel,
                }}
              />
            </View>
          </If>

          <RichEditor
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
              backgroundColor: C.panel,
            }}
          />
          <If when={sessionState().doc !== null}>
            <View
              style={{
                height: 24,
                paddingHorizontal: 14,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
                backgroundColor: C.chrome,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                {docMode() === 'personal' && activePersonalId()?.includes('/')
                  ? activePersonalId()!.slice(0, activePersonalId()!.lastIndexOf('/'))
                  : docMode() === 'workspace'
                    ? (workspaceTarget()?.title ?? '')
                    : ''}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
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
