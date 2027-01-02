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
  batch,
  cleanup,
  computed,
  effect,
  keymap,
  signal,
  Text,
  View,
  Scroll,
  platform,
  windowSize,
} from 'nsh';
import type { ViewRef } from 'nsh';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import type { ComposerGoal } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { AgentGoalDetail, GoalStatus } from '../../../../packages/plugin-sdk/src/index.js';
import { formatDuration } from './duration';
import { TokenCount } from './TokenCount';
import { currentLocale, tr, type MessageKey } from './locale';
import { SettingsEditor, SettingsField } from './SettingsField';
import { LoadingIndicator, LoadingState } from './Loading';
import { Icon } from './Icon';
import { FONT_SIZES, resolveSurfaceStatusForeground, useResolvedTheme } from '@maka-agent/ui';

export const goalStatusLabel = (status: GoalStatus): MessageKey =>
  (
    ({
      armed: 'Goal ready',
      active: 'Goal active',
      paused: 'Goal paused',
      blocked: 'Goal blocked',
      achieved: 'Goal achieved',
      cancelled: 'Goal cancelled',
      budget_limited: 'Goal budget reached',
    }) as const
  )[status];
export function GoalDialog(props: { goal: ComposerGoal; objective?: string; close(): void }) {
  const content = createGoalContent(props);
  return (
    <ModalDialog size="form" dismissOnBackdrop={!content.cancellable()} onCancel={props.close}>
      {content.render()}
    </ModalDialog>
  );
}

