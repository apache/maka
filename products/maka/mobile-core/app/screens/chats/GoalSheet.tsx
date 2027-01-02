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
  announce,
  batch,
  effect,
  computed,
  Keyboard,
  platform,
  safeArea,
  Scroll,
  signal,
  Text,
  token,
  View,
  type ScrollRef,
} from 'nsh';
import { AlertDialog, Input, MenuButton, type MenuButtonItem } from 'nsh/base';
import { InputAccessoryView } from 'nsh/mobile';
import type { AgentGoalDetail } from '../../bridge';
import { trimHostWhitespace } from '../../hostText';
import { currentLocale, formatCount, tr } from '../../locale';
import {
  canResumeWithBudget,
  goalStatus,
  parseGoalBudget,
  terminalGoal,
  type GoalController,
} from '../../state/goal';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, Button, Icon } from '../../ui';
import { ThinkingMark } from '../../ui/ThinkingMark';
import { ConversationSheet } from './ChatSheet';

const ios = platform.os === 'ios';

type Edit =
  | { kind: 'create'; expected: AgentGoalDetail | null }
  | { kind: 'edit' | 'budget' | 'resume'; expected: AgentGoalDetail };

const initialObjective = (edit: Edit | null) =>
  edit?.kind === 'edit' ? edit.expected.objective : '';

const initialBudget = (edit: Edit | null) =>
  edit && (edit.kind === 'budget' || edit.kind === 'resume')
    ? String(edit.expected.tokenBudget ?? '')
    : '';

