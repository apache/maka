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

import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentObservation,
  AgentScheduledDetail,
  AgentSchedules,
  AgentSessionPage,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import {
  computed,
  cleanup,
  effect,
  keyboardFrame,
  List,
  platform,
  reduceMotion,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import { createNavStack, Dialog, Input, MenuButton, NavPage, NavStack } from 'nsh/base';
import {
  applyDraftTimeZoneChange,
  buildDraftSchedule,
  createEditorDraft,
  isAutomationTargetSession,
  isDraftDirty,
  isValidTimeZone,
  supportedTimeZones,
  validateAndBuildInput,
  validateAndBuildRoomInput,
  type EditorDraft,
} from '../../../workbench/app/automationsCore';
import {
  extractRoomMentionIdsForDelivery,
  stripInlineMention,
} from '../../../workbench/app/roomMessage';
import { activeHostInfo } from '../state/hostPool';
import { hostMutate, hostQuery } from '../bridge';
import { currentLocale, currentTimeZone, tr } from '../locale';
import { AutomationUnconfirmed, saveAutomation } from '../state/automations';
import {
  catalogHead,
  catalogInput,
  catalogPages,
  catalogRetry,
  type CatalogWindow,
} from '../state/sessionCatalogCore';
import { spacing, type } from '../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  CatalogSearch,
  Icon,
  GroupRow,
  GroupDivider,
  InsetGroup,
} from '../ui';
import { confirmDiscard } from '../ui/SheetHeader';
import { SettingField } from './settings/SettingsForm';
import type { AutomationScope } from './AutomationsScreen';

function Field(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  multiline?: boolean;
  placeholder?: string;
  prose?: boolean;
  numeric?: boolean;
}) {
  if (platform.os === 'ios') {
    return (
      <SettingField
        label={props.label}
        placeholder={props.placeholder}
        value={props.value}
        edit={props.onChange}
        multiline={props.multiline}
        prose={props.prose}
        inline={props.prose && !props.multiline}
        keyboard={props.numeric ? 'number-pad' : undefined}
      />
    );
  }
  return (
    <View style={{ paddingHorizontal: 16, paddingVertical: 8, gap: 4 }}>
      <Text style={{ ...type.footnote, color: token('muted-foreground') }}>{props.label}</Text>
      <Input
        accessibilityLabel={props.label}
        value={props.value}
        placeholder={props.placeholder}
        multiline={props.multiline}
        onChange={({ value }) => props.onChange(value)}
        style={{ ...type.body, color: token('foreground'), minHeight: props.multiline ? 90 : 44 }}
      />
    </View>
  );
}

function Choice(props: {
  label: string;
  value: string;
  options: readonly { id: string; label: string }[];
  onSelect: (id: string) => void;
}) {
  return (
    <MenuButton
      accessibilityLabel={props.label}
      items={props.options.map((item) => ({ ...item, checked: item.id === props.value }))}
      onSelect={({ id }) => props.onSelect(id)}
    >
      <GroupRow
        title={props.label}
        value={props.options.find((item) => item.id === props.value)?.label ?? props.value}
        chevron
        accessible={false}
      />
    </MenuButton>
  );
}

function TimeZonePage(props: { selected: string; select: (zone: string) => void }) {
  const insets = safeAreaInsets();
  const query = signal('');
  const zones = computed(() => {
    const filter = query().trim().toLowerCase().replaceAll(' ', '_');
    return supportedTimeZones().filter((zone) => zone.toLowerCase().includes(filter));
  });
  return (
    <NavPage
      title={tr('Time zone')}
      style={{
        flex: 1,
        backgroundColor: token('surface'),
        paddingBottom: 'env(keyboard-inset-height)',
      }}
    >
      <CatalogSearch
        style={{ position: 'absolute', width: 0, height: 0 }}
        placeholder={tr('Time zone')}
        onQuery={({ value }) => query.set(value)}
      />
      <If when={zones().length === 0}>
        <GroupRow title={tr('No matches')} />
      </If>
      <List
        each={zones()}
        keyExtractor={(zone) => zone}
        estimatedItemSize={spacing.rowMinHeight}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
        style={{ flex: 1 }}
        contentStyle={{ paddingBottom: keyboardFrame().height > 0 ? 0 : insets().bottom }}
      >
        {(zone) => (
          <GroupRow
            title={zone()}
            selected={zone() === props.selected}
            multiline
            divider
            trailing={
              <If when={zone() === props.selected}>
                <Icon name="check" color={token('primary')} size={20} />
              </If>
            }
            onPress={() => props.select(zone())}
          />
        )}
      </List>
    </NavPage>
  );
}