export function createGoalContent(props: {
  goal: ComposerGoal;
  objective?: string;
  close?: () => void;
}) {
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const current = () => props.goal.view()?.current ?? null;
  const ended = () => current()?.status === 'achieved' || current()?.status === 'cancelled';
  type Form = 'create' | 'budget' | { expected: AgentGoalDetail };
  const initial = current();
  const form = signal<Form | null>(
    props.objective && initial && !ended() ? { expected: initial } : null,
  );
  const objective = signal(props.objective ?? '');
  const budget = signal('');
  const validation = signal(false);
  const creating = () => form() === 'create' || props.goal.view()?.current === null;
  const changingBudget = () => form() === 'budget';
  const editing = () => {
    const value = form();
    return value && typeof value === 'object' ? value.expected : undefined;
  };
  const stale = () => {
    const expected = editing();
    const latest = current();
    return (
      !!expected &&
      (ended() || latest?.id !== expected.id || latest.objective !== expected.objective)
    );
  };
  const resetEditing = () =>
    batch(() => {
      objective.set('');
      budget.set('');
      form.set(null);
      validation.set(false);
    });
  let goalId = initial?.id ?? null;
  effect(() => {
    const next = current()?.id ?? null;
    if (next === goalId) return;
    goalId = next;
    if (!editing()) resetEditing();
  });
  const budgetErrorTick = signal(0);
  const parsedBudget = () => (budget().trim() === '' ? null : Number(budget().trim()));
  const validBudget = () =>
    parsedBudget() === null || (Number.isSafeInteger(parsedBudget()) && parsedBudget()! > 0);
  const submit = async () => {
    validation.set(true);
    const text = objective().trim();
    if (!text || stale() || props.goal.pending()) return;
    const edit = editing();
    if (!edit && !validBudget()) {
      budgetErrorTick.update((n) => n + 1);
      return;
    }
    const saved = edit
      ? await props.goal.edit(current()!, text)
      : await props.goal.create(text, parsedBudget());
    if (saved && alive) resetEditing();
  };
  const cancelEditing = () => {
    if (props.goal.pending()) return;
    if (!current() && props.close) props.close();
    else resetEditing();
  };
  const editBudget = () => {
    budget.set(current()?.tokenBudget?.toString() ?? '');
    form.set('budget');
    validation.set(false);
  };
  const applyBudget = async () => {
    validation.set(true);
    if (!validBudget()) {
      budgetErrorTick.update((n) => n + 1);
      return;
    }
    if (
      (await props.goal.change(current()?.status === 'budget_limited' ? 'resume' : 'set_budget', {
        tokenBudget: parsedBudget(),
      })) &&
      alive
    ) {
      resetEditing();
    }
  };
  const action = (label: MessageKey, run: () => void | Promise<unknown>, primary = false) => (
    <SettingsButton
      label={tr(label)}
      tone={primary ? 'primary' : label === 'Cancel editing' ? 'quiet' : undefined}
      disabled={
        props.goal.pending() ||
        (label === 'Start Goal' && !objective().trim()) ||
        (label === 'Save' &&
          (stale() || !objective().trim() || objective().trim() === editing()?.objective))
      }
      onPress={() => void run()}
    />
  );
  // A snapshot of a running Goal arrives every second, and an Escape the
  // platform matches to a binding just replaced is lost.
  const cancellable = computed(() => creating() || form() !== null);
  const render = () => {
    const theme = () => useResolvedTheme();
    const surface = () => (props.close ? 'modal' : 'panel');
    const fg = () => theme().surfaces[surface()].foregrounds;
    const compact = () => windowSize().height < 480;
    const bodyStyle = () => ({ fontSize: FONT_SIZES.body, lineHeight: theme().terminal ? 16 : 24 });
    const captionStyle = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });
    const dangerColor = () => resolveSurfaceStatusForeground(theme(), surface(), 'danger');
    const focused = signal(false);
    effect(() => {
      if (focused() && cancellable())
        return keymap.bind('escape', cancelEditing, { when: 'always' });
    });
    return (
      <View
        onFocusIn={() => focused.set(true)}
        onFocusOut={() => focused.set(false)}
        style={{ minHeight: 0, flexShrink: 1, gap: 16 }}
      >
        <If when={!!props.close}>
          <DialogHeader
            title={tr(creating() ? 'New Goal' : editing() ? 'Edit Goal' : 'Goal')}
            trailing={
              <If when={!cancellable()}>
                <DialogClose onPress={() => props.close!()} />
              </If>
            }
          />
        </If>
        <Scroll style={{ flexShrink: 1, minHeight: 0 }}>
          <View style={{ gap: 16 }}>
            <If when={!props.goal.view()}>
              <LoadingState />
            </If>
            <If when={creating() || !!editing()}>
              <View
                style={{
                  gap: 8,
                  height: platform.idiom === 'terminal' ? 96 : compact() ? 120 : 160,
                }}
              >
                <Text style={{ ...captionStyle(), color: fg().secondary }}>{tr('Objective')}</Text>
                <SettingsEditor
                  label={tr('Objective')}
                  placeholder={tr('What should the Agent accomplish?')}
                  value={objective()}
                  change={(value) => objective.set(value)}
                  autoFocus
                  disabled={props.goal.pending()}
                />
              </View>
            </If>
            <If when={!!editing() && current()?.pending}>
              <Text style={{ ...captionStyle(), color: fg().secondary }}>
                {tr('The updated objective applies from the next turn.')}
              </Text>
            </If>
            <If when={stale() && !props.goal.pending() && !props.goal.error()}>
              <Text style={{ ...captionStyle(), color: dangerColor() }}>
                {tr('The Goal changed. Review it and try again.')}
              </Text>
            </If>
            <If when={!!current() && !creating() && !editing()}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <If when={current()?.status === 'active'}>
                  <LoadingIndicator color={fg().secondary} />
                </If>
                <If when={current()?.status !== 'active'}>
                  <Icon
                    name={
                      current()?.status === 'achieved'
                        ? 'statusSuccess'
                        : current()?.status === 'blocked'
                          ? 'statusUnknown'
                          : 'statusStopped'
                    }
                    color={fg().secondary}
                  />
                </If>
                <Text style={{ ...captionStyle(), color: fg().secondary }}>
                  {tr(goalStatusLabel(current()!.status))} ·{' '}
                  {tr('Iteration {count}', { count: current()!.iterations })}
                </Text>
              </View>
              <Text style={{ ...bodyStyle(), color: fg().text }}>{current()!.objective}</Text>
              <If
                when={
                  current()?.status === 'active' &&
                  current()?.retryAt &&
                  current()!.retryAt! > Date.now()
                }
              >
                <Text style={{ ...captionStyle(), color: fg().secondary }}>
                  {tr('Retrying at {time}', {
                    time: new Date(current()!.retryAt!).toLocaleString(currentLocale()),
                  })}
                </Text>
              </If>
              <If when={current()?.note}>
                <Text style={{ ...captionStyle(), color: fg().secondary }}>{current()!.note}</Text>
              </If>
              <View style={{ flexDirection: 'row', gap: 24, flexWrap: 'wrap' }}>
                <View style={{ gap: 4, alignItems: 'flex-start' }}>
                  <Text style={{ ...captionStyle(), color: fg().muted }}>{tr('Known tokens')}</Text>
                  <TokenCount
                    label={tr('Known tokens')}
                    value={current()!.consumed.known}
                    prefix={current()!.consumed.missing ? '≥' : ''}
                  />
                </View>
                <If when={current()?.tokenBudget !== null}>
                  <View style={{ gap: 4, alignItems: 'flex-start' }}>
                    <Text style={{ ...captionStyle(), color: fg().muted }}>
                      {tr('Remaining tokens')}
                    </Text>
                    <If
                      when={current()!.remainingTokens != null}
                      else={
                        <Text style={{ ...bodyStyle(), color: fg().text }}>
                          {tr('Usage incomplete')}
                        </Text>
                      }
                    >
                      <TokenCount
                        label={tr('Remaining tokens')}
                        value={current()!.remainingTokens!}
                      />
                    </If>
                  </View>
                </If>
                <View style={{ gap: 4 }}>
                  <Text style={{ ...captionStyle(), color: fg().muted }}>{tr('Elapsed time')}</Text>
                  <Text style={{ ...bodyStyle(), color: fg().text }}>
                    {formatDuration(current()!.elapsedSeconds * 1000)}
                  </Text>
                </View>
              </View>
            </If>
            <If when={creating() || changingBudget()}>
              <View style={{ gap: 8 }}>
                <SettingsField
                  label={tr('Token budget (optional)')}
                  placeholder={tr('No limit')}
                  value={budget()}
                  change={(value) => budget.set(value)}
                  autoFocus={changingBudget() && !creating()}
                  disabled={props.goal.pending() || (!creating() && ended())}
                  error={
                    validation() && !validBudget()
                      ? tr('Enter a positive whole number or leave the budget empty.')
                      : undefined
                  }
                  errorTick={budgetErrorTick()}
                  hint={
                    validation() && !validBudget()
                      ? undefined
                      : tr('The budget is checked between turns; a running turn can exceed it.')
                  }
                />
              </View>
            </If>
            <If when={props.goal.error()}>
              <Text style={{ ...captionStyle(), color: dangerColor() }}>{props.goal.error()}</Text>
            </If>
          </View>
        </Scroll>
        <DialogFooter>
          <If when={props.goal.pending()}>
            <LoadingIndicator />
          </If>
          <If when={cancellable()}>{action('Cancel editing', cancelEditing)}</If>
          <If when={!!editing()}>{action('Save', submit, true)}</If>
          <If when={creating()}>{action('Start Goal', submit, true)}</If>
          <If when={!!current() && !cancellable() && ended()}>
            {action('New Goal', () => {
              resetEditing();
              form.set('create');
            })}
          </If>
          <If when={!!current() && !creating() && !editing() && !ended()}>
            <If when={changingBudget()}>
              {action(
                current()?.status === 'budget_limited' ? 'Apply and resume' : 'Apply budget',
                applyBudget,
                true,
              )}
            </If>
            <If when={!changingBudget()}>
              {action('Edit Goal', () => {
                const expected = current()!;
                batch(() => {
                  objective.set(expected.objective);
                  form.set({ expected });
                });
              })}
              {action('Change budget', editBudget)}
              {action('Cancel Goal', () => props.goal.change('cancel'))}
              <If when={!current()!.pending}>
                {action('Complete Goal', () => props.goal.change('complete'))}
              </If>
              <If when={current()!.status === 'active'}>
                {action('Pause Goal', () => props.goal.change('pause'), true)}
              </If>
              <If when={current()!.status !== 'active' && current()!.status !== 'budget_limited'}>
                {action('Resume Goal', () => props.goal.change('resume'), true)}
              </If>
            </If>
          </If>
        </DialogFooter>
      </View>
    );
  };
  return { cancellable, render };
}
