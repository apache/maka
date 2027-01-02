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

import { cleanup, Clipboard, computed, effect, signal, untracked, type JSX } from 'nsh';
import type {
  UiEmbeddedViewProps,
  UiModule,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickPanelView,
  quickToolView,
  type QuickAction,
  type QuickEntry,
  type QuickItem,
  type QuickPanelInput,
  type QuickPreview,
  type QuickToolInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createHost, type Host, type Output } from '../../../../products/maka/workbench/app/host';
import { messageTime } from '../../../../products/maka/workbench/app/localDayClock';
import { localizedKeywords, tr } from '../../../../products/maka/workbench/app/locale';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { afterKeyword, search } from '../../../shared/quick-search';
import {
  type CaptureDraftState,
  type CaptureSaveAction,
  collectUniqueNoteFolders,
  createEmptyCaptureDraft,
  DEFAULT_CAPTURE_FOLDER,
  initialNoteMarkdown,
  invalidatePreviewCache,
  MAX_NOTE_TITLE_LENGTH,
  noteFolder,
  noteSearchTerms,
  noteSummaryDetail,
  stripFrontmatter,
  stripFrontmatterForCopy,
  suggestedCaptureFolders,
  upsertPreviewCache,
} from '../notes';
import { QuickNoteCapturePanel } from './capturePanel';
import { QuickTodosTool } from './todos';

type NoteSummary = Output<'notes', 'list'>['notes'][number];
type NoteDocument = NonNullable<Output<'notes', 'read'>['note']>;
type NoteSearchHit = Output<'notes', 'search'>['notes'][number];
type NotesWatchEvent = Output<'notes', 'watch'>;

interface CachedPreview {
  readonly revision: string;
  readonly satisfiedRevision: string;
  readonly previewBody: string;
  readonly copyBody: string;
}

interface SearchHitState {
  readonly query: string;
  readonly hits: readonly NoteSearchHit[];
}

interface CapturePanelParams {
  readonly initialTitle?: string;
}

interface QuickNotesBridge {
  folders: () => readonly string[];
}

const SEARCH_DEBOUNCE_MS = 120;
const noteKeywords = () => localizedKeywords(['note', 'notes', 'wiki'], 'launcher.keywords.note');

function noteEntry(): QuickEntry {
  return {
    id: 'notes',
    title: tr('Notes'),
    icon: 'note',
    keywords: noteKeywords(),
  };
}

function UnavailableNotesTool(props: { input: QuickToolInput }) {
  props.input.attach({
    entries: () => [],
    items: () => [],
  });
  return null;
}