export function AutomationEditor(props: {
  scope: AutomationScope;
  targetTitle?: string | null;
  detail: AgentScheduledDetail | null;
  duplicate?: boolean;
  onClose: () => void;
  onSaved: (id: string) => void;
}) {
  const mode = props.detail ? (props.duplicate ? 'duplicate' : 'edit') : 'create';
  const existing = mode === 'edit' ? props.detail : null;
  const initial = createEditorDraft(
    props.detail,
    props.scope.sessionId ?? null,
    currentTimeZone(),
    Date.now(),
    mode,
  );
  const draft = signal({
    ...initial,
    executor: props.detail
      ? props.detail.task.effect.kind === 'executor_session'
      : !!props.scope.executor,
    targetTitle: props.targetTitle,
  });

  const connection = computed(() => activeHostInfo(props.scope.rootId)?.generation);
  const inline = computed(() =>
    props.scope.room ? extractRoomMentionIdsForDelivery(draft().intentBody) : [],
  );
  const mentions = computed(() => new Set([...draft().mentions, ...inline()]));
  const choices = computed(() => {
    const members = new Map(props.scope.room?.members.map((m) => [m.id, m.name]));
    for (const id of mentions()) if (!members.has(id)) members.set(id, id);
    return [...members].map(([id, name]) => ({ id, name }));
  });
  const busy = signal(false);
  const unconfirmed = signal(false);
  const error = signal('');
  const preview = signal('');
  const testing = signal(false);
  const test = signal('');
  const catalog = signal<CatalogWindow>();
  const targets = computed(() => catalog()?.sessions.filter(isAutomationTargetSession) ?? []);
  const listError = signal('');
  let listSeq = 0;
  const loading = signal(false);
  const expandedSessions = signal(false);
  let alive = true;
  let previewSeq = 0;
  let scriptSeq = 0;
  cleanup(() => {
    alive = false;
    previewSeq++;
    scriptSeq++;
  });
  const patch = (part: Partial<ReturnType<typeof draft>>) => {
    if (busy() || unconfirmed()) return;
    draft.update((d) => ({ ...d, ...part }));
    error.set('');
  };
  const dirty = () => isDraftDirty(draft(), initial);
  const close = async () => {
    if (!busy() && (!dirty() || unconfirmed() || (await confirmDiscard()))) props.onClose();
  };
  const list = async () => {
    const generation = connection();
    if (generation === undefined || loading()) return;
    const seq = ++listSeq;
    const current = () => alive && seq === listSeq && connection() === generation;
    const read = (position?: Parameters<typeof catalogInput>[1]) =>
      hostQuery<AgentSessionPage>(
        'agent',
        'list',
        { ...catalogInput('all', position), rootsOnly: false },
        props.scope.rootId,
        generation,
      );
    loading.set(true);
    listError.set('');
    try {
      const head = catalog();
      if (head?.after) {
        const pages = catalogPages(head, 'extend', head.seen);
        try {
          const page = await read({ kind: 'after', revision: head.revision, cursor: head.after });
          if (!current()) return;
          pages.next(page);
          catalog.set(pages.result());
          return;
        } catch (cause) {
          if (!current()) return;
          if (catalogRetry(cause, 0, 'extend') !== 'refresh') throw cause;
          catalog.set(undefined);
        }
      }
      const page = await read();
      if (current()) catalog.set(catalogHead(page));
    } catch (cause) {
      if (current()) listError.set(String(cause));
    } finally {
      if (current()) loading.set(false);
    }
  };
  const save = async () => {
    const generation = connection();
    if (generation === undefined || busy() || unconfirmed()) return;
    busy.set(true);
    error.set('');
    try {
      const d = draft();
      const session =
        !props.scope.room && d.sessionId
          ? (
              await hostQuery<AgentObservation>(
                'agent',
                'observe',
                { sessionId: d.sessionId },
                props.scope.rootId,
                generation,
              )
            ).session
          : undefined;
      const built = props.scope.room
        ? validateAndBuildRoomInput(d, props.scope.room.id, existing, Date.now())
        : validateAndBuildInput(
            d,
            session && isAutomationTargetSession(session) ? session : undefined,
            existing,
            Date.now(),
          );
      if (!built.input) {
        error.set(
          Object.values(built.errors)
            .map((v) => tr(v))
            .join('\n'),
        );
        return;
      }
      const id = await saveAutomation(props.scope.rootId, generation, existing, built.input);
      if (alive) props.onSaved(id);
    } catch (cause) {
      if (alive) {
        if (cause instanceof AutomationUnconfirmed) {
          unconfirmed.set(true);
          error.set(
            tr('Save was not confirmed. Return to the list and check before trying again.'),
          );
        } else error.set(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (alive) busy.set(false);
    }
  };
  effect(() => {
    const d = draft();
    const seq = ++previewSeq;
    const generation = connection();
    preview.set('');
    if (generation === undefined || d.triggerKind === 'script') return;
    const built = buildDraftSchedule(
      d,
      existing ? { schedule: existing.task.schedule, timezone: existing.timezone } : null,
      Date.now(),
    );
    if (!built.schedule) return;
    const timer = setTimeout(() => {
      void hostQuery<AgentSchedules>(
        'agent',
        'schedules',
        {
          kind: 'preview_schedule',
          schedule: built.schedule,
          timezone: d.timezone.trim(),
          count: d.triggerKind === 'once' ? 1 : 3,
        },
        props.scope.rootId,
        generation,
      ).then(
        (result) => {
          if (alive && seq === previewSeq && result.kind === 'schedule_preview')
            preview.set(
              result.nextFires
                .map((at) =>
                  isValidTimeZone(d.timezone.trim())
                    ? new Intl.DateTimeFormat(currentLocale(), {
                        timeZone: d.timezone.trim(),
                        dateStyle: 'medium',
                        timeStyle: 'short',
                      }).format(at)
                    : new Date(at).toISOString(),
                )
                .join('\n'),
            );
        },
        (cause) => {
          if (alive && seq === previewSeq) preview.set(String(cause));
        },
      );
    }, 300);
    cleanup(() => clearTimeout(timer));
  });
  effect(() => {
    connection();
    draft().scriptSource;
    draft().sessionId;
    scriptSeq++;
    test.set('');
  });
  const testScript = async () => {
    const d = draft();
    const generation = connection();
    if (generation === undefined || !d.sessionId || busy() || testing()) return;
    testing.set(true);
    const seq = ++scriptSeq;
    test.set(tr('Testing script…'));
    try {
      const result = await hostMutate<ServiceMethods['agent']['testScheduleScript']['output']>(
        'agent',
        'testScheduleScript',
        {
          sessionId: d.sessionId,
          source: d.scriptSource,
          ...(existing ? { taskId: existing.task.id } : {}),
        },
        { rootId: props.scope.rootId, generation },
      );
      if (alive && seq === scriptSeq)
        test.set(
          [
            result.ok
              ? result.triggered
                ? tr('Triggered')
                : tr('Not triggered')
              : tr('Script reported an error'),
            result.stdout,
            result.stderr,
            result.error,
          ]
            .filter(Boolean)
            .join('\n'),
        );
    } catch (cause) {
      if (alive && seq === scriptSeq) test.set(String(cause));
    } finally {
      if (alive) testing.set(false);
    }
  };
  effect(() => {
    connection();
    ++listSeq;
    listError.set('');
    catalog.set(undefined);
    loading.set(false);
    expandedSessions.set(false);
  });
  const field = (label: string, key: keyof EditorDraft, multiline = false) => (
    <Field
      label={label}
      value={String(draft()[key])}
      prose={key === 'title' || key === 'intentBody'}
      numeric={key === 'intervalAmount' || key === 'scriptIntervalAmount' || key === 'maxFires'}
      multiline={multiline}
      onChange={(value) => patch({ [key]: value })}
    />
  );
  const choose = (
    label: string,
    key: keyof EditorDraft,
    options: { id: string; label: string }[],
  ) => (
    <Choice
      label={label}
      value={String(draft()[key])}
      options={options}
      onSelect={(id) => patch({ [key]: id })}
    />
  );
  const nav = createNavStack<'edit' | 'timezone'>(['edit']);
  const setTimeZone = (timezone: string) =>
    patch(applyDraftTimeZoneChange(draft(), timezone, props.detail, mode, Date.now()));
  const units = [
    { id: 'seconds', label: tr('Seconds') },
    { id: 'minutes', label: tr('Minutes') },
    { id: 'hours', label: tr('Hours') },
    { id: 'days', label: tr('Days') },
  ];
  const title = () =>
    props.scope.room
      ? existing
        ? tr('Edit scheduled message')
        : tr('New scheduled message')
      : existing
        ? tr('Edit automation')
        : tr('New automation');
  const canDismiss = () => !busy() && (!dirty() || unconfirmed());
  const saveDisabled = () => busy() || unconfirmed() || connection() === undefined;
  const form = () => (
    <>
      <If when={connection() === undefined}>
        <BannerNotice title={tr('Computer is offline')} />
      </If>
      <If when={!!error()}>
        <BannerNotice
          tone="destructive"
          title={error()}
          onDismiss={unconfirmed() ? undefined : () => error.set('')}
        />
      </If>
      <Scroll
        style={{ flex: 1, pointerEvents: busy() || unconfirmed() ? 'none' : 'auto' }}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
        contentStyle={{ paddingTop: 12, paddingBottom: 'calc(env(safe-area-inset-bottom) + 24px)' }}
      >
        <InsetGroup header={tr('Automation')}>
          {field(tr('Name'), 'title')}
          <GroupDivider inset={16} />
          {field(props.scope.room ? tr('Message') : tr('Instructions'), 'intentBody', true)}
        </InsetGroup>
        <InsetGroup header={tr('Conversation')}>
          <If
            when={props.scope.room}
            else={
              <>
                <GroupRow
                  title={
                    draft().sessionId ? tr('Conversation') : tr('Choose a target conversation')
                  }
                  disabled={connection() === undefined}
                  value={draft().targetTitle ?? draft().sessionId ?? ''}
                  chevron
                  onPress={() => {
                    expandedSessions.set(!expandedSessions());
                    if (expandedSessions() && !catalog()) void list();
                  }}
                />
                <If when={expandedSessions()}>
                  <Each of={targets()} key={(s) => s.id}>
                    {(s) => (
                      <GroupRow
                        title={s().title || s().id}
                        selected={draft().sessionId === s().id}
                        trailing={
                          <If when={draft().sessionId === s().id}>
                            <Icon name="check" color={token('primary')} size={20} />
                          </If>
                        }
                        onPress={() => {
                          patch({
                            sessionId: s().id,
                            executor: s().backend?.kind === 'executor',
                            targetTitle: s().title,
                          });
                          expandedSessions.set(false);
                        }}
                      />
                    )}
                  </Each>
                  <If when={loading()}>
                    <GroupRow title={tr('Loading…')} />
                  </If>
                  <If when={!loading() && !listError() && catalog()}>
                    <If when={catalog()?.after}>
                      <GroupRow title={tr('Load more')} onPress={() => void list()} />
                    </If>
                    <If when={!catalog()?.after && targets().length === 0}>
                      <GroupRow title={tr('No matching chats')} />
                    </If>
                  </If>
                </If>
                <If when={!draft().executor}>
                  <GroupDivider inset={16} />
                  {choose(tr('Delivery'), 'deliveryMode', [
                    { id: 'same_session', label: tr('Same conversation') },
                    { id: 'new_session', label: tr('New conversation') },
                  ])}
                  <If when={draft().deliveryMode === 'same_session'}>
                    <GroupDivider inset={16} />
                    {choose(tr('When busy'), 'busyBehavior', [
                      { id: 'steering', label: tr('Steer') },
                      { id: 'followup', label: tr('Follow up') },
                    ])}
                  </If>
                </If>
              </>
            }
          >
            <GroupRow title={props.scope.room?.title ?? ''} />
            <Each of={choices()} key={(m) => m.id}>
              {(m) => (
                <GroupRow
                  title={m().name}
                  selected={mentions().has(m().id)}
                  trailing={
                    <If when={mentions().has(m().id)}>
                      <Icon name="check" color={token('primary')} size={20} />
                    </If>
                  }
                  onPress={() =>
                    patch({
                      intentBody: inline().includes(m().id)
                        ? stripInlineMention(draft().intentBody, m().id)
                        : draft().intentBody,
                      mentions: mentions().has(m().id)
                        ? draft().mentions.filter((id) => id !== m().id)
                        : [...draft().mentions, m().id],
                    })
                  }
                />
              )}
            </Each>
          </If>
        </InsetGroup>
        <If when={!props.scope.room && expandedSessions() && listError()}>
          <BannerNotice
            tone="destructive"
            title={listError()}
            actionLabel={tr('Retry')}
            onAction={() => void list()}
          />
        </If>
        <InsetGroup header={tr('Schedule')}>
          {choose(tr('Trigger'), 'triggerKind', [
            { id: 'once', label: tr('Once') },
            { id: 'repeat', label: tr('Repeat') },
            { id: 'cron', label: tr('Cron') },
            { id: 'script', label: tr('Script') },
          ])}
          <If when={draft().triggerKind === 'once'}>
            <GroupDivider inset={16} />
            {field(tr('Date (YYYY-MM-DD)'), 'onceDate')}
            <GroupDivider inset={16} />
            {field(tr('Time (HH:MM)'), 'onceTime')}
          </If>
          <If when={draft().triggerKind === 'repeat'}>
            <GroupDivider inset={16} />
            {choose(tr('Repeat'), 'repeatKind', [
              { id: 'interval', label: tr('Interval') },
              { id: 'daily', label: tr('Daily') },
              { id: 'weekly', label: tr('Weekly') },
              { id: 'monthly', label: tr('Monthly') },
            ])}
            <If
              when={draft().repeatKind === 'interval'}
              else={
                <>
                  <GroupDivider inset={16} />
                  {field(tr('Time (HH:MM)'), 'repeatTime')}
                  <If when={draft().repeatKind === 'weekly'}>
                    <GroupDivider inset={16} />
                    <Choice
                      label={tr('Weekday')}
                      value={String(draft().repeatWeekday)}
                      options={[
                        tr('Monday'),
                        tr('Tuesday'),
                        tr('Wednesday'),
                        tr('Thursday'),
                        tr('Friday'),
                        tr('Saturday'),
                        tr('Sunday'),
                      ].map((label, i) => ({ id: String(i + 1), label }))}
                      onSelect={(id) => patch({ repeatWeekday: Number(id) })}
                    />
                  </If>
                  <If when={draft().repeatKind === 'monthly'}>
                    <GroupDivider inset={16} />
                    <Field
                      label={tr('Day of month')}
                      numeric
                      value={draft().repeatDayOfMonth ? String(draft().repeatDayOfMonth) : ''}
                      onChange={(value) => {
                        if (/^\d{0,2}$/.test(value)) patch({ repeatDayOfMonth: Number(value) });
                      }}
                    />
                  </If>
                </>
              }
            >
              <GroupDivider inset={16} />
              {field(tr('Every'), 'intervalAmount')}
              <GroupDivider inset={16} />
              {choose(tr('Unit'), 'intervalUnit', units)}
              <GroupDivider inset={16} />
              {choose(tr('Cadence'), 'intervalCadence', [
                { id: 'fixed', label: tr('Fixed') },
                { id: 'after_completion', label: tr('After completion') },
              ])}
            </If>
          </If>
          <If when={draft().triggerKind === 'cron'}>
            <GroupDivider inset={16} />
            {field(tr('Cron expression'), 'cronExpression')}
          </If>
          <If when={draft().triggerKind === 'script'}>
            <GroupDivider inset={16} />
            {field(tr('Script condition'), 'scriptSource', true)}
            <GroupDivider inset={16} />
            {field(tr('Check every'), 'scriptIntervalAmount')}
            <GroupDivider inset={16} />
            {choose(tr('Unit'), 'scriptIntervalUnit', units)}
            <GroupDivider inset={16} />
            <GroupRow
              title={tr('Test script')}
              disabled={
                testing() ||
                connection() === undefined ||
                !draft().sessionId ||
                !draft().scriptSource.trim()
              }
              onPress={() => void testScript()}
            />
            <If when={test()}>
              <GroupRow title={test()} multiline />
            </If>
          </If>
          <GroupDivider inset={16} />
          <If
            when={platform.os === 'ios'}
            else={
              <Choice
                options={supportedTimeZones().map((id) => ({ id, label: id }))}
                label={tr('Time zone')}
                value={draft().timezone}
                onSelect={setTimeZone}
              />
            }
          >
            <GroupRow
              title={tr('Time zone')}
              value={draft().timezone}
              chevron
              onPress={() => nav.push('timezone')}
            />
          </If>
          <If when={preview()}>
            <GroupDivider inset={16} />
            <GroupRow title={tr('Next runs')} subtitle={preview()} multiline />
          </If>
        </InsetGroup>
        <InsetGroup header={tr('Advanced')}>
          {choose(tr('Missed runs'), 'misfire', [
            { id: 'skip', label: tr('Skip') },
            { id: 'latest', label: tr('Run latest') },
          ])}
          <GroupDivider inset={16} />
          {field(tr('Maximum runs'), 'maxFires')}
          <GroupDivider inset={16} />
          {field(tr('Expiry date (YYYY-MM-DD)'), 'expiresDate')}
          <GroupDivider inset={16} />
          {field(tr('Expiry time (HH:MM)'), 'expiresTime')}
        </InsetGroup>
      </Scroll>
    </>
  );
  if (platform.os !== 'ios') {
    return (
      <Dialog
        open
        presentation="fullScreen"
        animation={reduceMotion() ? 'none' : 'slide'}
        accessibilityLabel={title()}
        closeOnSwipe={false}
        closeOnEscape={false}
        closeOnBackdropPress={false}
        onOpenChange={({ open }) => {
          if (!open) void close();
        }}
        style={{
          flex: 1,
          backgroundColor: token('grouped-bg'),
          paddingTop: 'env(safe-area-inset-top)',
        }}
      >
        <View
          style={{ flexDirection: 'row', alignItems: 'center', paddingHorizontal: spacing.pageX }}
        >
          <ActionButton
            title={tr('Cancel')}
            variant="quiet"
            compact
            minHeight={44}
            onPress={() => void close()}
          />
          <Text
            role="header"
            style={{ ...type.headline, color: token('foreground'), textAlign: 'center', flex: 1 }}
          >
            {title()}
          </Text>
          <ActionButton
            title={tr('Save')}
            variant="quiet"
            compact
            minHeight={44}
            disabled={saveDisabled()}
            onPress={() => void save()}
          />
        </View>
        {form()}
      </Dialog>
    );
  }
  return (
    <Dialog
      open
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={title()}
      closeOnSwipe={canDismiss()}
      closeOnEscape={canDismiss()}
      closeOnBackdropPress={false}
      onCancel={() => {
        if (!canDismiss()) void close();
      }}
      onOpenChange={({ open }) => {
        if (!open) void close();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) =>
          route === 'timezone' ? (
            <TimeZonePage
              selected={draft().timezone}
              select={(zone) => {
                setTimeZone(zone);
                nav.pop();
              }}
            />
          ) : (
            <NavPage
              title={title()}
              style={{ flex: 1, backgroundColor: token('grouped-bg') }}
              ios={{
                headerLeftItems: [
                  {
                    key: 'cancel',
                    systemItem: 'cancel',
                    label: tr('Cancel'),
                    disabled: busy(),
                    onPress: () => void close(),
                  },
                ],
                headerRightItems: [
                  {
                    key: 'save',
                    systemItem: 'save',
                    label: tr('Save'),
                    disabled: saveDisabled(),
                    onPress: () => void save(),
                  },
                ],
              }}
            >
              {form()}
            </NavPage>
          )
        }
      </NavStack>
    </Dialog>
  );
}
