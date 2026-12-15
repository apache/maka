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

import { computed, Scroll, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import {
  Button,
  C,
  bodyTextStyle,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
  textTooltip,
} from '../../../../products/maka/workbench/app/ui';
import { appendDailyTask, normalizeTaskText } from '../../../shared/dailyNote.ts';
import {
  buildDualTaskGroups,
  formatPriorityBadgeToken,
  markNoteStatusWithRetry,
  normalizePriorityToken,
  normalizeTagToken,
  priorityRankOf,
  toggleTaskWithRetry,
  type AggregatedCheckboxTask,
  type AggregatedNoteTask,
  type TaskCompletionFilter,
} from '../../../shared/noteTasks.ts';
import { formatNoteStatusLabel } from './NotesSidebar';
import type { PersonalNotesStore } from './store';

export interface NotesTasksViewProps {
  store: PersonalNotesStore;
  todayDate: () => string;
  canSendToSession: () => boolean;
  onOpenNote: (noteId: string) => void;
  onOpenToday: () => void;
  onSendCheckboxTaskToSession: (task: AggregatedCheckboxTask) => void;
  onSendTaskNoteToSession: (note: AggregatedNoteTask) => void;
}

function formatPriorityChip(priority: string): string {
  const lower = priority.toLowerCase();
  if (lower === 'low') return tr('Low');
  if (lower === 'medium') return tr('Medium');
  if (lower === 'high') return tr('High');
  return formatPriorityBadgeToken(priority) ?? priority;
}

export function NotesTasksView(props: NotesTasksViewProps) {
  const { store } = props;
  const completion = signal<TaskCompletionFilter>('open');
  const query = signal('');
  const priorityFilter = signal<string | null>(null);
  const tagFilter = signal<string | null>(null);
  const quickDraft = signal('');
  const addingTask = signal(false);
  const busyKeys = signal<ReadonlySet<string>>(new Set());

  const setBusy = (key: string, busy: boolean) => {
    const next = new Set(busyKeys());
    if (busy) next.add(key);
    else next.delete(key);
    busyKeys.set(next);
  };

  const groups = computed(() =>
    buildDualTaskGroups(
      store.notes(),
      store.taskSnapshot(),
      {
        completion: completion(),
        query: query(),
        priority: priorityFilter(),
        tag: tagFilter(),
      },
      props.todayDate(),
    ),
  );

  // Extract available priority & tag filter facets from notes that actually hold tasks or task status.
  const facets = computed(() => {
    const snap = store.taskSnapshot();
    const priorities = new Set<string>();
    const tags = new Map<string, string>();
    for (const note of store.notes()) {
      const hasTasks = (snap.get(note.id)?.length ?? 0) > 0;
      const isTaskNote = note.status === 'todo' || note.status === 'in-progress';
      if (!hasTasks && !isTaskNote) continue;
      const pri = normalizePriorityToken(note.priority);
      if (pri) priorities.add(pri);
      for (const rawTag of note.tags) {
        const clean = normalizeTagToken(rawTag);
        if (!clean) continue;
        const lower = clean.toLowerCase();
        if (!tags.has(lower)) tags.set(lower, clean);
      }
    }
    return {
      priorities: [...priorities].sort(
        (a, b) => priorityRankOf(a) - priorityRankOf(b) || a.localeCompare(b),
      ),
      tags: [...tags.values()].sort((a, b) =>
        a.localeCompare(b, undefined, { sensitivity: 'base' }),
      ),
    };
  });

  const hasFilters = computed(
    () => query().trim().length > 0 || priorityFilter() !== null || tagFilter() !== null,
  );

  const hasAnyVisibleItems = computed(() => {
    const g = groups();
    return g.todayTasks.length > 0 || g.otherTasks.length > 0 || g.taskNotes.length > 0;
  });

  const clearFilters = () => {
    query.set('');
    priorityFilter.set(null);
    tagFilter.set(null);
  };

  const handleQuickAdd = async () => {
    const clean = normalizeTaskText(quickDraft());
    if (!clean || addingTask()) return;
    addingTask.set(true);
    try {
      await appendDailyTask(store.dailyNoteClient, clean, props.todayDate());
      quickDraft.set('');
      toast.show({ tone: 'info', message: tr("Added to today's tasks") });
    } catch (reason) {
      toast.show({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : tr('Unable to save note.'),
      });
    } finally {
      addingTask.set(false);
    }
  };

  const handleToggleCheckbox = async (task: AggregatedCheckboxTask) => {
    if (busyKeys().has(task.key)) return;
    setBusy(task.key, true);
    try {
      const res = await toggleTaskWithRetry(
        store.dailyNoteClient,
        task.noteId,
        {
          lineIndex: task.lineIndex,
          rawLine: task.rawLine,
          occurrenceIndex: task.occurrenceIndex,
        },
        !task.checked,
      );
      if (!res.ok) {
        if (res.reason === 'conflict') {
          toast.show({
            tone: 'warning',
            message: tr('Note changed externally — refresh and try again.'),
          });
        } else if (res.reason === 'ambiguous') {
          toast.show({
            tone: 'warning',
            message: tr('Multiple identical task lines changed — open the note to update it.'),
          });
        } else {
          toast.show({
            tone: 'warning',
            message: tr('Task line changed in the note — list refreshed.'),
          });
        }
        void store.syncTasks();
      }
    } catch (reason) {
      toast.show({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : tr('Unable to save note.'),
      });
    } finally {
      setBusy(task.key, false);
    }
  };

  const handleCompleteTaskNote = async (note: AggregatedNoteTask) => {
    if (busyKeys().has(note.key)) return;
    setBusy(note.key, true);
    try {
      const res = await markNoteStatusWithRetry(store.dailyNoteClient, note.noteId, 'done');
      if (res.ok) {
        toast.show({ tone: 'info', message: tr('Marked note as done') });
      } else if (res.reason === 'conflict') {
        toast.show({
          tone: 'warning',
          message: tr('Note changed externally — refresh and try again.'),
        });
      } else {
        toast.show({ tone: 'warning', message: tr('This note no longer exists.') });
      }
    } catch (reason) {
      toast.show({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : tr('Unable to save note.'),
      });
    } finally {
      setBusy(note.key, false);
    }
  };

  const renderCheckboxRow = (task: () => AggregatedCheckboxTask, showSourceNote: boolean) => {
    const busy = () => busyKeys().has(task().key);
    const priBadge = () => formatPriorityBadgeToken(task().notePriority);
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 8,
          paddingVertical: 7,
          paddingHorizontal: 10,
          paddingLeft: 10 + Math.min(task().depth, 3) * 14,
          borderRadius: radius(8),
          backgroundColor: C.card,
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
          opacity: busy() ? 0.6 : 1,
        }}
      >
        <Button
          accessibilityLabel={
            task().checked ? tr('Mark task as incomplete') : tr('Mark task as done')
          }
          disabled={busy()}
          onPress={() => void handleToggleCheckbox(task())}
          style={{
            width: 22,
            height: 22,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
            marginTop: 1,
          }}
        >
          <Icon
            name={task().checked ? 'statusSuccess' : 'statusPending'}
            size={15}
            color={task().checked ? C.accentText : C.muted}
          />
        </Button>

        <Button
          accessibilityLabel={tr('Open note')}
          onPress={() => props.onOpenNote(task().noteId)}
          style={{
            flex: 1,
            minWidth: 0,
            alignItems: 'flex-start',
            justifyContent: 'center',
            paddingVertical: 1,
            gap: 3,
          }}
        >
          <Text
            style={{
              ...bodyTextStyle,
              fontSize: 13,
              lineHeight: 19,
              color: task().checked ? C.muted : C.text,
              textDecorationLine: task().checked ? 'line-through' : 'none',
            }}
          >
            {task().text}
          </Text>
          <If when={showSourceNote || priBadge() !== null || task().noteTags.length > 0}>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                alignItems: 'center',
                gap: 6,
              }}
            >
              <If when={showSourceNote}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 3 }}>
                  <Icon name="note" size={11} color={C.muted} />
                  <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                    {task().noteTitle}
                  </Text>
                </View>
              </If>
              <If when={priBadge() !== null}>
                <View
                  style={{
                    paddingHorizontal: 5,
                    height: 16,
                    borderRadius: radius(4),
                    backgroundColor: stateLayer('hover'),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, fontSize: 10, color: C.secondary }}>
                    {priBadge()!}
                  </Text>
                </View>
              </If>
              <Each of={task().noteTags.slice(0, 3)} key={(tag) => tag}>
                {(tag) => (
                  <Text style={{ ...captionTextStyle, fontSize: 11, color: C.muted }}>
                    {`#${tag()}`}
                  </Text>
                )}
              </Each>
            </View>
          </If>
        </Button>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            accessibilityLabel={tr('Send to conversation')}
            tooltip={textTooltip(() =>
              props.canSendToSession()
                ? tr('Send to conversation')
                : tr('Open a conversation to send this note'),
            )}
            onPress={() => props.onSendCheckboxTaskToSession(task())}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="send" size={12} color={C.muted} />
          </Button>
          <Button
            accessibilityLabel={tr('Open note')}
            tooltip={textTooltip(() => tr('Open note'))}
            onPress={() => props.onOpenNote(task().noteId)}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="right" size={12} color={C.muted} />
          </Button>
        </View>
      </View>
    );
  };

  const renderTaskNoteRow = (note: () => AggregatedNoteTask) => {
    const busy = () => busyKeys().has(note().key);
    const priBadge = () => formatPriorityBadgeToken(note().priority);
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          paddingVertical: 7,
          paddingHorizontal: 10,
          borderRadius: radius(8),
          backgroundColor: C.card,
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
          opacity: busy() ? 0.6 : 1,
        }}
      >
        <Button
          accessibilityLabel={tr('Mark as done')}
          tooltip={textTooltip(() => tr('Mark as done'))}
          disabled={busy()}
          onPress={() => void handleCompleteTaskNote(note())}
          style={{
            width: 22,
            height: 22,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Icon name="statusPending" size={15} color={C.muted} />
        </Button>

        <Button
          accessibilityLabel={tr('Open note')}
          onPress={() => props.onOpenNote(note().noteId)}
          style={{
            flex: 1,
            minWidth: 0,
            alignItems: 'flex-start',
            justifyContent: 'center',
            gap: 3,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, width: '100%' }}>
            <Icon name="note" size={12} color={C.secondary} />
            <Text
              style={[
                {
                  ...bodyTextStyle,
                  fontSize: 13,
                  color: C.text,
                  fontWeight: fontWeights.medium,
                  flexShrink: 1,
                },
                { numberOfLines: 1 },
              ]}
            >
              {note().title}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6 }}>
            <View
              style={{
                paddingHorizontal: 6,
                height: 17,
                borderRadius: radius(999),
                backgroundColor:
                  note().status === 'in-progress' ? stateLayer('selected') : stateLayer('hover'),
                justifyContent: 'center',
              }}
            >
              <Text
                style={{
                  ...captionTextStyle,
                  fontSize: 10,
                  color: note().status === 'in-progress' ? C.accentText : C.secondary,
                }}
              >
                {formatNoteStatusLabel(note().status)}
              </Text>
            </View>
            <If when={priBadge() !== null}>
              <View
                style={{
                  paddingHorizontal: 5,
                  height: 17,
                  borderRadius: radius(4),
                  backgroundColor: stateLayer('hover'),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, fontSize: 10, color: C.secondary }}>
                  {priBadge()!}
                </Text>
              </View>
            </If>
            <If when={note().isToday}>
              <Text style={{ ...captionTextStyle, fontSize: 11, color: C.accentText }}>
                {tr('Today')}
              </Text>
            </If>
            <Each of={note().tags.slice(0, 3)} key={(tag) => tag}>
              {(tag) => (
                <Text style={{ ...captionTextStyle, fontSize: 11, color: C.muted }}>
                  {`#${tag()}`}
                </Text>
              )}
            </Each>
          </View>
        </Button>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            accessibilityLabel={tr('Send to conversation')}
            tooltip={textTooltip(() =>
              props.canSendToSession()
                ? tr('Send to conversation')
                : tr('Open a conversation to send this note'),
            )}
            onPress={() => props.onSendTaskNoteToSession(note())}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="send" size={12} color={C.muted} />
          </Button>
          <Button
            accessibilityLabel={tr('Open note')}
            tooltip={textTooltip(() => tr('Open note'))}
            onPress={() => props.onOpenNote(note().noteId)}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="right" size={12} color={C.muted} />
          </Button>
        </View>
      </View>
    );
  };

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.panel }}>
      <Scroll style={{ flex: 1 }} contentStyle={{ padding: 16, gap: 14 }}>
        {/* Header & Quick Add to Today */}
        <View style={{ gap: 10 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Text
                style={{
                  ...bodyTextStyle,
                  fontSize: 16,
                  fontWeight: fontWeights.semibold,
                  color: C.text,
                }}
              >
                {tr('Tasks')}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {tr('{count} open', { count: groups().totalOpenCount })}
              </Text>
            </View>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Button
                accessibilityLabel={tr("Open today's note")}
                onPress={props.onOpenToday}
                style={{
                  height: 26,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  backgroundColor: C.card,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                }}
              >
                <Icon name="note" size={12} color={C.accentText} />
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Today')}</Text>
                <Text style={{ ...captionTextStyle, color: C.muted }}>{props.todayDate()}</Text>
              </Button>
              <Button
                accessibilityLabel={tr('Refresh')}
                tooltip={textTooltip(() => tr('Refresh'))}
                onPress={() => void store.refresh().then(() => store.syncTasks())}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  backgroundColor: C.card,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="refresh" size={12} color={C.secondary} />
              </Button>
            </View>
          </View>

          {/* Inline quick capture to daily/YYYY-MM-DD */}
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              paddingHorizontal: 10,
              height: 34,
              borderRadius: radius(8),
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              backgroundColor: C.card,
            }}
          >
            <Icon name="plus" size={13} color={C.muted} />
            <Input
              value={quickDraft()}
              onChange={({ value }) => quickDraft.set(value)}
              onSubmit={() => void handleQuickAdd()}
              placeholder={tr("Add a task to today's note…")}
              style={{
                ...captionTextStyle,
                fontSize: 13,
                flex: 1,
                minWidth: 0,
                height: 28,
                color: C.text,
              }}
            />
            <If when={quickDraft().trim().length > 0}>
              <Button
                accessibilityLabel={tr("Add to today's tasks")}
                disabled={addingTask()}
                onPress={() => void handleQuickAdd()}
                style={{
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: stateLayer('selected'),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.accentText,
                    fontWeight: fontWeights.medium,
                  }}
                >
                  {tr('Add')}
                </Text>
              </Button>
            </If>
          </View>

          {/* Status Filter + Search */}
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 8 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                padding: 2,
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.card,
                gap: 2,
              }}
            >
              {(
                [
                  ['open', tr('Incomplete')],
                  ['all', tr('All')],
                  ['done', tr('Completed')],
                ] as const
              ).map(([value, label]) => (
                <Button
                  accessibilityLabel={label}
                  onPress={() => completion.set(value)}
                  style={{
                    height: 24,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    backgroundColor:
                      completion() === value ? stateLayer('selected') : 'transparent',
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: completion() === value ? C.accentText : C.secondary,
                      fontWeight: completion() === value ? fontWeights.medium : fontWeights.regular,
                    }}
                  >
                    {label}
                  </Text>
                </Button>
              ))}
            </View>

            <View
              style={{
                flex: 1,
                minWidth: 160,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                paddingHorizontal: 8,
                height: 28,
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.card,
              }}
            >
              <Icon name="search" size={12} color={C.muted} />
              <Input
                value={query()}
                onChange={({ value }) => query.set(value)}
                placeholder={tr('Filter tasks…')}
                style={{
                  ...captionTextStyle,
                  flex: 1,
                  minWidth: 0,
                  height: 24,
                  color: C.text,
                }}
              />
              <If when={query().length > 0}>
                <Button
                  accessibilityLabel={tr('Clear filter')}
                  onPress={() => query.set('')}
                  style={{ width: 18, height: 18, alignItems: 'center', justifyContent: 'center' }}
                >
                  <Icon name="close" size={11} color={C.muted} />
                </Button>
              </If>
            </View>
          </View>

          {/* Optional Priority & Tag Chips */}
          <If when={facets().priorities.length > 0 || facets().tags.length > 0}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 5 }}>
              <Each of={facets().priorities} key={(pri) => `pri:${pri}`}>
                {(pri) => {
                  const active = () => priorityFilter() === pri();
                  return (
                    <Button
                      accessibilityLabel={formatPriorityChip(pri())}
                      onPress={() => priorityFilter.set(active() ? null : pri())}
                      style={{
                        height: 22,
                        paddingHorizontal: 7,
                        borderRadius: radius(999),
                        borderWidth: lineWidth(),
                        borderColor: active() ? C.accent : C.lineSoft,
                        backgroundColor: active() ? stateLayer('selected') : C.card,
                        justifyContent: 'center',
                      }}
                    >
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontSize: 11,
                          color: active() ? C.accentText : C.secondary,
                        }}
                      >
                        {formatPriorityChip(pri())}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
              <Each of={facets().tags.slice(0, 8)} key={(tag) => `tag:${tag}`}>
                {(tag) => {
                  const active = () => tagFilter()?.toLowerCase() === tag().toLowerCase();
                  return (
                    <Button
                      accessibilityLabel={`#${tag()}`}
                      onPress={() => tagFilter.set(active() ? null : tag())}
                      style={{
                        height: 22,
                        paddingHorizontal: 7,
                        borderRadius: radius(999),
                        borderWidth: lineWidth(),
                        borderColor: active() ? C.accent : C.lineSoft,
                        backgroundColor: active() ? stateLayer('selected') : C.card,
                        justifyContent: 'center',
                      }}
                    >
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontSize: 11,
                          color: active() ? C.accentText : C.secondary,
                        }}
                      >
                        {`#${tag()}`}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
              <If when={hasFilters()}>
                <Button
                  accessibilityLabel={tr('Clear filters')}
                  onPress={clearFilters}
                  style={{ height: 22, paddingHorizontal: 6, justifyContent: 'center' }}
                >
                  <Text style={{ ...captionTextStyle, fontSize: 11, color: C.accentText }}>
                    {tr('Clear filters')}
                  </Text>
                </Button>
              </If>
            </View>
          </If>
        </View>

        {/* Loading Notice */}
        <If when={store.taskIndexLoading() && !hasAnyVisibleItems()}>
          <View style={{ paddingVertical: 24, alignItems: 'center' }}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Loading tasks…')}</Text>
          </View>
        </If>

        {/* Empty State */}
        <If when={!store.taskIndexLoading() && !hasAnyVisibleItems()}>
          <View
            style={{
              paddingVertical: 32,
              paddingHorizontal: 16,
              alignItems: 'center',
              gap: 10,
            }}
          >
            <Icon name="statusSuccess" size={24} color={C.muted} />
            <Text style={{ ...bodyTextStyle, color: C.secondary }}>
              {hasFilters()
                ? tr('No matching tasks')
                : completion() === 'done'
                  ? tr('No completed tasks yet')
                  : tr('All caught up')}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <If when={hasFilters()}>
                <Button
                  accessibilityLabel={tr('Clear filters')}
                  onPress={clearFilters}
                  style={{
                    height: 28,
                    paddingHorizontal: 10,
                    borderRadius: radius(6),
                    backgroundColor: stateLayer('selected'),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.accentText }}>
                    {tr('Clear filters')}
                  </Text>
                </Button>
              </If>
              <Button
                accessibilityLabel={tr("Open today's note")}
                onPress={props.onOpenToday}
                style={{
                  height: 28,
                  paddingHorizontal: 10,
                  borderRadius: radius(6),
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  backgroundColor: C.card,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>
                  {tr("Open today's note")}
                </Text>
              </Button>
            </View>
          </View>
        </If>

        {/* Group 1: Today's Checkbox Tasks */}
        <If when={groups().todayTasks.length > 0}>
          <View style={{ gap: 6 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                paddingHorizontal: 2,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.secondary,
                    fontWeight: fontWeights.semibold,
                  }}
                >
                  {tr('Today')}
                </Text>
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {String(groups().todayTasks.length)}
                </Text>
              </View>
              <Button
                accessibilityLabel={tr("Open today's note")}
                onPress={props.onOpenToday}
                style={{ height: 20, paddingHorizontal: 4, justifyContent: 'center' }}
              >
                <Text style={{ ...captionTextStyle, color: C.accentText }}>
                  {props.todayDate()}
                </Text>
              </Button>
            </View>
            <View style={{ gap: 5 }}>
              <Each of={groups().todayTasks} key={(task) => task.key}>
                {(task) => renderCheckboxRow(task, false)}
              </Each>
            </View>
          </View>
        </If>

        {/* Group 2: Other Notes Checkbox Tasks */}
        <If when={groups().otherTasks.length > 0}>
          <View style={{ gap: 6 }}>
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 2 }}
            >
              <Text
                style={{
                  ...captionTextStyle,
                  color: C.secondary,
                  fontWeight: fontWeights.semibold,
                }}
              >
                {tr('Other Notes')}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {String(groups().otherTasks.length)}
              </Text>
            </View>
            <View style={{ gap: 5 }}>
              <Each of={groups().otherTasks} key={(task) => task.key}>
                {(task) => renderCheckboxRow(task, true)}
              </Each>
            </View>
          </View>
        </If>

        {/* Secondary Group: Task Notes (status === todo | in-progress) */}
        <If when={groups().taskNotes.length > 0}>
          <View
            style={{
              gap: 6,
              paddingTop: groups().todayTasks.length > 0 || groups().otherTasks.length > 0 ? 6 : 0,
              borderTopWidth:
                groups().todayTasks.length > 0 || groups().otherTasks.length > 0 ? lineWidth() : 0,
              borderTopColor: C.lineSoft,
            }}
          >
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 2 }}
            >
              <Text
                style={{
                  ...captionTextStyle,
                  color: C.secondary,
                  fontWeight: fontWeights.semibold,
                }}
              >
                {tr('Task Notes')}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {String(groups().taskNotes.length)}
              </Text>
            </View>
            <View style={{ gap: 5 }}>
              <Each of={groups().taskNotes} key={(note) => note.key}>
                {(note) => renderTaskNoteRow(note)}
              </Each>
            </View>
          </View>
        </If>
      </Scroll>
    </View>
  );
}
