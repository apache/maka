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
  fontScale,
  keyboardFrame,
  List,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  token,
  View,
  windowSize,
} from 'nsh';
import { Dialog } from 'nsh/base';
import { activeWorkers, type ObservedState } from '../../../../workbench/app/bakaTranscriptCore';
import { parseWorkerPillTitle, workerStatus } from '../../../../workbench/app/bakaWorkerStatus';
import { trackWorkerProgress } from '../../../../workbench/app/workerProgress';
import {
  hostQuery,
  watchHost,
  onWatchAvailability,
  type ServiceMethods,
  type AgentSession,
} from '../../bridge';
import { formatCount, tr } from '../../locale';
import { activeHostInfo } from '../../state/hostPool';
import { isHostBakaSession, watchRelatedSessions } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  BannerNotice,
  Button,
  glassSurfaceStyle,
  useLiquidGlass,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
  StatusDot,
} from '../../ui';
import { sheetInsets } from '../../ui/SheetHeader';
import { type activeTaskRows, familyDetent, familyRows } from './familyRows';

const taskTarget = platform.os === 'android' ? 48 : spacing.rowMinHeight;

export function BakaTaskButton(props: {
  group: ReturnType<typeof activeTaskRows>;
  onPress: () => void;
}) {
  const first = () => props.group.rows[0]?.title ?? '';
  const waiting = () => props.group.waiting;
  const running = () => props.group.running;
  const summary = () =>
    [
      waiting() && tr('{count} waiting', { count: formatCount(waiting()) }),
      running() && tr('{count} running', { count: formatCount(running()) }),
    ]
      .filter(Boolean)
      .join(' · ');
  const title = () =>
    [tr('Subagents'), parseWorkerPillTitle(first()).shortLabel].filter(Boolean).join(' · ');
  return (
    <Button
      testID="baka-tasks"
      accessibilityLabel={[tr('Subagents'), summary(), first()].join(' · ')}
      onPress={props.onPress}
      style={{
        ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
        flexDirection: 'row',
        alignItems: 'center',
        minHeight: taskTarget,
        paddingHorizontal: 14,
        gap: 8,
        marginBottom: 6,
      }}
    >
      <StatusDot kind={waiting() ? 'waiting' : 'working'} />
      <Text
        style={{
          ...type.subheadlineMedium,
          color: token('glass-foreground'),
          flex: 1,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {title()}
      </Text>
      <Text
        style={{
          ...type.footnote,
          color: token(waiting() ? 'warning-ink' : 'glass-muted'),
          flexShrink: 1,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {summary()}
      </Text>
      <Icon name="chevronRight" color={token('glass-muted')} size={14} />
    </Button>
  );
}

export type FamilyTarget =
  | { kind: 'parent'; id: string }
  | { kind: 'session'; session: AgentSession };
type Catalog = ReturnType<typeof watchRelatedSessions>;

type Frame = ServiceMethods['agent']['watchWorkerProgress']['output'];
let workerWatchId = 0;

function watchBakaWorkers(rootId: string, parentSessionId: string) {
  const progress = signal<ReadonlyMap<string, Frame['upsert'][number]>>(new Map());
  const receipts = signal<ReadonlyMap<string, ObservedState>>(new Map());
  const connection = computed(() =>
    isHostBakaSession(rootId, parentSessionId) ? activeHostInfo(rootId)?.generation : undefined,
  );
  effect(() => {
    const generation = connection();
    if (generation == null) return;
    const tracker = trackWorkerProgress(
      (run) => hostQuery('agent', 'execution', run, rootId, generation),
      (rows) => progress.set(rows),
      (rows) => receipts.set(rows),
    );
    const stop = watchHost<Frame>(
      rootId,
      generation,
      'bakaWorkers:' + ++workerWatchId,
      'watchWorkerProgress',
      { parentSessionId },
      tracker.accept,
      (cause) => {
        tracker.reset();
        console.warn('Could not watch Baka workers', cause);
      },
    );
    onWatchAvailability(stop.setAvailable);
    cleanup(() => {
      stop();
      tracker.reset();
    });
  });
  return (session: AgentSession) => {
    const live = progress();
    const recent = receipts();
    if (!live.has(session.id) && !recent.has(session.id)) return;
    return activeWorkers([session], parentSessionId, live, recent)[0];
  };
}

function FamilyDestination(props: {
  session: AgentSession;
  worker?: ReturnType<typeof watchBakaWorkers>;
  relation: string;
  ordinal?: number;
  divider: boolean;
  onSelect: (session: AgentSession) => void;
  onReference?: (session: AgentSession) => void;
}) {
  const title = () =>
    props.ordinal
      ? '#' + formatCount(props.ordinal) + ' · ' + props.session.title
      : props.session.title;
  const worker = computed(() => props.worker?.(props.session));
  const activity = () => worker()?.activity ?? props.session.activity;
  const status = computed(() => {
    const row = worker();
    if (row) return workerStatus(row, tr);
    return activity() === 'working'
      ? tr('Running')
      : activity() === 'waiting'
        ? tr('Waiting for your response')
        : tr('Idle');
  });
  const detail = () =>
    [activity() !== 'idle' && status(), props.session.appliedRole?.name]
      .filter(Boolean)
      .join(' · ');
  return (
    <View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Button
          testID={'family-row:' + props.session.id}
          accessibilityLabel={[props.relation, title(), status(), props.session.appliedRole?.name]
            .filter(Boolean)
            .join(' · ')}
          onPress={() => props.onSelect(props.session)}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: spacing.rowMinHeight,
            paddingLeft: spacing.pageX,
            paddingRight: props.onReference ? 4 : spacing.pageX,
            paddingVertical: 11,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 10,
          }}
        >
          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
            <Text
              style={{
                ...type.body,
                color: token('foreground'),
                numberOfLines: 2,
                textOverflow: 'ellipsis',
              }}
            >
              {title()}
            </Text>
            <If when={detail()}>
              {(text) => (
                <Text
                  style={{
                    ...type.footnote,
                    color: token(activity() === 'waiting' ? 'warning-ink' : 'muted-foreground'),
                    numberOfLines: 2,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {text()}
                </Text>
              )}
            </If>
          </View>
          <If when={activity() === 'waiting'}>
            <Icon name="warning" size={16} color={token('warning-ink')} />
          </If>
          <If when={activity() === 'working'}>
            <StatusDot kind="working" />
          </If>
          <If when={!props.onReference}>
            <Icon name="chevronRight" size={16} color={token('tertiary-foreground')} />
          </If>
        </Button>
        <If when={props.onReference}>
          <Button
            testID={'baka-reference:' + props.session.id}
            accessibilityLabel={tr('Add a reference') + ' · ' + title()}
            accessibilityHint={tr('Insert into input')}
            pressScale="icon"
            onPress={() => props.onReference?.(props.session)}
            style={{
              height: taskTarget,
              width: taskTarget,
              alignItems: 'center',
              justifyContent: 'center',
              marginRight: 4,
            }}
          >
            <Text style={{ ...type.headline, color: token('muted-foreground') }}>@</Text>
          </Button>
        </If>
      </View>
      <If when={props.divider}>
        <GroupDivider />
      </If>
    </View>
  );
}

function FamilySection(props: {
  title: string;
  catalog: Catalog;
  tasks?: ReturnType<typeof activeTaskRows>;
  currentId: string;
  worker?: ReturnType<typeof watchBakaWorkers>;
  showEmpty?: boolean;
  onSelect: (session: AgentSession) => void;
  onReference?: (session: AgentSession) => void;
}) {
  const group = computed(
    () => props.tasks ?? familyRows(props.catalog.sessions() ?? [], props.currentId),
  );
  const heading = () => {
    const { rows, waiting, running } = group();
    if (!rows.length) {
      if (props.catalog.error()) return null;
      if (!props.catalog.sessions())
        return props.tasks ? tr('Loading…') : props.title + ' · ' + tr('Loading…');
      return props.showEmpty ? tr('No subagents') : null;
    }
    return [
      !props.tasks && props.title + ' (' + formatCount(rows.length) + ')',
      waiting && tr('{count} waiting', { count: waiting }),
      running && tr('{count} running', { count: running }),
    ]
      .filter(Boolean)
      .join(' · ');
  };
  return (
    <View>
      <If when={props.catalog.error()}>
        {(error) => (
          <View style={{ marginHorizontal: spacing.pageX, marginBottom: 8 }}>
            <BannerNotice source={props.title} title={error()} tone="destructive" />
          </View>
        )}
      </If>
      <If when={heading()}>
        {(label) => (
          <Text
            role="header"
            style={{
              ...type.subheadlineMedium,
              color: token('muted-foreground'),
              paddingHorizontal: spacing.pageX + 16,
              paddingBottom: 6,
            }}
          >
            {label()}
          </Text>
        )}
      </If>
      <If when={group().rows.length > 0}>
        <InsetGroup elevated>
          <List
            viewport="parent"
            each={group().rows}
            keyExtractor={(session) => session.id}
            estimatedItemSize={spacing.rowMinHeight}
          >
            {(session, index) => (
              <FamilyDestination
                session={session()}
                worker={props.worker}
                relation={props.title}
                ordinal={group().ordinal(session())}
                divider={index() + 1 < group().rows.length}
                onSelect={props.onSelect}
                onReference={props.onReference}
              />
            )}
          </List>
        </InsetGroup>
      </If>
    </View>
  );
}

type FamilyProps = {
  rootId: string;
  session: AgentSession;
  childrenCatalog: Catalog;
  tasks?: { group: ReturnType<typeof activeTaskRows>; reference: (session: AgentSession) => void };
  sides?: Catalog;
  onOpenSide: (session: AgentSession) => void;
  onOpen: (target: FamilyTarget) => void;
  onClose: () => void;
};

export function ChatFamily(props: FamilyProps) {
  const reference = props.tasks?.reference;
  const parent = props.tasks ? undefined : props.session.parentSessionId;
  const open = signal(true);
  let action: (() => void) | undefined;
  const finish = (next?: () => void) => {
    if (!open()) return;
    action = next;
    open.set(false);
  };
  const title = () => (props.tasks ? tr('Subagents') : tr('Related conversations'));
  const siblings = parent
    ? watchRelatedSessions(props.rootId, parent, () => true, 'children')
    : undefined;
  const detent = () => {
    const children = props.tasks?.group.rows ?? props.childrenCatalog.sessions();
    if (parent || !children || props.childrenCatalog.error() || props.sides?.error())
      return 'large';
    return familyDetent(
      children.length + (props.sides?.sessions()?.length ?? 0),
      windowSize().height,
      fontScale(),
      keyboardFrame().height,
    );
  };
  return (
    <Dialog
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      open={open()}
      accessibilityLabel={title()}
      detents={[detent()]}
      grabber
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) finish();
      }}
      onClose={() => {
        props.onClose();
        action?.();
      }}
      style={{ flex: 1, minHeight: 0 }}
    >
      <FamilyContents
        {...props}
        siblings={siblings}
        onClose={() => finish()}
        onOpen={(target) => finish(() => props.onOpen(target))}
        onOpenSide={(session) => finish(() => props.onOpenSide(session))}
        onReference={reference ? (session) => finish(() => reference(session)) : undefined}
      />
    </Dialog>
  );
}

function FamilyContents(
  props: FamilyProps & { siblings?: Catalog; onReference?: (session: AgentSession) => void },
) {
  const worker = watchBakaWorkers(props.rootId, props.session.id);
  const layout = sheetInsets();
  const select = (session: AgentSession) => {
    props.onOpen({ kind: 'session', session });
  };
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        ...layout.extraGutters(),
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        paddingBottom: 'env(keyboard-inset-height)',
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          flexShrink: 0,
          paddingHorizontal: spacing.pageX,
          paddingVertical: 6,
          gap: 12,
        }}
      >
        <Text
          role="header"
          style={{
            ...type.headline,
            flex: 1,
            minWidth: 0,
            color: token('foreground'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.tasks ? tr('Subagents') : tr('Related conversations')}
        </Text>
        <Button
          bare
          accessibilityLabel={tr('Close')}
          activeStyle={
            useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
          }
          onPress={props.onClose}
          style={{
            width: 44,
            height: 44,
            ...glassSurfaceStyle(22, { interactive: true }),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={20} color={token('foreground')} />
        </Button>
      </View>
      <Scroll
        testID="family-picker"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
      >
        <If when={!props.tasks}>
          <Text
            style={{
              ...type.subheadline,
              color: token('muted-foreground'),
              paddingHorizontal: spacing.pageX,
              paddingBottom: 16,
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {tr('Current conversation: {title}', { title: props.session.title })}
          </Text>
        </If>
        <If when={props.tasks ? null : props.session.parentSessionId}>
          {(id) => (
            <InsetGroup elevated>
              <GroupRow
                leading={<Icon name="restore" size={20} color={token('primary')} />}
                title={tr('Open parent conversation')}
                subtitle={props.session.parentTitle ?? undefined}
                chevron
                onPress={() => {
                  const parentId = id();
                  props.onOpen({ kind: 'parent', id: parentId });
                }}
              />
            </InsetGroup>
          )}
        </If>
        <If when={props.siblings}>
          {(catalog) => (
            <FamilySection
              title={tr('Sibling conversations')}
              catalog={catalog()}
              currentId={props.session.id}
              onSelect={select}
            />
          )}
        </If>
        <FamilySection
          title={tr('Subagents')}
          worker={worker}
          tasks={props.tasks?.group}
          onReference={props.onReference}
          catalog={props.childrenCatalog}
          currentId={props.session.id}
          showEmpty={!props.siblings && !props.sides?.sessions()?.length}
          onSelect={select}
        />
        <If when={props.sides}>
          {(catalog) => (
            <FamilySection
              title={tr('All Side Questions')}
              catalog={catalog()}
              currentId={props.session.id}
              onSelect={(session) => {
                props.onOpenSide(session);
              }}
            />
          )}
        </If>
      </Scroll>
    </View>
  );
}
