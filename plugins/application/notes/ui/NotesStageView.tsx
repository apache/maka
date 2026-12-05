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
  defineExtension,
  insertContent,
  insertTable,
  markdown,
  replaceSuggestion,
  RichEditor,
  RichEditorPlugin,
  setSuggestionOpen,
  StarterKit,
  suggestion,
  TableKit,
  toggleMark,
  type RichEditorSession,
} from 'nsh/base';
import type { QuoteRef, StageViewProps } from '../../../../packages/plugin-sdk/src/index.js';
import type { Host, Output } from '../../../../products/maka/workbench/app/host';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { basenameLabel, parentPathOf } from '../../../../products/maka/workbench/app/reviewState';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  Button,
  bodyTextStyle,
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
import {
  isWorkspacePath,
  type WorkspaceFileTarget,
} from '../../../../products/maka/workbench/app/workspaceFileState';
import { CalloutBlockView } from './blocks/CalloutBlockView';
import { CanvasBlockView } from './blocks/CanvasBlockView';
import { createCodeRefBlockView } from './blocks/CodeRefBlockView';
import { SpecBlockView } from './blocks/SpecBlockView';
import { createVideoBlockView } from './blocks/VideoBlockView';
import { WebEmbedBlockView } from './blocks/WebEmbedBlockView';
import {
  DEFAULT_SPEC_TEMPLATE,
  dehydrateLiveBlocks,
  extractDocumentTitle,
  extractOutline,
  extractWikiLinks,
  formatTimestamp,
  hydrateLiveBlocks,
  joinFrontmatter,
  parseFrontmatterMeta,
  splitFrontmatter,
  updateFrontmatterStatus,
  type NoteStatus,
  type OutlineHeading,
} from './markdownCodec';
import { NotesBoardView, NotesTableView } from './NotesCollectionViews';
import {
  listWorkspaceMarkdownFiles,
  type CollectionDocSummary,
  type PersonalNotesStore,
  type WorkspaceMarkdownFile,
} from './store';

export type NotesStageParams =
  | { kind: 'personal'; noteId?: string }
  | { kind: 'workspace-markdown'; fileTarget: WorkspaceFileTarget }
  | { uri: string }
  | undefined;

type ViewMode = 'doc' | 'table' | 'board';

type SlashItem = {
  id: string;
  label: string;
  keywords: string;
  icon: Parameters<typeof Icon>[0]['name'];
  run: (ed: RichEditorSession) => void;
};

const SLASH_ITEMS: readonly SlashItem[] = [
  {
    id: 'h1',
    label: 'Heading 1',
    keywords: 'h1 heading title',
    icon: 'text',
    run: (ed) => ed.run(command('toggleHeading', { level: 1 })),
  },
  {
    id: 'h2',
    label: 'Heading 2',
    keywords: 'h2 heading subtitle',
    icon: 'text',
    run: (ed) => ed.run(command('toggleHeading', { level: 2 })),
  },
  {
    id: 'h3',
    label: 'Heading 3',
    keywords: 'h3 heading section',
    icon: 'text',
    run: (ed) => ed.run(command('toggleHeading', { level: 3 })),
  },
  {
    id: 'todo',
    label: 'Task list',
    keywords: 'todo task checkbox checklist',
    icon: 'check',
    run: (ed) => ed.run(command('toggleTaskList')),
  },
  {
    id: 'bullet',
    label: 'Bullet list',
    keywords: 'bullet list ul',
    icon: 'queue',
    run: (ed) => ed.run(command('toggleBulletList')),
  },
  {
    id: 'ordered',
    label: 'Numbered list',
    keywords: 'numbered ordered list ol',
    icon: 'number',
    run: (ed) => ed.run(command('toggleOrderedList')),
  },
  {
    id: 'quote',
    label: 'Quote',
    keywords: 'quote blockquote',
    icon: 'snippet',
    run: (ed) => ed.run(command('toggleBlockquote')),
  },
  {
    id: 'code',
    label: 'Code block',
    keywords: 'code block snippet fence',
    icon: 'code',
    run: (ed) => ed.run(command('toggleCodeBlock')),
  },
  {
    id: 'table',
    label: 'Table',
    keywords: 'table grid data',
    icon: 'mosaic',
    run: (ed) => ed.run(insertTable({ rows: 3, cols: 3, withHeaderRow: true })),
  },
  {
    id: 'video',
    label: 'Video',
    keywords: 'video mp4 mov media player',
    icon: 'play',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaVideo',
          attrs: { src: '', title: '', markersJson: '[]' },
        }),
      ),
  },
  {
    id: 'spec',
    label: 'Live chart / Spec',
    keywords: 'spec chart graph metric dashboard ui',
    icon: 'app',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaSpec',
          attrs: { source: DEFAULT_SPEC_TEMPLATE },
        }),
      ),
  },
  {
    id: 'code-ref',
    label: 'Live code snippet',
    keywords: 'code ref source workspace file snippet',
    icon: 'code',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaCodeRef',
          attrs: { path: '', startLine: 1, endLine: 25, label: '' },
        }),
      ),
  },
  {
    id: 'canvas',
    label: 'Sketch canvas',
    keywords: 'canvas draw sketch diagram whiteboard',
    icon: 'pen',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaCanvas',
          attrs: { title: '', strokesJson: '[]' },
        }),
      ),
  },
  {
    id: 'web',
    label: 'Web embed',
    keywords: 'web embed url link iframe figma',
    icon: 'globe',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaWeb',
          attrs: { url: '', title: '' },
        }),
      ),
  },
  {
    id: 'callout',
    label: 'Callout',
    keywords: 'callout note alert info warning',
    icon: 'info',
    run: (ed) =>
      ed.run(
        insertContent({
          type: 'makaCallout',
          attrs: { tone: 'info', text: '' },
        }),
      ),
  },
  {
    id: 'divider',
    label: 'Divider',
    keywords: 'divider hr rule line',
    icon: 'minus',
    run: (ed) => ed.run(command('setHorizontalRule')),
  },
];

