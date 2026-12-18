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
  inputAction,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import {
  BotChoiceCard,
  type BotChoiceDismissHandler,
  type BotChoiceSubmitHandler,
} from './BotChoiceCard';
import {
  deriveBotActionQueue,
  hasNewBotActionQueueItems,
  type BotOpenChoiceLike,
  type WaitingBotWorkerLike,
} from './botChoicesCore';
import type {
  ComposerSession,
  ComposerShelfStatus,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { ComposerShelf, ComposerShelfRow } from './Feedback';
import { createChecklist } from './Checklist';
import { createMessagesDock } from './MessagesDock';
import { createGoalContent, goalStatusLabel } from './GoalDialog';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  controlStyle,
  fontWeights,
  lineWidth,
  quietFocusStyle,
  radius,
  stateLayer,
  textTooltip,
} from './ui';

// The composer card's corner radius on the desktop. The strip sits on the
// card's straight top edge, inside its rounded corners.
const composerCorner = 24;

export function ComposerDetails(props: {
  session: Pick<
    ComposerSession,
    | 'sessionId'
    | 'checklist'
    | 'queue'
    | 'connected'
    | 'goal'
    | 'sends'
    | 'retrySend'
    | 'editSend'
    | 'checkSend'
    | 'dismissSend'
  >;
  statuses?(): readonly ComposerShelfStatus[];
}) {
  const session = props.session;
  const height = () => windowSize().height / 4;
  const goal = () => session.goal?.view()?.current;
  const goalPendingBusy = delayed(() => !!goal()?.pending, LOADING_DELAY_MS);
  const sendsBusy = delayed(() => session.sends().some((item) => item.busy), LOADING_DELAY_MS);
  const renderGoal = session.goal ? createGoalContent({ goal: session.goal }) : null;
  const todo = createChecklist(session.checklist, height, session.sessionId);
  const messages = createMessagesDock(session, height);

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const dismissGoal = () => {
    if (alive) void session.goal?.change('dismiss');
  };
  const hideTodo = () => {
    if (alive && todo.shown()) todo.hide();
  };

  const panels = {
    goal: {
      shown: () => !!goal() && !goal()!.dismissed,
      mark: () => (
        <If
          when={goal()?.status === 'active' || goalPendingBusy()}
          else={
            <Icon
              name={
                goal()?.status === 'achieved'
                  ? 'statusSuccess'
                  : goal()?.status === 'cancelled'
                    ? 'statusStopped'
                    : 'goal'
              }
              color={
                !!session.goal?.error() ||
                goal()?.status === 'blocked' ||
                goal()?.status === 'budget_limited'
                  ? C.warning
                  : goal()?.status === 'achieved'
                    ? C.success
                    : C.secondary
              }
            />
          }
        >
          <LoadingIndicator color={C.secondary} />
        </If>
      ),
      summary: () => tr(goalStatusLabel(goal()!.status)),
      preview: () => goal()!.objective,
      problem: () =>
        !!session.goal?.error() ||
        goal()?.status === 'blocked' ||
        goal()?.status === 'budget_limited',
      dismiss: () => {
        const current = goal();
        return current &&
          !current.pending &&
          (current.status === 'achieved' || current.status === 'cancelled')
          ? dismissGoal
          : null;
      },
      dismissLabel: () => tr('Dismiss Goal'),
      content: () => (
        <View style={{ minHeight: 0, flexShrink: 1, padding: 16 }}>{renderGoal!()}</View>
      ),
    },
    todo: {
      ...todo,
      dismiss: () => (todo.shown() ? hideTodo : null),
      dismissLabel: () => tr('Hide todo'),
    },
    messages: {
      ...messages,
      mark: () => (
        <If
          when={sendsBusy()}
          else={<Icon name="queue" color={messages.problem() ? C.warning : C.secondary} />}
        >
          <LoadingIndicator color={C.secondary} />
        </If>
      ),
    },
  };
  type Panel = keyof typeof panels;
  const keys: Panel[] = ['goal', 'todo', 'messages'];
  const available = computed(() => keys.filter((key) => panels[key].shown()));
  const selected = signal<Panel | null>(null);
  const labels: Record<Panel, () => string> = {
    goal: () => tr('Goal'),
    todo: () => tr('Todo'),
    messages: () => tr('Messages'),
  };
  const accessibilityLabels: Record<Panel, () => string> = {
    goal: () => `${tr('Goal progress')}: ${panels.goal.summary()}`,
    todo: () => tr('Toggle conversation todo'),
    messages: () => tr('Messages'),
  };

  const toggle = (key: Panel) => {
    if (alive && panels[key].shown()) selected.set(selected() === key ? null : key);
  };
  const dismiss = (key: Panel) => {
    if (!alive) return;
    panels[key].dismiss()?.();
  };
  effect(() => {
    const current = selected();
    if (current !== null && !panels[current].shown()) selected.set(null);
  });

  // The list opens above the row on the desktop, so the row stays under the
  // pointer and the chevron points the way the list opens.
  const chevron = (key: Panel) => (
    <Icon
      name={selected() === key ? 'down' : platform.idiom === 'terminal' ? 'right' : 'up'}
      color={C.muted}
    />
  );
  const summary = (key: Panel) => (
    <If when={!!panels[key].summary()}>
      <Text style={{ ...captionTextStyle, color: panels[key].problem() ? C.warning : C.muted }}>
        {panels[key].summary()}
      </Text>
    </If>
  );
  const preview = (key: Panel) => (
    <Text
      style={[
        {
          ...captionTextStyle,
          flex: 1,
          minWidth: 0,
          color: panels[key].problem()
            ? C.warning
            : key === 'todo' && platform.idiom !== 'terminal'
              ? C.text
              : C.muted,
        },
        { numberOfLines: 1 },
      ]}
    >
      {panels[key].preview()}
    </Text>
  );
  const dismissButton = (key: Panel) => (
    <Button
      accessibilityLabel={panels[key].dismissLabel()}
      tooltip={textTooltip(panels[key].dismissLabel)}
      onPress={inputAction(dismiss, key)}
      style={{
        ...controlStyle(),
        paddingHorizontal: 8,
        flexShrink: 0,
        backgroundColor: 'transparent',
      }}
    >
      <Icon name="close" color={C.muted} />
    </Button>
  );

  // Keep each tab, its inline preview, and its optional dismiss button inside
  // one cohesive unit so sibling tabs never separate a tab from its close action.
  const panelItem = (key: Panel) => {
    const single = () => available().length === 1;
    const hasDismiss = () => panels[key].dismiss() !== null;
    if (platform.idiom === 'terminal') {
      return (
        <View
          style={{
            ...(single() ? { flex: 1, minWidth: 0, gap: 4 } : { flexShrink: 0 }),
            flexDirection: 'row',
            alignItems: 'center',
            borderRadius: controlStyle().borderRadius,
            backgroundColor: !single() && selected() === key ? C.cardRaised : 'transparent',
          }}
        >
          <Button
            accessibilityLabel={accessibilityLabels[key]()}
            tooltip={textTooltip(panels[key].preview)}
            selected={selected() === key}
            onPress={inputAction(toggle, key)}
            style={{
              ...controlStyle(),
              flexDirection: 'row',
              gap: 8,
              alignItems: 'center',
              flexShrink: 0,
              backgroundColor: single() && selected() === key ? C.cardRaised : 'transparent',
            }}
            hoverStyle={{ backgroundColor: C.cardRaised }}
            activeStyle={{ backgroundColor: C.pressed }}
            focusVisibleStyle={{ backgroundColor: C.pressed }}
          >
            {panels[key].mark()}
            <Text style={{ ...captionTextStyle, color: C.text }}>{labels[key]()}</Text>
            {summary(key)}
            {chevron(key)}
          </Button>
          <If when={single()}>
            <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center' }}>
              <If when={selected() === null}>{preview(key)}</If>
            </View>
          </If>
          <If when={hasDismiss()}>{dismissButton(key)}</If>
        </View>
      );
    }
    const stretch = () => key === 'todo' || single();
    return (
      <View
        style={{
          ...(key === 'todo'
            ? { flex: 1, minWidth: single() ? 0 : 200 }
            : single()
              ? { flex: 1, minWidth: 0 }
              : { flexShrink: 0 }),
          flexDirection: 'row',
          alignItems: 'center',
          gap: single() && hasDismiss() ? 4 : 0,
          borderRadius: controlStyle().borderRadius,
          backgroundColor: !single() && selected() === key ? stateLayer('selected') : 'transparent',
        }}
      >
        <Button
          accessibilityLabel={accessibilityLabels[key]()}
          tooltip={textTooltip(panels[key].preview)}
          selected={selected() === key}
          onPress={inputAction(toggle, key)}
          style={{
            ...controlStyle(),
            ...(stretch() ? { flex: 1, minWidth: 0 } : { flexShrink: 0 }),
            flexDirection: 'row',
            gap: 8,
            alignItems: 'center',
            backgroundColor: 'transparent',
          }}
        >
          {panels[key].mark()}
          {key === 'todo' ? (
            <>
              {preview('todo')}
              {summary('todo')}
            </>
          ) : (
            <>
              <Text style={{ ...captionTextStyle, color: C.text }}>{labels[key]()}</Text>
              {summary(key)}
              {single() ? preview(key) : null}
            </>
          )}
          {chevron(key)}
        </Button>
        <If when={hasDismiss()}>{dismissButton(key)}</If>
      </View>
    );
  };

  const row = () => (
    <View
      style={{
        flexDirection: 'row',
        flexWrap: available().length > 1 ? 'wrap' : 'nowrap',
        alignItems: 'center',
        gap: 4,
        padding: 4,
        flexShrink: 0,
      }}
    >
      <Each of={available()} key={(key) => key}>
        {(key) => panelItem(key())}
      </Each>
    </View>
  );
  const detail = () => (
    <Each of={selected() === null ? [] : [selected()!]} key={(key) => key}>
      {(key) => (
        <View
          style={{
            minHeight: 0,
            flexShrink: 1,
            maxHeight: selected() === 'goal' ? windowSize().height / 2 : height(),
            ...(platform.idiom === 'terminal'
              ? { borderTopWidth: 1, borderTopColor: C.line }
              : { borderBottomWidth: 1, borderBottomColor: C.lineSoft }),
          }}
        >
          {panels[key()].content()}
        </View>
      )}
    </Each>
  );
  const statuses = () => props.statuses?.() ?? [];
  return (
    <If when={available().length > 0 || statuses().length > 0}>
      <ComposerShelf inset={composerCorner} accessibilityLabel={tr('Conversation details')}>
        <Each of={statuses()} key="index">
          {(item, index) => (
            <ComposerShelfRow
              tone={item().tone}
              message={item().message}
              detail={item().detail}
              action={item().action}
              secondaryAction={item().secondaryAction}
              onDismiss={item().onDismiss}
              divided={available().length > 0 || index() + 1 < statuses().length}
            />
          )}
        </Each>
        <If when={available().length > 0}>
          {platform.idiom === 'terminal' ? null : detail()}
          {row()}
          {platform.idiom === 'terminal' ? detail() : null}
        </If>
      </ComposerShelf>
    </If>
  );
}

