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

import { cleanup, Clipboard, computed, effect, signal, untracked } from 'nsh';
import type {
  QuickAction,
  QuickEntry,
  QuickItem,
  QuickPreview,
  QuickToolInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { Host, Output } from '../../../../products/maka/workbench/app/host';
import {
  currentDaySnapshot,
  messageTime,
  useLocalDayClock,
} from '../../../../products/maka/workbench/app/localDayClock';
import { localizedKeywords, tr } from '../../../../products/maka/workbench/app/locale';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { getToastStore } from '../../../../products/maka/workbench/app/toastStore';
import {
  appendDailyTask,
  dailyNoteIdForDate,
  ensureDailyNote,
  formatLocalDate,
  type DailyNoteClient,
  type DailyNoteDocument,
} from '../../../shared/dailyNote.ts';
import {
  buildDualTaskGroups,
  createNoteTaskIndex,
  DEFAULT_TASK_SCAN_CONCURRENCY,
  formatPriorityBadgeToken,
  markNoteStatusWithRetry,
  toggleTaskWithRetry,
  type AggregatedCheckboxTask,
  type AggregatedNoteTask,
} from '../../../shared/noteTasks.ts';
import { matchOf } from '../../../shared/quick-search';
import { noteFolder } from '../notes';
import {
  formatCheckboxTaskBotDraft,
  formatTaskNoteBotDraft,
  resolveQuickTodoQuery,
  TODO_ADD_ID_PREFIX,
  TODO_CHECKBOX_ID_PREFIX,
  TODO_NOTE_ID_PREFIX,
  TODO_OPEN_TODAY_ID,
  todoCheckboxDetail,
  todoTaskNoteBadge,
  todoTaskNoteDetail,
  toTaskSourceNote,
} from '../todos';

type NoteSummary = Output<'notes', 'list'>['notes'][number];
type NoteDocument = NonNullable<Output<'notes', 'read'>['note']>;
type NotesEditOutput = Output<'notes', 'edit'>;
type NotesWatchEvent = Output<'notes', 'watch'>;

const todoKeywords = () =>
  localizedKeywords(['todo', 'todos', 'task', 'tasks'], 'launcher.keywords.todo');

export function todoEntry(): QuickEntry {
  return {
    id: 'todos',
    title: tr('Tasks'),
    icon: 'note',
    keywords: todoKeywords(),
    placeholder: tr("Search tasks or add to today's note…"),
  };
}

function formatTaskStatusLabel(status: 'todo' | 'in-progress'): string {
  return status === 'in-progress' ? tr('In Progress') : tr('To Do');
}

export function QuickTodosTool(props: { input: QuickToolInput; host: Host }) {
  const { input, host } = props;
  const summaries = signal<readonly NoteSummary[]>([]);
  const indexVersion = signal(0);
  const taskIndex = createNoteTaskIndex();
  const inFlightKeys = new Set<string>();
  let alive = true;
  let listSeq = 0;
  let syncRunning = false;
  let syncDirty = false;
  let addingTask = false;
  let openingToday = false;
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;

  useLocalDayClock(() => input.visible());

  const todayDate = computed(() => {
    const snap = currentDaySnapshot();
    return formatLocalDate(new Date(snap.now), snap.timeZone);
  });

  const readDoc = async (id: string): Promise<DailyNoteDocument | null> => {
    const res = await host.query('notes', 'read', { id });
    return (res?.note ?? null) as NoteDocument | null;
  };

  const dailyClient: DailyNoteClient = {
    read: readDoc,
    create: async (payload) => {
      const reply = (
        await host.mutation('notes', 'create', {
          id: payload.id,
          title: payload.title,
          content: payload.content,
        })
      ).reply;
      const out = settingsValue(reply) as { note?: NoteDocument } | null;
      if (!out?.note) throw new Error(tr('Unable to create note.'));
      return out.note;
    },
    edit: async (payload) => {
      const reply = (
        await host.mutation('notes', 'edit', {
          id: payload.id,
          content: payload.content,
          ...(payload.expectedRevision ? { expectedRevision: payload.expectedRevision } : {}),
        })
      ).reply;
      const out = settingsValue(reply) as NotesEditOutput | null;
      if (!out) throw new Error(tr('Unable to save note.'));
      if (out.kind === 'updated') return { kind: 'updated', note: out.note };
      if (out.kind === 'conflict') return { kind: 'conflict', current: out.current };
      return { kind: 'not_found' };
    },
  };

  const upsertLocalDoc = (doc: DailyNoteDocument) => {
    taskIndex.updateFromContent(doc.id, doc.revision, doc.content);
    indexVersion.set(untracked(indexVersion) + 1);
    const current = untracked(summaries);
    const existing = current.find((s) => s.id === doc.id);
    if (existing) {
      summaries.set(
        current.map((s) =>
          s.id === doc.id
            ? {
                ...s,
                title: doc.title,
                uri: doc.uri,
                revision: doc.revision,
                updatedAt: doc.updatedAt,
              }
            : s,
        ),
      );
    } else {
      summaries.set([
        {
          id: doc.id,
          title: doc.title,
          uri: doc.uri,
          status: '',
          tags: [],
          links: [],
          revision: doc.revision,
          updatedAt: doc.updatedAt,
        },
        ...current,
      ]);
    }
  };

  const syncTaskIndex = async () => {
    if (!alive) return;
    if (syncRunning) {
      syncDirty = true;
      return;
    }
    syncRunning = true;
    try {
      do {
        syncDirty = false;
        if (!alive) break;
        const list = untracked(summaries);
        const result = await taskIndex.syncNotes(list, readDoc, {
          concurrency: DEFAULT_TASK_SCAN_CONCURRENCY,
        });
        if (alive && result.changed) {
          indexVersion.set(untracked(indexVersion) + 1);
        }
      } while (syncDirty && alive);
    } finally {
      syncRunning = false;
    }
  };

  const refreshListAndTasks = async () => {
    const seq = ++listSeq;
    try {
      const res = await host.query('notes', 'list', {});
      if (!alive || seq !== listSeq) return;
      summaries.set(res?.notes ?? []);
      await syncTaskIndex();
    } catch (reason) {
      if (alive && seq === listSeq) input.report(reason);
    }
  };

  const openTodayNote = async () => {
    if (openingToday) return;
    openingToday = true;
    try {
      const { note } = await ensureDailyNote(dailyClient, untracked(todayDate));
      if (!alive) return;
      upsertLocalDoc(note);
      await input.openStageUri(note.uri);
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      openingToday = false;
    }
  };

  const addTaskToToday = async (text: string, openAfter: boolean) => {
    if (addingTask) return;
    addingTask = true;
    try {
      const updated = await appendDailyTask(dailyClient, text, untracked(todayDate));
      if (!alive) return;
      upsertLocalDoc(updated);
      getToastStore().show({
        tone: 'info',
        message: tr("Added to today's tasks"),
      });
      if (openAfter) {
        await input.openStageUri(updated.uri);
      } else {
        input.enter('todos', '');
      }
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      addingTask = false;
    }
  };

  const completeCheckboxTask = async (task: AggregatedCheckboxTask) => {
    if (inFlightKeys.has(task.key)) return;
    inFlightKeys.add(task.key);
    try {
      const res = await toggleTaskWithRetry(
        dailyClient,
        task.noteId,
        {
          lineIndex: task.lineIndex,
          rawLine: task.rawLine,
          occurrenceIndex: task.occurrenceIndex,
        },
        true,
      );
      if (!alive) return;
      if (res.ok) {
        upsertLocalDoc(res.note);
        getToastStore().show({ tone: 'info', message: tr('Marked task as done') });
      } else {
        getToastStore().show({
          tone: 'warning',
          message:
            res.reason === 'conflict'
              ? tr('Note changed externally — refresh and try again.')
              : res.reason === 'ambiguous'
                ? tr('Multiple identical task lines changed — open the note to update it.')
                : tr('Task line changed in the note — list refreshed.'),
        });
        void refreshListAndTasks();
      }
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      inFlightKeys.delete(task.key);
    }
  };

  const completeTaskNote = async (note: AggregatedNoteTask) => {
    if (inFlightKeys.has(note.key)) return;
    inFlightKeys.add(note.key);
    try {
      const res = await markNoteStatusWithRetry(dailyClient, note.noteId, 'done');
      if (!alive) return;
      if (res.ok) {
        upsertLocalDoc(res.note);
        summaries.set(
          untracked(summaries).map((s) =>
            s.id === note.noteId
              ? { ...s, status: 'done', revision: res.note.revision, updatedAt: res.note.updatedAt }
              : s,
          ),
        );
        getToastStore().show({ tone: 'info', message: tr('Marked note as done') });
      } else {
        getToastStore().show({
          tone: 'warning',
          message:
            res.reason === 'conflict'
              ? tr('Note changed externally — refresh and try again.')
              : tr('This note no longer exists.'),
        });
        void refreshListAndTasks();
      }
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      inFlightKeys.delete(note.key);
    }
  };

  const sendDraftToBot = (draftText: string) => {
    if (!input.stageBotDraft) return;
    void input.stageBotDraft({ kind: 'text', text: draftText }).catch(input.report);
  };

  cleanup(() => {
    alive = false;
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
          await refreshListAndTasks();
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
        let changed = false;
        if (event.kind === 'changed') {
          const cached = taskIndex.get(event.id);
          if (cached && cached.revision !== event.revision) {
            changed = taskIndex.invalidate([event.id]);
          }
        } else if (event.kind === 'deleted') {
          listSeq += 1;
          changed = taskIndex.remove(event.id);
          summaries.set(untracked(summaries).filter((note) => note.id !== event.id));
        } else if (event.kind === 'moved') {
          listSeq += 1;
          changed = taskIndex.move(event.fromId, event.toId, event.revision);
        } else if (event.kind === 'folder_moved') {
          listSeq += 1;
          for (const moved of event.movedNotes) {
            if (taskIndex.move(moved.fromId, moved.toId, moved.revision)) changed = true;
          }
        }
        if (changed) {
          indexVersion.set(untracked(indexVersion) + 1);
        }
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
      void refreshListAndTasks();
    }
  });

  const activeGroups = computed(() => {
    indexVersion();
    const command = todoEntry();
    const plan = resolveQuickTodoQuery(input.query(), command.keywords, input.activeEntry());
    const sourceNotes = summaries().map(toTaskSourceNote);
    const groups = buildDualTaskGroups(
      sourceNotes,
      taskIndex.snapshot(),
      { completion: 'open', query: plan.searchTerm },
      todayDate(),
    );
    return { command, plan, groups };
  });

  const items = computed((): QuickItem[] => {
    const { command, plan, groups } = activeGroups();
    if (!plan.isScoped && !plan.searchTerm) {
      return [];
    }

    const rows: QuickItem[] = [];
    const todayId = dailyNoteIdForDate(todayDate());

    if (plan.captureText) {
      const text = plan.captureText;
      rows.push({
        id: TODO_ADD_ID_PREFIX + text,
        title: `${tr("Add to today's tasks")} · ${text}`,
        detail: todayId,
        section: tr('Quick Add'),
        icon: 'note',
        source: command.title,
        action: tr('Add'),
        match: 0,
        run: () => void addTaskToToday(text, false),
        actions: [
          {
            icon: 'note',
            title: tr("Add and open today's note"),
            run: () => void addTaskToToday(text, true),
          },
          {
            icon: 'note',
            title: tr("Open today's note"),
            shortcut: 'mod+shift+t',
            run: () => void openTodayNote(),
          },
        ],
      });
    }

    const buildCheckboxItem = (
      task: AggregatedCheckboxTask,
      section: string,
      scopedMatch: number,
    ): QuickItem => {
      const priBadge = formatPriorityBadgeToken(task.notePriority) ?? undefined;
      const homeMatch =
        matchOf([task.text, task.noteTitle, ...task.noteTags], plan.searchTerm) ?? 3;
      const actions: QuickAction[] = [
        {
          icon: 'edit',
          title: tr('Mark as done'),
          shortcut: 'mod+shift+d',
          run: () => void completeCheckboxTask(task),
        },
        {
          icon: 'note',
          title: tr('Open note'),
          run: () => void input.openStageUri(task.noteUri).catch(input.report),
        },
        {
          icon: 'note',
          title: tr("Open today's note"),
          shortcut: 'mod+shift+t',
          run: () => void openTodayNote(),
        },
        ...(input.stageBotDraft
          ? [
              {
                icon: 'bot' as const,
                startsGroup: true,
                title: tr('Send to Maka Bot'),
                shortcut: 'mod+shift+enter',
                run: () => sendDraftToBot(formatCheckboxTaskBotDraft(task)),
              },
            ]
          : []),
        {
          icon: 'copy',
          title: tr('Copy task'),
          run: () => void Clipboard.writeText(task.text).then(input.close, input.report),
        },
      ];
      return {
        id: TODO_CHECKBOX_ID_PREFIX + task.key,
        title: task.text,
        detail: task.isToday ? todayId : todoCheckboxDetail(task),
        badge: priBadge,
        section,
        icon: 'note',
        source: command.title,
        action: tr('Open note'),
        match: plan.isScoped ? scopedMatch : homeMatch,
        run: () => void input.openStageUri(task.noteUri).catch(input.report),
        actions,
      };
    };

    groups.todayTasks.forEach((task, idx) => {
      rows.push(buildCheckboxItem(task, tr('Today'), 10 + idx));
    });

    groups.otherTasks.forEach((task, idx) => {
      rows.push(buildCheckboxItem(task, tr('Other Notes'), 1000 + idx));
    });

    groups.taskNotes.forEach((note, idx) => {
      const statusLabel = formatTaskStatusLabel(note.status);
      const homeMatch = matchOf([note.title, note.noteId, ...note.tags], plan.searchTerm) ?? 3;
      const actions: QuickAction[] = [
        {
          icon: 'edit',
          title: tr('Mark as done'),
          shortcut: 'mod+shift+d',
          run: () => void completeTaskNote(note),
        },
        {
          icon: 'note',
          title: tr('Open note'),
          run: () => void input.openStageUri(note.uri).catch(input.report),
        },
        {
          icon: 'note',
          title: tr("Open today's note"),
          shortcut: 'mod+shift+t',
          run: () => void openTodayNote(),
        },
        ...(input.stageBotDraft
          ? [
              {
                icon: 'bot' as const,
                startsGroup: true,
                title: tr('Send to Maka Bot'),
                shortcut: 'mod+shift+enter',
                run: () => sendDraftToBot(formatTaskNoteBotDraft(note)),
              },
            ]
          : []),
      ];
      rows.push({
        id: TODO_NOTE_ID_PREFIX + note.noteId,
        title: note.title,
        detail: todoTaskNoteDetail(note),
        badge: todoTaskNoteBadge(note, statusLabel),
        section: tr('Task Notes'),
        icon: 'note',
        source: command.title,
        action: tr('Open note'),
        match: plan.isScoped ? 2000 + idx : homeMatch,
        run: () => void input.openStageUri(note.uri).catch(input.report),
        actions,
      });
    });

    if (plan.isScoped && !plan.captureText) {
      const hasTasks =
        groups.todayTasks.length > 0 || groups.otherTasks.length > 0 || groups.taskNotes.length > 0;
      rows.push({
        id: TODO_OPEN_TODAY_ID,
        title: tr("Open today's note"),
        detail: todayId,
        section: tr('Daily Note'),
        icon: 'note',
        source: command.title,
        action: tr('Open'),
        match: hasTasks ? 3000 : 0,
        run: () => void openTodayNote(),
      });
    }

    return rows;
  });

  input.attach({
    entries: () => [todoEntry()],
    items,
    emptyMessage: () => tr('No open tasks yet. Type to add one to today.'),
    preview: (id: string): QuickPreview | undefined => {
      const { groups } = activeGroups();
      if (id.startsWith(TODO_ADD_ID_PREFIX)) {
        const taskText = id.slice(TODO_ADD_ID_PREFIX.length);
        return {
          text: `- [ ] ${taskText}`,
          fields: [{ label: tr('Daily Note'), value: dailyNoteIdForDate(todayDate()) }],
        };
      }
      if (id === TODO_OPEN_TODAY_ID) {
        return {
          text: `# ${todayDate()}`,
          fields: [{ label: tr('Daily Note'), value: dailyNoteIdForDate(todayDate()) }],
        };
      }
      if (id.startsWith(TODO_CHECKBOX_ID_PREFIX)) {
        const key = id.slice(TODO_CHECKBOX_ID_PREFIX.length);
        const task =
          groups.todayTasks.find((t) => t.key === key) ??
          groups.otherTasks.find((t) => t.key === key);
        if (!task) return undefined;
        const fields: { label: string; value: string }[] = [
          { label: tr('Note'), value: task.noteTitle },
        ];
        const folder = noteFolder(task.noteId);
        if (folder) fields.push({ label: tr('Folder'), value: folder });
        const pri = formatPriorityBadgeToken(task.notePriority);
        if (pri) fields.push({ label: tr('Priority'), value: pri });
        if (task.noteTags.length > 0) {
          fields.push({
            label: tr('Tags'),
            value: task.noteTags.map((tag) => `#${tag}`).join(' '),
          });
        }
        if (task.noteUpdatedAt > 0) {
          fields.push({ label: tr('Updated'), value: messageTime(task.noteUpdatedAt) });
        }
        return {
          text: task.text,
          fields,
        };
      }
      if (id.startsWith(TODO_NOTE_ID_PREFIX)) {
        const noteId = id.slice(TODO_NOTE_ID_PREFIX.length);
        const note = groups.taskNotes.find((n) => n.noteId === noteId);
        if (!note) return undefined;
        const fields: { label: string; value: string }[] = [
          { label: tr('Status'), value: formatTaskStatusLabel(note.status) },
        ];
        const pri = formatPriorityBadgeToken(note.priority);
        if (pri) fields.push({ label: tr('Priority'), value: pri });
        const folder = noteFolder(note.noteId);
        if (folder) fields.push({ label: tr('Folder'), value: folder });
        if (note.tags.length > 0) {
          fields.push({
            label: tr('Tags'),
            value: note.tags.map((tag) => `#${tag}`).join(' '),
          });
        }
        if (note.updatedAt > 0) {
          fields.push({ label: tr('Updated'), value: messageTime(note.updatedAt) });
        }
        return {
          text: note.title,
          fields,
        };
      }
      return undefined;
    },
  });

  return null;
}