const VIDEO_EXT_RE = /\.(mp4|mov|m4v|webm|ogv)$/i;
const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|avif|bmp|svg)$/i;

function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export function NotesStageView(props: {
  host: Host;
  store: PersonalNotesStore;
  stageProps: StageViewProps<NotesStageParams, JSX.Element>;
}) {
  const { host, store, stageProps } = props;
  const sessionId = stageProps.sessionId;

  const viewMode = signal<ViewMode>('doc');
  const docMode = signal<'personal' | 'workspace'>('personal');
  const activePersonalId = signal<string | null>(null);
  const workspaceTarget = signal<WorkspaceFileTarget | null>(null);
  const workspaceVersion = signal<string | null>(null);
  const frontmatter = signal<string | null>(null);
  const diskText = signal<string>('');
  const dirty = signal(false);
  const saveError = signal<string | null>(null);
  const incomingReview = signal<{ text: string; version: string; addedLines: number } | null>(null);
  const loading = signal(false);
  const switcherOpen = signal(false);
  const sidebarOpen = signal(true);
  const dropHint = signal(false);
  const workspaceDocs = signal<readonly WorkspaceMarkdownFile[]>([]);
  const outline = signal<readonly OutlineHeading[]>([]);
  const outgoingLinks = signal<readonly string[]>([]);
  const selectionNonEmpty = signal(false);
  const slashQuery = signal<string | null>(null);
  const slashIndex = signal(0);
  const editorTick = signal(0);

  let alive = true;
  let composing = false;
  let suppressChange = false;
  let pendingExternalText: { text: string; version: string } | null = null;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  let watchSub: { next(): Promise<unknown>; close(): Promise<void> } | null = null;
  let lastSlashKeyCount = -1;

  const quoteToSession = (quote: QuoteRef, promptText?: string) => {
    stageProps.stage.prompt({
      quotes: [quote],
      ...(promptText ? { text: promptText } : {}),
      mode: 'insert',
    });
  };

  const VideoNodeView = createVideoBlockView({
    quoteVideo({ src, time, duration, markers }) {
      const durSuffix = duration ? ` / ${formatTimestamp(duration)}` : '';
      const markerSummary =
        markers.length > 0
          ? '\nMarkers: ' + markers.map((m) => `@${formatTimestamp(m.time)} ${m.label}`).join('; ')
          : '';
      const label = `Video @${formatTimestamp(time)}`;
      quoteToSession({
        label,
        text: `Video: ${src}\nTimestamp: @${formatTimestamp(time)}${durSuffix}${markerSummary}`,
      });
    },
  });

  const CodeRefNodeView = createCodeRefBlockView({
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
  });

  const MakaVideo = defineExtension({
    name: 'makaVideo',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        src: { default: '' },
        title: { default: '' },
        markersJson: { default: '[]' },
      },
    },
    addNodeView: () => VideoNodeView,
  });

  const MakaSpec = defineExtension({
    name: 'makaSpec',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: { source: { default: DEFAULT_SPEC_TEMPLATE } },
    },
    addNodeView: () => SpecBlockView,
  });

  const MakaCallout = defineExtension({
    name: 'makaCallout',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: { tone: { default: 'info' }, text: { default: '' } },
    },
    addNodeView: () => CalloutBlockView,
  });

  const MakaCodeRef = defineExtension({
    name: 'makaCodeRef',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        path: { default: '' },
        startLine: { default: 1 },
        endLine: { default: 25 },
        label: { default: '' },
      },
    },
    addNodeView: () => CodeRefNodeView,
  });

  const MakaCanvas = defineExtension({
    name: 'makaCanvas',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: { title: { default: '' }, strokesJson: { default: '[]' } },
    },
    addNodeView: () => CanvasBlockView,
  });

  const MakaWeb = defineExtension({
    name: 'makaWeb',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: { url: { default: '' }, title: { default: '' } },
    },
    addNodeView: () => WebEmbedBlockView,
  });

  const agentReviewPlugin = new RichEditorPlugin('agent-review');

  const editor = createRichEditor({
    extensions: [
      StarterKit.configure({ heading: { levels: [1, 2, 3, 4] } }),
      TableKit,
      MakaVideo,
      MakaSpec,
      MakaCallout,
      MakaCodeRef,
      MakaCanvas,
      MakaWeb,
    ],
    plugins: [
      markdown(),
      suggestion({
        key: 'slash',
        char: '/',
        captureKeys: ['ArrowUp', 'ArrowDown', 'Enter'],
      }),
      agentReviewPlugin,
    ],
    content: '',
    format: 'markdown',
  });

  const serializeEditorToMarkdown = (): string => {
    const rawDoc = editor.getJSON();
    const dehydrated = dehydrateLiveBlocks(rawDoc);
    let body: string;
    if (dehydrated === rawDoc) {
      body = editor.getMarkdown();
    } else {
      const temp = createRichEditor({
        extensions: [StarterKit, TableKit],
        content: dehydrated,
        format: 'json',
      });
      body = temp.getMarkdown();
      temp.dispose();
    }
    return joinFrontmatter(frontmatter(), body);
  };

  const loadMarkdownIntoEditor = (rawMarkdown: string) => {
    const split = splitFrontmatter(rawMarkdown);
    frontmatter.set(split.frontmatter);
    outgoingLinks.set(extractWikiLinks(rawMarkdown));
    suppressChange = true;
    try {
      editor.setContent(split.body || '', 'markdown');
      const parsed = editor.getJSON();
      const hydrated = hydrateLiveBlocks(parsed);
      if (hydrated !== parsed) {
        editor.setContent(hydrated, 'json');
      }
      outline.set(extractOutline(editor.getJSON()));
      editorTick.set(editorTick() + 1);
    } finally {
      suppressChange = false;
    }
  };

  const currentTitle = computed(() => {
    editorTick();
    if (docMode() === 'workspace') {
      const target = workspaceTarget();
      if (!target) return 'Notes';
      return extractDocumentTitle(diskText(), basenameLabel(target.title));
    }
    const id = activePersonalId();
    const note = id ? store.getNote(id) : undefined;
    return note?.title || 'Notes';
  });

  const collectionItems = computed<readonly CollectionDocSummary[]>(() => {
    const personal: CollectionDocSummary[] = store.notes().map((note) => ({
      key: `personal:${note.id}`,
      scope: 'personal',
      title: note.title,
      subtitle: 'Personal note',
      meta: parseFrontmatterMeta(note.content),
      links: extractWikiLinks(note.content),
      personalId: note.id,
    }));
    const workspace: CollectionDocSummary[] = workspaceDocs().map((file) => ({
      key: `ws:${file.label}`,
      scope: 'workspace',
      title: file.title,
      subtitle: file.label,
      meta: file.meta,
      links: file.links,
      workspacePath: file.path,
      workspaceLabel: file.label,
    }));
    return [...workspace, ...personal];
  });

  const backlinks = computed<readonly CollectionDocSummary[]>(() => {
    const title = currentTitle().trim().toLowerCase();
    const fileLabel = workspaceTarget()?.title.toLowerCase();
    if (!title) return [];
    return collectionItems().filter((item) => {
      if (docMode() === 'personal' && item.personalId === activePersonalId()) return false;
      if (docMode() === 'workspace' && item.workspaceLabel === workspaceTarget()?.title)
        return false;
      return item.links.some((link) => {
        const lower = link.trim().toLowerCase();
        return lower === title || (fileLabel !== undefined && fileLabel.endsWith(lower));
      });
    });
  });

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
    const selectedText = from !== to ? editor.textBetween(from, to, '\n').slice(0, 400) : '';
    const target = workspaceTarget();
    stageProps.stage.publishActiveContext({
      kind: 'note',
      id:
        docMode() === 'workspace'
          ? (target?.title ?? 'workspace-doc')
          : (activePersonalId() ?? 'personal'),
      title,
      scope: docMode(),
      uri:
        docMode() === 'workspace'
          ? target?.title
          : activePersonalId()
            ? `note://${activePersonalId()}`
            : undefined,
      ...(selectedText ? { selection: selectedText } : {}),
    });
  };

  const flushSave = async () => {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    if (!dirty()) return;
    const text = serializeEditorToMarkdown();
    if (docMode() === 'personal') {
      const id = activePersonalId();
      if (id) store.updateNote(id, text);
      diskText.set(text);
      outgoingLinks.set(extractWikiLinks(text));
      dirty.set(false);
      saveError.set(null);
      publishMetaAndContext();
      return;
    }
    const target = workspaceTarget();
    const ver = workspaceVersion();
    if (!target || !isWorkspacePath(target.path) || !ver) return;
    if (text === diskText()) {
      dirty.set(false);
      publishMetaAndContext();
      return;
    }
    try {
      const { reply } = await host.saveFile(
        { sessionId: target.sessionId, path: target.path, expectedVersion: ver },
        text,
      );
      const result = settingsValue(reply) as Output<'agent', 'saveFile'>;
      if (result.kind === 'conflict') {
        saveError.set('Changed externally on disk.');
        return;
      }
      workspaceVersion.set(result.version);
      diskText.set(text);
      outgoingLinks.set(extractWikiLinks(text));
      dirty.set(false);
      saveError.set(null);
      publishMetaAndContext();
    } catch (reason) {
      saveError.set(reason instanceof Error ? reason.message : 'Save failed.');
    }
  };

  const scheduleSave = () => {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      void flushSave();
    }, 500);
  };

  const stopWatch = () => {
    const sub = watchSub;
    watchSub = null;
    if (sub) void sub.close().catch(() => undefined);
  };

  const applyIncomingReview = (accept: boolean) => {
    const pending = incomingReview();
    incomingReview.set(null);
    editor.setDecorations('agent-review', []);
    if (!pending) return;
    if (accept) {
      workspaceVersion.set(pending.version);
      diskText.set(pending.text);
      dirty.set(false);
      saveError.set(null);
      loadMarkdownIntoEditor(pending.text);
      publishMetaAndContext();
    } else {
      workspaceVersion.set(pending.version);
      saveError.set(null);
    }
  };

  const loadWorkspaceFile = async (target: WorkspaceFileTarget) => {
    stopWatch();
    loading.set(true);
    saveError.set(null);
    incomingReview.set(null);
    docMode.set('workspace');
    viewMode.set('doc');
    workspaceTarget.set(target);
    try {
      const sub = await host.readFile({ sessionId: target.sessionId, path: target.path });
      try {
        const result = await sub.readFile();
        if (!alive) return;
        if (result.kind === 'text') {
          const text = result.rows.originalText();
          workspaceVersion.set(result.version);
          diskText.set(text);
          dirty.set(false);
          loadMarkdownIntoEditor(text);
          publishMetaAndContext();
        } else if (result.kind === 'absent') {
          saveError.set(`File not found: ${target.title}`);
        } else {
          saveError.set(`Cannot edit ${result.kind} file as Markdown.`);
        }
      } finally {
        await sub.close().catch(() => undefined);
      }

      if (!alive || !isWorkspacePath(target.path)) return;
      const watched = await host.subscribe('agent', 'watchFiles', {
        sessionId: target.sessionId,
        path: target.path,
      });
      if (!alive) {
        void watched.close().catch(() => undefined);
        return;
      }
      watchSub = watched;
      void (async () => {
        try {
          while (alive && watchSub === watched) {
            const event = await watched.next();
            if (!event || !alive || watchSub !== watched) break;
            const latestSub = await host.readFile({
              sessionId: target.sessionId,
              path: target.path,
            });
            try {
              const latest = await latestSub.readFile();
              if (!alive || latest.kind !== 'text') continue;
              if (latest.version === workspaceVersion()) continue;
              const nextText = latest.rows.originalText();
              if (composing) {
                pendingExternalText = { text: nextText, version: latest.version };
              } else if (!dirty()) {
                workspaceVersion.set(latest.version);
                diskText.set(nextText);
                loadMarkdownIntoEditor(nextText);
                publishMetaAndContext();
              } else {
                const oldLines = diskText().split(/\r?\n/).length;
                const newLines = nextText.split(/\r?\n/).length;
                incomingReview.set({
                  text: nextText,
                  version: latest.version,
                  addedLines: newLines - oldLines,
                });
              }
            } finally {
              await latestSub.close().catch(() => undefined);
            }
          }
        } catch {
          // Watch stream ended cleanly.
        }
      })();
    } catch (reason) {
      if (alive) {
        saveError.set(reason instanceof Error ? reason.message : 'Unable to read Markdown file.');
      }
    } finally {
      if (alive) loading.set(false);
    }
  };

  const openPersonalNote = (id?: string) => {
    stopWatch();
    docMode.set('personal');
    viewMode.set('doc');
    workspaceTarget.set(null);
    workspaceVersion.set(null);
    saveError.set(null);
    incomingReview.set(null);
    let note = id ? store.getNote(id) : store.notes()[0];
    if (!note) {
      note = store.createNote('Untitled', '# Untitled\n\n');
    }
    activePersonalId.set(note.id);
    diskText.set(note.content);
    dirty.set(false);
    loadMarkdownIntoEditor(note.content);
    publishMetaAndContext();
  };

  const createNewPersonalNote = (title = 'Untitled') => {
    void flushSave();
    const note = store.createNote(title, `# ${title}\n\n`);
    openPersonalNote(note.id);
    switcherOpen.set(false);
    editor.focus();
  };

  const openCollectionItem = (item: CollectionDocSummary) => {
    void flushSave();
    switcherOpen.set(false);
    if (item.scope === 'personal' && item.personalId) {
      openPersonalNote(item.personalId);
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
      createNewPersonalNote(targetName.trim());
    }
  };

  const changeCollectionStatus = async (item: CollectionDocSummary, status: NoteStatus) => {
    if (item.scope === 'personal' && item.personalId) {
      store.setNoteStatus(item.personalId, status);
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
          const refreshed = await listWorkspaceMarkdownFiles(host, sessionId);
          if (alive) workspaceDocs.set(refreshed);
        } finally {
          await sub.close().catch(() => undefined);
        }
      } catch {
        // Ignore transient write error in collection quick-toggle.
      }
    }
  };

  const filteredSlashItems = computed(() => {
    const q = slashQuery();
    if (q === null) return [];
    const lower = q.trim().toLowerCase();
    if (!lower) return SLASH_ITEMS;
    return SLASH_ITEMS.filter(
      (item) =>
        item.label.toLowerCase().includes(lower) || item.keywords.toLowerCase().includes(lower),
    );
  });

  const runSlashItem = (item: SlashItem) => {
    editor.run(replaceSuggestion('', 'slash'));
    item.run(editor);
    slashQuery.set(null);
    editor.focus();
  };

  const handleFileUris = (uris: readonly string[]) => {
    for (const raw of uris) {
      const uri = raw.trim();
      if (!uri) continue;
      if (VIDEO_EXT_RE.test(uri)) {
        editor.run(
          insertContent({
            type: 'makaVideo',
            attrs: { src: uri, title: basenameLabel(uri), markersJson: '[]' },
          }),
        );
      } else if (IMAGE_EXT_RE.test(uri)) {
        editor.run(command('setImage', { src: uri }));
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
    publishMetaAndContext();
  });

  const stopUpdate = editor.on('update', () => {
    if (suppressChange) return;
    dirty.set(true);
    outline.set(extractOutline(editor.getJSON()));
    editorTick.set(editorTick() + 1);
    publishMetaAndContext();
    scheduleSave();
  });

  effect(() => {
    const params = stageProps.params();
    void store.ready.then(() => {
      if (!alive) return;
      if (params && 'kind' in params && params.kind === 'workspace-markdown') {
        void loadWorkspaceFile(params.fileTarget);
      } else if (params && 'uri' in params && params.uri.startsWith('note://')) {
        const id = params.uri.slice('note://'.length).split('#')[0];
        openPersonalNote(id || undefined);
      } else if (params && 'kind' in params && params.kind === 'personal') {
        openPersonalNote(params.noteId);
      } else if (docMode() === 'personal' && !activePersonalId()) {
        openPersonalNote();
      }
    });
  });

  effect(() => {
    const sid = sessionId;
    const needsList = switcherOpen() || stageProps.fullscreen() || viewMode() !== 'doc';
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
    alive = false;
    void flushSave();
    stopWatch();
    stopTx();
    stopUpdate();
    stageProps.stage.publishActiveContext(null);
    editor.dispose();
  });

  const switchToRawSource = () => {
    const target = workspaceTarget();
    if (!target) return;
    void flushSave().then(() => {
      stageProps.stage.open({
        target: { path: [], id: '__raw-file__' },
        tabKey: `raw:${target.title}`,
        params: { fileTarget: target },
      });
    });
  };

  const bubbleMenu = () => (
    <If when={selectionNonEmpty()}>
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
    </If>
  );

  const renderDocList = () => (
    <View style={{ gap: 12 }}>
      <View style={{ gap: 2 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingHorizontal: 8,
            paddingVertical: 4,
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.muted, fontWeight: fontWeights.medium }}>
            Notes
          </Text>
          <Button
            accessibilityLabel="New note"
            onPress={() => createNewPersonalNote()}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="plus" size={13} color={C.secondary} />
          </Button>
        </View>
        <Each of={store.notes()} key={(n) => n.id}>
          {(note) => {
            const selected = () => docMode() === 'personal' && activePersonalId() === note().id;
            return (
              <Button
                accessibilityLabel={note().title}
                onPress={() => {
                  void flushSave();
                  openPersonalNote(note().id);
                  switcherOpen.set(false);
                }}
                style={{
                  minHeight: 30,
                  paddingHorizontal: 8,
                  borderRadius: radius(8),
                  backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <Icon name="note" size={13} color={selected() ? C.accentText : C.muted} />
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      color: selected() ? C.text : C.secondary,
                      flex: 1,
                      minWidth: 0,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {note().title}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>

      <If when={workspaceDocs().length > 0}>
        <View style={{ gap: 2 }}>
          <Text
            style={{
              ...captionTextStyle,
              color: C.muted,
              fontWeight: fontWeights.medium,
              paddingHorizontal: 8,
              paddingVertical: 4,
            }}
          >
            Workspace Markdown
          </Text>
          <Each of={workspaceDocs()} key={(f) => f.label}>
            {(file) => {
              const selected = () =>
                docMode() === 'workspace' && workspaceTarget()?.title === file().label;
              return (
                <Button
                  accessibilityLabel={file().label}
                  onPress={() =>
                    openCollectionItem({
                      key: `ws:${file().label}`,
                      scope: 'workspace',
                      title: file().title,
                      subtitle: file().label,
                      meta: file().meta,
                      links: file().links,
                      workspacePath: file().path,
                      workspaceLabel: file().label,
                    })
                  }
                  style={{
                    minHeight: 30,
                    paddingHorizontal: 8,
                    borderRadius: radius(8),
                    backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="markdown" size={13} color={selected() ? C.accentText : C.muted} />
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        color: selected() ? C.text : C.secondary,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {file().title}
                  </Text>
                </Button>
              );
            }}
          </Each>
        </View>
      </If>
    </View>
  );

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.panel }}>
      {/* Minimal Header Bar */}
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
            else switcherOpen.set(!switcherOpen());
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

        <Button
          accessibilityLabel="New note"
          tooltip={textTooltip(() => 'New note')}
          onPress={() => createNewPersonalNote()}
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

      {/* Incoming Agent / External Edit Review Bar */}
      <If when={incomingReview() !== null}>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            backgroundColor: C.card,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Icon name="bot" size={14} color={C.accentText} />
          <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>
            {incomingReview()!.addedLines >= 0
              ? `Updated externally (+${incomingReview()!.addedLines} lines)`
              : `Updated externally (${incomingReview()!.addedLines} lines)`}
          </Text>
          <Button
            accessibilityLabel="Accept external changes"
            onPress={() => applyIncomingReview(true)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.raised,
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.success, fontWeight: fontWeights.medium }}>
              Accept
            </Text>
          </Button>
          <Button
            accessibilityLabel="Keep local edits"
            onPress={() => applyIncomingReview(false)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.muted }}>Keep mine</Text>
          </Button>
        </View>
      </If>

      {/* Error Banner (only on real failure) */}
      <If when={saveError() !== null}>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            backgroundColor: C.raised,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.warning }}>{saveError()!}</Text>
          <If when={docMode() === 'workspace' && workspaceTarget() !== null}>
            <Button
              accessibilityLabel="Reload from disk"
              onPress={() => {
                const target = workspaceTarget();
                if (target) void loadWorkspaceFile(target);
              }}
              style={{
                paddingHorizontal: 8,
                height: 22,
                borderRadius: radius(6),
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.accentText }}>Reload</Text>
            </Button>
          </If>
        </View>
      </If>

      {/* Compact Docked Switcher Sheet */}
      <If when={!stageProps.fullscreen() && switcherOpen()}>
        <View
          style={{
            maxHeight: 280,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            backgroundColor: C.card,
          }}
        >
          <Scroll style={{ maxHeight: 280 }} contentStyle={{ padding: 8 }}>
            {renderDocList()}
          </Scroll>
        </View>
      </If>

      {/* Structured Collection Views (Table / Kanban Board) */}
      <If when={viewMode() === 'table'}>
        <NotesTableView
          items={collectionItems}
          onOpen={openCollectionItem}
          onChangeStatus={(item, status) => void changeCollectionStatus(item, status)}
          onCreateNew={() => createNewPersonalNote()}
        />
      </If>

      <If when={viewMode() === 'board'}>
        <NotesBoardView
          items={collectionItems}
          onOpen={openCollectionItem}
          onChangeStatus={(item, status) => void changeCollectionStatus(item, status)}
        />
      </If>

      {/* Document Editor View: Adaptive Fullscreen Sidebar (Docs + Outline + Links/Backlinks) + Canvas */}
      <If when={viewMode() === 'doc'}>
        <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
          <If when={stageProps.fullscreen() && sidebarOpen()}>
            <View
              style={{
                width: 244,
                borderRightWidth: lineWidth(),
                borderRightColor: C.lineSoft,
                backgroundColor: C.chrome,
              }}
            >
              <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ padding: 10, gap: 16 }}>
                {renderDocList()}

                <If when={outline().length > 0}>
                  <View style={{ gap: 2 }}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
                        fontWeight: fontWeights.medium,
                        paddingHorizontal: 8,
                        paddingVertical: 4,
                      }}
                    >
                      Outline
                    </Text>
                    <Each of={outline()} key={(h) => `${h.index}-${h.text}`}>
                      {(heading) => (
                        <View
                          style={{
                            paddingLeft: 8 + Math.max(0, heading().level - 1) * 10,
                            paddingRight: 8,
                            paddingVertical: 4,
                          }}
                        >
                          <Text
                            style={[
                              { ...captionTextStyle, color: C.secondary },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {heading().text}
                          </Text>
                        </View>
                      )}
                    </Each>
                  </View>
                </If>

                <If when={outgoingLinks().length > 0}>
                  <View style={{ gap: 2 }}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
                        fontWeight: fontWeights.medium,
                        paddingHorizontal: 8,
                        paddingVertical: 4,
                      }}
                    >
                      Linked Pages
                    </Text>
                    <Each of={outgoingLinks()} key={(link) => link}>
                      {(link) => (
                        <Button
                          accessibilityLabel={`Open ${link()}`}
                          onPress={() => openOrCreateWikiLink(link())}
                          style={{
                            minHeight: 28,
                            paddingHorizontal: 8,
                            borderRadius: radius(6),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                          }}
                        >
                          <Icon name="link" size={12} color={C.accentText} />
                          <Text
                            style={[
                              { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {link()}
                          </Text>
                        </Button>
                      )}
                    </Each>
                  </View>
                </If>

                <If when={backlinks().length > 0}>
                  <View style={{ gap: 2 }}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
                        fontWeight: fontWeights.medium,
                        paddingHorizontal: 8,
                        paddingVertical: 4,
                      }}
                    >
                      Backlinks
                    </Text>
                    <Each of={backlinks()} key={(item) => item.key}>
                      {(item) => (
                        <Button
                          accessibilityLabel={`Open backlink ${item().title}`}
                          onPress={() => openCollectionItem(item())}
                          style={{
                            minHeight: 28,
                            paddingHorizontal: 8,
                            borderRadius: radius(6),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                          }}
                        >
                          <Icon name="back" size={12} color={C.muted} />
                          <Text
                            style={[
                              { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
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

          {/* Document Canvas */}
          <View style={{ flex: 1, minWidth: 0, minHeight: 0, position: 'relative' }}>
            <View
              style={{
                flex: 1,
                minHeight: 0,
                width: '100%',
                maxWidth: stageProps.fullscreen() ? 780 : undefined,
                alignSelf: 'center',
                paddingHorizontal: stageProps.fullscreen() ? 32 : 14,
                paddingTop: stageProps.fullscreen() ? 24 : 12,
                paddingBottom: stageProps.fullscreen() ? 120 : 16,
              }}
            >
              <RichEditor
                editor={editor}
                editable={!loading()}
                placeholder="Write, or type / to insert blocks…"
                bubbleMenu={bubbleMenu()}
                onCompositionChange={({ composing: active }) => {
                  composing = active;
                  if (!active && pendingExternalText) {
                    const pending = pendingExternalText;
                    pendingExternalText = null;
                    if (!dirty()) {
                      workspaceVersion.set(pending.version);
                      diskText.set(pending.text);
                      loadMarkdownIntoEditor(pending.text);
                      publishMetaAndContext();
                    }
                  }
                }}
                onFileDragEnter={() => dropHint.set(true)}
                onFileDragLeave={() => dropHint.set(false)}
                onFileDrop={({ uris }) => {
                  dropHint.set(false);
                  handleFileUris(uris);
                }}
                onPasteFiles={({ paste }) => {
                  if (paste.uris.length > 0) handleFileUris(paste.uris);
                  for (const file of paste.files) {
                    if (file.mime.startsWith('image/') && file.data) {
                      const dataUrl = `data:${file.mime};base64,${bytesToBase64(file.data)}`;
                      editor.run(command('setImage', { src: dataUrl }));
                    }
                  }
                }}
                styles={{
                  root: {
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
                style={{ flex: 1, minHeight: 0 }}
              />
            </View>

            <If when={dropHint()}>
              <View
                style={{
                  position: 'absolute',
                  top: 12,
                  right: 12,
                  bottom: 12,
                  left: 12,
                  borderRadius: radius(12),
                  borderWidth: 2,
                  borderColor: C.accent,
                  backgroundColor: stateLayer('selected'),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...bodyTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
                  Drop image or video to embed
                </Text>
              </View>
            </If>

            <If when={slashQuery() !== null && filteredSlashItems().length > 0}>
              <View
                style={{
                  position: 'absolute',
                  left: stageProps.fullscreen() ? 40 : 16,
                  bottom: stageProps.fullscreen() ? 108 : 16,
                  width: 248,
                  maxHeight: 300,
                  ...sheetStyle(12),
                  padding: 4,
                }}
              >
                <Scroll style={{ maxHeight: 292 }}>
                  <Each of={filteredSlashItems()} key={(item) => item.id}>
                    {(item, idx) => {
                      const active = () => idx() === slashIndex();
                      return (
                        <Button
                          accessibilityLabel={item().label}
                          onPress={() => runSlashItem(item())}
                          style={{
                            minHeight: 30,
                            paddingHorizontal: 8,
                            borderRadius: radius(8),
                            backgroundColor: active() ? stateLayer('selected') : 'transparent',
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                          }}
                        >
                          <Icon
                            name={item().icon}
                            size={14}
                            color={active() ? C.accentText : C.secondary}
                          />
                          <Text
                            style={{
                              ...captionTextStyle,
                              color: C.text,
                              fontWeight: active() ? fontWeights.medium : undefined,
                            }}
                          >
                            {item().label}
                          </Text>
                        </Button>
                      );
                    }}
                  </Each>
                </Scroll>
              </View>
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}
