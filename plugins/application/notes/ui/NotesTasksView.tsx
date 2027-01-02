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

import { computed, Scroll, signal, Text, View, type JSX } from 'nsh';
import { Input } from 'nsh/base';
import { tr } from '../../../shared/ui/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  lookRadius,
  proportionalLineHeight,
  resolveButtonRecipe,
  resolveOpaqueLayer,
  resolveReadableToneForeground,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
  UiIcon,
  useUiOverlays,
} from '@maka-agent/ui';
import { appendDailyTask, DailyNoteError, normalizeTaskText } from '../../../shared/dailyNote.ts';
import { extractNoteFilterFacets, formatPriorityBadge } from '../../../shared/noteMeta.ts';
import {
  buildDualTaskGroups,
  toggleNoteTaskStatusWithCas,
  toggleTaskWithCas,
  type AggregatedCheckboxTask,
  type AggregatedNoteTask,
  type TaskCompletionFilter,
} from '../../../shared/noteTasks.ts';
import { formatNoteStatusLabel, formatPriorityLabel } from './NotesSidebar';
import type { PersonalNotesStore } from './store';

export interface NotesTasksViewProps {
  store: PersonalNotesStore;
  todayDate: () => string;
  canSendToSession: () => boolean;
  onRequestRefresh: () => void;
  onOpenNote: (noteId: string) => void;
  onOpenToday: () => void;
  onSendCheckboxTaskToSession: (task: AggregatedCheckboxTask) => void;
  onSendTaskNoteToSession: (note: AggregatedNoteTask) => void;
}

function r(theme: ResolvedTheme, n: number) {
  return theme.terminal ? 0 : lookRadius(theme.look, n);
}

function iconBtnStyle(theme: ResolvedTheme) {
  return {
    minHeight: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    width: 24,
    height: 24,
    borderRadius: r(theme, 6),
    alignItems: 'center' as const,
    justifyContent: 'center' as const,
  };
}

function checkBtnStyle(theme: ResolvedTheme) {
  return {
    minHeight: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    width: 22,
    height: 22,
    borderRadius: r(theme, 6),
    alignItems: 'center' as const,
    justifyContent: 'center' as const,
    flexShrink: 0,
  };
}

function inputBoxStyle(theme: ResolvedTheme) {
  return {
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    gap: 6,
    borderRadius: r(theme, 8),
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    backgroundColor: theme.surfaces.group.background,
  };
}

function cardRowBase(theme: ResolvedTheme) {
  return {
    flexDirection: 'row' as const,
    gap: 8,
    paddingVertical: 7,
    paddingHorizontal: 10,
    borderRadius: r(theme, 8),
    backgroundColor: theme.surfaces.group.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
  };
}

function chipStyle(theme: ResolvedTheme, active: boolean) {
  return {
    minHeight: 0,
    height: 22,
    paddingHorizontal: 7,
    paddingVertical: 0,
    borderRadius: r(theme, PILL),
    borderWidth: theme.geometry.lineWidth,
    borderColor: active ? theme.colors.accent : theme.colors.lineSoft,
    ...(active ? {} : { backgroundColor: theme.surfaces.panel.states.quiet }),
    justifyContent: 'center' as const,
  };
}

function smallBadgeStyle(theme: ResolvedTheme, selected = false) {
  return {
    paddingHorizontal: 5,
    height: 17,
    borderRadius: r(theme, 4),
    backgroundColor: selected
      ? theme.surfaces.group.states.selected
      : theme.surfaces.group.states.hover,
    justifyContent: 'center' as const,
  };
}

function smallBadgeForeground(theme: ResolvedTheme, selected = false): string {
  const badgeBg = resolveOpaqueLayer(
    selected ? theme.surfaces.group.states.selected : theme.surfaces.group.states.hover,
    theme.surfaces.group.background,
  );
  const baseTone = selected
    ? theme.surfaces.group.foregrounds.accentText
    : theme.surfaces.group.foregrounds.secondary;
  return resolveReadableToneForeground(baseTone, badgeBg, theme);
}

