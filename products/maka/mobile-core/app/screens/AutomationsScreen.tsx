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

import { formatRoomPreviewText } from '../../../workbench/app/roomMessage';
import { cleanup, computed, effect, safeAreaInsets, Scroll, signal, token } from 'nsh';
import { AlertDialog, NavPage } from 'nsh/base';
import type {
  AgentScheduledDetail,
  AgentScheduledSummary,
  AgentSchedules,
  Outcome,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import {
  formatDateTimeLocalized,
  formatScheduleCaptionLocalized,
  isFinishedStatus,
  scheduleOutcomeLabelKey,
  scheduleStatusLabelKey,
} from '../../../workbench/app/automationsCore';
import { hostQuery } from '../bridge';
import { currentLocale, currentTimeZone, tr, type MessageKey } from '../locale';
import { automationPages, changeAutomation, automationError } from '../state/automations';
import { activeHostInfo, hostById } from '../state/hostPool';
import {
  ActionButton,
  BannerNotice,
  Button,
  EmptyState,
  GroupRow,
  Icon,
  InsetGroup,
  ScopePills,
  ScreenHeader,
} from '../ui';
import { ComputerTitle, OfflineComputer } from './settings/ComputerContext';
import { SettingSwitch } from './settings/SettingsForm';
import { AutomationEditor } from './AutomationEditor';

export type AutomationScope = {
  rootId: string;
  sessionId?: string;
  sessionTitle?: string;
  executor?: boolean;
  room?: { id: string; title: string; members: readonly { id: string; name: string }[] };
};
type Editor = {
  targetTitle?: string | null;
  detail: AgentScheduledDetail | null;
  duplicate?: boolean;
};
function translate(key: string, values?: Readonly<Record<string, string | number>>): string {
  return tr(key as MessageKey, values);
}
function dateTime(at: number) {
  return formatDateTimeLocalized(at, currentLocale(), currentTimeZone());
}
function caption(row: AgentScheduledSummary) {
  return formatScheduleCaptionLocalized(
    row.schedule,
    row.timezone,
    currentTimeZone(),
    currentLocale(),
    translate,
  );
}
const outcome = (value: Outcome) => tr(scheduleOutcomeLabelKey(value));
function failed(row: AgentScheduledSummary) {
  return !!row.lastError || row.lastOutcome === 'failed' || row.lastOutcome === 'blocked';
}
function subtitle(row: AgentScheduledSummary) {
  const status = row.pendingFire
    ? tr('Automation is delivering a message')
    : row.lastOutcome === 'blocked'
      ? outcome('blocked')
      : row.lastError
        ? tr('Run failed')
        : row.lastOutcome
          ? outcome(row.lastOutcome)
          : null;
  const schedule = caption(row);
  const next =
    row.nextFireAt != null && row.status === 'active'
      ? tr('Automation next run: {time}', { time: dateTime(row.nextFireAt) })
      : null;
  return [
    [row.sessionTitle || row.sessionId, status].filter(Boolean).join(' · '),
    next ? `${schedule} · ${next}` : schedule,
  ].join('\n');
}

function roomSubtitle(row: AgentScheduledSummary) {
  const status =
    row.status === 'completed' && failed(row) ? null : tr(scheduleStatusLabelKey(row.status));
  return [subtitle(row), status, row.lastError].filter(Boolean).join(' · ');
}

function AutomationDetails(props: {
  scope: AutomationScope;
  row: () => AgentScheduledSummary;
  generation: () => number | undefined;
  edit: (editor: Editor) => void;
  close: () => void;
}) {
  const { rootId, room } = props.scope;
  const detail = signal<AgentScheduledDetail | null>(null),
    failure = signal(''),
    busy = signal(false);
  const row = props.row;
  const revision = computed(() => row().revision);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  effect(() => {
    const connection = props.generation(),
      rev = revision(),
      id = row().id;
    detail.set(null);
    failure.set('');
    if (connection === undefined) return;
    let current = true;
    cleanup(() => {
      current = false;
    });
    void hostQuery<AgentSchedules>(
      'agent',
      'schedules',
      { kind: 'get', taskId: id },
      rootId,
      connection,
    ).then(
      (result) => {
        if (!current) return;
        if (result.kind !== 'task' || !result.detail)
          return failure.set(tr('This automation no longer exists.'));
        const item = result.detail;
        const effect = item.task.effect;
        if (
          item.revision !== rev ||
          (effect.kind === 'room_message' ? effect.roomId !== room?.id : !!room)
        )
          return failure.set(tr('Automation changed. Reopen it to edit the latest version.'));
        detail.set(item);
      },
      (cause) => {
        if (current) failure.set(automationError(cause));
      },
    );
  });
  const edit = (duplicate: boolean) => {
    const generation = props.generation(),
      source = detail();
    if (generation !== undefined && source && !busy())
      props.edit({ detail: source, duplicate, targetTitle: row().sessionTitle });
  };
  async function change(kind: 'trigger_now' | 'delete' | 'pause' | 'resume') {
    const source = detail(),
      generation = props.generation();
    if (!source || generation === undefined || busy()) return;
    busy.set(true);
    try {
      if (kind === 'delete' || kind === 'trigger_now') {
        const { action } = await AlertDialog.show({
          title: kind === 'delete' ? tr('Delete automation?') : tr('Run now'),
          description: source.task.title,
          actions: [
            { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
            {
              id: 'confirm',
              label: kind === 'delete' ? tr('Delete') : tr('Run now'),
              role: kind === 'delete' ? 'destructive' : 'default',
            },
          ],
        });
        if (
          action !== 'confirm' ||
          !alive ||
          source !== detail() ||
          generation !== props.generation()
        )
          return;
      }
      await changeAutomation(rootId, generation, {
        kind,
        taskId: source.task.id,
        revision: source.revision,
      });
      if (alive) props.close();
    } catch (cause) {
      if (alive) {
        failure.set(automationError(cause));
        detail.set(null);
      }
    } finally {
      if (alive) busy.set(false);
    }
  }
  const task = () => detail()?.task;
  const editable = () => task()?.effect.kind !== 'discovery';
  const pending = () => busy() || !!detail()?.pendingFire;
  return (
    <>
      <If when={!!failure()}>
        <GroupRow title={failure()} multiline tone="destructive" />
      </If>
      <If when={!!detail()} else={!failure() ? <GroupRow title={tr('Loading…')} /> : undefined}>
        <GroupRow
          title={caption(row())}
          multiline
          subtitle={room ? formatRoomPreviewText(task()?.intent.body ?? '') : task()?.intent.body}
        />
        <If when={!!row().lastError}>
          <GroupRow multiline tone="destructive" title={row().lastError!} />
        </If>
        <If when={!!row().lastFireAt}>
          <GroupRow
            title={tr('Automation last run: {time}', {
              time: dateTime(row().lastFireAt!),
            })}
            multiline
            subtitle={
              task()?.runs[0]?.message ||
              (row().lastOutcome ? outcome(row().lastOutcome!) : undefined)
            }
          />
        </If>
        <If when={!isFinishedStatus(row().status)}>
          <SettingSwitch
            title={tr('Enabled')}
            checked={row().status === 'active'}
            disabled={pending()}
            change={(checked) => void change(checked ? 'resume' : 'pause')}
          />
          <If when={row().status === 'active'}>
            <GroupRow
              title={tr('Run now')}
              tone="primary"
              disabled={pending() || !detail()?.approved}
              onPress={() => void change('trigger_now')}
            />
          </If>
          <If when={editable()}>
            <GroupRow
              title={tr('Edit')}
              tone="primary"
              disabled={pending()}
              onPress={() => edit(false)}
            />
          </If>
        </If>
        <If when={editable()}>
          <GroupRow
            title={tr('New from this')}
            tone="primary"
            disabled={busy()}
            onPress={() => edit(true)}
          />
        </If>
        <GroupRow
          title={tr('Delete')}
          tone="destructive"
          disabled={pending()}
          onPress={() => void change('delete')}
        />
      </If>
    </>
  );
}

function Continuation(props: { list: ReturnType<typeof automationPages> }) {
  const { list } = props;
  return (
    <>
      <If when={!!list.failure()}>
        <BannerNotice
          title={list.failure()!}
          tone="destructive"
          actionLabel={tr('Retry')}
          onAction={list.retry}
        />
      </If>
      <If when={!!list.page()?.nextCursor && !list.failure()}>
        <InsetGroup>
          <GroupRow
            title={list.loadingMore() ? tr('Loading…') : tr('Load more')}
            tone="primary"
            divider={false}
            disabled={list.loadingMore()}
            onPress={() => void list.loadMore()}
          />
        </InsetGroup>
      </If>
    </>
  );
}

export function AutomationsScreen(props: {
  scope: AutomationScope;
  active: () => boolean;
  onBack: () => void;
  onOpenRoom: (sessionId: string) => void;
}) {
  const { rootId, room, sessionId } = props.scope;
  const generation = computed(() =>
    props.active() ? activeHostInfo(rootId)?.generation : undefined,
  );
  const scoped = signal(!!sessionId),
    selected = signal(''),
    editor = signal<Editor | null>(null);
  const list = automationPages(rootId, generation, () => ({
    kind: 'list',
    sessionId: scoped() ? sessionId : undefined,
    room: !!room,
  }));
  const rooms = automationPages(
    rootId,
    () => (scoped() ? undefined : generation()),
    () => ({ kind: 'list', room: true }),
  );
  const groups = computed(() => {
    const rows = list.page()?.tasks ?? [];
    return [
      { title: tr('Enabled'), items: rows.filter((r) => r.status === 'active') },
      { title: tr('Schedule paused'), items: rows.filter((r) => r.status === 'paused') },
      { title: tr('Finished'), items: rows.filter((r) => isFinishedStatus(r.status)) },
    ].filter((group) => group.items.length);
  });
  const create = () => {
    const gen = generation();
    if (gen !== undefined) editor.set({ detail: null, targetTitle: props.scope.sessionTitle });
  };
  const title = () => (room ? tr('Scheduled messages') : tr('Automations'));
  const add = () => (room ? tr('New scheduled message') : tr('New automation'));
  const backLabel = () =>
    room?.title ?? props.scope.sessionTitle ?? hostById(rootId)?.hostName ?? tr('Settings');
  const insets = safeAreaInsets();
  return (
    <NavPage
      title={title()}
      headerTitle={<ComputerTitle rootId={rootId} title={title()} />}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      headerRight={
        <Button
          accessibilityLabel={add()}
          disabled={generation() === undefined}
          onPress={create}
          style={{
            minWidth: 48,
            minHeight: 48,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="plus" color={token('primary')} size={22} />
        </Button>
      }
      ios={{
        headerRightItems: [
          {
            key: 'add',
            label: add(),
            symbol: 'plus',
            disabled: generation() === undefined,
            onPress: create,
          },
        ],
      }}
      header={
        <ScreenHeader
          title={title()}
          backLabel={backLabel()}
          onBack={props.onBack}
          trailing={
            <ActionButton
              title={add()}
              variant="quiet"
              compact
              minHeight={44}
              disabled={generation() === undefined}
              onPress={create}
            />
          }
        />
      }
      style={{ flex: 1 }}
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{ paddingTop: 16, paddingBottom: insets().bottom + 24 }}
      >
        <If when={generation() !== undefined} else={<OfflineComputer rootId={rootId} />}>
          <If when={!!sessionId && !room}>
            <ScopePills
              items={[
                { id: 'session', label: tr('This conversation') },
                { id: 'all', label: tr('All') },
              ]}
              selectedId={scoped() ? 'session' : 'all'}
              onSelect={(id) => {
                selected.set('');
                scoped.set(id === 'session');
              }}
            />
          </If>
          <If when={!list.page() && !list.failure()}>
            <EmptyState icon="clock" compact title={tr('Loading…')} />
          </If>
          <If
            when={list.page()?.tasks.length === 0 && (scoped() || rooms.page()?.tasks.length === 0)}
          >
            <EmptyState
              icon="clock"
              title={room ? tr('No scheduled messages') : tr('No automations yet')}
              subtitle={room?.title}
              actionTitle={add()}
              onAction={create}
            />
          </If>
          <Each of={groups()} key={(g) => g.title}>
            {(group) => (
              <InsetGroup header={group().title}>
                <Each of={group().items} key={(r) => r.id}>
                  {(row, index) => {
                    const expanded = () => selected() === row().id;
                    return (
                      <>
                        <GroupRow
                          leading={
                            <Icon
                              name={failed(row()) ? 'xCircle' : 'clock'}
                              size={22}
                              color={token(
                                failed(row())
                                  ? 'destructive'
                                  : row().status === 'active'
                                    ? 'primary'
                                    : 'muted-foreground',
                              )}
                            />
                          }
                          title={row().title}
                          subtitle={subtitle(row())}
                          multiline
                          chevron={!expanded()}
                          selected={expanded()}
                          divider={expanded() || index() < group().items.length - 1}
                          onPress={() => selected.set(expanded() ? '' : row().id)}
                        />
                        <If when={expanded()}>
                          <AutomationDetails
                            row={row}
                            generation={generation}
                            scope={props.scope}
                            close={() => selected.set('')}
                            edit={(value) => editor.set(value)}
                          />
                        </If>
                      </>
                    );
                  }}
                </Each>
              </InsetGroup>
            )}
          </Each>
          <Continuation list={list} />
          <If when={!scoped()}>
            <If when={!!rooms.page()?.tasks.length}>
              <InsetGroup
                header={tr('Scheduled messages')}
                footer={tr('Room schedules are managed in their Room')}
              >
                <Each of={rooms.page()?.tasks ?? []} key={(r) => r.id}>
                  {(row, index) => (
                    <GroupRow
                      title={row().title}
                      multiline
                      tone={failed(row()) ? 'destructive' : undefined}
                      chevron
                      onPress={() => props.onOpenRoom(row().sessionId)}
                      subtitle={roomSubtitle(row())}
                      divider={index() < (rooms.page()?.tasks.length ?? 0) - 1}
                    />
                  )}
                </Each>
              </InsetGroup>
            </If>
            <Continuation list={rooms} />
          </If>
        </If>
      </Scroll>
      <If when={!!editor()}>
        {() => {
          const source = editor()!;
          return (
            <AutomationEditor
              scope={props.scope}
              detail={source.detail}
              duplicate={source.duplicate}
              targetTitle={source.targetTitle}
              onClose={() => editor.set(null)}
              onSaved={(id) => {
                editor.set(null);
                selected.set(id);
              }}
            />
          );
        }}
      </If>
    </NavPage>
  );
}
