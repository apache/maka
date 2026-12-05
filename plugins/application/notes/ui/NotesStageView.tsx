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
} from 'nsh';
import {
  command,
  createRichEditor,
  Input,
  insertContent,
  replaceSuggestion,
  RichEditor,
  setSuggestionOpen,
  toggleMark,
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
import {
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  fontSizes,
  fontWeights,
  lineWidth,
  radius,
  sheetStyle,
  stateLayer,
  textTooltip,
} from '../../../../products/maka/workbench/app/ui';
import { buildNotesEditorConfig, SLASH_ITEMS, type SlashItem } from './editorExtensions';
import {
  extractDocumentTitle,
  extractOutline,
  extractWikiLinks,
  formatTimestamp,
  hydrateLiveBlocks,
  parseFrontmatterMeta,
  serializeDocToMarkdown,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
  type DiffSummary,
  type NoteStatus,
  type OutlineHeading,
  type RichDocNode,
} from './markdownCodec';
import { NotesBoardView, NotesTableView } from './NotesCollectionViews';
import { NotesDocList, NotesFullscreenSidebar } from './NotesSidebar';
import {
  createNotesDocSession,
  type NotesSessionSnapshot,
  type WorkspaceMarkdownFileTarget,
} from './noteSession.ts';
import {
  invalidateWorkspaceMarkdownCache,
  listWorkspaceMarkdownFiles,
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

type ViewMode = 'doc' | 'table' | 'board';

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

  const viewMode = signal<ViewMode>('doc');
  const switcherOpen = signal(false);
  const linksPopoverOpen = signal(false);
  const sidebarOpen = signal(true);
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
    const hasExplicitStatus = Boolean(fm && /^status:\s*\S/im.test(fm));
    const hasAnyProp = hasExplicitStatus || Boolean(parsed.priority) || parsed.tags.length > 0;
    return { ...parsed, hasExplicitStatus, hasAnyProp };
  });

  // Maps runtime display/playback URLs (data:image/..., blob:..., or local file://...)
  // back to canonical note-asset://<sha256>.<ext> URIs on save and quote.
  const runtimeUrlToAssetUri = new Map<string, string>();
  const ownedBlobUrls = new Set<string>();

  let alive = true;
  let suppressChange = false;
  let lastSlashKeyCount = -1;
  let lastWikiKeyCount = -1;

  const quoteToSession = (
    quote: QuoteRef,
    mode: 'insert' | 'send' = 'insert',
    files?: readonly { readonly name: string; readonly mime: string; readonly data: Uint8Array }[],
  ) => {
    stageProps.stage.prompt({ quotes: [quote], ...(files?.length ? { files } : {}), mode });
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
    return note?.title || extractDocumentTitle(diskText(), 'Untitled');
  });

  const collectionItems = computed<readonly CollectionDocSummary[]>(() => {
    const personal: CollectionDocSummary[] = store.notes().map((note) => ({
      key: `note:${note.id}`,
      scope: 'personal',
      title: note.title,
      subtitle: 'Personal note',
      meta: {
        title: note.title,
        status: note.status,
        tags: note.tags,
        priority: note.priority,
      },
      links: note.links,
      personalId: note.id,
    }));
    const ws: CollectionDocSummary[] = workspaceDocs().map((file) => ({
      key: `ws:${file.label}`,
      scope: 'workspace',
      title: file.title,
      subtitle: file.label,
      meta: file.meta,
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
        item.label.toLowerCase().includes(q) ||
        item.keywords.includes(q) ||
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
      return [...matches, { title: raw, subtitle: 'Create new note', isNew: true }];
    }
    return matches;
  });

  const editorConfig = buildNotesEditorConfig({
    video: {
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
      insertFrameImage: async ({ time, dataBase64 }, insertAfterPos) => {
        const targetDoc = docSession.current;
        const ts = formatTimestamp(time);
        const safeTs = ts.replace(/:/g, '-');
        const filename = `video-frame-${safeTs}.png`;
        try {
          const stored = await store.storeAsset('image/png', dataBase64, filename);
          if (!docSession.isCurrent(targetDoc)) return;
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
      sessionId,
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
  });

  const editor = createRichEditor({
    extensions: editorConfig.extensions,
    plugins: editorConfig.plugins,
    content: '',
    format: 'markdown',
  });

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

  const resolveWebVideoBlobUrl = async (assetUri: string): Promise<string | null> => {
    if (
      platform.os !== 'web' ||
      typeof URL === 'undefined' ||
      typeof URL.createObjectURL !== 'function' ||
      typeof Blob === 'undefined' ||
      typeof atob !== 'function'
    ) {
      return null;
    }
    const id = assetUri.slice('note-asset://'.length);
    try {
      const meta = await host.query('notes', 'resolveAsset', { id });
      const info = meta?.asset;
      if (!info || info.byteLength > 20 * 1024 * 1024) return null;
      const res = await host.query('notes', 'readAsset', { id });
      const asset = res?.asset;
      if (!asset?.dataBase64) return null;
      const binary = atob(asset.dataBase64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
      return URL.createObjectURL(new Blob([bytes], { type: asset.mimeType }));
    } catch {
      return null;
    }
  };

  /**
   * Resolve note-asset://<id> links for runtime display without mutating persisted Markdown:
   * - On local desktop, videos resolve to local streaming file:// URLs (zero base64 in JS RAM).
   * - On Web, videos <= 20 MiB resolve to doc-owned Blob URLs (revoked on doc switch / cleanup).
   * - On remote desktop, Host-local file:// paths are not reachable so video stays unresolved.
   * - Images resolve to data: URIs for cross-platform <Image> rendering.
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
        const resolved = isVideo
          ? host.localFolderPicker
            ? await store.resolveAssetPlaybackUrl(assetUri)
            : await resolveWebVideoBlobUrl(assetUri)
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
    stageProps.stage.setTabMeta({
      title,
      icon: docMode() === 'workspace' ? 'markdown' : 'note',
      dirty: dirty(),
    });
    const sel = editor.selection;
    const from = typeof sel?.from === 'number' ? sel.from : 0;
    const to = typeof sel?.to === 'number' ? sel.to : 0;
    const selectionText =
      from !== to ? editor.textBetween(from, to, '\n').trim().slice(0, 320) : '';
    const uri =
      docMode() === 'workspace'
        ? workspaceTarget()
          ? `file://${workspaceTarget()!.title}`
          : undefined
        : activePersonalId()
          ? `note://${activePersonalId()!}`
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
      createPersonal: async (title, content) => {
        const created = await store.createNote(title, content);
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
          return { kind: 'unsupported', label: view.kind };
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
          invalidateWorkspaceMarkdownCache(target.sessionId);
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
          editor.setContent(hydratedAssets.markdown, 'markdown');
          const parsed = editor.getJSON() as RichDocNode;
          const hydrated = hydrateLiveBlocks(parsed);
          if (JSON.stringify(hydrated) !== JSON.stringify(parsed)) {
            editor.setContent(hydrated, 'json');
          }
          const settledDoc = editor.getJSON() as RichDocNode;
          settledJson = JSON.stringify(settledDoc);
          confirmDelete.set(false);
          propertiesExpanded.set(false);
          outline.set(extractOutline(settledDoc));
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
    },
    onChange: (snapshot) => {
      sessionState.set({ ...snapshot });
      publishMetaAndContext();
    },
  });

  const loadWorkspaceFile = async (target: WorkspaceMarkdownFileTarget) => {
    const ok = await docSession.openWorkspace(target);
    if (ok && alive) viewMode.set('doc');
    return ok;
  };
  const openPersonalNote = async (id?: string) => {
    const ok = await docSession.openPersonal(id);
    if (ok && alive) viewMode.set('doc');
    return ok;
  };
  const createNewPersonalNote = async (title = 'Untitled') => {
    switcherOpen.set(false);
    const ok = await docSession.createPersonal(title);
    if (ok && alive) {
      viewMode.set('doc');
      editor.focus();
    }
  };

  const openCollectionItem = (item: CollectionDocSummary) => {
    switcherOpen.set(false);
    linksPopoverOpen.set(false);
    if (item.scope === 'personal' && item.personalId) {
      void openPersonalNote(item.personalId);
    } else if (item.scope === 'workspace' && item.workspacePath && sessionId) {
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

  const changeCollectionStatus = async (item: CollectionDocSummary, status: NoteStatus) => {
    if (item.scope === 'personal' && item.personalId) {
      await store.setNoteStatus(item.personalId, status);
      return;
    }
    if (item.scope === 'workspace' && item.workspacePath && sessionId) {
      try {
        const sub = await host.readFile({ sessionId, path: item.workspacePath });
        try {
          const view = await sub.readFile();
          if (view.kind !== 'text') return;
          const next = updateFrontmatterStatus(view.rows.originalText(), status);
          await host.saveFile(
            { sessionId, path: item.workspacePath, expectedVersion: view.version },
            next,
          );
          invalidateWorkspaceMarkdownCache(sessionId);
          const refreshed = await listWorkspaceMarkdownFiles(host, sessionId, '', { force: true });
          if (alive) workspaceDocs.set(refreshed);
        } finally {
          await sub.close().catch(() => undefined);
        }
      } catch {
        // Ignore transient status update error.
      }
    }
  };

  const jumpToHeading = (heading: OutlineHeading) => {
    viewMode.set('doc');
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
          uri.startsWith('file://') || uri.startsWith('/') || /^[a-zA-Z]:[\\/]/.test(uri);
        if (VIDEO_ASSET_EXT_RE.test(uri)) {
          let src = uri;
          if (isLocal) {
            if (!host.localFolderPicker) {
              docSession.setError(
                'Local file drops are only supported when connected to a local Host.',
              );
              continue;
            }
            try {
              const imported = await store.importAsset(uri);
              if (!docSession.isCurrent(targetDoc)) return;
              const playable = imported.playbackUrl ?? uri;
              runtimeUrlToAssetUri.set(playable, imported.uri);
              src = playable;
            } catch (reason) {
              if (docSession.isCurrent(targetDoc)) {
                docSession.setError(
                  reason instanceof Error
                    ? reason.message
                    : 'Unable to import dropped video asset.',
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
            if (!host.localFolderPicker) {
              docSession.setError(
                'Local file drops are only supported when connected to a local Host.',
              );
              continue;
            }
            try {
              const imported = await store.importAsset(uri);
              const displayUri = await store.resolveAssetDataUri(imported.uri);
              if (!docSession.isCurrent(targetDoc)) return;
              if (displayUri) {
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
                    : 'Unable to import dropped image asset.',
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

  const bytesToBase64 = (bytes: Uint8Array): string => {
    let binary = '';
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
    }
    return btoa(binary);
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
          const dataBase64 = typeof file.data === 'string' ? file.data : bytesToBase64(file.data);
          // Persist content-addressed binary to Host managed assets — never dump base64 into .md!
          const stored = await store.storeAsset(file.mime, dataBase64, file.name);
          if (!docSession.isCurrent(targetDoc)) return;
          const displayUri = `data:${stored.mimeType};base64,${dataBase64}`;
          runtimeUrlToAssetUri.set(displayUri, stored.uri);
          editor.run(command('setImage', { src: displayUri, alt: file.name ?? 'image' }));
        } catch (reason) {
          if (docSession.isCurrent(targetDoc)) {
            docSession.setError(
              reason instanceof Error ? reason.message : 'Unable to store pasted image asset.',
            );
          }
        }
      } else if (file.mime.startsWith('video/')) {
        try {
          const dataBase64 = typeof file.data === 'string' ? file.data : bytesToBase64(file.data);
          const stored = await store.storeAsset(file.mime, dataBase64, file.name);
          if (!docSession.isCurrent(targetDoc)) return;
          let playable = host.localFolderPicker ? (stored.playbackUrl ?? stored.uri) : stored.uri;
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
          }
          if (playable !== stored.uri) runtimeUrlToAssetUri.set(playable, stored.uri);
          editor.run(
            insertContent({
              type: 'makaVideo',
              attrs: {
                src: playable,
                title: file.name ?? 'Video',
                poster: '',
                markersJson: '[]',
              },
            }),
          );
        } catch (reason) {
          if (docSession.isCurrent(targetDoc)) {
            docSession.setError(
              reason instanceof Error ? reason.message : 'Unable to store dropped video asset.',
            );
          }
        }
      }
    }
  };

  const quoteSelectionToAgent = () => {
    const sel = editor.selection;
    const from = typeof sel?.from === 'number' ? sel.from : 0;
    const to = typeof sel?.to === 'number' ? sel.to : 0;
    const selectedText = from !== to ? editor.textBetween(from, to, '\n').trim() : '';
    const title = currentTitle();
    const fallbackText = editor.getText().trim().slice(0, 600);
    const body = selectedText || fallbackText;
    if (!body) return;
    quoteToSession({
      label: docMode() === 'workspace' ? (workspaceTarget()?.title ?? title) : `Note: ${title}`,
      text: body,
    });
  };

  const stopTx = editor.on('transaction', () => {
    const sel = editor.selection;
    selectionNonEmpty.set(Boolean(sel && sel.from !== sel.to));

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

    publishMetaAndContext();
  });

  const stopUpdate = editor.on('update', () => {
    if (suppressChange || docSession.loading || !docSession.current) return;
    const currentDoc = editor.getJSON() as RichDocNode;
    outline.set(extractOutline(currentDoc));
    editorTick.set(editorTick() + 1);
    docSession.markEditorUpdated(JSON.stringify(currentDoc));
  });

  // Live sync Personal Notes edited by Agent tools (NoteEdit / NoteCreate) via Host watch stream
  const stopHostWatch = store.onWatch((event) => {
    if (event.kind === 'changed') {
      docSession.handlePersonalWatchChanged(event.id, event.revision);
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
          void loadWorkspaceFile(remembered.target.target);
        } else {
          void openPersonalNote(remembered.target.id);
        }
        return;
      }
      if (params && 'kind' in params && params.kind === 'file') {
        void loadWorkspaceFile(params.fileTarget as WorkspaceMarkdownFileTarget);
      } else if (params && 'uri' in params && params.uri.startsWith('note://')) {
        const id = params.uri.slice('note://'.length).split('#')[0];
        void openPersonalNote(id || undefined);
      } else if (params && 'kind' in params && params.kind === 'personal') {
        void openPersonalNote(params.noteId);
      } else if (!docSession.current) {
        void openPersonalNote();
      }
    });
  });

  effect(() => {
    const sid = sessionId;
    const needsList =
      switcherOpen() ||
      linksPopoverOpen() ||
      stageProps.fullscreen() ||
      viewMode() !== 'doc' ||
      wikiQuery() !== null;
    if (!sid || !needsList) return;
    void listWorkspaceMarkdownFiles(host, sid).then((files) => {
      if (alive) workspaceDocs.set(files);
    });
  });

  cleanup(
    keymap.bind('mod+l', () => {
      if (!stageProps.active()) return;
      quoteSelectionToAgent();
    }),
  );

  cleanup(() => {
    docSession.dispose(stageProps.tabKey, untracked(stageProps.params));
    alive = false;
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

  const activeBubbleMenu = (): JSX.Element | undefined => {
    if (slashQuery() !== null && filteredSlashItems().length > 0) {
      return (
        <View
          style={{
            ...sheetStyle(12),
            width: 280,
            maxHeight: 260,
            padding: 6,
          }}
        >
          <Scroll style={{ maxHeight: 248 }}>
            <Each of={filteredSlashItems()} key={(item) => item.id}>
              {(item, idx) => (
                <Button
                  accessibilityLabel={item().label}
                  onPress={() => runSlashItem(item())}
                  style={{
                    minHeight: 34,
                    paddingHorizontal: 8,
                    paddingVertical: 5,
                    borderRadius: radius(8),
                    backgroundColor:
                      idx() === slashIndex() ? stateLayer('selected') : 'transparent',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                  }}
                >
                  <Icon name={item().icon} size={14} color={C.accentText} />
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.text,
                        fontWeight: fontWeights.medium,
                      }}
                    >
                      {item().label}
                    </Text>
                    <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                      {item().detail}
                    </Text>
                  </View>
                </Button>
              )}
            </Each>
          </Scroll>
        </View>
      );
    }
    if (wikiQuery() !== null && filteredWikiItems().length > 0) {
      return (
        <View
          style={{
            ...sheetStyle(12),
            width: 280,
            maxHeight: 240,
            padding: 6,
          }}
        >
          <Scroll style={{ maxHeight: 228 }}>
            <Each
              of={filteredWikiItems()}
              key={(item) => `${item.title}:${item.isNew ? '1' : '0'}`}
            >
              {(item, idx) => (
                <Button
                  accessibilityLabel={`Link to ${item().title}`}
                  onPress={() => runWikiItem(item())}
                  style={{
                    minHeight: 34,
                    paddingHorizontal: 8,
                    paddingVertical: 5,
                    borderRadius: radius(8),
                    backgroundColor: idx() === wikiIndex() ? stateLayer('selected') : 'transparent',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                  }}
                >
                  <Icon name={item().isNew ? 'plus' : 'link'} size={13} color={C.accentText} />
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {item().title}
                    </Text>
                    <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                      {item().subtitle}
                    </Text>
                  </View>
                </Button>
              )}
            </Each>
          </Scroll>
        </View>
      );
    }
    if (!selectionNonEmpty()) return undefined;
    return (
      <View
        style={{
          ...sheetStyle(10),
          flexDirection: 'row',
          alignItems: 'center',
          padding: 4,
          gap: 2,
        }}
      >
        <Button
          accessibilityLabel="Bold"
          onPress={() => editor.run(toggleMark('bold'))}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.bold }}>
            B
          </Text>
        </Button>
        <Button
          accessibilityLabel="Italic"
          onPress={() => editor.run(toggleMark('italic'))}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.text, fontStyle: 'italic' }}>I</Text>
        </Button>
        <Button
          accessibilityLabel="Inline code"
          onPress={() => editor.run(toggleMark('code'))}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="code" size={14} color={C.text} />
        </Button>
        <Button
          accessibilityLabel="Heading 2"
          onPress={() => editor.run(command('toggleHeading', { level: 2 }))}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
            H2
          </Text>
        </Button>
        <View style={{ width: 1, height: 16, backgroundColor: C.lineSoft, marginHorizontal: 2 }} />
        <Button
          accessibilityLabel="Quote to Session"
          tooltip={textTooltip(() => 'Quote to Session · ⌘L')}
          onPress={quoteSelectionToAgent}
          style={{
            height: 28,
            paddingHorizontal: 8,
            borderRadius: radius(6),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
          }}
        >
          <Icon name="ask" size={14} color={C.accentText} />
          <Text
            style={{ ...captionTextStyle, color: C.accentText, fontWeight: fontWeights.medium }}
          >
            Quote
          </Text>
        </Button>
      </View>
    );
  };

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
        <Button
          accessibilityLabel={stageProps.fullscreen() ? 'Toggle sidebar' : 'Switch document'}
          onPress={() => {
            if (stageProps.fullscreen()) sidebarOpen.set(!sidebarOpen());
            else {
              linksPopoverOpen.set(false);
              switcherOpen.set(!switcherOpen());
            }
          }}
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
            name={docMode() === 'workspace' ? 'markdown' : 'note'}
            size={14}
            color={C.secondary}
          />
          <Text
            style={[
              { ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium, flexShrink: 1 },
              { numberOfLines: 1 },
            ]}
          >
            {currentTitle()}
          </Text>
          <If when={!stageProps.fullscreen()}>
            <Icon name="down" size={12} color={C.muted} />
          </If>
        </Button>

        {/* Compact Doc / Table / Board View Switcher */}
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            backgroundColor: C.card,
            borderRadius: radius(7),
            padding: 2,
            marginLeft: 4,
          }}
        >
          {(
            [
              { id: 'doc', label: 'Document view', icon: 'note' },
              { id: 'table', label: 'Table view', icon: 'mosaic' },
              { id: 'board', label: 'Board view', icon: 'split' },
            ] as const
          ).map((mode) => (
            <Button
              accessibilityLabel={mode.label}
              tooltip={textTooltip(() => mode.label)}
              onPress={() => viewMode.set(mode.id)}
              style={{
                width: 24,
                height: 22,
                borderRadius: radius(5),
                backgroundColor: viewMode() === mode.id ? stateLayer('selected') : 'transparent',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name={mode.icon} size={12} color={viewMode() === mode.id ? C.text : C.muted} />
            </Button>
          ))}
        </View>

        <View style={{ flex: 1 }} />

        {/* Docked Links/Backlinks Pill (when links exist) */}
        <If when={!stageProps.fullscreen() && totalLinksCount() > 0}>
          <Button
            accessibilityLabel="Linked pages and backlinks"
            tooltip={textTooltip(() => 'Linked pages & backlinks')}
            onPress={() => {
              switcherOpen.set(false);
              linksPopoverOpen.set(!linksPopoverOpen());
            }}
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
        </If>

        <Button
          accessibilityLabel="New note"
          tooltip={textTooltip(() => 'New note')}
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

        <Button
          accessibilityLabel="Quote to Session"
          tooltip={textTooltip(() => 'Quote to Session · ⌘L')}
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

        <If when={docMode() === 'personal' && activePersonalId() !== null}>
          <Button
            accessibilityLabel={confirmDelete() ? 'Confirm delete note' : 'Delete note'}
            tooltip={textTooltip(() =>
              confirmDelete() ? 'Click again to delete note' : 'Delete note',
            )}
            onPress={() => {
              if (!confirmDelete()) {
                confirmDelete.set(true);
                return;
              }
              confirmDelete.set(false);
              void docSession.deleteCurrentPersonal();
            }}
            style={{
              height: 26,
              paddingHorizontal: confirmDelete() ? 8 : 0,
              width: confirmDelete() ? undefined : 26,
              borderRadius: radius(6),
              backgroundColor: confirmDelete() ? C.danger : 'transparent',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <If when={confirmDelete()} else={<Icon name="trash" size={14} color={C.muted} />}>
              <Text
                style={{ ...captionTextStyle, color: C.onAccent, fontWeight: fontWeights.medium }}
              >
                Delete?
              </Text>
            </If>
          </Button>
        </If>

        <If when={docMode() === 'workspace' && workspaceTarget() !== null}>
          <Button
            accessibilityLabel="Open raw Markdown source"
            tooltip={textTooltip(() => 'View raw Markdown source')}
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
                return 'Updated externally (frontmatter / formatting)';
              }
              const stats = `+${d.addedLines} / -${d.removedLines} lines`;
              return `Updated externally (${stats}) · changed sections highlighted`;
            })()}
          </Text>
          <Button
            accessibilityLabel="Accept incoming edit"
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
              Accept
            </Text>
          </Button>
          <Button
            accessibilityLabel="Keep local edits"
            onPress={() => docSession.resolveConflict(false)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.raised,
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>Keep mine</Text>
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
            accessibilityLabel="Dismiss error"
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
        <If when={stageProps.fullscreen() && sidebarOpen() && viewMode() === 'doc'}>
          <NotesFullscreenSidebar
            notes={store.notes}
            workspaceDocs={workspaceDocs}
            outline={outline}
            outgoingLinks={currentOutgoingLinks}
            backlinks={currentBacklinks}
            isPersonalSelected={(id) => docMode() === 'personal' && activePersonalId() === id}
            isWorkspaceSelected={(label) =>
              docMode() === 'workspace' && workspaceTarget()?.title === label
            }
            onCreateNew={() => void createNewPersonalNote()}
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
                meta: file.meta,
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

        {/* Table View */}
        <If when={viewMode() === 'table'}>
          <NotesTableView
            items={collectionItems}
            onOpen={openCollectionItem}
            onChangeStatus={(item, status) => void changeCollectionStatus(item, status)}
            onCreateNew={() => void createNewPersonalNote()}
          />
        </If>

        {/* Board View */}
        <If when={viewMode() === 'board'}>
          <NotesBoardView
            items={collectionItems}
            onOpen={openCollectionItem}
            onChangeStatus={(item, status) => void changeCollectionStatus(item, status)}
          />
        </If>

        {/* Document RichEditor Canvas */}
        <If when={viewMode() === 'doc'}>
          <View style={{ flex: 1, minHeight: 0, minWidth: 0 }}>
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
                      accessibilityLabel="Add document properties"
                      onPress={() => propertiesExpanded.set(true)}
                      style={{ height: 20, paddingHorizontal: 6, justifyContent: 'center' }}
                    >
                      <Text style={{ ...captionTextStyle, color: C.muted }}>+ Properties</Text>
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
                  <Button
                    accessibilityLabel="Cycle note status"
                    onPress={() => {
                      const meta = docMeta();
                      const order: readonly NoteStatus[] = ['todo', 'in-progress', 'done'];
                      const next = meta.hasExplicitStatus
                        ? order[(order.indexOf(meta.status) + 1) % order.length]!
                        : 'todo';
                      docSession.applyFrontmatterMarkdown(
                        updateFrontmatterStatus(docSession.serializeCurrentMarkdown(), next),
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
                      style={{
                        ...captionTextStyle,
                        color: docMeta().hasExplicitStatus ? C.secondary : C.muted,
                      }}
                    >
                      {!docMeta().hasExplicitStatus
                        ? 'Status'
                        : docMeta().status === 'done'
                          ? 'Done'
                          : docMeta().status === 'in-progress'
                            ? 'In Progress'
                            : 'To Do'}
                    </Text>
                  </Button>
                  <Button
                    accessibilityLabel="Cycle note priority"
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
                      {docMeta().priority ? `Priority: ${docMeta().priority}` : 'Priority'}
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
                          accessibilityLabel={`Remove tag ${tag()}`}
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
                        accessibilityLabel="Add tag"
                        onPress={() => addingTag.set(true)}
                        style={{
                          height: 22,
                          paddingHorizontal: 7,
                          borderRadius: radius(999),
                          justifyContent: 'center',
                        }}
                      >
                        <Text style={{ ...captionTextStyle, color: C.muted }}>+ Tag</Text>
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
                      placeholder="tag…"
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
                <Text style={{ ...bodyTextStyle, color: C.muted }}>No note open</Text>
                <Button
                  accessibilityLabel="New Note"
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
                    New Note
                  </Text>
                </Button>
              </View>
            </If>
            <RichEditor
              editor={editor}
              placeholder="Write something, type / for live blocks, or [[ to link a page…"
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
                            ? `${entry.name} is too large to drop directly.`
                            : 'Dropped file is too large.',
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
                                : 'Unable to read dropped file.',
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
              styles={{
                root: {
                  display: sessionState().doc === null ? 'none' : 'flex',
                  flex: 1,
                  minHeight: 0,
                  color: C.text,
                  ...bodyTextStyle,
                },
                placeholder: { color: C.muted },
                nodes: {
                  'heading[level=1]': {
                    fontSize: fontSizes.title,
                    fontWeight: fontWeights.bold,
                    color: C.text,
                  },
                  'heading[level=2]': {
                    fontSize: fontSizes.heading,
                    fontWeight: fontWeights.semibold,
                    color: C.text,
                  },
                  'heading[level=3]': {
                    fontSize: fontSizes.body,
                    fontWeight: fontWeights.semibold,
                    color: C.text,
                  },
                  blockquote: { color: C.secondary },
                  codeBlock: {
                    backgroundColor: C.card,
                    borderRadius: radius(8),
                    padding: 10,
                  },
                },
              }}
              style={{
                flex: 1,
                minHeight: 0,
                backgroundColor: C.panel,
                paddingHorizontal: stageProps.fullscreen() ? 48 : 20,
                paddingTop: 18,
                paddingBottom: 140,
              }}
            />
          </View>
        </If>

        {/* Docked Document Switcher Popover */}
        <If when={!stageProps.fullscreen() && switcherOpen()}>
          <View
            style={{
              ...sheetStyle(12),
              position: 'absolute',
              top: 8,
              left: 10,
              width: 280,
              maxHeight: 360,
              padding: 8,
              zIndex: 20,
            }}
          >
            <Scroll style={{ maxHeight: 340 }}>
              <NotesDocList
                notes={store.notes}
                workspaceDocs={workspaceDocs}
                isPersonalSelected={(id) => docMode() === 'personal' && activePersonalId() === id}
                isWorkspaceSelected={(label) =>
                  docMode() === 'workspace' && workspaceTarget()?.title === label
                }
                onCreateNew={() => void createNewPersonalNote()}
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
                    meta: file.meta,
                    links: file.links,
                    workspacePath: file.path,
                    workspaceLabel: file.label,
                  })
                }
              />
            </Scroll>
          </View>
        </If>

        {/* Docked Links & Backlinks Popover */}
        <If when={!stageProps.fullscreen() && linksPopoverOpen()}>
          <View
            style={{
              ...sheetStyle(12),
              position: 'absolute',
              top: 8,
              right: 10,
              width: 260,
              maxHeight: 320,
              padding: 8,
              zIndex: 20,
            }}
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
                    Linked Pages
                  </Text>
                  <Each of={currentOutgoingLinks()} key={(t) => t}>
                    {(target) => (
                      <Button
                        accessibilityLabel={`Open linked page ${target()}`}
                        onPress={() => openOrCreateWikiLink(target())}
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
                    Backlinks
                  </Text>
                  <Each of={currentBacklinks()} key={(item) => item.key}>
                    {(item) => (
                      <Button
                        accessibilityLabel={`Open backlink ${item().title}`}
                        onPress={() => openCollectionItem(item())}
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
          </View>
        </If>
      </View>
    </View>
  );
}