export function NotesTasksView(props: NotesTasksViewProps) {
  const overlays = useUiOverlays();
  const theme = () => useResolvedTheme();
  const caption = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const badgeText = () => ({
    fontSize: theme().typography.fontSizes.caption,
    lineHeight: proportionalLineHeight(theme().typography.fontSizes.caption, theme().terminal),
  });
  const metaText = () => ({
    fontSize: theme().typography.fontSizes.small,
    lineHeight: proportionalLineHeight(theme().typography.fontSizes.small, theme().terminal),
  });
  const body = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const selectedQuietBtn = (surface: 'panel' | 'group') =>
    resolveButtonRecipe(theme(), { emphasis: 'quiet', size: 'sm', surface, selected: true });
  const { store } = props;
  const completion = signal<TaskCompletionFilter>('open');
  const query = signal('');
  const priorityFilter = signal<string | null>(null);
  const tagFilter = signal<string | null>(null);
  const showAllTags = signal(false);
  const quickDraft = signal('');
  const addingTask = signal(false);
  const busyKeys = signal<ReadonlySet<string>>(new Set());

  const formatDailyError = (reason: unknown): string => {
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
  };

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

  const facets = computed(() => {
    const snap = store.taskSnapshot();
    const relevant = store.notes().filter((note) => {
      const hasTasks = (snap.get(note.id)?.length ?? 0) > 0;
      const isTaskNote =
        note.status === 'todo' || note.status === 'in-progress' || note.status === 'done';
      return hasTasks || isTaskNote;
    });
    return extractNoteFilterFacets(relevant);
  });

  const visibleTags = computed(() => {
    const all = facets().tags;
    return showAllTags() ? all : all.slice(0, 8);
  });

  const hasFilters = computed(
    () => query().trim().length > 0 || priorityFilter() !== null || tagFilter() !== null,
  );

  const hasAnyVisibleItems = computed(() => {
    const g = groups();
    return g.todayTasks.length > 0 || g.otherTasks.length > 0 || g.taskNotes.length > 0;
  });

  const hasLoadError = computed(
    () =>
      store.listError() !== null ||
      store.taskIndexFailedCount() > 0 ||
      store.taskIndexError() !== null,
  );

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
      overlays.toast({ tone: 'info', message: tr("Added to today's tasks") });
    } catch (reason) {
      overlays.toast({ tone: 'danger', message: formatDailyError(reason) });
    } finally {
      addingTask.set(false);
    }
  };

  const handleToggleCheckbox = async (task: AggregatedCheckboxTask) => {
    if (busyKeys().has(task.key)) return;
    setBusy(task.key, true);
    try {
      const res = await toggleTaskWithCas(
        store.dailyNoteClient,
        task.noteId,
        task.noteRevision,
        {
          checkboxOffset: task.checkboxOffset,
          lineLength: task.lineLength,
          canonicalHash: task.canonicalHash,
        },
        !task.checked,
      );
      if (!res.ok) {
        const message =
          res.reason === 'conflict'
            ? tr('Note changed externally — refresh and try again.')
            : tr('Task line changed in the note — list refreshed.');
        overlays.toast({ tone: 'warning', message });
        props.onRequestRefresh();
      }
    } catch (reason) {
      overlays.toast({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : tr('Unable to save note.'),
      });
    } finally {
      setBusy(task.key, false);
    }
  };

  const handleToggleTaskNote = async (note: AggregatedNoteTask) => {
    if (busyKeys().has(note.key)) return;
    setBusy(note.key, true);
    try {
      const nextStatus = note.status === 'done' ? 'todo' : 'done';
      const res = await toggleNoteTaskStatusWithCas(
        store.dailyNoteClient,
        note.noteId,
        note.revision,
        nextStatus,
      );
      if (res.ok) {
        overlays.toast({
          tone: 'info',
          message: nextStatus === 'done' ? tr('Marked note as done') : tr('Reopened note as To Do'),
        });
      } else {
        const message =
          res.reason === 'status_changed'
            ? tr('Note status changed externally — list refreshed.')
            : res.reason === 'conflict'
              ? tr('Note changed externally — refresh and try again.')
              : tr('This note no longer exists.');
        overlays.toast({ tone: 'warning', message });
        props.onRequestRefresh();
      }
    } catch (reason) {
      overlays.toast({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : tr('Unable to save note.'),
      });
    } finally {
      setBusy(note.key, false);
    }
  };

  const renderRowActions = (onSend: () => void, onOpen: () => void) => (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
      <Button
        emphasis="quiet"
        surface="group"
        size="sm"
        accessibilityLabel={tr('Send to conversation')}
        tooltip={
          <Tooltip
            content={
              props.canSendToSession()
                ? tr('Send to conversation')
                : tr('Open a conversation to send this note')
            }
          />
        }
        onPress={onSend}
        style={iconBtnStyle(theme())}
      >
        <UiIcon name="send" size={12} color={theme().surfaces.group.foregrounds.muted} />
      </Button>
      <Button
        emphasis="quiet"
        surface="group"
        size="sm"
        accessibilityLabel={tr('Open note')}
        tooltip={<Tooltip content={tr('Open note')} />}
        onPress={onOpen}
        style={iconBtnStyle(theme())}
      >
        <UiIcon name="right" size={12} color={theme().surfaces.group.foregrounds.muted} />
      </Button>
    </View>
  );

  const renderSectionHeader = (
    title: string,
    count: () => number,
    rightAction?: () => JSX.Element,
  ) => (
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
            ...caption(),
            color: theme().surfaces.panel.foregrounds.secondary,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          {title}
        </Text>
        <Text style={{ ...caption(), color: theme().surfaces.panel.foregrounds.muted }}>
          {String(count())}
        </Text>
      </View>
      {rightAction?.()}
    </View>
  );

  const renderCheckboxRow = (task: () => AggregatedCheckboxTask, showSourceNote: boolean) => {
    const busy = () => busyKeys().has(task().key);
    const priBadge = () => formatPriorityBadge(task().notePriority);
    return (
      <View
        style={{
          ...cardRowBase(theme()),
          alignItems: 'flex-start',
          paddingLeft: 10 + Math.min(task().depth, 3) * 14,
          opacity: busy() ? 0.6 : 1,
        }}
      >
        <Button
          emphasis="quiet"
          surface="group"
          size="sm"
          accessibilityLabel={
            task().checked ? tr('Mark task as incomplete') : tr('Mark task as done')
          }
          disabled={busy()}
          onPress={() => void handleToggleCheckbox(task())}
          style={{ ...checkBtnStyle(theme()), marginTop: 1 }}
        >
          <UiIcon
            name={task().checked ? 'statusSuccess' : 'statusPending'}
            size={15}
            color={
              task().checked
                ? theme().surfaces.group.foregrounds.accentText
                : theme().surfaces.group.foregrounds.muted
            }
          />
        </Button>

        <Button
          emphasis="bare"
          surface="group"
          accessibilityLabel={tr('Open note')}
          onPress={() => props.onOpenNote(task().noteId)}
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'column',
            alignItems: 'flex-start',
            justifyContent: 'center',
            paddingVertical: 1,
            gap: 3,
          }}
        >
          <Text
            style={{
              ...body(),
              fontSize: 13,
              lineHeight: 19,
              color: task().checked
                ? theme().surfaces.group.foregrounds.muted
                : theme().surfaces.group.foregrounds.text,
              textDecorationLine: task().checked ? 'line-through' : 'none',
            }}
          >
            {task().text}
          </Text>
          <If when={showSourceNote || priBadge() !== null || task().noteTags.length > 0}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6 }}>
              <If when={showSourceNote}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 3 }}>
                  <UiIcon name="note" size={11} color={theme().surfaces.group.foregrounds.muted} />
                  <Text
                    style={[
                      { ...caption(), color: theme().surfaces.group.foregrounds.muted },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {task().noteTitle}
                  </Text>
                </View>
              </If>
              <If when={priBadge() !== null}>
                <View style={smallBadgeStyle(theme())}>
                  <Text
                    style={{
                      ...badgeText(),
                      color: smallBadgeForeground(theme()),
                    }}
                  >
                    {priBadge()!}
                  </Text>
                </View>
              </If>
              <Each of={task().noteTags.slice(0, 3)} key={(tag) => tag}>
                {(tag) => (
                  <Text
                    style={{
                      ...metaText(),
                      color: theme().surfaces.group.foregrounds.muted,
                    }}
                  >
                    {`#${tag()}`}
                  </Text>
                )}
              </Each>
            </View>
          </If>
        </Button>

        {renderRowActions(
          () => props.onSendCheckboxTaskToSession(task()),
          () => props.onOpenNote(task().noteId),
        )}
      </View>
    );
  };

  const renderTaskNoteRow = (note: () => AggregatedNoteTask) => {
    const busy = () => busyKeys().has(note().key);
    const isDone = () => note().status === 'done';
    const priBadge = () => formatPriorityBadge(note().priority);
    return (
      <View style={{ ...cardRowBase(theme()), alignItems: 'center', opacity: busy() ? 0.6 : 1 }}>
        <Button
          emphasis="quiet"
          surface="group"
          size="sm"
          accessibilityLabel={isDone() ? tr('Mark as incomplete') : tr('Mark as done')}
          tooltip={<Tooltip content={isDone() ? tr('Mark as incomplete') : tr('Mark as done')} />}
          disabled={busy()}
          onPress={() => void handleToggleTaskNote(note())}
          style={checkBtnStyle(theme())}
        >
          <UiIcon
            name={isDone() ? 'statusSuccess' : 'statusPending'}
            size={15}
            color={
              isDone()
                ? theme().surfaces.group.foregrounds.accentText
                : theme().surfaces.group.foregrounds.muted
            }
          />
        </Button>

        <Button
          emphasis="bare"
          surface="group"
          accessibilityLabel={tr('Open note')}
          onPress={() => props.onOpenNote(note().noteId)}
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'column',
            alignItems: 'flex-start',
            justifyContent: 'center',
            gap: 3,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, width: '100%' }}>
            <UiIcon
              name="note"
              size={12}
              color={
                isDone()
                  ? theme().surfaces.group.foregrounds.muted
                  : theme().surfaces.group.foregrounds.secondary
              }
            />
            <Text
              style={[
                {
                  ...body(),
                  fontSize: 13,
                  color: isDone()
                    ? theme().surfaces.group.foregrounds.muted
                    : theme().surfaces.group.foregrounds.text,
                  textDecorationLine: isDone() ? 'line-through' : 'none',
                  fontWeight: FONT_WEIGHTS.medium,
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
                ...smallBadgeStyle(theme(), note().status === 'in-progress'),
                paddingHorizontal: 6,
                borderRadius: r(theme(), PILL),
              }}
            >
              <Text
                style={{
                  ...badgeText(),
                  color: smallBadgeForeground(theme(), note().status === 'in-progress'),
                }}
              >
                {formatNoteStatusLabel(note().status)}
              </Text>
            </View>
            <If when={priBadge() !== null}>
              <View style={smallBadgeStyle(theme())}>
                <Text
                  style={{
                    ...badgeText(),
                    color: smallBadgeForeground(theme()),
                  }}
                >
                  {priBadge()!}
                </Text>
              </View>
            </If>
            <If when={note().isToday}>
              <Text
                style={{
                  ...metaText(),
                  color: theme().surfaces.group.foregrounds.accentText,
                }}
              >
                {tr('Today')}
              </Text>
            </If>
            <Each of={note().tags.slice(0, 3)} key={(tag) => tag}>
              {(tag) => (
                <Text
                  style={{
                    ...metaText(),
                    color: theme().surfaces.group.foregrounds.muted,
                  }}
                >
                  {`#${tag()}`}
                </Text>
              )}
            </Each>
          </View>
        </Button>

        {renderRowActions(
          () => props.onSendTaskNoteToSession(note()),
          () => props.onOpenNote(note().noteId),
        )}
      </View>
    );
  };

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: theme().surfaces.panel.background }}>
      <Scroll style={{ flex: 1 }} contentStyle={{ padding: 16, gap: 14 }}>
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
                  ...body(),
                  fontSize: 16,
                  fontWeight: FONT_WEIGHTS.semibold,
                  color: theme().surfaces.panel.foregrounds.text,
                }}
              >
                {tr('Tasks')}
              </Text>
              <Text style={{ ...caption(), color: theme().surfaces.panel.foregrounds.muted }}>
                {tr('{count} open', { count: groups().totalOpenCount })}
              </Text>
            </View>
            <Button
              emphasis="default"
              surface="panel"
              size="sm"
              accessibilityLabel={tr("Open today's note")}
              onPress={props.onOpenToday}
              style={{
                minHeight: 0,
                height: 26,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: r(theme(), 6),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                gap: 5,
              }}
            >
              <UiIcon name="note" size={12} color={theme().surfaces.group.foregrounds.accentText} />
              <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                {tr('Today')}
              </Text>
              <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                {props.todayDate()}
              </Text>
            </Button>
          </View>

          <View style={{ ...inputBoxStyle(theme()), paddingHorizontal: 10, height: 34 }}>
            <UiIcon name="plus" size={13} color={theme().surfaces.group.foregrounds.muted} />
            <Input
              value={quickDraft()}
              onChange={({ value }) => quickDraft.set(value)}
              onSubmit={() => void handleQuickAdd()}
              placeholder={tr("Add a task to today's note…")}
              style={{
                ...caption(),
                fontSize: 13,
                flex: 1,
                minWidth: 0,
                height: 28,
                color: theme().surfaces.group.foregrounds.text,
              }}
            />
            <If when={quickDraft().trim().length > 0}>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                selected
                accessibilityLabel={tr("Add to today's tasks")}
                disabled={addingTask()}
                onPress={() => void handleQuickAdd()}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(theme(), 6),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: selectedQuietBtn('group').foregroundColor,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('Add')}
                </Text>
              </Button>
            </If>
          </View>

          <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 8 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                padding: 2,
                borderRadius: r(theme(), 8),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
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
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  selected={completion() === value}
                  accessibilityLabel={label}
                  onPress={() => completion.set(value)}
                  style={{
                    minHeight: 0,
                    height: 24,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: r(theme(), 6),
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{
                      ...caption(),
                      color:
                        completion() === value
                          ? selectedQuietBtn('group').foregroundColor
                          : theme().surfaces.group.foregrounds.secondary,
                      fontWeight:
                        completion() === value ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    }}
                  >
                    {label}
                  </Text>
                </Button>
              ))}
            </View>

            <View
              style={{
                ...inputBoxStyle(theme()),
                flex: 1,
                minWidth: 160,
                paddingHorizontal: 8,
                height: 28,
              }}
            >
              <UiIcon name="search" size={12} color={theme().surfaces.group.foregrounds.muted} />
              <Input
                value={query()}
                onChange={({ value }) => query.set(value)}
                placeholder={tr('Filter tasks…')}
                style={{
                  ...caption(),
                  flex: 1,
                  minWidth: 0,
                  height: 24,
                  color: theme().surfaces.group.foregrounds.text,
                }}
              />
              <If when={query().length > 0}>
                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Clear filter')}
                  onPress={() => query.set('')}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 18,
                    height: 18,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <UiIcon name="close" size={11} color={theme().surfaces.group.foregrounds.muted} />
                </Button>
              </If>
            </View>
          </View>

          <If when={facets().priorities.length > 0 || facets().tags.length > 0}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 5 }}>
              <Each of={facets().priorities} key={(opt) => `pri:${opt.value}`}>
                {(opt) => {
                  const active = () => priorityFilter() === opt().value;
                  return (
                    <Button
                      emphasis="quiet"
                      surface="panel"
                      size="sm"
                      selected={active()}
                      accessibilityLabel={formatPriorityLabel(opt().value)}
                      onPress={() => priorityFilter.set(active() ? null : opt().value)}
                      style={chipStyle(theme(), active())}
                    >
                      <Text
                        style={{
                          ...metaText(),
                          color: active()
                            ? selectedQuietBtn('panel').foregroundColor
                            : theme().surfaces.panel.foregrounds.secondary,
                        }}
                      >
                        {formatPriorityLabel(opt().value)}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
              <Each of={visibleTags()} key={(opt) => `tag:${opt.value}`}>
                {(opt) => {
                  const active = () => tagFilter()?.toLowerCase() === opt().value.toLowerCase();
                  return (
                    <Button
                      emphasis="quiet"
                      surface="panel"
                      size="sm"
                      selected={active()}
                      accessibilityLabel={`#${opt().value}`}
                      onPress={() => tagFilter.set(active() ? null : opt().value)}
                      style={chipStyle(theme(), active())}
                    >
                      <Text
                        style={{
                          ...metaText(),
                          color: active()
                            ? selectedQuietBtn('panel').foregroundColor
                            : theme().surfaces.panel.foregrounds.secondary,
                        }}
                      >
                        {`#${opt().value}`}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
              <If when={facets().tags.length > 8}>
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={showAllTags() ? tr('Show less') : tr('Show more')}
                  onPress={() => showAllTags.set(!showAllTags())}
                  style={{
                    minHeight: 0,
                    height: 22,
                    paddingHorizontal: 6,
                    paddingVertical: 0,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{
                      ...metaText(),
                      color: theme().surfaces.panel.foregrounds.secondary,
                    }}
                  >
                    {showAllTags() ? tr('Show less') : `+${facets().tags.length - 8}`}
                  </Text>
                </Button>
              </If>
              <If when={hasFilters()}>
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={tr('Clear filters')}
                  onPress={clearFilters}
                  style={{
                    minHeight: 0,
                    height: 22,
                    paddingHorizontal: 6,
                    paddingVertical: 0,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{
                      ...metaText(),
                      color: theme().surfaces.panel.foregrounds.accentText,
                    }}
                  >
                    {tr('Clear filters')}
                  </Text>
                </Button>
              </If>
            </View>
          </If>
        </View>

        <If when={hasLoadError()}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              paddingVertical: 8,
              paddingHorizontal: 10,
              borderRadius: r(theme(), 8),
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
              backgroundColor: theme().surfaces.group.background,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flex: 1 }}>
              <UiIcon
                name="warning"
                size={13}
                color={resolveSurfaceStatusForeground(theme(), 'group', 'danger')}
              />
              <Text
                style={{
                  ...caption(),
                  color: theme().surfaces.group.foregrounds.secondary,
                  flex: 1,
                }}
              >
                {store.listError() === null && store.taskIndexFailedCount() > 0
                  ? tr('Could not load tasks from {count} notes.', {
                      count: store.taskIndexFailedCount(),
                    })
                  : tr('Could not load tasks.')}
              </Text>
            </View>
            <Button
              emphasis="quiet"
              surface="group"
              size="sm"
              selected
              accessibilityLabel={tr('Retry')}
              onPress={props.onRequestRefresh}
              style={{
                minHeight: 0,
                height: 24,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: r(theme(), 6),
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...caption(), color: selectedQuietBtn('group').foregroundColor }}>
                {tr('Retry')}
              </Text>
            </Button>
          </View>
        </If>

        <If when={store.taskIndexLoading() && !hasAnyVisibleItems()}>
          <View style={{ paddingVertical: 24, alignItems: 'center' }}>
            <Text style={{ ...caption(), color: theme().surfaces.panel.foregrounds.muted }}>
              {tr('Loading tasks…')}
            </Text>
          </View>
        </If>

        <If when={!store.taskIndexLoading() && !hasAnyVisibleItems() && !hasLoadError()}>
          <View
            style={{ paddingVertical: 32, paddingHorizontal: 16, alignItems: 'center', gap: 10 }}
          >
            <UiIcon
              name="statusSuccess"
              size={24}
              color={theme().surfaces.panel.foregrounds.muted}
            />
            <Text style={{ ...body(), color: theme().surfaces.panel.foregrounds.secondary }}>
              {hasFilters()
                ? tr('No matching tasks')
                : completion() === 'done'
                  ? tr('No completed tasks yet')
                  : tr('All caught up')}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <If when={hasFilters()}>
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  selected
                  accessibilityLabel={tr('Clear filters')}
                  onPress={clearFilters}
                  style={{
                    minHeight: 0,
                    height: 28,
                    paddingHorizontal: 10,
                    paddingVertical: 0,
                    borderRadius: r(theme(), 6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...caption(), color: selectedQuietBtn('panel').foregroundColor }}>
                    {tr('Clear filters')}
                  </Text>
                </Button>
              </If>
              <Button
                emphasis="default"
                surface="panel"
                size="sm"
                accessibilityLabel={tr("Open today's note")}
                onPress={props.onOpenToday}
                style={{
                  minHeight: 0,
                  height: 28,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: r(theme(), 6),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.lineSoft,
                  backgroundColor: theme().surfaces.group.background,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                  {tr("Open today's note")}
                </Text>
              </Button>
            </View>
          </View>
        </If>

        <If when={groups().todayTasks.length > 0}>
          <View style={{ gap: 6 }}>
            {renderSectionHeader(
              tr('Today'),
              () => groups().todayTasks.length,
              () => (
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={tr("Open today's note")}
                  onPress={props.onOpenToday}
                  style={{
                    minHeight: 0,
                    height: 20,
                    paddingHorizontal: 4,
                    paddingVertical: 0,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{ ...caption(), color: theme().surfaces.panel.foregrounds.accentText }}
                  >
                    {props.todayDate()}
                  </Text>
                </Button>
              ),
            )}
            <View style={{ gap: 5 }}>
              <Each of={groups().todayTasks} key={(task) => task.key}>
                {(task) => renderCheckboxRow(task, false)}
              </Each>
            </View>
          </View>
        </If>

        <If when={groups().otherTasks.length > 0}>
          <View style={{ gap: 6 }}>
            {renderSectionHeader(tr('Other Notes'), () => groups().otherTasks.length)}
            <View style={{ gap: 5 }}>
              <Each of={groups().otherTasks} key={(task) => task.key}>
                {(task) => renderCheckboxRow(task, true)}
              </Each>
            </View>
          </View>
        </If>

        <If when={groups().taskNotes.length > 0}>
          <View
            style={{
              gap: 6,
              paddingTop: groups().todayTasks.length > 0 || groups().otherTasks.length > 0 ? 6 : 0,
              borderTopWidth:
                groups().todayTasks.length > 0 || groups().otherTasks.length > 0
                  ? theme().geometry.lineWidth
                  : 0,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            {renderSectionHeader(tr('Task Notes'), () => groups().taskNotes.length)}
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
