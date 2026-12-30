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

import { cleanup, effect, Scroll, signal, Text, View } from 'nsh';
import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentRoomMember,
  AgentScheduleChange,
  AgentScheduleResult,
  AgentScheduledDetail,
  AgentScheduledSummary,
  AgentSchedules,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  AutomationEditor,
  formatDateTime,
  formatScheduleCaption,
  scriptTestKey,
  StatusDot,
  statusLabelKey,
  type EditorSession,
  type ScriptTestState,
} from './Automations';
import {
  createEditorDraft,
  isFinishedStatus,
  localTimeZone,
  type EditorDraft,
} from './automationsCore';
import type { Host } from './host';
import { LoadingIndicator } from './Loading';
import { ModalDialog } from './ModalDialog';
import { tr } from './locale';
import {
  extractInlineMentionIds,
  formatInlineMention,
  roomMemberId,
} from './roomMessage';
import { settingsValue } from './settingsOperations';
import { createText, errorText, message, renderText } from './text';
import {
  ActionButton,
  bodyTextStyle,
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  sectionHeaderTextStyle,
} from './ui';

type AgentScheduleScriptTestResult = ServiceMethods['agent']['testScheduleScript']['output'];

export function useRoomSchedules(
  host: Host,
  roomId: () => string,
  enabled: () => boolean,
) {
  const tasks = signal<AgentScheduledSummary[]>([]);
  const loading = signal(true);
  const error = createText();
  const generation = signal(0);
  effect(() => {
    const id = roomId();
    generation();
    if (!enabled() || !id) {
      tasks.set([]);
      loading.set(false);
      error.set('');
      return;
    }
    let active = true;
    let stream: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchSchedules'>>> | null =
      null;
    loading.set(true);
    error.set('');
    cleanup(() => {
      active = false;
      void stream?.close();
    });
    void (async () => {
      try {
        const opened = await host.subscribe('agent', 'watchSchedules', {
          kind: 'list',
          sessionId: id,
          room: true,
        });
        if (!active) {
          await opened.close();
          return;
        }
        stream = opened;
        for (;;) {
          const page = await opened.next();
          if (!active || page === null) break;
          if (page.kind !== 'page') continue;
          const merged = new Map<string, AgentScheduledSummary>();
          for (const row of page.tasks) {
            if (row.room) merged.set(row.id, row);
          }
          let cursor = page.nextCursor ?? null;
          while (cursor && active) {
            const next: AgentSchedules = await host.query('agent', 'schedules', {
              kind: 'list',
              sessionId: id,
              room: true,
              cursor,
              expectedRevision: page.revision,
            });
            if (!active) return;
            if (next.kind !== 'page') break;
            for (const row of next.tasks) {
              if (row.room) merged.set(row.id, row);
            }
            cursor = next.nextCursor ?? null;
          }
          if (!active) return;
          tasks.set([...merged.values()]);
          loading.set(false);
          error.set('');
        }
      } catch (reason) {
        if (active) {
          error.set(errorText(reason, 'Could not load scheduled messages.'));
          loading.set(false);
        }
      } finally {
        const opened = stream;
        stream = null;
        await opened?.close().catch(() => {});
      }
    })();
  });
  return { tasks, loading, error, retry: () => generation.set(generation() + 1) };
}