function QuickNotesTool(props: { input: QuickToolInput; host: Host; bridge: QuickNotesBridge }) {
  const { input, host, bridge } = props;
  const summaries = signal<readonly NoteSummary[]>([]);
  const listedFolders = signal<readonly string[]>([]);
  const contentHits = signal<SearchHitState>({ query: '', hits: [] });
  const previewCache = signal<ReadonlyMap<string, CachedPreview>>(new Map());
  const inFlightReads = new Map<string, { revision: string }>();
  let alive = true;
  let creatingNote = false;
  let listSeq = 0;
  let searchSeq = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;

  const currentSearchTerm = (): string => {
    const rawQuery = input.query();
    const command = noteEntry();
    const scoped = afterKeyword(rawQuery, command.keywords);
    const term = (scoped ?? rawQuery).trim();
    return term.length >= (scoped !== null ? 1 : 2) ? term : '';
  };

  const refreshList = async () => {
    const seq = ++listSeq;
    try {
      const res = await host.query('notes', 'list', {});
      if (!alive || seq !== listSeq) return;
      summaries.set(res?.notes ?? []);
      listedFolders.set(res?.folders ?? []);
    } catch (reason) {
      if (alive && seq === listSeq) input.report(reason);
    }
  };

  const runContentSearch = async (term: string): Promise<void> => {
    const seq = ++searchSeq;
    if (!term) {
      contentHits.set({ query: '', hits: [] });
      return;
    }
    try {
      const res = (await host.query('notes', 'search', { query: term, limit: 12 })) as {
        notes?: NoteSearchHit[];
      } | null;
      if (!alive || seq !== searchSeq) return;
      contentHits.set({ query: term, hits: res?.notes ?? [] });
    } catch {
      if (alive && seq === searchSeq) contentHits.set({ query: term, hits: [] });
    }
  };

  const dropIdsFromHits = (ids: readonly string[]) => {
    const idSet = new Set(ids);
    const current = untracked(contentHits);
    if (current.hits.length === 0) return;
    const filtered = current.hits.filter((hit) => !idSet.has(hit.id));
    if (filtered.length !== current.hits.length) {
      contentHits.set({ query: current.query, hits: filtered });
    }
  };

  const previewNote = (id: string) =>
    summaries().find((note) => note.id === id) ?? contentHits().hits.find((hit) => hit.id === id);

  const dropPreviewIds = (ids: readonly string[]) => {
    for (const id of ids) inFlightReads.delete(id);
    const next = invalidatePreviewCache(untracked(previewCache), ids);
    if (next) previewCache.set(next);
  };

  const loadPreview = async (id: string, requestedRevision: string) => {
    if (!alive || inFlightReads.get(id)?.revision === requestedRevision) return;
    const request = { revision: requestedRevision };
    inFlightReads.set(id, request);
    try {
      const res = await host.query('notes', 'read', { id });
      if (
        !alive ||
        inFlightReads.get(id) !== request ||
        untracked(() => previewNote(id)?.revision) !== requestedRevision
      )
        return;
      const doc = res?.note;
      if (!doc) {
        dropPreviewIds([id]);
        return;
      }
      const previewBody = stripFrontmatter(doc.content);
      const copyBody = stripFrontmatterForCopy(doc.content);
      const existing = untracked(previewCache).get(id);
      if (
        !existing ||
        existing.revision !== doc.revision ||
        existing.satisfiedRevision !== requestedRevision ||
        existing.previewBody !== previewBody ||
        existing.copyBody !== copyBody
      ) {
        previewCache.set(
          upsertPreviewCache(untracked(previewCache), id, {
            revision: doc.revision,
            satisfiedRevision: requestedRevision,
            previewBody,
            copyBody,
          }),
        );
      }
      const list = untracked(summaries);
      if (list.some((note) => note.id === id && note.revision !== doc.revision)) {
        summaries.set(
          list.map((note) =>
            note.id === id
              ? { ...note, title: doc.title, revision: doc.revision, updatedAt: doc.updatedAt }
              : note,
          ),
        );
      }
    } catch {
      // Preview stays metadata-only when a transient read fails.
    } finally {
      if (inFlightReads.get(id) === request) inFlightReads.delete(id);
    }
  };

  const readNoteForCopy = async (note: NoteSummary): Promise<string> => {
    const cached = untracked(previewCache).get(note.id);
    if (
      cached &&
      (cached.revision === note.revision || cached.satisfiedRevision === note.revision)
    ) {
      return cached.copyBody;
    }
    const res = await host.query('notes', 'read', { id: note.id });
    const doc = res?.note;
    if (!doc) throw new Error(tr('Note not found'));
    const current = untracked(() => previewNote(note.id));
    if (!alive || !current) throw new Error(tr('Note not found'));
    if (current.revision !== note.revision && current.revision !== doc.revision) {
      throw new Error(tr('Note changed externally — refresh and try again.'));
    }
    const previewBody = stripFrontmatter(doc.content);
    const copyBody = stripFrontmatterForCopy(doc.content);
    previewCache.set(
      upsertPreviewCache(untracked(previewCache), note.id, {
        revision: doc.revision,
        satisfiedRevision: current.revision,
        previewBody,
        copyBody,
      }),
    );
    return copyBody;
  };

  const createNote = async (title: string, openAfter: boolean) => {
    if (creatingNote) return;
    creatingNote = true;
    try {
      const attempt = await host.mutation('notes', 'create', {
        title,
        content: initialNoteMarkdown(title),
      });
      const out = settingsValue(attempt.reply) as { note?: NoteDocument } | undefined;
      const created = out?.note;
      if (!created) throw new Error(tr('Could not create note'));
      if (untracked(input.visible)) void refreshList();
      if (openAfter) {
        await input.openStageUri(created.uri);
      } else {
        input.close();
      }
    } catch (reason) {
      input.report(reason);
    } finally {
      creatingNote = false;
    }
  };

  const deleteNote = async (id: string) => {
    try {
      settingsValue((await host.mutation('notes', 'delete', { id })).reply);
      dropPreviewIds([id]);
      dropIdsFromHits([id]);
      summaries.set(untracked(summaries).filter((note) => note.id !== id));
    } catch (reason) {
      input.report(reason);
    }
  };

  bridge.folders = () => suggestedCaptureFolders(summaries(), listedFolders(), 4);

  cleanup(() => {
    alive = false;
    bridge.folders = () => [];
    if (searchTimer !== null) clearTimeout(searchTimer);
    const sub = watchSub;
    watchSub = null;
    void sub?.close().catch(() => undefined);
  });

  let watchRefreshRunning = false;
  let watchRefreshDirty = false;
  const scheduleWatchRefresh = () => {
    if (!alive || !untracked(input.visible)) return;
    if (watchRefreshRunning) {
      watchRefreshDirty = true;
      return;
    }
    watchRefreshRunning = true;
    void (async () => {
      try {
        do {
          watchRefreshDirty = false;
          if (!alive || !untracked(input.visible)) break;
          const activeTerm = untracked(currentSearchTerm);
          await Promise.all([
            refreshList(),
            activeTerm && searchTimer === null ? runContentSearch(activeTerm) : Promise.resolve(),
          ]);
        } while (watchRefreshDirty && alive && untracked(input.visible));
      } finally {
        watchRefreshRunning = false;
      }
    })();
  };

  void (async () => {
    try {
      const sub = await host.subscribe('notes', 'watch', {});
      if (!alive) {
        void sub.close().catch(() => undefined);
        return;
      }
      watchSub = sub;
      while (alive && watchSub === sub) {
        const event = (await sub.next()) as NotesWatchEvent | null;
        if (!event || !alive) break;
        if (event.kind === 'changed') {
          dropPreviewIds([event.id]);
        } else if (event.kind === 'deleted' || event.kind === 'folder_deleted') {
          listSeq += 1;
          const ids = event.kind === 'deleted' ? [event.id] : event.deletedIds;
          const removed = new Set(ids);
          searchSeq += 1;
          dropPreviewIds(ids);
          dropIdsFromHits(ids);
          summaries.set(untracked(summaries).filter((note) => !removed.has(note.id)));
        } else if (event.kind === 'moved') {
          listSeq += 1;
          searchSeq += 1;
          dropPreviewIds([event.fromId, event.toId]);
          dropIdsFromHits([event.fromId]);
        } else if (event.kind === 'folder_moved') {
          listSeq += 1;
          searchSeq += 1;
          const affected = event.movedNotes.flatMap((m) => [m.fromId, m.toId]);
          dropPreviewIds(affected);
          dropIdsFromHits(event.movedNotes.map((m) => m.fromId));
        }
        // Only scan summaries or re-run search while the launcher is visible;
        // hidden launchers refresh on the next open.
        if (untracked(input.visible)) {
          scheduleWatchRefresh();
        }
      }
    } catch {
      // Refresh on launcher open remains active if the watch stream closes.
    }
  })();

  effect(() => {
    if (input.visible()) {
      void refreshList();
    }
  });

  effect(() => {
    const visible = input.visible();
    const term = currentSearchTerm();
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    if (!visible || !term) {
      searchSeq += 1;
      contentHits.set({ query: '', hits: [] });
      return;
    }
    searchTimer = setTimeout(() => {
      searchTimer = null;
      void runContentSearch(term);
    }, SEARCH_DEBOUNCE_MS);
  });

  const items = computed((): QuickItem[] => {
    const list = summaries();
    const query = input.query();
    const command = noteEntry();
    const scoped = afterKeyword(query, command.keywords);
    const activeTerm = currentSearchTerm();
    const localMatches = search(
      list,
      query,
      command.keywords,
      (note) => noteSearchTerms(note),
      true,
    );

    const hitsState = contentHits();
    const freshHits = activeTerm && hitsState.query === activeTerm ? hitsState.hits : [];
    const snippetsById = new Map<string, string>();
    const remoteOnly: NoteSearchHit[] = [];
    const seenIds = new Set(localMatches.map(({ item }) => item.id));
    for (const hit of freshHits) {
      const firstSnippet = hit.matches?.[0]?.snippet;
      if (firstSnippet) snippetsById.set(hit.id, firstSnippet);
      if (!seenIds.has(hit.id)) {
        seenIds.add(hit.id);
        remoteOnly.push(hit);
      }
    }

    const toQuickItem = (note: NoteSummary, match: number): QuickItem => ({
      id: note.id,
      title: note.title,
      detail: noteSummaryDetail(note, snippetsById.get(note.id)),
      match,
      remembered: true,
      icon: 'note',
      source: command.title,
      action: tr('Open'),
      run: () => void input.openStageUri(note.uri).catch(input.report),
      actions: async (): Promise<readonly QuickAction[]> => [
        {
          icon: 'copy',
          title: tr('Copy content'),
          run: () =>
            void readNoteForCopy(note)
              .then((body) => Clipboard.writeText(body))
              .then(input.close, input.report),
        },
        {
          icon: 'minus',
          startsGroup: true,
          title: tr('Delete'),
          confirm: tr('Delete note'),
          run: () => void deleteNote(note.id),
        },
      ],
    });

    const rows: QuickItem[] = [
      ...localMatches.map(({ item, match }) => toQuickItem(item, match)),
      ...remoteOnly.map((hit) => toQuickItem(hit, 3)),
    ];

    const openCapturePanel = (initialTitle = '') => {
      void input.openPanel('capture', { params: { initialTitle } satisfies CapturePanelParams });
    };

    const createTitle = scoped?.trim() ?? '';
    const exactTitleMatch =
      createTitle.length > 0 &&
      list.some((note) => note.title.trim().toLowerCase() === createTitle.toLowerCase());

    if (scoped !== null && createTitle.length === 0) {
      rows.unshift({
        id: 'capture:new',
        title: tr('Quick capture note'),
        detail: tr('Title, body, folder, and tags'),
        icon: 'note',
        source: command.title,
        action: tr('Capture'),
        match: 0,
        run: () => openCapturePanel(''),
      });
    } else if (
      scoped !== null &&
      createTitle.length > 0 &&
      createTitle.length <= MAX_NOTE_TITLE_LENGTH
    ) {
      if (!exactTitleMatch) {
        rows.push({
          id: 'create:' + createTitle,
          title: tr('Create note') + ' · ' + createTitle,
          icon: 'note',
          source: command.title,
          action: tr('Create and open'),
          match: rows.length === 0 ? 0 : 10,
          run: () => void createNote(createTitle, true),
          actions: async (): Promise<readonly QuickAction[]> => [
            {
              icon: 'edit',
              title: tr('Capture with body & tags'),
              run: () => openCapturePanel(createTitle),
            },
            {
              icon: 'note',
              title: tr('Create without switching'),
              run: () => void createNote(createTitle, false),
            },
          ],
        });
      }
      rows.push({
        id: 'capture:' + createTitle,
        title: tr('Quick capture') + ' · ' + createTitle,
        detail: tr('Title, body, folder, and tags'),
        icon: 'note',
        source: command.title,
        action: tr('Capture'),
        match: rows.length === 0 ? 0 : 11,
        run: () => openCapturePanel(createTitle),
      });
    }

    return rows;
  });

  input.attach({
    entries: () => [noteEntry()],
    items,
    preview: (id: string): QuickPreview | undefined => {
      if (id.startsWith('create:')) return undefined;
      if (id.startsWith('capture:')) {
        const folders = collectUniqueNoteFolders(summaries(), listedFolders());
        const fields: { label: string; value: string }[] = [
          { label: tr('Action'), value: tr('Quick capture') },
          { label: tr('Folder'), value: DEFAULT_CAPTURE_FOLDER },
        ];
        if (folders.length > 0) {
          fields.push({ label: tr('Folders'), value: folders.slice(0, 3).join(', ') });
        }
        return {
          text: tr('Title, body, folder, and tags'),
          fields,
        };
      }
      const note = previewNote(id);
      if (!note) return undefined;
      const cache = previewCache();
      const cached = cache.get(id);
      const current =
        cached?.revision === note.revision || cached?.satisfiedRevision === note.revision;
      if (!current) {
        // Schedule lazy read outside the reactive computed read.
        queueMicrotask(() => void loadPreview(id, note.revision));
      }
      const fields: { label: string; value: string }[] = [];
      const folder = noteFolder(note.id);
      if (folder) fields.push({ label: tr('Folder'), value: folder });
      if (note.tags.length > 0)
        fields.push({ label: tr('Tags'), value: note.tags.map((t) => `#${t}`).join(' ') });
      if (note.updatedAt > 0)
        fields.push({ label: tr('Updated'), value: messageTime(note.updatedAt) });
      return {
        text: current ? cached.previewBody : '',
        fields,
      };
    },
  });

  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const notes = context.services.notes?.[0];
  const host = notes ? createHost(context.application) : null;
  const bridge: QuickNotesBridge = {
    folders: () => [],
  };
  // Persist uncommitted capture draft and single-flight save state under the same plugin scope
  // across launcher blur/unmount cycles.
  const captureDraft = signal<CaptureDraftState>(createEmptyCaptureDraft());
  const captureSavingAction = signal<CaptureSaveAction>(null);
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          host ? (
            <QuickNotesTool input={input} host={host} bridge={bridge} />
          ) : (
            <UnavailableNotesTool input={input} />
          ),
      },
      todos: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          host ? (
            <QuickTodosTool input={input} host={host} />
          ) : (
            <UnavailableNotesTool input={input} />
          ),
      },
      capture: {
        kind: 'view',
        contract: quickPanelView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickPanelInput, JSX.Element>) => {
          if (!host) {
            input.back();
            return null;
          }
          const params = input.params as CapturePanelParams | undefined;
          return (
            <QuickNoteCapturePanel
              host={host}
              draft={captureDraft}
              savingAction={captureSavingAction}
              initialTitle={params?.initialTitle}
              folders={() => bridge.folders()}
              back={input.back}
              close={() => {
                if (input.close) input.close();
                else input.back();
              }}
              openStageUri={input.openStageUri}
            />
          );
        },
      },
    },
  };
};
