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
  DailyNoteError,
  dailyNoteIdForDate,
  ensureDailyNote,
  formatLocalDate,
  type DailyNoteClient,
  type DailyNoteDocument,
} from '../../../shared/dailyNote.ts';
import { formatPriorityBadge } from '../../../shared/noteMeta.ts';
import {
  buildDualTaskGroups,
  createNoteTaskIndex,
  DEFAULT_TASK_SCAN_CONCURRENCY,
  resolveFullTaskText,
  toggleNoteTaskStatusWithCas,
  toggleTaskWithCas,
  type AggregatedCheckboxTask,
  type AggregatedNoteTask,
  type TaskNoteStatus,
} from '../../../shared/noteTasks.ts';
import { matchOf } from '../../../shared/quick-search';
import { noteFolder } from '../notes';
import {
  MAX_TODO_CAPTURE_LENGTH,
  resolveQuickTodoQuery,
  shouldIncludeTaskNotesInQuickTodos,
  TODO_ADD_ID_PREFIX,
  TODO_CHECKBOX_ID_PREFIX,
  TODO_NOTE_ID_PREFIX,
  TODO_OPEN_TODAY_ID,
  TODO_STATUS_WARNING_ID,
  TODO_TOO_LONG_ID,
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

function formatTaskStatusLabel(status: TaskNoteStatus): string {
  if (status === 'done') return tr('Done');
  return status === 'in-progress' ? tr('In Progress') : tr('To Do');
}

function formatDailyError(reason: unknown): string {
  if (reason instanceof DailyNoteError) {
    if (reason.code === 'daily_note_conflict') {
      return tr('Daily note changed concurrently — please try again.');
    }
    if (reason.code === 'daily_note_append_failed') {
      return tr("Unable to add task to today's note.");
    }
    return tr('Task text cannot be empty.');
  }
  return reason instanceof Error ? reason.message : tr('Unable to save note.');
}

export function QuickTodosTool(props: { input: QuickToolInput; host: Host }) {
  const { input, host } = props;
  const summaries = signal<readonly NoteSummary[]>([]);
  const indexVersion = signal(0);
  const syncFailedCount = signal(0);
  const syncError = signal<string | null>(null);
  const taskIndex = createNoteTaskIndex();
  const inFlightKeys = new Set<string>();
  let alive = true;
  let listSeq = 0;
  let addingTask = false;
  let openingToday = false;
  let activeScanController: AbortController | null = null;
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;

  useLocalDayClock(() => input.visible());

  const todayDate = computed(() => {
    const snap = currentDaySnapshot();
    return formatLocalDate(new Date(snap.now), snap.timeZone);
  });

  const activePlan = computed(() => {
    const command = todoEntry();
    return {
      command,
      plan: resolveQuickTodoQuery(input.query(), command.keywords, input.activeEntry()),
    };
  });

  const scanActive = computed(() => input.visible() && activePlan().plan.isScoped);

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

  const upsertLocalDoc = (doc: DailyNoteDocument, statusOverride?: string) => {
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
                ...(statusOverride !== undefined ? { status: statusOverride } : {}),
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
          status: statusOverride ?? '',
          tags: [],
          links: [],
          revision: doc.revision,
          updatedAt: doc.updatedAt,
        },
        ...current,
      ]);
    }
  };

  const refreshListAndTasks = async (abortSignal?: AbortSignal) => {
    const seq = ++listSeq;
    if (abortSignal?.aborted) return;
    try {
      const res = await host.query('notes', 'list', {});
      if (!alive || abortSignal?.aborted || seq !== listSeq) return;
      const list = res?.notes ?? [];
      summaries.set(list);
      const result = await taskIndex.syncNotes(list, readDoc, {
        concurrency: DEFAULT_TASK_SCAN_CONCURRENCY,
        signal: abortSignal,
      });
      if (!alive || abortSignal?.aborted || seq !== listSeq) return;
      if (result.changed) {
        indexVersion.set(untracked(indexVersion) + 1);
      }
      syncFailedCount.set(result.failedCount);
      syncError.set(
        result.failedCount > 0
          ? result.error instanceof Error
            ? result.error.message
            : tr('Could not load tasks.')
          : null,
      );
    } catch (reason) {
      if (!alive || abortSignal?.aborted || seq !== listSeq) return;
      syncFailedCount.set(0);
      syncError.set(reason instanceof Error ? reason.message : tr('Could not load tasks.'));
      input.report(reason);
    }
  };

  const startActiveScan = () => {
    activeScanController?.abort();
    const controller = new AbortController();
    activeScanController = controller;
    void refreshListAndTasks(controller.signal);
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
      if (alive) {
        getToastStore().show({ tone: 'danger', message: formatDailyError(reason) });
      }
    } finally {
      addingTask = false;
    }
  };

  const completeCheckboxTask = async (task: AggregatedCheckboxTask) => {
    if (inFlightKeys.has(task.key)) return;
    inFlightKeys.add(task.key);
    try {
      const res = await toggleTaskWithCas(
        dailyClient,
        task.noteId,
        task.noteRevision,
        {
          checkboxOffset: task.checkboxOffset,
          lineLength: task.lineLength,
          canonicalHash: task.canonicalHash,
        },
        true,
      );
      if (!alive) return;
      if (res.ok) {
        upsertLocalDoc(res.note);
        getToastStore().show({ tone: 'info', message: tr('Marked task as done') });
      } else {
        if (res.current) upsertLocalDoc(res.current);
        getToastStore().show({
          tone: 'warning',
          message:
            res.reason === 'conflict'
              ? tr('Note changed externally — refresh and try again.')
              : tr('Task line changed in the note — list refreshed.'),
        });
        if (untracked(scanActive)) startActiveScan();
      }
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      inFlightKeys.delete(task.key);
    }
  };

  const toggleTaskNoteStatus = async (note: AggregatedNoteTask) => {
    if (inFlightKeys.has(note.key)) return;
    inFlightKeys.add(note.key);
    try {
      const nextStatus = note.status === 'done' ? 'todo' : 'done';
      const res = await toggleNoteTaskStatusWithCas(
        dailyClient,
        note.noteId,
        note.revision,
        nextStatus,
      );
      if (!alive) return;
      if (res.ok) {
        upsertLocalDoc(res.note, nextStatus);
        getToastStore().show({
          tone: 'info',
          message: nextStatus === 'done' ? tr('Marked note as done') : tr('Reopened note as To Do'),
        });
      } else {
        if (res.current) upsertLocalDoc(res.current);
        getToastStore().show({
          tone: 'warning',
          message:
            res.reason === 'status_changed'
              ? tr('Note status changed externally — list refreshed.')
              : res.reason === 'conflict'
                ? tr('Note changed externally — refresh and try again.')
                : tr('This note no longer exists.'),
        });
        if (untracked(scanActive)) startActiveScan();
      }
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      inFlightKeys.delete(note.key);
    }
  };

  const sendDraftToBaka = (draftText: string) => {
    if (!input.stageBakaDraft) return;
    void input.stageBakaDraft({ kind: 'text', text: draftText }).catch(input.report);
  };

  const resolveTaskTextOrReport = async (task: AggregatedCheckboxTask): Promise<string | null> => {
    try {
      const resolved = await resolveFullTaskText(dailyClient, task);
      if (!alive) return null;
      if (!resolved.ok) {
        getToastStore().show({
          tone: 'warning',
          message:
            resolved.reason === 'conflict'
              ? tr('Note changed externally — refresh and try again.')
              : tr('Task line changed in the note — list refreshed.'),
        });
        if (untracked(scanActive)) startActiveScan();
        return null;
      }
      return resolved.text;
    } catch (reason) {
      if (alive) input.report(reason);
      return null;
    }
  };

  const copyCheckboxTask = async (task: AggregatedCheckboxTask) => {
    const fullText = await resolveTaskTextOrReport(task);
    if (fullText === null || !alive) return;
    await Clipboard.writeText(fullText).then(input.close, input.report);
  };

  const sendCheckboxTaskToBaka = async (task: AggregatedCheckboxTask) => {
    if (!input.stageBakaDraft) return;
    const fullText = await resolveTaskTextOrReport(task);
    if (fullText === null || !alive) return;
    sendDraftToBaka(
      tr(
        'Work on task "{task}" from note "{title}" ({uri}). Please review the note and help move it forward.',
        { task: fullText, title: task.noteTitle, uri: task.noteUri },
      ),
    );
  };

  cleanup(() => {
    alive = false;
    activeScanController?.abort();
    activeScanController = null;
    const sub = watchSub;
    watchSub = null;
    void sub?.close().catch(() => undefined);
  });

  let watchRefreshRunning = false;
  let watchRefreshDirty = false;
  const scheduleWatchRefresh = () => {
    if (!alive || !untracked(scanActive)) return;
    if (watchRefreshRunning) {
      watchRefreshDirty = true;
      return;
    }
    watchRefreshRunning = true;
    void (async () => {
      try {
        do {
          watchRefreshDirty = false;
          if (!alive || !untracked(scanActive)) break;
          activeScanController?.abort();
          const controller = new AbortController();
          activeScanController = controller;
          await refreshListAndTasks(controller.signal);
        } while (watchRefreshDirty && alive && untracked(scanActive));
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
        } else if (event.kind === 'deleted' || event.kind === 'folder_deleted') {
          listSeq += 1;
          const ids = event.kind === 'deleted' ? [event.id] : event.deletedIds;
          const removed = new Set(ids);
          for (const id of ids) {
            if (taskIndex.remove(id)) changed = true;
          }
          summaries.set(untracked(summaries).filter((note) => !removed.has(note.id)));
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
        if (untracked(scanActive)) {
          scheduleWatchRefresh();
        }
      }
    } catch {
      // Refresh on entering todos scope remains active if the watch stream closes.
    }
  })();

  effect(() => {
    if (!scanActive()) {
      activeScanController?.abort();
      activeScanController = null;
      return;
    }
    startActiveScan();
    return () => {
      activeScanController?.abort();
      activeScanController = null;
    };
  });

  const activeGroups = computed(() => {
    indexVersion();
    const { command, plan } = activePlan();
    const sourceNotes = summaries().map(toTaskSourceNote);
    const snapshot = taskIndex.snapshot();
    const today = todayDate();
    const includeTaskNotes = shouldIncludeTaskNotesInQuickTodos(plan);
    const groups = buildDualTaskGroups(
      sourceNotes,
      snapshot,
      {
        completion: 'open',
        taskNoteCompletion: includeTaskNotes ? 'all' : 'none',
        query: plan.searchTerm,
      },
      today,
    );
    const openTaskNotes: AggregatedNoteTask[] = [];
    const doneTaskNotes: AggregatedNoteTask[] = [];
    if (includeTaskNotes) {
      for (const note of groups.taskNotes) {
        if (note.status === 'done') doneTaskNotes.push(note);
        else openTaskNotes.push(note);
      }
    }
    return {
      command,
      plan,
      groups,
      openTaskNotes,
      doneTaskNotes: plan.searchTerm ? doneTaskNotes : doneTaskNotes.slice(0, 10),
    };
  });

  const items = computed((): QuickItem[] => {
    const { command, plan, groups, openTaskNotes, doneTaskNotes } = activeGroups();
    if (!plan.isScoped && !plan.searchTerm) {
      return [];
    }

    const rows: QuickItem[] = [];
    const todayId = dailyNoteIdForDate(todayDate());

    if (plan.isScoped && (syncFailedCount() > 0 || syncError() !== null)) {
      rows.push({
        id: TODO_STATUS_WARNING_ID,
        title:
          syncFailedCount() > 0
            ? tr('Could not load tasks from {count} notes.', { count: syncFailedCount() })
            : tr('Could not load tasks.'),
        detail: syncError() ?? undefined,
        section: tr('Status'),
        icon: 'note',
        source: command.title,
        action: tr('Retry'),
        match: -1,
        run: () => startActiveScan(),
      });
    }

    if (plan.captureTooLong) {
      rows.push({
        id: TODO_TOO_LONG_ID,
        title: tr('Task text is too long (max {max} characters)', {
          max: MAX_TODO_CAPTURE_LENGTH,
        }),
        detail: todayId,
        section: tr('Quick Add'),
        icon: 'note',
        source: command.title,
        match: 0,
      });
    } else if (plan.captureText) {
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
      const priBadge = formatPriorityBadge(task.notePriority) ?? undefined;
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
        ...(input.stageBakaDraft
          ? [
              {
                icon: 'baka' as const,
                startsGroup: true,
                title: tr('Send to Baka'),
                shortcut: 'mod+shift+enter',
                run: () => void sendCheckboxTaskToBaka(task),
              },
            ]
          : []),
        {
          icon: 'copy',
          title: tr('Copy task'),
          run: () => void copyCheckboxTask(task),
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

    if (shouldIncludeTaskNotesInQuickTodos(plan)) {
      const buildTaskNoteItem = (
        note: AggregatedNoteTask,
        section: string,
        match: number,
      ): QuickItem => {
        const statusLabel = formatTaskStatusLabel(note.status);
        const actions: QuickAction[] = [
          {
            icon: 'edit',
            title: note.status === 'done' ? tr('Mark as incomplete') : tr('Mark as done'),
            shortcut: 'mod+shift+d',
            run: () => void toggleTaskNoteStatus(note),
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
          ...(input.stageBakaDraft
            ? [
                {
                  icon: 'baka' as const,
                  startsGroup: true,
                  title: tr('Send to Baka'),
                  shortcut: 'mod+shift+enter',
                  run: () =>
                    sendDraftToBaka(
                      tr(
                        'Start working on note "{title}" ({uri}). Please read the full note and proceed with the next steps.',
                        { title: note.title, uri: note.uri },
                      ),
                    ),
                },
              ]
            : []),
        ];
        return {
          id: TODO_NOTE_ID_PREFIX + note.noteId,
          title: note.title,
          detail: todoTaskNoteDetail(note),
          badge: todoTaskNoteBadge(note, statusLabel),
          section,
          icon: 'note',
          source: command.title,
          action: tr('Open note'),
          match,
          run: () => void input.openStageUri(note.uri).catch(input.report),
          actions,
        };
      };

      openTaskNotes.forEach((note, idx) => {
        rows.push(buildTaskNoteItem(note, tr('Task Notes'), 2000 + idx));
      });

      doneTaskNotes.forEach((note, idx) => {
        rows.push(buildTaskNoteItem(note, tr('Completed'), 2500 + idx));
      });
    }

    if (plan.isScoped && !plan.captureText && !plan.captureTooLong) {
      const hasTasks =
        groups.todayTasks.length > 0 ||
        groups.otherTasks.length > 0 ||
        openTaskNotes.length > 0 ||
        doneTaskNotes.length > 0;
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
    emptyMessage: () => {
      if (syncFailedCount() > 0) {
        return tr('Could not load tasks from {count} notes.', { count: syncFailedCount() });
      }
      if (syncError() !== null) {
        return tr('Could not load tasks.');
      }
      return tr('No open tasks yet. Type to add one to today.');
    },
    preview: (id: string): QuickPreview | undefined => {
      const { groups } = activeGroups();
      if (id === TODO_STATUS_WARNING_ID || id === TODO_TOO_LONG_ID) return undefined;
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
        const pri = formatPriorityBadge(task.notePriority);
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
        const pri = formatPriorityBadge(note.priority);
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