export function RoomScheduledPanel(props: {
  host: Host;
  roomId: string;
  tasks(): readonly AgentScheduledSummary[];
  loading(): boolean;
  error(): string;
  onRetry(): void;
  onNew(): void;
  onEdit(taskId: string): void;
}) {
  const localTz = localTimeZone();
  const actionError = createText();
  const busy = signal<string | null>(null);
  const confirmDelete = signal<string | null>(null);

  const change = async (task: AgentScheduledSummary, change: AgentScheduleChange) => {
    if (busy()) return;
    busy.set(task.id);
    actionError.set('');
    try {
      const result = settingsValue(
        (await props.host.control('schedule', change)).reply,
      ) as AgentScheduleResult;
      if (result.kind === 'conflict') {
        actionError.set(tr('Scheduled message changed. Reopen it to edit the latest version.'));
      } else if (result.kind === 'rejected') {
        actionError.set(
          renderText(errorText(new Error(result.reason), 'Could not update the scheduled message.')),
        );
      } else {
        confirmDelete.set(null);
      }
    } catch (reason) {
      actionError.set(
        renderText(errorText(reason, 'Could not update the scheduled message.')),
      );
    } finally {
      busy.set(null);
    }
  };

  const statusLine = (task: AgentScheduledSummary) => {
    if (task.pendingFire) return tr('Automation is delivering a message');
    if (task.lastError && !isFinishedStatus(task.status)) {
      return renderText(errorText(new Error(task.lastError), 'Automation failed'));
    }
    if (task.status === 'active' && task.nextFireAt != null) {
      return tr(task.script ? 'Automation next check: {time}' : 'Automation next run: {time}', {
        time: formatDateTime(task.nextFireAt, task.timezone),
      });
    }
    if (task.status === 'paused') return tr('Schedule paused');
    return tr(statusLabelKey(task.status));
  };

  return (
    <View style={{ gap: 10 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
          paddingHorizontal: 4,
        }}
      >
        <Text style={{ ...sectionHeaderTextStyle(), flex: 1 }}>{tr('Scheduled messages')}</Text>
        <ActionButton
          label={tr('New')}
          icon="plus"
          tone="quiet"
          onPress={props.onNew}
        />
      </View>

      <If when={Boolean(actionError())}>
        <Text style={{ ...captionTextStyle, color: C.danger, paddingHorizontal: 4 }}>
          {actionError()}
        </Text>
      </If>

      <If when={props.loading() && props.tasks().length === 0}>
        <LoadingIndicator label={tr('Loading…')} color={C.muted} />
      </If>

      <If when={!props.loading() && Boolean(props.error())}>
        <View style={{ gap: 6, paddingHorizontal: 4 }}>
          <Text style={{ ...captionTextStyle, color: C.danger }}>{props.error()}</Text>
          <ActionButton label={tr('Retry')} tone="quiet" icon="refresh" onPress={props.onRetry} />
        </View>
      </If>

      <If
        when={
          !props.loading() &&
          !props.error() &&
          props.tasks().length === 0
        }
      >
        <Text
          style={{
            ...captionTextStyle,
            color: C.muted,
            paddingHorizontal: 6,
            paddingVertical: 12,
          }}
        >
          {tr('No scheduled messages')}
        </Text>
      </If>

      <Each of={props.tasks()} key={(task) => task.id}>
        {(item) => {
          const task = () => item();
          const pending = () => busy() === task().id;
          return (
            <View
              style={{
                padding: 10,
                gap: 4,
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.surface,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <StatusDot
                  status={task().status}
                  hasError={Boolean(task().lastError)}
                  pending={Boolean(task().pendingFire)}
                />
                <Text
                  style={[
                    {
                      ...bodyTextStyle,
                      color: isFinishedStatus(task().status) ? C.secondary : C.text,
                      fontWeight: fontWeights.medium,
                      flex: 1,
                      minWidth: 0,
                    },
                    { numberOfLines: 2 },
                  ]}
                >
                  {task().title || tr('Scheduled message')}
                </Text>
              </View>
              <Text
                style={[
                  { ...captionTextStyle, color: C.secondary },
                  { numberOfLines: 2 },
                ]}
              >
                {formatScheduleCaption(task().schedule, task().timezone, localTz)}
              </Text>
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    color: task().lastError && !isFinishedStatus(task().status) ? C.danger : C.muted,
                  },
                  { numberOfLines: 2 },
                ]}
              >
                {statusLine(task())}
              </Text>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 2, marginTop: 2 }}>
                <If when={task().status === 'active'}>
                  <ActionButton
                    label={tr('Pause')}
                    icon="pause"
                    tone="quiet"
                    disabled={pending()}
                    onPress={() =>
                      void change(task(), {
                        kind: 'pause',
                        taskId: task().id,
                        revision: task().revision,
                      })
                    }
                  />
                </If>
                <If when={task().status === 'paused'}>
                  <ActionButton
                    label={tr('Resume automation')}
                    icon="play"
                    tone="quiet"
                    disabled={pending()}
                    onPress={() =>
                      void change(task(), {
                        kind: 'resume',
                        taskId: task().id,
                        revision: task().revision,
                      })
                    }
                  />
                </If>
                <ActionButton
                  label={tr('Edit')}
                  icon="edit"
                  tone="quiet"
                  disabled={pending()}
                  onPress={() => props.onEdit(task().id)}
                />
                <If
                  when={confirmDelete() === task().id}
                  else={
                    <ActionButton
                      label={tr('Delete')}
                      icon="trash"
                      tone="quiet"
                      disabled={pending()}
                      onPress={() => confirmDelete.set(task().id)}
                    />
                  }
                >
                  <ActionButton
                    label={tr('Delete')}
                    icon="trash"
                    tone="danger"
                    disabled={pending()}
                    onPress={() =>
                      void change(task(), {
                        kind: 'delete',
                        taskId: task().id,
                        revision: task().revision,
                      })
                    }
                  />
                  <ActionButton
                    label={tr('Cancel')}
                    tone="quiet"
                    disabled={pending()}
                    onPress={() => confirmDelete.set(null)}
                  />
                </If>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function roomInitialDraft(
  detail: AgentScheduledDetail | null,
  roomId: string,
  localTz: string,
  members: readonly AgentRoomMember[],
  name: (id: string) => string,
): EditorDraft {
  const draft = createEditorDraft(detail, roomId, localTz, Date.now(), detail ? 'edit' : 'create');
  const effect = detail?.task.effect;
  const mentions = effect?.kind === 'room_message' ? (effect.mentions ?? []) : [];
  if (mentions.length === 0) return draft;
  const existing = new Set(extractInlineMentionIds(draft.intentBody));
  let body = draft.intentBody;
  for (const id of mentions) {
    if (existing.has(id)) continue;
    const member = members.find((row) => roomMemberId(row) === id);
    const label = name(id) || member?.title || id;
    const token = formatInlineMention(id, label);
    body = body.trim() ? `${body.trimEnd()} ${token}` : token;
    existing.add(id);
  }
  return { ...draft, intentBody: body };
}

export function RoomScheduleEditorModal(props: {
  open(): boolean;
  host: Host;
  sessionId: string;
  roomTitle(): string;
  members(): readonly AgentRoomMember[];
  name(id: string): string;
  taskId(): string | null;
  onClose(): void;
  onSaved(): void;
}) {
  const localTz = localTimeZone();
  const loading = signal(false);
  const loadError = createText();
  const saveError = createText();
  const conflict = signal(false);
  const pending = signal(false);
  const editor = signal<EditorSession | null>(null);
  const draft = signal<EditorDraft | null>(null);
  const scriptTest = signal<ScriptTestState>({ kind: 'idle' });
  const reloadKey = signal(0);
  let scriptTestReq = 0;
  let activeScriptTestKey = '';
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const invalidateScriptTest = () => {
    scriptTestReq += 1;
    activeScriptTestKey = '';
    scriptTest.set({ kind: 'idle' });
  };

  effect(() => {
    const open = props.open();
    const taskId = props.taskId();
    reloadKey();
    if (!open) return;
    loadError.set('');
    saveError.set('');
    conflict.set(false);
    invalidateScriptTest();
    let requestAlive = true;
    cleanup(() => {
      requestAlive = false;
    });
    if (taskId) {
      loading.set(true);
      editor.set(null);
      draft.set(null);
      void (async () => {
        try {
          const res = await props.host.query('agent', 'schedules', { kind: 'get', taskId });
          if (!requestAlive || !alive) return;
          if (res.kind !== 'task' || !res.detail) {
            loadError.set(message('This scheduled message no longer exists.'));
            return;
          }
          const initial = roomInitialDraft(
            res.detail,
            props.sessionId,
            localTz,
            props.members(),
            props.name,
          );
          editor.set({ mode: 'edit', detail: res.detail, initial });
          draft.set({ ...initial });
        } catch (reason) {
          if (requestAlive && alive) {
            loadError.set(errorText(reason, 'Could not load scheduled messages.'));
          }
        } finally {
          if (requestAlive && alive) loading.set(false);
        }
      })();
    } else {
      const initial = roomInitialDraft(
        null,
        props.sessionId,
        localTz,
        props.members(),
        props.name,
      );
      editor.set({ mode: 'create', detail: null, initial });
      draft.set({ ...initial });
      loading.set(false);
    }
  });

  const save = async (change: AgentScheduleChange) => {
    if (pending()) return false;
    pending.set(true);
    saveError.set('');
    conflict.set(false);
    try {
      const result = settingsValue(
        (await props.host.control('schedule', change)).reply,
      ) as AgentScheduleResult;
      if (!alive) return false;
      if (result.kind === 'conflict') {
        conflict.set(true);
        return false;
      }
      if (result.kind === 'rejected') {
        saveError.set(
          renderText(errorText(new Error(result.reason), 'Could not save the scheduled message.')),
        );
        return false;
      }
      props.onSaved();
      return true;
    } catch (reason) {
      if (alive) {
        saveError.set(
          renderText(errorText(reason, 'Could not save the scheduled message.')),
        );
      }
      return false;
    } finally {
      if (alive) pending.set(false);
    }
  };

  const testScript = async (sessionId: string, source: string, taskId?: string | null) => {
    const key = scriptTestKey(sessionId, source, taskId);
    const req = ++scriptTestReq;
    activeScriptTestKey = key;
    scriptTest.set({ kind: 'running', key });
    try {
      const res = settingsValue(
        (
          await props.host.control('testScheduleScript', {
            sessionId,
            source,
            ...(taskId ? { taskId } : {}),
          })
        ).reply,
      ) as AgentScheduleScriptTestResult;
      if (!alive || req !== scriptTestReq || activeScriptTestKey !== key) return;
      scriptTest.set({
        kind: 'done',
        key,
        ok: res.ok,
        triggered: res.triggered ?? null,
        stdout: res.stdout,
        stderr: res.stderr,
        error: res.error ?? null,
        durationMs: res.durationMs,
      });
    } catch (reason) {
      if (alive && req === scriptTestReq && activeScriptTestKey === key) {
        scriptTest.set({
          kind: 'failed',
          key,
          message: renderText(errorText(reason, 'Script reported an error')),
        });
      }
    }
  };

  return (
    <If when={props.open()}>
      <ModalDialog
        size="editor"
        height={800}
        accessibilityLabel={tr(
          props.taskId() ? 'Edit scheduled message' : 'New scheduled message',
        )}
        onCancel={() => {
          if (!pending()) props.onClose();
        }}
      >
        <View style={{ flex: 1, minHeight: 0 }}>
          <If when={loading()}>
            <LoadingIndicator label={tr('Loading…')} color={C.muted} />
          </If>
          <If when={Boolean(loadError())}>
            <View style={{ gap: 8, padding: 16 }}>
              <Text style={{ ...bodyTextStyle, color: C.danger }}>{loadError()}</Text>
              <View style={{ flexDirection: 'row', gap: 8 }}>
                <ActionButton
                  label={tr('Retry')}
                  tone="quiet"
                  onPress={() => reloadKey.set(reloadKey() + 1)}
                />
                <ActionButton label={tr('Close')} tone="quiet" onPress={props.onClose} />
              </View>
            </View>
          </If>
          <If when={Boolean(editor()) && Boolean(draft())}>
            <AutomationEditor
              session={editor()!}
              draft={() => draft() ?? editor()!.initial}
              sessions={() => []}
              hasMoreSessions={() => false}
              loadingSessions={() => false}
              sessionAutoLoadPaused={() => false}
              sessionLoadError={() => ''}
              loadMoreSessions={() => {}}
              retrySessions={() => {}}
              onOpenSessions={() => {}}
              pending={pending}
              saveError={saveError}
              conflict={conflict}
              onDraftChange={(next) => draft.set(next)}
              onSave={save}
              onReloadConflict={() => reloadKey.set(reloadKey() + 1)}
              onCancel={() => {
                if (!pending()) props.onClose();
              }}
              onTestScript={testScript}
              scriptTest={scriptTest}
              room={{
                id: props.sessionId,
                title: props.roomTitle(),
                members: props.members,
                name: props.name,
              }}
            />
          </If>
        </View>
      </ModalDialog>
    </If>
  );
}

export function RoomSchedulesDialog(props: {
  open(): boolean;
  host: Host;
  roomId: string;
  tasks(): readonly AgentScheduledSummary[];
  loading(): boolean;
  error(): string;
  onRetry(): void;
  onNew(): void;
  onEdit(taskId: string): void;
  onClose(): void;
}) {
  return (
    <If when={props.open()}>
      <ModalDialog
        size="form"
        height={640}
        accessibilityLabel={tr('Scheduled messages')}
        onCancel={props.onClose}
      >
        <View style={{ flex: 1, minHeight: 0, gap: 10 }}>
          <Text style={{ ...bodyTextStyle, color: C.text, fontWeight: fontWeights.semibold }}>
            {tr('Scheduled messages')}
          </Text>
          <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ paddingRight: 4 }}>
            <RoomScheduledPanel
              host={props.host}
              roomId={props.roomId}
              tasks={props.tasks}
              loading={props.loading}
              error={props.error}
              onRetry={props.onRetry}
              onNew={props.onNew}
              onEdit={props.onEdit}
            />
          </Scroll>
          <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
            <ActionButton label={tr('Close')} tone="quiet" onPress={props.onClose} />
          </View>
        </View>
      </ModalDialog>
    </If>
  );
}