export function BotActionQueueShelf<W extends WaitingBotWorkerLike>(props: {
  sessionId(): string | null;
  openChoices(): readonly BotOpenChoiceLike[];
  waitingWorkers(): readonly W[];
  onSubmitChoice?: BotChoiceSubmitHandler;
  onDismissChoice?: BotChoiceDismissHandler;
  onOpenWorker?(worker: W): void;
}) {
  const queue = computed(() => deriveBotActionQueue(props.openChoices(), props.waitingWorkers()));
  const expanded = signal(true);
  let knownKeys = new Set<string>();

  effect(() => {
    const current = queue();
    if (current.isEmpty) {
      knownKeys = new Set();
      return;
    }
    if (hasNewBotActionQueueItems(knownKeys, current.itemKeys)) {
      expanded.set(true);
    }
    knownKeys = new Set(current.itemKeys);
  });

  const toggleExpanded = () => {
    expanded.set(!untracked(expanded));
  };
  const drawerMaxHeight = () => Math.max(120, Math.min(320, Math.floor(windowSize().height * 0.4)));
  const countLabel = () => tr('{count} waiting on you', { count: queue().totalCount });
  const chevronName = () => (expanded() ? 'down' : platform.idiom === 'terminal' ? 'right' : 'up');

  const body = () => (
    <If when={expanded()}>
      <Scroll
        accessibilityLabel={tr('Waiting on you')}
        style={{
          maxHeight: drawerMaxHeight(),
          minHeight: 0,
          flexShrink: 1,
          flexGrow: 0,
          borderBottomWidth: platform.idiom === 'terminal' ? 0 : lineWidth(),
          borderTopWidth: platform.idiom === 'terminal' ? lineWidth() : 0,
          borderColor: C.line,
        }}
      >
        <View
          style={{
            paddingHorizontal: platform.idiom === 'terminal' ? 8 : 12,
            paddingVertical: platform.idiom === 'terminal' ? 6 : 10,
            gap: 8,
          }}
        >
          <Each of={queue().openChoices} key={(item) => `${item.sequence}:${item.choices.id}`}>
            {(item) => (
              <BotChoiceCard
                compact
                sessionId={props.sessionId() ?? undefined}
                sequence={item().sequence}
                choices={() => item().choices}
                onSubmit={props.onSubmitChoice}
                onDismiss={props.onDismissChoice}
              />
            )}
          </Each>
          <Each of={queue().waitingWorkers} key={(worker) => worker.id}>
            {(worker) => (
              <Button
                accessibilityLabel={tr('Open waiting task {title}', { title: worker().title })}
                onPress={() => props.onOpenWorker?.(worker())}
                style={{
                  alignSelf: 'stretch',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                  paddingHorizontal: platform.idiom === 'terminal' ? 6 : 10,
                  paddingVertical: platform.idiom === 'terminal' ? 4 : 8,
                  borderRadius: radius(6),
                  borderWidth: lineWidth(),
                  borderColor: C.line,
                  backgroundColor: C.card,
                }}
                hoverStyle={{ backgroundColor: stateLayer('hover') }}
                activeStyle={{ backgroundColor: stateLayer('press') }}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="pause" color={C.warning} />
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      color: C.text,
                      fontWeight: fontWeights.medium,
                      flex: 1,
                      minWidth: 0,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {worker().title}
                </Text>
                <Icon name="right" color={C.muted} />
              </Button>
            )}
          </Each>
        </View>
      </Scroll>
    </If>
  );

  const header = () => (
    <Button
      accessibilityLabel={countLabel()}
      accessibilityState={{ expanded: expanded() }}
      onPress={toggleExpanded}
      style={{
        alignSelf: 'stretch',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: platform.idiom === 'terminal' ? 8 : 12,
        paddingVertical: platform.idiom === 'terminal' ? 4 : 7,
      }}
      hoverStyle={{ backgroundColor: stateLayer('hover') }}
      activeStyle={{ backgroundColor: stateLayer('press') }}
      focusStyle={quietFocusStyle()}
    >
      <View
        style={{
          minWidth: 18,
          height: 18,
          paddingHorizontal: 5,
          borderRadius: 9,
          backgroundColor: C.warning,
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        }}
      >
        <Text
          style={{
            color: C.onAction,
            fontSize: 11,
            fontWeight: fontWeights.semibold,
            lineHeight: 14,
          }}
        >
          {String(queue().totalCount)}
        </Text>
      </View>
      <Text
        style={{
          ...captionTextStyle,
          color: C.text,
          fontWeight: fontWeights.semibold,
          flexShrink: 0,
        }}
      >
        {countLabel()}
      </Text>
      <If when={!expanded() && queue().firstSummary.length > 0}>
        <Text
          style={[
            { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
            { numberOfLines: 1 },
          ]}
        >
          {`· ${queue().firstSummary}`}
        </Text>
      </If>
      <If when={expanded() || queue().firstSummary.length === 0}>
        <View style={{ flex: 1 }} />
      </If>
      <Icon name={chevronName()} color={C.muted} />
    </Button>
  );

  return (
    <If when={!queue().isEmpty}>
      <ComposerShelf
        inset={composerCorner}
        accessibilityLabel={tr('Waiting on you')}
        style={
          platform.idiom === 'terminal'
            ? undefined
            : {
                backgroundColor: C.sheet,
                borderWidth: lineWidth(),
                borderColor: C.line,
                borderRadius: radius(12),
                marginBottom: 8,
              }
        }
      >
        {platform.idiom === 'terminal' ? null : body()}
        {header()}
        {platform.idiom === 'terminal' ? body() : null}
      </ComposerShelf>
    </If>
  );
}