export function GoalSheet(props: { goal: GoalController; onClose: () => void }) {
  const goal = props.goal;
  const edit = signal<Edit | null>(null);
  const submitting = signal<Edit | null>(null);
  const objective = signal('');
  const budget = signal('');
  const composing = signal(false);
  const objectiveTouched = signal(false);
  const confirming = signal(false);
  let scroll: ScrollRef | undefined;
  const current = goal.current;
  const form = computed<Edit | null>(
    () => edit() ?? (current() ? null : { kind: 'create', expected: null }),
  );
  const creating = () => form()?.kind === 'create';
  const editingObjective = () => form()?.kind === 'edit';
  const title = () =>
    creating()
      ? tr('New Goal')
      : editingObjective()
        ? tr('Edit Goal')
        : ios && form()?.kind === 'resume'
          ? tr('Adjust Budget & Resume')
          : form()
            ? tr('Token Budget')
            : tr('Goal Details');
  const finishingEdit = () => submitting() !== null && submitting() === edit();
  const busy = () => goal.busy() || finishingEdit() || confirming();
  const closeDisabled = () => confirming() || (goal.busy() && dirty());
  const disabled = () => !goal.writable() || busy();
  const dirty = () =>
    !!form() &&
    (composing() || objective() !== initialObjective(form()) || budget() !== initialBudget(form()));
  const backToDetails = () => {
    batch(() => {
      composing.set(false);
      objectiveTouched.set(false);
      objective.set('');
      budget.set('');
      edit.set(null);
    });
    scroll?.scrollTo({ y: 0, animated: false });
  };
  const begin = (next: Edit) => {
    hapticSelection();
    batch(() => {
      goal.clearNotice();
      objective.set(initialObjective(next));
      budget.set(initialBudget(next));
      edit.set(next);
    });
    scroll?.scrollTo({ y: 0, animated: false });
  };
  const leaveEdit = async (refresh: boolean) => {
    if (closeDisabled()) return;
    if (dirty()) {
      confirming.set(true);
      try {
        const { action } = await AlertDialog.show({
          title: tr('Discard goal edits?'),
          actions: [
            { id: 'keep', label: tr('Keep Editing'), role: 'cancel' },
            { id: 'discard', label: tr('Discard Edits'), role: 'destructive' },
          ],
        });
        if (action !== 'discard') return;
      } finally {
        confirming.set(false);
      }
    }
    if (refresh) goal.clearNotice();
    if (refresh || (form() && current())) backToDetails();
    else props.onClose();
  };
  const rejectEdit = () => leaveEdit(false);
  const finishGoal = async (command: 'complete' | 'cancel') => {
    const expected = current();
    if (!expected || disabled()) return;
    const cancel = command === 'cancel';
    confirming.set(true);
    try {
      const { action } = await AlertDialog.show({
        title: cancel ? tr('Cancel this goal?') : tr('Mark this goal complete?'),
        description: tr('The agent won’t start any more turns for this goal.'),
        actions: [
          { id: 'keep', label: cancel ? tr('Keep Goal') : tr('Cancel'), role: 'cancel' },
          {
            id: 'confirm',
            label: cancel ? tr('Cancel Goal') : tr('Mark Complete'),
            role: cancel ? 'destructive' : 'default',
          },
        ],
      });
      if (action === 'confirm') await goal.change({ action: command, expected });
    } finally {
      confirming.set(false);
    }
  };

  const parsed = computed(() => parseGoalBudget(budget()));
  const submitTitle = () => {
    const editing = form();
    if (!editing || editing.kind === 'create') return tr('Start Goal');
    if (editing.kind === 'edit') return tr('Save');
    if (editing.kind === 'resume')
      return parsed() === null ? tr('Remove Limit & Resume') : tr('Resume Goal');
    return editing.expected.tokenBudget != null && parsed() === null
      ? tr('Remove Limit')
      : tr('Save Budget');
  };
  const headerSubmit = () => (ios ? !!form() : creating());
  const showingProgress = () => ios && finishingEdit();
  const headerTitle = () => {
    if (creating()) return tr('Start');
    return tr(form()?.kind === 'resume' ? 'Resume' : 'Save');
  };
  const sameRecord = () => {
    const draft = form();
    const latest = current();
    if (draft?.expected?.id !== latest?.id) return false;
    if (draft?.kind === 'edit')
      return !!latest && !terminalGoal(latest) && draft.expected.objective === latest.objective;
    return draft?.expected?.revision === latest?.revision;
  };
  const conflict = () => ios && !!form() && !busy() && !sameRecord();
  const missingObjective = () =>
    objectiveTouched() && !composing() && !trimHostWhitespace(objective());
  const valid = () => {
    const draft = form();
    if (!draft || !sameRecord()) return false;
    if (draft.kind === 'create' || draft.kind === 'edit') {
      if (composing()) return false;
      const text = trimHostWhitespace(objective());
      if (!text) return false;
      if (draft.kind === 'edit') return text !== draft.expected.objective;
    }
    const value = parsed();
    if (ios && draft.kind === 'budget' && value === (draft.expected.tokenBudget ?? null))
      return false;
    return (
      value !== undefined && (draft.kind !== 'resume' || canResumeWithBudget(current()!, value))
    );
  };
  const submit = async () => {
    const editing = form();
    const tokenBudget = parsed();
    if (!editing || tokenBudget === undefined || !valid() || disabled()) return;
    const command =
      editing.kind === 'create'
        ? {
            action: 'create' as const,
            expected: editing.expected,
            objective: objective(),
            tokenBudget,
          }
        : editing.kind === 'edit'
          ? { action: 'edit' as const, expected: current()!, objective: objective() }
          : {
              action: editing.kind === 'resume' ? ('resume' as const) : ('set_budget' as const),
              expected: editing.expected,
              tokenBudget,
            };
    batch(() => {
      edit.set(editing);
      submitting.set(editing);
    });
    try {
      // The watch can settle the controller before this editor's readback finishes.
      if ((await goal.change(command)) && edit() === editing) {
        backToDetails();
        if (ios) announce(tr('Goal saved.'));
      }
    } finally {
      if (submitting() === editing) submitting.set(null);
    }
  };

  // Keep an in-progress create draft even if another device creates a Goal.
  const pinEdit = () => {
    if (!edit()) edit.set(form());
  };
  const editObjective = (value: string) => {
    pinEdit();
    objective.set(value);
    if (ios) objectiveTouched.set(true);
  };
  const editBudget = (value: string) => {
    pinEdit();
    budget.set(value);
  };
  effect(() => {
    const message = conflict() ? tr('The goal changed elsewhere.') : goal.notice();
    if (message) announce(message);
  });
  const applyToCurrent = (action: 'dismiss' | 'pause' | 'resume') => {
    const expected = current();
    if (expected && !disabled()) void goal.change({ action, expected });
  };
  const limited = () => current()?.status === 'budget_limited';
  const usageMissing = () => !!current()?.consumed.missing;
  const resumeHint = () =>
    usageMissing()
      ? tr('Usage is incomplete. To resume now, remove the limit.')
      : tr('Set a limit above {count} tokens used, or leave it blank for no limit.', {
          count: current()!.consumed.known,
        });
  const done = () => current() !== null && terminalGoal(current()!);
  const actions = computed((): MenuButtonItem[] => {
    const record = current();
    if (form() || !goal.view()?.enabled || !record || terminalGoal(record)) return [];
    const items: MenuButtonItem[] = [{ id: 'edit', label: tr('Edit Goal'), icon: 'pencil' }];
    if (!limited())
      items.push({ id: 'budget', label: tr('Edit Budget'), icon: 'slider.horizontal.3' });
    if (!record.pending)
      items.push({ id: 'complete', label: tr('Mark Complete'), icon: 'checkmark' });
    items.push({ id: 'cancel', label: tr('Cancel Goal'), icon: 'xmark.circle', destructive: true });
    // A native menu selection can arrive after the watched goal was replaced.
    return items.map((item) => ({ ...item, id: item.id + ':' + record.id }));
  });
  const selectAction = ({ id }: { id: string }) => {
    const expected = current();
    if (!expected || disabled() || !actions().some((item) => item.id === id)) return;
    const action = id.split(':', 1)[0];
    if (action === 'edit' || action === 'budget') begin({ kind: action, expected });
    else if (action === 'complete' || action === 'cancel') void finishGoal(action);
  };
  const retryTime = () => {
    const record = current();
    return record?.status === 'active' && record.retryAt && record.retryAt > Date.now()
      ? new Date(record.retryAt).toLocaleString(currentLocale())
      : null;
  };
  const firstNote = () => current()?.note || current()?.report?.note || '';
  const otherNote = () => {
    const report = current()?.report?.note;
    return report && report !== firstNote() ? report : '';
  };
  const remaining = () => {
    const record = current()!;
    if (record.tokenBudget == null) return tr('Unlimited');
    if (record.consumed.missing > 0) return tr('Unknown · Incomplete usage');
    return record.remainingTokens == null
      ? tr('Unknown')
      : tr('{count} tokens', { count: record.remainingTokens });
  };

  return (
    <ConversationSheet
      title={title()}
      formAction={{
        title: form() ? tr('Cancel') : tr('Done'),
        testID: 'goal-close',
        onPress: rejectEdit,
      }}
      formTrailing={
        <If
          when={showingProgress()}
          else={
            <If when={actions().length > 0}>
              <MenuButton
                testID="goal-actions"
                accessibilityLabel={tr('More') + ' · ' + tr('Goal Details')}
                disabled={disabled()}
                items={actions().map((item) =>
                  item.destructive
                    ? { id: 'finish', label: '', inline: true, items: [item] }
                    : item,
                )}
                onSelect={selectAction}
                class="disabled:opacity-40"
                style={{
                  width: spacing.rowMinHeight,
                  height: spacing.rowMinHeight,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="more" size={18} color={token('glass-muted')} />
              </MenuButton>
            </If>
          }
        >
          <View
            role="progressbar"
            accessibilityLabel={tr('Updating goal…')}
            style={{
              width: spacing.rowMinHeight,
              height: spacing.rowMinHeight,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <ThinkingMark size={20} />
          </View>
        </If>
      }
      confirm={
        headerSubmit() && !showingProgress()
          ? {
              title: headerTitle(),
              accessibilityLabel: submitTitle(),
              testID: 'goal-save',
              disabled: disabled() || !valid(),
              onPress: () => void submit(),
            }
          : undefined
      }
      busy={closeDisabled()}
      preventDismiss={dirty()}
      onCancel={() => {
        if (dirty()) void rejectEdit();
      }}
      onClose={props.onClose}
    >
      <If when={conflict()}>
        <BannerNotice
          tone="warning"
          title={tr('The goal changed elsewhere.')}
          actionLabel={tr('Refresh')}
          onAction={() => void leaveEdit(true)}
        />
      </If>
      <Scroll
        ref={(ref) => (scroll = ref)}
        testID="chat-goal-sheet-scroll"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{
          gap: spacing.sectionGap,
          paddingHorizontal: spacing.pageX,
          paddingTop: 8,
          paddingBottom: 'calc(env(safe-area-inset-bottom) + 16px)',
        }}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
      >
        <If when={!goal.synced()}>
          <View style={{ gap: 8, alignItems: 'flex-start' }}>
            <GoalHint>{tr('Last synced · Read-only')}</GoalHint>
            <If when={goal.canReconnect()}>
              <GoalAction
                id="reconnect"
                title={tr('Reconnect')}
                disabled={false}
                onPress={goal.reconnectWatch}
              />
            </If>
          </View>
        </If>
        <If when={goal.view()?.enabled === false}>
          <GoalHint>{tr('Goals are turned off on this computer.')}</GoalHint>
        </If>
        <If when={!conflict() && goal.notice()}>
          <GoalHint alert>{goal.notice()}</GoalHint>
        </If>
        <If when={!showingProgress() && (goal.busy() || finishingEdit())}>
          <GoalHint>{tr('Updating goal…')}</GoalHint>
        </If>
        <If when={form()}>
          <View style={{ gap: 16 }}>
            <If when={creating() || editingObjective()}>
              <GoalField
                label={tr('Objective')}
                testID="goal-objective"
                multiline
                value={objective()}
                readonly={disabled()}
                onChange={editObjective}
                onBlur={ios ? () => objectiveTouched.set(true) : undefined}
                onComposingChange={(active) => {
                  if (active) pinEdit();
                  composing.set(active);
                }}
              />
            </If>
            <If when={(creating() || editingObjective()) && missingObjective()}>
              <GoalHint inset alert>
                {tr('Enter an objective.')}
              </GoalHint>
            </If>
            <If when={editingObjective() && current()?.pending}>
              <GoalHint inset>{tr('The updated objective applies from the next turn.')}</GoalHint>
            </If>
            <If when={!editingObjective()}>
              <GoalField
                label={creating() ? tr('Token Budget (Optional)') : tr('Token Budget')}
                testID="goal-budget"
                value={budget()}
                readonly={disabled()}
                onChange={editBudget}
              />
              <If when={ios}>
                <BudgetPresets
                  selected={parsed()}
                  disabled={disabled() || !sameRecord()}
                  resuming={form()?.kind === 'resume' ? current() : null}
                  onChange={editBudget}
                />
              </If>
            </If>
            <If when={ios}>
              <InputAccessoryView
                nativeID={goalAccessory}
                style={{
                  backgroundColor: token('grouped-bg'),
                  borderTopWidth: spacing.hairline,
                  borderTopColor: token('separator'),
                  paddingVertical: 4,
                  gap: 8,
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-end',
                  paddingLeft: Math.max(spacing.pageX, safeArea().left),
                  paddingRight: Math.max(spacing.pageX, safeArea().right),
                }}
              >
                <If when={(form()?.kind === 'budget' || form()?.kind === 'resume') && sameRecord()}>
                  <Text
                    style={{
                      ...type.footnote,
                      flex: 1,
                      minWidth: 0,
                      color: token('muted-foreground'),
                      fontVariant: ['tabular-nums'],
                    }}
                  >
                    {usageMissing()
                      ? tr('At least {count} tokens', { count: current()!.consumed.known })
                      : tr('{used} tokens used', { used: current()!.consumed.known })}
                  </Text>
                </If>
                <Button
                  testID="goal-dismiss-keyboard"
                  accessibilityLabel={tr('Dismiss keyboard')}
                  onPress={() => Keyboard.dismiss()}
                  style={{
                    width: spacing.rowMinHeight,
                    height: spacing.rowMinHeight,
                    borderRadius: spacing.controlRadius,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="keyboardDown" color={token('foreground')} size={18} />
                </Button>
              </InputAccessoryView>
            </If>
            <If
              when={
                !editingObjective() &&
                parsed() === undefined &&
                !(form()?.kind === 'resume' && usageMissing())
              }
            >
              <GoalHint inset alert>
                {tr('Enter a positive whole number, or leave it blank for no limit.')}
              </GoalHint>
            </If>
            <If when={form()?.kind === 'resume' && sameRecord()}>
              <GoalHint inset alert={parsed() === undefined}>
                {resumeHint()}
              </GoalHint>
            </If>
            <If when={creating()}>
              <GoalHint inset>
                {tr(
                  'The agent continues automatically in later turns. It checks the budget between turns, so the current turn may go over.',
                )}
              </GoalHint>
            </If>
            <If when={!ios && !busy() && !sameRecord()}>
              <GoalHint inset alert>
                {tr('The goal changed. Close the editor to review it.')}
              </GoalHint>
            </If>
            <If when={!headerSubmit()}>
              <GoalAction
                id="save"
                title={submitTitle()}
                primary
                disabled={disabled() || !valid()}
                onPress={() => void submit()}
              />
            </If>
          </View>
        </If>
        <If when={!form() && current()}>
          <View style={{ gap: spacing.sectionGap }}>
            <View style={{ gap: 8 }}>
              <Text style={{ ...type.headline, color: token('foreground') }}>
                {goalStatus(current()!.status)}
              </Text>
              <Text style={{ ...type.body, color: token('foreground') }}>
                {current()!.objective}
              </Text>
              <If when={firstNote()}>
                <GoalHint>{firstNote()}</GoalHint>
              </If>
              <If when={otherNote()}>
                <GoalHint>{otherNote()}</GoalHint>
              </If>
              <If when={retryTime()}>
                <GoalHint>{tr('Next attempt: {time}', { time: retryTime()! })}</GoalHint>
              </If>
            </View>
            <If when={goal.view()?.enabled && current()}>
              <View style={{ gap: 8 }}>
                <If when={done()}>
                  <If when={current()!.pending}>
                    <GoalHint>{tr('Waiting for this turn to finish.')}</GoalHint>
                  </If>
                  <GoalAction
                    id="new"
                    title={tr('New Goal')}
                    primary
                    disabled={disabled() || current()!.pending}
                    onPress={() => begin({ kind: 'create', expected: current()! })}
                  />
                </If>
                <If when={limited()}>
                  <GoalHint>{resumeHint()}</GoalHint>
                  <GoalAction
                    id="adjust"
                    title={tr('Adjust Budget & Resume')}
                    primary
                    disabled={disabled()}
                    onPress={() => begin({ kind: 'resume', expected: current()! })}
                  />
                </If>
                <If when={current()!.status === 'active'}>
                  <GoalAction
                    id="toggle"
                    title={tr('Pause Goal')}
                    primary
                    disabled={disabled()}
                    onPress={() => applyToCurrent('pause')}
                  />
                </If>
                <If when={!done() && !limited() && current()!.status !== 'active'}>
                  <GoalAction
                    id="toggle"
                    title={tr('Resume Goal')}
                    primary
                    disabled={disabled()}
                    onPress={() => applyToCurrent('resume')}
                  />
                </If>
              </View>
            </If>
            <View style={{ gap: 8 }}>
              <GoalMetric label={tr('Turns')} value={formatCount(current()!.iterations)} />
              <GoalMetric
                label={tr('Token Budget')}
                value={
                  current()!.tokenBudget == null
                    ? tr('Unlimited')
                    : tr('{count} tokens', { count: current()!.tokenBudget! })
                }
              />
              <GoalMetric
                label={tr('Used')}
                value={tr(usageMissing() ? 'At least {count} tokens' : '{count} tokens', {
                  count: current()!.consumed.known,
                })}
              />
              <GoalMetric label={tr('Remaining')} value={remaining()} />
              <GoalMetric
                label={tr('Elapsed')}
                value={tr('{count} s', { count: current()!.elapsedSeconds })}
              />
            </View>
            <If
              when={goal.view()?.enabled && done() && !current()!.pending && !current()!.dismissed}
            >
              <GoalAction
                id="dismiss"
                title={tr('Dismiss Goal Summary')}
                disabled={disabled()}
                onPress={() => applyToCurrent('dismiss')}
              />
            </If>
          </View>
        </If>
      </Scroll>
    </ConversationSheet>
  );
}

function GoalAction(props: {
  id: string;
  title: string;
  disabled: boolean;
  primary?: boolean;
  onPress: () => void;
}) {
  return (
    <ActionButton
      testID={'goal-' + props.id}
      title={props.title}
      variant={props.primary ? 'glassPrimary' : 'glassQuiet'}
      compact={!props.primary}
      minHeight={spacing.rowMinHeight}
      disabled={props.disabled}
      onPress={props.onPress}
    />
  );
}

const goalAccessory = 'maka-goal-keyboard';

function GoalField(props: {
  label: string;
  testID: string;
  value: string;
  readonly: boolean;
  multiline?: boolean;
  onChange: (text: string) => void;
  onBlur?: () => void;
  onComposingChange?: (composing: boolean) => void;
}) {
  const budgetRow = ios && !props.multiline;
  const objectiveMin = ios ? 96 : spacing.rowMinHeight * 2;
  const objectiveMax = () => (ios ? 200 : props.value ? spacing.rowMinHeight * 3 : undefined);
  const input = () => (
    <Input
      testID={props.testID}
      accessibilityLabel={props.label}
      value={props.value}
      multiline={props.multiline}
      ios={{ inputAccessoryViewID: goalAccessory }}
      placeholder={props.multiline ? tr('What should the agent accomplish?') : tr('Unlimited')}
      keyboardType={props.multiline ? 'default' : 'number-pad'}
      readonly={props.readonly}
      onChange={({ value }) => props.onChange(value)}
      onBlur={props.onBlur}
      onCompositionChange={({ composing }) => props.onComposingChange?.(composing)}
      style={{
        ...type.body,
        minHeight: props.multiline ? objectiveMin : spacing.rowMinHeight,
        maxHeight: props.multiline ? objectiveMax() : undefined,
        minWidth: spacing.rowMinHeight,
        backgroundColor: token(ios ? 'surface' : 'surface-elevated'),
        ...(budgetRow ? { flex: 1, fontVariant: ['tabular-nums'] as const } : {}),
        placeholderColor: token('glass-muted'),
        color: token('foreground'),
        borderRadius: spacing.groupRadius,
        borderCurve: 'continuous',
        paddingHorizontal: 16,
        paddingVertical: 10,
      }}
    />
  );
  return (
    <View style={{ gap: 6 }}>
      <Text
        style={{
          ...type.footnote,
          fontWeight: '500',
          paddingHorizontal: 16,
          color: token('muted-foreground'),
        }}
      >
        {props.label}
      </Text>
      <If when={budgetRow} else={input()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            backgroundColor: token('surface'),
            borderRadius: spacing.groupRadius,
            borderCurve: 'continuous',
          }}
        >
          {input()}
          <If when={props.value}>
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('tokens')}
            </Text>
            <Button
              testID="goal-clear-budget"
              disabled={props.readonly}
              accessibilityLabel={tr('Clear') + ' · ' + tr('Token Budget')}
              onPress={() => props.onChange('')}
              style={{
                width: spacing.rowMinHeight,
                height: spacing.rowMinHeight,
                alignItems: 'center',
                justifyContent: 'center',
                borderRadius: spacing.pillRadius,
              }}
            >
              <Icon name="close" size={16} color={token('muted-foreground')} />
            </Button>
          </If>
        </View>
      </If>
    </View>
  );
}

const budgetPresets = [
  { value: null, label: '' },
  { value: 50_000, label: '50K' },
  { value: 200_000, label: '200K' },
  { value: 500_000, label: '500K' },
  { value: 1_000_000, label: '1M' },
];

function BudgetPresets(props: {
  selected: number | null | undefined;
  disabled: boolean;
  resuming: AgentGoalDetail | null;
  onChange: (value: string) => void;
}) {
  return (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', columnGap: 6, rowGap: 12 }}>
      <Each of={budgetPresets} key={(item) => item.label}>
        {(item) => {
          const blocked = () =>
            props.disabled ||
            (!!props.resuming && !canResumeWithBudget(props.resuming, item().value));
          const active = () => !blocked() && props.selected === item().value;
          return (
            <Button
              bare
              class="active:opacity-75 disabled:opacity-70"
              disabled={blocked()}
              hitSlop={{ top: 6, bottom: 6 }}
              accessibilityState={{ selected: active() }}
              accessibilityLabel={
                item().value === null
                  ? tr('Unlimited')
                  : tr('{count} tokens', { count: item().value! })
              }
              onPress={() => {
                if (blocked()) return;
                hapticSelection();
                props.onChange(String(item().value ?? ''));
              }}
              style={{
                minWidth: spacing.rowMinHeight,
                minHeight: 32,
                paddingHorizontal: 10,
                paddingVertical: 5,
                justifyContent: 'center',
                alignItems: 'center',
                borderRadius: spacing.pillRadius,
                backgroundColor: active() ? token('glass-accent') : token('surface-muted'),
              }}
            >
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: active() ? token('glass-primary-fg') : token('foreground'),
                }}
              >
                {item().label || tr('Unlimited')}
              </Text>
            </Button>
          );
        }}
      </Each>
    </View>
  );
}

function GoalHint(props: { children?: string | null; alert?: boolean; inset?: boolean }) {
  return (
    <Text
      style={{
        ...type.footnote,
        paddingHorizontal: props.inset ? 16 : undefined,
        color: token(props.alert ? 'glass-destructive' : 'muted-foreground'),
      }}
    >
      {props.children}
    </Text>
  );
}

function GoalMetric(props: { label: string; value: string }) {
  return (
    <View
      style={{ flexDirection: 'row', flexWrap: 'wrap', justifyContent: 'space-between', gap: 8 }}
    >
      <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>{props.label}</Text>
      <Text
        style={{
          ...type.subheadline,
          color: token('foreground'),
          flexShrink: 1,
          fontVariant: ['tabular-nums'],
        }}
      >
        {props.value}
      </Text>
    </View>
  );
}

export function GoalContinuation(props: { objective: string }) {
  const label = () => tr('Continuing goal: {objective}', { objective: props.objective });
  return (
    <Text
      testID="goal-continuation"
      accessibilityLabel={label()}
      style={{
        ...type.footnote,
        color: token('glass-muted'),
        numberOfLines: 1,
        textOverflow: 'ellipsis',
      }}
    >
      {label()}
    </Text>
  );
}
