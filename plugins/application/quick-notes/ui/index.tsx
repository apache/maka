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
  quickToolView,
  type QuickAction,
  type QuickEntry,
  type QuickItem,
  type QuickPreview,
  type QuickToolInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createHost, type Host, type Output } from '../../../../products/maka/workbench/app/host';
import { localizedKeywords, messageTime, tr } from '../../../../products/maka/workbench/app/locale';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { afterKeyword, search } from '../../../shared/quick-search';
import {
  initialNoteMarkdown,
  invalidatePreviewCache,
  MAX_NOTE_TITLE_LENGTH,
  noteFolder,
  noteSearchTerms,
  noteSummaryDetail,
  stripFrontmatter,
  upsertPreviewCache,
} from '../notes';

type NoteSummary = Output<'notes', 'list'>['notes'][number];
type NoteDocument = NonNullable<Output<'notes', 'read'>['note']>;
type NoteSearchHit = Output<'notes', 'search'>['notes'][number];
type NotesWatchEvent = Output<'notes', 'watch'>;

interface CachedPreview {
  readonly revision: string;
  readonly body: string;
}

const SEARCH_DEBOUNCE_MS = 120;
const noteKeywords = () => localizedKeywords(['note', 'notes'], 'launcher.keywords.note');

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

function QuickNotesTool(props: { input: QuickToolInput; host: Host }) {
  const { input, host } = props;
  const summaries = signal<readonly NoteSummary[]>([]);
  const contentHits = signal<readonly NoteSearchHit[]>([]);
  const previewCache = signal<ReadonlyMap<string, CachedPreview>>(new Map());
  const inFlightReads = new Set<string>();
  let alive = true;
  let searchSeq = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;

  const refreshList = async () => {
    try {
      const res = await host.query('notes', 'list', {});
      if (!alive) return;
      summaries.set(res?.notes ?? []);
    } catch (reason) {
      if (alive) input.report(reason);
    }
  };

  const dropPreviewIds = (ids: readonly string[]) => {
    const next = invalidatePreviewCache(untracked(previewCache), ids);
    if (next) previewCache.set(next);
  };

  const loadPreview = async (id: string) => {
    if (!alive || inFlightReads.has(id)) return;
    inFlightReads.add(id);
    try {
      const res = await host.query('notes', 'read', { id });
      if (!alive) return;
      const doc = res?.note;
      if (!doc) {
        dropPreviewIds([id]);
        return;
      }
      previewCache.set(
        upsertPreviewCache(untracked(previewCache), id, {
          revision: doc.revision,
          body: stripFrontmatter(doc.content),
        }),
      );
    } catch {
      // Preview stays metadata-only when a transient read fails.
    } finally {
      inFlightReads.delete(id);
    }
  };

  const readNoteBody = async (note: NoteSummary): Promise<string> => {
    const cached = untracked(previewCache).get(note.id);
    if (cached && cached.revision === note.revision) return cached.body;
    const res = await host.query('notes', 'read', { id: note.id });
    const doc = res?.note;
    if (!doc) throw new Error(tr('Note not found'));
    const body = stripFrontmatter(doc.content);
    previewCache.set(
      upsertPreviewCache(untracked(previewCache), note.id, {
        revision: doc.revision,
        body,
      }),
    );
    return body;
  };

  const createNote = async (title: string, openInStage: boolean) => {
    try {
      const attempt = await host.settingsMutation('notes', 'create', {
        title,
        content: initialNoteMarkdown(title),
      });
      const out = settingsValue(attempt.reply) as { note?: NoteDocument } | undefined;
      const created = out?.note;
      if (!created) throw new Error('Unable to create note on Host.');
      void refreshList();
      if (openInStage) {
        await input.openStageUri(created.uri);
      } else {
        input.close();
      }
    } catch (reason) {
      input.report(reason);
    }
  };

  const deleteNote = async (id: string) => {
    try {
      settingsValue((await host.settingsMutation('notes', 'delete', { id })).reply);
      dropPreviewIds([id]);
      summaries.set(untracked(summaries).filter((note) => note.id !== id));
    } catch (reason) {
      input.report(reason);
    }
  };

  cleanup(() => {
    alive = false;
    if (searchTimer !== null) clearTimeout(searchTimer);
    const sub = watchSub;
    watchSub = null;
    void sub?.close().catch(() => undefined);
  });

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
        if (event.kind === 'changed' || event.kind === 'deleted') {
          dropPreviewIds([event.id]);
        } else if (event.kind === 'moved') {
          dropPreviewIds([event.fromId, event.toId]);
        } else if (event.kind === 'folder_moved') {
          dropPreviewIds(event.movedNotes.flatMap((m) => [m.fromId, m.toId]));
        }
        void refreshList();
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
    const rawQuery = input.query();
    const command = noteEntry();
    const scoped = afterKeyword(rawQuery, command.keywords);
    const term = (scoped ?? rawQuery).trim();
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    const seq = ++searchSeq;
    if (!visible || term.length < (scoped !== null ? 1 : 2)) {
      contentHits.set([]);
      return;
    }
    searchTimer = setTimeout(() => {
      searchTimer = null;
      void host
        .query('notes', 'search', { query: term, limit: 12 })
        .then((res) => {
          if (!alive || seq !== searchSeq) return;
          contentHits.set(res?.notes ?? []);
        })
        .catch(() => {
          if (alive && seq === searchSeq) contentHits.set([]);
        });
    }, SEARCH_DEBOUNCE_MS);
  });

  const items = computed((): QuickItem[] => {
    const list = summaries();
    const query = input.query();
    const command = noteEntry();
    const scoped = afterKeyword(query, command.keywords);
    const localMatches = search(
      list,
      query,
      command.keywords,
      (note) => noteSearchTerms(note),
      true,
    );

    const snippetsById = new Map<string, string>();
    const remoteOnly: NoteSearchHit[] = [];
    const seenIds = new Set(localMatches.map(({ item }) => item.id));
    for (const hit of contentHits()) {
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
          icon: 'note',
          title: tr('Open'),
          run: () => void input.openStageUri(note.uri).catch(input.report),
        },
        {
          icon: 'copy',
          title: tr('Copy content'),
          run: () =>
            void readNoteBody(note)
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

    const createTitle = scoped?.trim() ?? '';
    const exactTitleMatch =
      createTitle.length > 0 &&
      list.some((note) => note.title.trim().toLowerCase() === createTitle.toLowerCase());
    if (
      scoped !== null &&
      createTitle.length > 0 &&
      createTitle.length <= MAX_NOTE_TITLE_LENGTH &&
      !exactTitleMatch
    ) {
      rows.push({
        id: 'create:' + createTitle,
        title: tr('Create note') + ' · ' + createTitle,
        icon: 'note',
        source: command.title,
        action: tr('Create note'),
        match: rows.length === 0 ? 0 : 10,
        run: () => void createNote(createTitle, true),
        actions: async (): Promise<readonly QuickAction[]> => [
          {
            icon: 'note',
            title: tr('Create and open'),
            run: () => void createNote(createTitle, true),
          },
          {
            icon: 'note',
            title: tr('Create without switching'),
            run: () => void createNote(createTitle, false),
          },
        ],
      });
    }

    return rows;
  });

  input.attach({
    entries: () => [noteEntry()],
    items,
    preview: (id: string): QuickPreview | undefined => {
      if (id.startsWith('create:')) return undefined;
      const note =
        summaries().find((candidate) => candidate.id === id) ??
        contentHits().find((hit) => hit.id === id);
      if (!note) return undefined;
      const cache = previewCache();
      const cached = cache.get(id);
      if (!cached || cached.revision !== note.revision) {
        // Schedule lazy read outside the reactive computed read.
        queueMicrotask(() => void loadPreview(id));
      }
      const fields: { label: string; value: string }[] = [];
      const folder = noteFolder(note.id);
      if (folder) fields.push({ label: tr('Folder'), value: folder });
      if (note.tags.length > 0)
        fields.push({ label: tr('Tags'), value: note.tags.map((t) => `#${t}`).join(' ') });
      if (note.updatedAt > 0)
        fields.push({ label: tr('Updated'), value: messageTime(note.updatedAt) });
      return {
        text: cached?.body ?? '',
        fields,
      };
    },
  });

  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const notes = context.services.notes?.[0];
  const host = notes ? createHost(context.application) : null;
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          host ? (
            <QuickNotesTool input={input} host={host} />
          ) : (
            <UnavailableNotesTool input={input} />
          ),
      },
    },
  };
};
