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
  platform,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import { AlertDialog, NavPage } from 'nsh/base';
import { SegmentedControl } from 'nsh-system-controls';
import type {
  AgentScheduleChange,
  AgentScheduleCounts,
  AgentScheduledSummary,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import {
  countAutomations,
  filterAutomations,
  formatDateTimeLocalized,
  formatScheduleCaptionLocalized,
  isFinishedStatus,
  localTimeZone,
  scheduleOutcomeLabelKey,
  scheduleStatusLabelKey,
  workspaceLabel,
  type AutomationTab,
} from '../../../../workbench/app/automationsCore';
import { activeHostInfo, hostById } from '../../state/hostPool';
import { hapticSelection } from '../../state/preferences';
import { watchScheduleList } from '../../state/automations';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { currentLocale, formatCount, tr, type MessageKey } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import {
  BannerNotice,
  EmptyState,
  GroupRow,
  InsetGroup,
  ScopePills,
  ScreenHeader,
  SearchField,
  StatusDot,
} from '../../ui';
import { ListSkeleton } from '../../ui/Skeleton';
import { ComputerTitle, OfflineComputer } from './ComputerContext';

type Translate = (key: string, values?: Readonly<Record<string, string | number>>) => string;

function translate(key: string, values?: Readonly<Record<string, string | number>>): string {
  return tr(key as MessageKey, values);
}

function errorMessage(cause: unknown, fallback: string): string {
  const message = cause instanceof Error ? cause.message : String(cause ?? '');
  return message.trim() ? message : fallback;
}

export function AutomationsScreen(props: {
  rootId: string;
  active?: () => boolean;
  onBack: () => void;
  onOpenRoom: (sessionId: string) => void;
}) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const localTz = localTimeZone();
  const tab = signal<AutomationTab>('active');
  const search = signal('');

  const ordinaryRows = signal<AgentScheduledSummary[]>([]);
  const ordinaryCounts = signal<AgentScheduleCounts | null>(null);
  const ordinaryReady = signal(false);
  const loadError = signal('');
  const ordinaryRefresh = signal(0);

  const roomRows = signal<AgentScheduledSummary[]>([]);
  const roomReady = signal(false);
  const roomError = signal('');
  const roomRefresh = signal(0);

  const formatDateTime = (at: number, timeZone?: string) =>
    formatDateTimeLocalized(at, currentLocale(), timeZone);

  const scheduleCaption = (task: AgentScheduledSummary) =>
    formatScheduleCaptionLocalized(
      task.schedule,
      task.timezone,
      localTz,
      currentLocale(),
      translate,
    );

  effect(() => {
    if (props.active?.() === false) return;
    ordinaryRefresh();
    const generation = activeHostInfo(props.rootId)?.generation;
    if (generation === undefined) {
      ordinaryRows.set([]);
      ordinaryCounts.set(null);
      ordinaryReady.set(false);
      loadError.set('');
      return;
    }
    loadError.set('');
    let alive = true;
    const stop = watchScheduleList(props.rootId, generation, false, {
      onPartial: (rows, _revision, counts) => {
        if (!alive) return;
        ordinaryRows.set(rows);
        ordinaryCounts.set(counts);
        ordinaryReady.set(true);
      },
      onRows: (rows, _revision, counts) => {
        if (!alive) return;
        ordinaryRows.set(rows);
        ordinaryCounts.set(counts);
        ordinaryReady.set(true);
        loadError.set('');
      },
      onError: (cause) => {
        if (!alive) return;
        ordinaryReady.set(true);
        loadError.set(errorMessage(cause, tr('Could not load automations.')));
      },
    });
    cleanup(() => {
      alive = false;
      stop();
    });
  });

  effect(() => {
    if (props.active?.() === false) return;
    roomRefresh();
    const generation = activeHostInfo(props.rootId)?.generation;
    if (generation === undefined) {
      roomRows.set([]);
      roomReady.set(false);
      roomError.set('');
      return;
    }
    roomError.set('');
    let alive = true;
    const stop = watchScheduleList(props.rootId, generation, true, {
      onPartial: (rows) => {
        if (!alive) return;
        roomRows.set(rows);
        roomReady.set(true);
      },
      onRows: (rows) => {
        if (!alive) return;
        roomRows.set(rows);
        roomReady.set(true);
        roomError.set('');
      },
      onError: (cause) => {
        if (!alive) return;
        roomReady.set(true);
        roomError.set(errorMessage(cause, tr('Could not load automations.')));
      },
    });
    cleanup(() => {
      alive = false;
      stop();
    });
  });

  const counts = computed(() => {
    const server = ordinaryCounts();
    if (server) {
      return {
        active: server.active + server.paused,
        finished: server.finished,
        all: server.total,
      };
    }
    const local = countAutomations(ordinaryRows(), null);
    return { active: local.active, finished: local.finished, all: local.all };
  });

  const tabItems = () => [
    { id: 'active', label: tr('Active'), count: counts().active },
    { id: 'finished', label: tr('Finished tab'), count: counts().finished },
    { id: 'all', label: tr('All'), count: counts().all },
  ];

  const selectTab = (id: string) => {
    hapticSelection(tab(), id);
    tab.set(id as AutomationTab);
  };

  const filteredOrdinary = computed(() =>
    filterAutomations(ordinaryRows(), {
      tab: tab(),
      query: search(),
      sessionId: null,
    }),
  );
  const filteredRooms = computed(() =>
    filterAutomations(roomRows(), {
      tab: tab(),
      query: search(),
      sessionId: null,
    }),
  );

  let initializedTab = false;
  effect(() => {
    if (initializedTab || !ordinaryReady()) return;
    initializedTab = true;
    const current = counts();
    if (current.active === 0 && current.finished > 0) tab.set('finished');
  });

  const statusLine = (task: AgentScheduledSummary): { text: string; tone: 'danger' | 'muted' } => {
    if (task.pendingFire) return { text: tr('Automation is delivering a message'), tone: 'muted' };
    if (task.lastError) return { text: task.lastError, tone: 'danger' };
    if (isFinishedStatus(task.status) && task.lastOutcome && task.lastOutcome !== 'ok') {
      return {
        text: tr(scheduleOutcomeLabelKey(task.lastOutcome)),
        tone: task.lastOutcome === 'failed' ? 'danger' : 'muted',
      };
    }
    if (task.status === 'active' && task.nextFireAt != null) {
      return {
        text: tr(task.script ? 'Automation next check: {time}' : 'Automation next run: {time}', {
          time: formatDateTime(task.nextFireAt),
        }),
        tone: 'muted',
      };
    }
    if (task.status === 'paused') return { text: tr('Schedule paused'), tone: 'muted' };
    const when = task.lastFireAt ?? task.updatedAt;
    const base = `${tr(scheduleStatusLabelKey(task.status))} · ${formatDateTime(when)}`;
    return {
      text:
        task.fireCount > 0 ? `${base} · ${tr('{count} runs', { count: task.fireCount })}` : base,
      tone: 'muted',
    };
  };

  const dotKind = (task: AgentScheduledSummary): 'error' | 'working' | 'offline' => {
    if (task.lastError) return 'error';
    if (task.pendingFire) return 'working';
    if (task.status === 'active') return 'working';
    if (isFinishedStatus(task.status) && task.lastOutcome === 'failed') return 'error';
    return 'offline';
  };

  const ordinarySubtitle = (task: AgentScheduledSummary) => {
    const caption = scheduleCaption(task);
    const target = task.sessionTitle || workspaceLabel(task.workspacePath);
    const heading = target ? `${caption} · ${target}` : caption;
    return `${heading}\n${statusLine(task).text}`;
  };

  const roomSubtitle = (task: AgentScheduledSummary) => {
    const caption = scheduleCaption(task);
    const target =
      task.sessionTitle || task.homeRoomTitle || workspaceLabel(task.workspacePath) || tr('Room');
    return `${caption} · ${target}\n${statusLine(task).text}`;
  };

  const emptyTitle = () => {
    if (search().trim()) return tr('No matching automations');
    if (tab() === 'finished') return tr('No finished automations');
    if (counts().all === 0) return tr('No automations yet');
    return tr('No matching automations');
  };

  const runChange = (change: AgentScheduleChange) =>
    void work.run(async () => {
      if (!work.canWrite()) return;
      const result = await rpc.mutate('agent', 'schedule', change);
      if (result.kind === 'conflict') {
        ordinaryRefresh.update((value) => value + 1);
        roomRefresh.update((value) => value + 1);
        throw new Error(tr('Automation changed. Reopen it to edit the latest version.'));
      }
      if (result.kind === 'rejected') {
        throw new Error(result.reason || tr('Could not save the automation.'));
      }
    });

  const toggleTask = (task: AgentScheduledSummary) =>
    runChange({
      kind: task.status === 'paused' ? 'resume' : 'pause',
      taskId: task.id,
      revision: task.revision,
    });

  const deleteTask = (task: AgentScheduledSummary) =>
    runChange({ kind: 'delete', taskId: task.id, revision: task.revision });

  const openTaskActions = async (task: AgentScheduledSummary) => {
    if (work.busy()) return;
    hapticSelection();
    const paused = task.status === 'paused';
    const title = task.title || tr('Automations');
    const { action } = await AlertDialog.show({
      title,
      description: statusLine(task).text,
      actions: [
        { id: 'toggle', label: paused ? tr('Resume automation') : tr('Pause automation') },
        { id: 'delete', label: tr('Delete'), role: 'destructive' },
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      ],
    });
    if (action === 'toggle') toggleTask(task);
    if (action === 'delete') {
      const { action: confirmed } = await AlertDialog.show({
        title: tr('Delete automation?'),
        description: tr('Delete “{title}”?', { title }),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'delete', label: tr('Delete'), role: 'destructive' },
        ],
      });
      if (confirmed === 'delete') deleteTask(task);
    }
  };

  const backLabel = () => hostById(props.rootId)?.hostName ?? tr('Settings');
  const insets = safeAreaInsets();

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Automations')}
      headerTitle={<ComputerTitle rootId={props.rootId} title={tr('Automations')} />}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      popOnBack
      onBackPress={props.onBack}
      header={
        <ScreenHeader title={tr('Automations')} backLabel={backLabel()} onBack={props.onBack} />
      }
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: 12,
            paddingBottom: Math.max(insets().bottom, 20) + 24,
          }}
        >
          <If
            when={activeHostInfo(props.rootId) !== null}
            else={<OfflineComputer rootId={props.rootId} />}
          >
            <If when={work.error()}>
              <BannerNotice
                tone="destructive"
                title={work.error()}
                onDismiss={() => work.error.set('')}
              />
            </If>
            <If when={Boolean(loadError())}>
              <BannerNotice
                tone="destructive"
                title={loadError()}
                actionLabel={tr('Retry')}
                onAction={() => {
                  loadError.set('');
                  ordinaryRefresh.update((value) => value + 1);
                }}
              />
            </If>

            <If
              when={platform.os === 'ios'}
              else={
                <ScopePills
                  items={tabItems().map((item) => ({
                    id: item.id,
                    label: item.label,
                    count: item.count,
                  }))}
                  selectedId={tab()}
                  onSelect={selectTab}
                />
              }
            >
              <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 12 }}>
                <SegmentedControl
                  items={tabItems().map((item) => ({
                    title: item.count ? item.label + ' ' + formatCount(item.count) : item.label,
                  }))}
                  selectedIndex={tabItems().findIndex((item) => item.id === tab())}
                  onChange={({ index }) => selectTab(tabItems()[index].id)}
                />
              </View>
            </If>

            <SearchField
              value={search()}
              placeholder={tr('Search automations…')}
              onChange={search.set}
            />

            <If when={!ordinaryReady()}>
              <ListSkeleton compact />
            </If>
            <If when={ordinaryReady() && filteredOrdinary().length === 0}>
              <EmptyState compact icon="clock" tint="muted" title={emptyTitle()} />
            </If>
            <If when={filteredOrdinary().length > 0}>
              <InsetGroup>
                <Each of={filteredOrdinary()} key={(task) => task.id}>
                  {(item, index) => {
                    const task = () => item();
                    return (
                      <GroupRow
                        testID={`automation-row:${task().id}`}
                        title={task().title || tr('Automations')}
                        subtitle={ordinarySubtitle(task())}
                        multiline
                        leading={<StatusDot kind={dotKind(task())} size={8} />}
                        chevron
                        disabled={work.busy()}
                        divider={index() + 1 < filteredOrdinary().length}
                        onPress={() => void openTaskActions(task())}
                      />
                    );
                  }}
                </Each>
              </InsetGroup>
            </If>

            <If when={roomRows().length > 0 || roomError() || !roomReady()}>
              <InsetGroup
                header={tr('Scheduled in rooms ({count})', { count: filteredRooms().length })}
              >
                <If when={!roomReady()}>
                  <View style={{ padding: 16 }}>
                    <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                      {tr('Loading…')}
                    </Text>
                  </View>
                </If>
                <If when={Boolean(roomError())}>
                  <BannerNotice
                    tone="destructive"
                    title={roomError()}
                    actionLabel={tr('Retry')}
                    onAction={() => {
                      roomError.set('');
                      roomRefresh.update((value) => value + 1);
                    }}
                  />
                </If>
                <If when={roomReady() && !roomError() && filteredRooms().length === 0}>
                  <View style={{ padding: 16 }}>
                    <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                      {emptyTitle()}
                    </Text>
                  </View>
                </If>
                <Each of={filteredRooms()} key={(task) => task.id}>
                  {(item, index) => {
                    const task = () => item();
                    return (
                      <GroupRow
                        testID={`room-automation-row:${task().id}`}
                        title={task().title || tr('Scheduled message')}
                        subtitle={roomSubtitle(task())}
                        multiline
                        leading={<StatusDot kind={dotKind(task())} size={8} />}
                        chevron
                        divider={index() + 1 < filteredRooms().length}
                        onPress={() => props.onOpenRoom(task().sessionId)}
                      />
                    );
                  }}
                </Each>
              </InsetGroup>
            </If>
          </If>
        </Scroll>
      </View>
    </NavPage>
  );
}
