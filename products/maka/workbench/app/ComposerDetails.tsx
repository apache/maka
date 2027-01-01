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
  keymap,
  platform,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import {
  BAKA_CHOICE_DISMISS_ALL_CONFIRM_MS,
  deriveBakaChoiceViewportStrip,
  type BakaChoiceViewportStripState,
  type BakaChoiceVisibilitySnapshot,
  type BakaOpenChoiceLike,
} from './bakaChoicesCore';
import type {
  ComposerSession,
  ComposerShelfStatus,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { ComposerShelf, ComposerShelfRow } from './Feedback';
import { createChecklist } from './Checklist';
import { formatTodoToggleAccessibilityLabel, formatTodoToggleTooltip } from './checklistBarCore';
import { createMessagesDock } from './MessagesDock';
import { createGoalContent, goalStatusLabel } from './GoalDialog';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  lookRadius,
  resolveButtonRecipe,
  resolveControlStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  useResolvedTheme,
  useUiShared,
  withAlpha,
} from '@maka-agent/ui';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

// The composer card's corner radius on the desktop. The strip sits on the
// card's straight top edge, inside its rounded corners.
const composerCorner = 18;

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
  onVisibleChange?(visible: boolean): void;
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const trayBackdrops = () => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const sel = resolveOpaqueLayer(t.surfaces.group.states.selected, bg);
    const hover = resolveOpaqueLayer(t.surfaces.group.states.hover, bg);
    const press = resolveOpaqueLayer(t.surfaces.group.states.press, bg);
    return t.terminal ? [bg, t.colors.raised, t.colors.pressed] : [bg, sel, hover, press];
  };
  const trayFg = (role: 'text' | 'secondary' | 'muted' | 'warning' | 'success') => {
    const t = theme();
    const base =
      role === 'warning' || role === 'success'
        ? t.colors[role]
        : t.surfaces.group.foregrounds[role];
    return resolveReadableToneAcross(base, trayBackdrops(), t);
  };
  const session = props.session;
  const height = () => windowSize().height / 4;
  const goal = () => session.goal?.view()?.current;
  const goalPendingBusy = delayed(() => !!goal()?.pending, LOADING_DELAY_MS);
  const sendsBusy = delayed(() => session.sends().some((item) => item.busy), LOADING_DELAY_MS);
  const renderGoal = session.goal ? createGoalContent({ goal: session.goal }).render : null;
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
                  ? trayFg('warning')
                  : goal()?.status === 'achieved'
                    ? trayFg('success')
                    : trayFg('secondary')
              }
            />
          }
        >
          <LoadingIndicator color={trayFg('secondary')} />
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
      dismissLabel: () => tr('Hide task checklist'),
    },
    messages: {
      ...messages,
      mark: () => (
        <If
          when={sendsBusy()}
          else={
            <Icon
              name="queue"
              color={messages.problem() ? trayFg('warning') : trayFg('secondary')}
            />
          }
        >
          <LoadingIndicator color={trayFg('secondary')} />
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
    todo: () => tr('Tasks'),
    messages: () => tr('Messages'),
  };
  const todoToggleCopy = () => ({
    expand: tr('Expand task checklist'),
    collapse: tr('Collapse task checklist'),
  });
  const accessibilityLabels: Record<Panel, () => string> = {
    goal: () => `${tr('Goal progress')}: ${panels.goal.summary()}`,
    todo: () =>
      formatTodoToggleAccessibilityLabel(
        selected() === 'todo',
        panels.todo.summary(),
        todoToggleCopy(),
      ),
    messages: () => tr('Messages'),
  };
  const toggleTooltipText = (key: Panel) =>
    key === 'todo'
      ? formatTodoToggleTooltip(selected() === 'todo', panels.todo.preview(), todoToggleCopy())
      : panels[key].preview();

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
      name={selected() === key ? 'down' : theme().terminal ? 'right' : 'up'}
      color={trayFg('muted')}
    />
  );
  const summary = (key: Panel) => (
    <If when={!!panels[key].summary()}>
      <Text
        style={{
          ...(key === 'todo' && !theme().terminal
            ? {
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                fontWeight: FONT_WEIGHTS.medium,
                color: panels[key].problem() ? trayFg('warning') : trayFg('secondary'),
              }
            : {
                ...captionStyle(),
                color: panels[key].problem() ? trayFg('warning') : trayFg('muted'),
              }),
          fontVariant: ['tabular-nums'],
          flexShrink: 0,
        }}
      >
        {panels[key].summary()}
      </Text>
    </If>
  );
  const preview = (key: Panel) => (
    <Text
      style={[
        {
          ...captionStyle(),
          flex: 1,
          minWidth: 0,
          color: panels[key].problem()
            ? trayFg('warning')
            : key === 'todo' && !theme().terminal
              ? trayFg('text')
              : trayFg('muted'),
        },
        SINGLE_LINE_TEXT,
      ]}
    >
      {panels[key].preview()}
    </Text>
  );
  const dismissButton = (key: Panel) => {
    const compactDesktop = !theme().terminal;
    const compactSize = shared.isTouchIdiom() ? 36 : 28;
    return (
      <Button
        emphasis="quiet"
        size="sm"
        surface="group"
        accessibilityLabel={panels[key].dismissLabel()}
        tooltip={<Tooltip content={panels[key].dismissLabel()} />}
        onPress={inputAction(dismiss, key)}
        style={{
          ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
          ...(compactDesktop
            ? {
                width: compactSize,
                height: compactSize,
                minHeight: compactSize,
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
              }
            : { paddingHorizontal: 8 }),
          flexShrink: 0,
          backgroundColor: 'transparent',
        }}
      >
        <Icon name="close" color={trayFg('muted')} />
      </Button>
    );
  };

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
            borderRadius: resolveControlStyle(theme()).borderRadius,
            backgroundColor:
              !single() && selected() === key ? theme().colors.raised : 'transparent',
          }}
        >
          <Button
            emphasis="quiet"
            size="sm"
            surface="group"
            accessibilityLabel={accessibilityLabels[key]()}
            tooltip={<Tooltip content={toggleTooltipText(key)} />}
            selected={selected() === key}
            onPress={inputAction(toggle, key)}
            style={{
              ...resolveControlStyle(theme()),
              flexDirection: 'row',
              gap: 8,
              alignItems: 'center',
              flexShrink: 0,
              backgroundColor:
                single() && selected() === key ? theme().colors.raised : 'transparent',
            }}
            hoverStyle={{ backgroundColor: theme().colors.raised }}
            activeStyle={{ backgroundColor: theme().colors.pressed }}
            focusVisibleStyle={{ backgroundColor: theme().colors.pressed }}
          >
            {panels[key].mark()}
            <Text style={{ ...captionStyle(), color: trayFg('text') }}>{labels[key]()}</Text>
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
          borderRadius: resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }).borderRadius,
          backgroundColor:
            !single() && selected() === key
              ? theme().surfaces.group.states.selected
              : 'transparent',
        }}
      >
        <Button
          emphasis="quiet"
          size="sm"
          surface="group"
          accessibilityLabel={accessibilityLabels[key]()}
          tooltip={<Tooltip content={toggleTooltipText(key)} />}
          selected={!single() && selected() === key}
          onPress={inputAction(toggle, key)}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            ...(key === 'todo'
              ? {
                  minHeight: shared.isTouchIdiom() ? 36 : 30,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                }
              : {}),
            ...(stretch() ? { flex: 1, minWidth: 0 } : { flexShrink: 0 }),
            flexDirection: 'row',
            gap: 8,
            alignItems: 'center',
            backgroundColor: 'transparent',
          }}
        >
          {key === 'todo' ? (
            <>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
                {panels.todo.mark()}
                <Text
                  style={{
                    fontSize: FONT_SIZES.small,
                    lineHeight: 16,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: trayFg('muted'),
                    flexShrink: 0,
                  }}
                >
                  {labels.todo()}
                </Text>
              </View>
              <View
                accessibilityElementsHidden
                style={{
                  width: theme().geometry.lineWidth,
                  height: 12,
                  backgroundColor: theme().colors.line,
                  flexShrink: 0,
                }}
              />
              {preview('todo')}
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  flexShrink: 0,
                  marginLeft: 8,
                }}
              >
                {summary('todo')}
                {chevron('todo')}
              </View>
            </>
          ) : (
            <>
              {panels[key].mark()}
              <Text style={{ ...captionStyle(), color: trayFg('text') }}>{labels[key]()}</Text>
              {summary(key)}
              {single() ? preview(key) : null}
              {chevron(key)}
            </>
          )}
        </Button>
        <If when={hasDismiss()}>
          <View
            accessibilityElementsHidden
            style={{
              width: theme().geometry.lineWidth,
              height: 14,
              backgroundColor: theme().colors.lineSoft,
              flexShrink: 0,
            }}
          />
          {dismissButton(key)}
        </If>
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
        ...(platform.idiom === 'terminal'
          ? { padding: 4 }
          : { paddingHorizontal: 4, paddingVertical: 3 }),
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
            ...(theme().terminal
              ? { borderTopWidth: 1, borderTopColor: theme().colors.line }
              : { borderBottomWidth: 1, borderBottomColor: theme().colors.lineSoft }),
          }}
        >
          {panels[key()].content()}
        </View>
      )}
    </Each>
  );
  const statuses = () => props.statuses?.() ?? [];
  const visible = computed(() => available().length > 0 || statuses().length > 0);
  effect(() => {
    const isVisible = visible();
    untracked(() => props.onVisibleChange?.(isVisible));
  });
  cleanup(() => {
    untracked(() => props.onVisibleChange?.(false));
  });
  return (
    <If when={visible()}>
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

export interface BakaChoiceViewportStripProps {
  openChoices(): readonly BakaOpenChoiceLike[];
  visibility(): BakaChoiceVisibilitySnapshot | null;
  lastFocusedKey?(): string | null;
  onJumpChoice(choice: BakaOpenChoiceLike): void;
  onDismissAll?(): Promise<unknown> | void;
  strip?(): BakaChoiceViewportStripState;
}

export function BakaChoiceViewportStrip(props: BakaChoiceViewportStripProps) {
  const strip = computed(() => {
    if (props.strip) return props.strip();
    const snapshot = props.visibility();
    if (!snapshot) {
      return deriveBakaChoiceViewportStrip([], {
        inChatView: true,
        loadedEntryKeys: new Set(),
        visibleRowKeys: new Set(),
      });
    }
    return deriveBakaChoiceViewportStrip(
      props.openChoices(),
      snapshot,
      props.lastFocusedKey?.() ?? null,
    );
  });

  const confirmingDismissAll = signal(false);
  const dismissingAll = signal(false);
  let alive = true;
  let confirmResetTimer: ReturnType<typeof setTimeout> | undefined;

  const cancelDismissConfirm = () => {
    clearTimeout(confirmResetTimer);
    confirmResetTimer = undefined;
    if (untracked(confirmingDismissAll)) confirmingDismissAll.set(false);
  };

  cleanup(() => {
    alive = false;
    clearTimeout(confirmResetTimer);
  });

  effect(() => {
    const visible = strip().visible;
    const count = strip().openCount;
    if (!visible || count === 0) cancelDismissConfirm();
  });

  effect(() => {
    if (!confirmingDismissAll()) return;
    return keymap.bind('escape', cancelDismissConfirm, { when: 'always' });
  });

  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const isTerminal = () => theme().terminal;
  const isTouch = () => !isTerminal() && shared.isTouchIdiom();
  const prevTarget = () => strip().prevTarget;
  const nextTarget = () => strip().nextTarget;
  const canStepUp = () => prevTarget() !== null;
  const canStepDown = () => nextTarget() !== null;
  const hasDismissAll = () => Boolean(props.onDismissAll) && strip().openCount > 0;
  const controlSize = () => (isTerminal() ? 16 : 22);
  const arrowWidth = () => (isTerminal() ? 16 : isTouch() ? 36 : 22);
  const pillLabel = () => tr('bakaChoice.pillCount', { count: strip().openCount });
  const pendingCountLabel = () => tr('bakaChoice.pendingCount', { count: strip().openCount });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const confirmDismissFill = () => {
    const t = theme();
    return t.terminal ? t.colors.raised : withAlpha(t.colors.danger, t.dark ? 0.18 : 0.1);
  };
  const confirmDismissHover = () => {
    const t = theme();
    return t.terminal ? t.colors.pressed : withAlpha(t.colors.danger, t.dark ? 0.26 : 0.16);
  };
  const confirmDismissActive = () => {
    const t = theme();
    return t.terminal ? t.colors.pressed : withAlpha(t.colors.danger, t.dark ? 0.32 : 0.22);
  };
  const stripFg = (role: 'text' | 'secondary' | 'muted') => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'group' });
    return resolveReadableToneAcross(
      t.surfaces.group.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const confirmDismissFg = () => {
    const t = theme();
    const bg = t.surfaces.group.background;
    return resolveReadableToneAcross(
      t.colors.danger,
      [
        resolveOpaqueLayer(confirmDismissFill(), bg),
        resolveOpaqueLayer(confirmDismissHover(), bg),
        resolveOpaqueLayer(confirmDismissActive(), bg),
      ],
      t,
    );
  };

  const jumpActive = () => {
    cancelDismissConfirm();
    const target = strip().activeChoice;
    if (target) props.onJumpChoice(target);
  };

  const stepChoice = (direction: -1 | 1) => {
    cancelDismissConfirm();
    const target = direction === -1 ? prevTarget() : nextTarget();
    if (target) props.onJumpChoice(target);
  };

  const pressDismissAll = () => {
    if (!props.onDismissAll || dismissingAll()) return;
    if (!confirmingDismissAll()) {
      confirmingDismissAll.set(true);
      clearTimeout(confirmResetTimer);
      confirmResetTimer = setTimeout(() => {
        confirmResetTimer = undefined;
        if (alive) confirmingDismissAll.set(false);
      }, BAKA_CHOICE_DISMISS_ALL_CONFIRM_MS);
      return;
    }
    cancelDismissConfirm();
    dismissingAll.set(true);
    void Promise.resolve(props.onDismissAll())
      .catch(() => {})
      .finally(() => {
        if (alive) dismissingAll.set(false);
      });
  };

  return (
    <If when={strip().visible}>
      <View
        accessibilityLabel={pillLabel()}
        onFocusOut={cancelDismissConfirm}
        style={{
          height: isTerminal() ? undefined : isTouch() ? 36 : 28,
          paddingHorizontal: isTerminal() ? 4 : isTouch() ? 0 : 2,
          paddingVertical: isTerminal() ? 2 : 0,
          borderRadius: isTerminal() ? 0 : lookRadius(theme().look, PILL),
          backgroundColor: theme().surfaces.group.background,
          borderWidth: theme().geometry.lineWidth,
          borderColor: isTerminal() ? theme().colors.line : theme().colors.lineSoft,
          flexDirection: 'row',
          alignItems: 'center',
          gap: isTerminal() ? 2 : isTouch() ? 0 : 1,
          flexShrink: 0,
        }}
      >
        <Button
          emphasis="quiet"
          size="sm"
          surface="group"
          disabled={!canStepUp()}
          accessibilityLabel={tr('Previous pending choice')}
          tooltip={
            isTerminal() || !canStepUp() ? undefined : (
              <Tooltip content={tr('Previous pending choice')} />
            )
          }
          onPress={() => stepChoice(-1)}
          style={{
            width: arrowWidth(),
            ...(isTouch()
              ? { alignSelf: 'stretch' }
              : { height: controlSize(), minHeight: controlSize() }),
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: isTerminal() ? 0 : lookRadius(theme().look, PILL),
            alignItems: 'center',
            justifyContent: 'center',
            cursor: canStepUp() ? 'pointer' : 'default',
          }}
        >
          <Icon name="send" size={12} color={stripFg('secondary')} />
        </Button>
        <Button
          emphasis="quiet"
          size="sm"
          surface="group"
          accessibilityLabel={pendingCountLabel()}
          tooltip={isTerminal() ? undefined : <Tooltip content={tr('Jump to pending choice')} />}
          onPress={jumpActive}
          style={{
            ...(isTouch()
              ? { alignSelf: 'stretch' }
              : { height: controlSize(), minHeight: controlSize() }),
            paddingHorizontal: isTerminal() ? 4 : isTouch() ? 8 : 4,
            paddingVertical: 0,
            borderRadius: isTerminal() ? 0 : lookRadius(theme().look, PILL),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'center',
            cursor: 'pointer',
          }}
        >
          <Text
            style={{
              ...captionStyle(),
              fontWeight: FONT_WEIGHTS.medium,
              color: stripFg('text'),
              fontVariant: ['tabular-nums'],
              flexShrink: 0,
            }}
          >
            {pillLabel()}
          </Text>
        </Button>
        <Button
          emphasis="quiet"
          size="sm"
          surface="group"
          disabled={!canStepDown()}
          accessibilityLabel={tr('Next pending choice')}
          tooltip={
            isTerminal() || !canStepDown() ? undefined : (
              <Tooltip content={tr('Next pending choice')} />
            )
          }
          onPress={() => stepChoice(1)}
          style={{
            width: arrowWidth(),
            ...(isTouch()
              ? { alignSelf: 'stretch' }
              : { height: controlSize(), minHeight: controlSize() }),
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: isTerminal() ? 0 : lookRadius(theme().look, PILL),
            alignItems: 'center',
            justifyContent: 'center',
            cursor: canStepDown() ? 'pointer' : 'default',
          }}
        >
          <Icon name="latest" size={12} color={stripFg('secondary')} />
        </Button>
        <If when={hasDismissAll()}>
          <View
            accessibilityElementsHidden
            style={{
              width: theme().geometry.lineWidth,
              height: isTerminal() ? 10 : 12,
              backgroundColor: theme().colors.lineSoft,
              marginHorizontal: isTerminal() ? 1 : isTouch() ? 0 : 1,
              flexShrink: 0,
            }}
          />
          <Button
            emphasis="quiet"
            size="sm"
            surface="group"
            disabled={dismissingAll()}
            accessibilityLabel={
              confirmingDismissAll()
                ? tr('Confirm dismiss all pending choices')
                : tr('Dismiss all pending choices')
            }
            tooltip={
              isTerminal() || dismissingAll() ? undefined : (
                <Tooltip
                  content={
                    confirmingDismissAll()
                      ? tr('Confirm dismiss all pending choices')
                      : tr('Dismiss all pending choices')
                  }
                />
              )
            }
            onPress={pressDismissAll}
            style={{
              ...(confirmingDismissAll()
                ? { paddingHorizontal: isTerminal() ? 4 : isTouch() ? 10 : 6 }
                : { width: arrowWidth(), paddingHorizontal: 0 }),
              ...(isTouch()
                ? { alignSelf: 'stretch' }
                : { height: controlSize(), minHeight: controlSize() }),
              paddingVertical: 0,
              borderRadius: isTerminal() ? 0 : lookRadius(theme().look, PILL),
              backgroundColor: confirmingDismissAll() ? confirmDismissFill() : undefined,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              cursor: dismissingAll() ? 'default' : 'pointer',
              flexShrink: 0,
            }}
            hoverStyle={
              dismissingAll()
                ? undefined
                : confirmingDismissAll()
                  ? { backgroundColor: confirmDismissHover() }
                  : undefined
            }
            activeStyle={
              dismissingAll()
                ? undefined
                : confirmingDismissAll()
                  ? { backgroundColor: confirmDismissActive() }
                  : undefined
            }
          >
            <If
              when={confirmingDismissAll()}
              else={<Icon name="close" size={isTerminal() ? 11 : 12} color={stripFg('muted')} />}
            >
              <Text
                style={{
                  ...captionStyle(),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: confirmDismissFg(),
                  flexShrink: 0,
                }}
              >
                {tr('bakaChoice.confirmDismissAll')}
              </Text>
            </If>
          </Button>
        </If>
      </View>
    </If>
  );
}
