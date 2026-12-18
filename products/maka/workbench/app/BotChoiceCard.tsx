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
  effect,
  keymap,
  platform,
  signal,
  Text,
  untracked,
  View,
  type ViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import {
  buildChoiceRespondInput,
  canSubmitChoice,
  clampChoiceFocusIndex,
  createChoiceDraft,
  createChoicePointerClickState,
  formatChoiceDismissalReason,
  formatChoiceResolutionSummary,
  handleBotChoiceOptionPress,
  initialChoiceFocusIndex,
  isSingleActionChoice,
  mapBotChoiceErrorKey,
  reconcileChoiceDraft,
  setChoiceNote,
  stepBotChoiceKeyboard,
  type BotChoiceDismissInput,
  type BotChoiceDismissResultLike,
  type BotChoiceDraft,
  type BotChoiceKeyboardKey,
  type BotChoicePointerClickState,
  type BotChoicePromptLike,
  type BotChoiceRespondInput,
  type BotChoiceRespondResultLike,
} from './botChoicesCore';
import { ChoiceIndicator } from './ChoiceIndicator';
import { Icon } from './Icon';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import {
  actionFocusStyle,
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  cardFocusStyle,
  controlStyle,
  focusRingColor,
  fontWeights,
  inputBorderRadius,
  inputTextStyle,
  layered,
  lineWidth,
  radius,
  stateLayer,
  textTooltip,
} from './ui';

export type BotChoiceSubmitHandler = (
  input: BotChoiceRespondInput,
) => Promise<BotChoiceRespondResultLike>;

export type BotChoiceDismissHandler = (
  input: BotChoiceDismissInput,
) => Promise<BotChoiceDismissResultLike>;

export function BotChoiceCard(props: {
  sessionId?: string;
  sequence: number;
  choices: () => BotChoicePromptLike;
  onSubmit?: BotChoiceSubmitHandler;
  onDismiss?: BotChoiceDismissHandler;
  compact?: boolean;
}) {
  const draft = signal<BotChoiceDraft>(createChoiceDraft());
  const submitting = signal(false);
  const dismissing = signal(false);
  const errorKey = signal<ReturnType<typeof mapBotChoiceErrorKey> | null>(null);
  const optionListFocused = signal(false);
  const focusedIndex = signal(-1);
  const optionRefsVersion = signal(0);

  const optionRefs = new Map<string, ViewRef>();
  let optionListRef: ViewRef | null = null;
  let pointerClickState: BotChoicePointerClickState = createChoicePointerClickState();
  let noteComposing = false;

  const isTerminal = () => platform.idiom === 'terminal';
  const resolution = () => props.choices().resolution ?? null;
  const dismissed = () => props.choices().dismissed ?? null;
  const settled = () => Boolean(resolution() || dismissed());
  const readOnly = () => !props.sessionId || !props.onSubmit;
  const busy = () => submitting() || dismissing();
  const controlsDisabled = () => busy() || readOnly();
  const isMulti = () => props.choices().mode === 'multi';
  const isSingleAction = () => isSingleActionChoice(props.choices());
  const canDismiss = () => Boolean(props.sessionId && props.onDismiss && !settled());
  const metaLabel = () => {
    const current = props.choices();
    const parts = [`#${current.id}`];
    if (!isSingleAction()) {
      parts.push(isMulti() ? tr('Multiple choice') : tr('Single choice'));
    }
    if ((current.revision ?? 0) > 0) {
      parts.push(tr('Card updated'));
    }
    return parts.join(' · ');
  };

  const canConfirm = () =>
    Boolean(!controlsDisabled() && !settled() && canSubmitChoice(props.choices(), draft()));

  const activeDescendant = (): ViewRef | null => {
    optionRefsVersion();
    if (!optionListFocused() || controlsDisabled() || settled()) return null;
    const options = props.choices().options;
    const index = clampChoiceFocusIndex(options.length, focusedIndex());
    const option = index >= 0 ? options[index] : undefined;
    return option ? (optionRefs.get(option.id) ?? null) : null;
  };

  const onConfirm = async (draftOverride?: BotChoiceDraft) => {
    if (busy() || readOnly() || settled() || !props.sessionId || !props.onSubmit) return;
    const activeDraft = draftOverride ?? draft();
    const payload = buildChoiceRespondInput(
      props.sessionId,
      props.sequence,
      props.choices(),
      activeDraft,
    );
    if (!payload) return;
    pointerClickState = createChoicePointerClickState();
    submitting.set(true);
    errorKey.set(null);
    try {
      const result = await props.onSubmit(payload);
      if (result.kind === 'rejected') {
        errorKey.set(mapBotChoiceErrorKey(result.reason));
      } else if (result.kind === 'stale_revision') {
        errorKey.set('This card was updated. Review the latest options and try again.');
      }
    } catch (reason) {
      errorKey.set(mapBotChoiceErrorKey(reason));
    } finally {
      submitting.set(false);
    }
  };

  const onDismissPress = async () => {
    if (busy() || settled() || !props.sessionId || !props.onDismiss) return;
    dismissing.set(true);
    errorKey.set(null);
    try {
      const result = await props.onDismiss({
        sessionId: props.sessionId,
        sequence: props.sequence,
        choiceId: props.choices().id,
        expectedRevision: props.choices().revision ?? 0,
      });
      if (result.kind === 'stale_revision') {
        errorKey.set('This card was updated. Review the latest options and try again.');
      }
    } catch (reason) {
      errorKey.set(mapBotChoiceErrorKey(reason));
    } finally {
      dismissing.set(false);
    }
  };

  const onOptionPress = (optionId: string, optionIndex: number) => {
    if (controlsDisabled() || settled()) return;
    focusedIndex.set(optionIndex);
    if (!untracked(optionListFocused)) {
      optionListRef?.focus();
    }
    const outcome = handleBotChoiceOptionPress(
      props.choices(),
      draft(),
      pointerClickState,
      optionId,
      Date.now(),
    );
    pointerClickState = outcome.nextClickState;
    errorKey.set(null);
    draft.set(outcome.draft);
    if (outcome.submit) {
      void onConfirm(outcome.draft);
    }
  };

  const onOptionListFocus = () => {
    if (controlsDisabled() || settled()) return;
    const prompt = props.choices();
    if (!untracked(optionListFocused)) {
      const current = untracked(focusedIndex);
      focusedIndex.set(
        current >= 0 && current < prompt.options.length
          ? current
          : initialChoiceFocusIndex(prompt, untracked(draft)),
      );
    }
    optionListFocused.set(true);
  };

  const onOptionListBlur = () => {
    optionListFocused.set(false);
    pointerClickState = createChoicePointerClickState();
  };

  const dispatchOptionKey = (key: BotChoiceKeyboardKey) => {
    if (!optionListFocused() || controlsDisabled() || settled()) return;
    pointerClickState = createChoicePointerClickState();
    const currentDraft = draft();
    const transition = stepBotChoiceKeyboard(
      props.choices(),
      { focusedIndex: focusedIndex(), draft: currentDraft },
      key,
    );
    if (!transition.handled) return;
    focusedIndex.set(transition.focusedIndex);
    if (transition.draft !== currentDraft) {
      errorKey.set(null);
      draft.set(transition.draft);
    }
    if (transition.submit) {
      void onConfirm(transition.draft);
    }
  };

  effect(() => {
    const current = props.choices();
    const currentDraft = untracked(draft);
    const nextDraft = reconcileChoiceDraft(current, currentDraft);
    if (nextDraft !== currentDraft) {
      draft.set(nextDraft);
    }
  });

  effect(() => {
    if (
      !optionListFocused() ||
      controlsDisabled() ||
      settled() ||
      hasOpenModalSurface() ||
      props.choices().options.length === 0
    ) {
      return;
    }
    const navOpts = { when: 'notEditing', forFocus: true, repeat: true } as const;
    const actionOpts = { when: 'notEditing', forFocus: true } as const;
    cleanup(keymap.bind('up', () => dispatchOptionKey('up'), navOpts));
    cleanup(keymap.bind('down', () => dispatchOptionKey('down'), navOpts));
    cleanup(keymap.bind('enter', () => dispatchOptionKey('enter'), actionOpts));
    cleanup(keymap.bind('space', () => dispatchOptionKey('space'), actionOpts));
  });

  effect(() => {
    if (settled() || controlsDisabled()) {
      optionListFocused.set(false);
      pointerClickState = createChoicePointerClickState();
      noteComposing = false;
    }
  });

  const cardPadding = () => (isTerminal() ? 8 : props.compact ? 10 : 12);
  const cardGap = () => (isTerminal() ? 6 : props.compact ? 8 : 10);

  return (
    <If
      when={settled()}
      else={
        <View
          style={{
            alignSelf: 'stretch',
            backgroundColor: C.card,
            borderWidth: lineWidth(),
            borderColor: C.line,
            borderRadius: radius(8),
            padding: cardPadding(),
            gap: cardGap(),
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'flex-start',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <Text
              style={{
                ...bodyTextStyle,
                color: C.text,
                fontWeight: fontWeights.semibold,
                flex: 1,
                flexShrink: 1,
              }}
            >
              {props.choices().prompt}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0 }}>
              <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                {metaLabel()}
              </Text>
              <If when={canDismiss()}>
                <Button
                  accessibilityLabel={tr('Dismiss')}
                  tooltip={textTooltip(() => tr('Dismiss'))}
                  disabled={busy()}
                  onPress={() => void onDismissPress()}
                  style={{
                    ...controlStyle(),
                    minHeight: 22,
                    paddingHorizontal: 4,
                    paddingVertical: 2,
                    backgroundColor: 'transparent',
                  }}
                  hoverStyle={{ backgroundColor: stateLayer('hover') }}
                  activeStyle={{ backgroundColor: stateLayer('press') }}
                  focusStyle={{ backgroundColor: stateLayer('hover') }}
                >
                  <Icon name="close" color={C.muted} />
                </Button>
              </If>
            </View>
          </View>

          <If
            when={isSingleAction() && !readOnly()}
            else={
              <View
                ref={(node) => {
                  optionListRef = node;
                  cleanup(() => {
                    if (optionListRef === node) optionListRef = null;
                  });
                }}
                focusable={!controlsDisabled() && !settled() && props.choices().options.length > 0}
                accessible
                role={isMulti() ? 'group' : 'radiogroup'}
                accessibilityLabel={props.choices().prompt}
                accessibilityActiveDescendant={activeDescendant()}
                onFocus={onOptionListFocus}
                onBlur={onOptionListBlur}
                style={{ gap: isTerminal() ? 4 : 6 }}
              >
                <Each of={props.choices().options} key={(option) => option.id}>
                  {(option) => {
                    const optionIndex = () =>
                      props.choices().options.findIndex((item) => item.id === option().id);
                    const selected = () => draft().selectedIds.includes(option().id);
                    const keyboardFocused = () =>
                      optionListFocused() &&
                      !controlsDisabled() &&
                      clampChoiceFocusIndex(props.choices().options.length, focusedIndex()) ===
                        optionIndex();
                    const fillColor = () =>
                      selected()
                        ? layered(C.card, 'selected')
                        : keyboardFocused()
                          ? isTerminal()
                            ? C.raised
                            : layered(C.background, 'hover')
                          : C.background;
                    return (
                      <Button
                        ref={(node) => {
                          const id = option().id;
                          optionRefs.set(id, node);
                          optionRefsVersion.set(untracked(optionRefsVersion) + 1);
                          cleanup(() => {
                            if (optionRefs.get(id) === node) {
                              optionRefs.delete(id);
                              optionRefsVersion.set(untracked(optionRefsVersion) + 1);
                            }
                          });
                        }}
                        role={isMulti() ? 'checkbox' : 'radio'}
                        accessibilityLabel={option().label}
                        accessibilityState={{ checked: selected(), disabled: controlsDisabled() }}
                        selected={selected()}
                        disabled={controlsDisabled()}
                        focusable={false}
                        onPress={() => onOptionPress(option().id, Math.max(0, optionIndex()))}
                        style={{
                          alignSelf: 'stretch',
                          flexDirection: 'row',
                          alignItems: 'flex-start',
                          gap: 10,
                          paddingHorizontal: isTerminal() ? 6 : 10,
                          paddingVertical: isTerminal() ? 4 : 8,
                          borderRadius: radius(6),
                          borderWidth: lineWidth(),
                          borderColor: selected() || keyboardFocused() ? C.accent : C.line,
                          backgroundColor: fillColor(),
                          ...(keyboardFocused() && !isTerminal()
                            ? {
                                outlineStyle: 'solid' as const,
                                outlineWidth: 2,
                                outlineColor: focusRingColor(),
                                outlineOffset: -2,
                              }
                            : {}),
                        }}
                        surface="filled"
                        fill={fillColor()}
                      >
                        <View style={{ paddingTop: isTerminal() ? 0 : 2 }}>
                          <ChoiceIndicator
                            kind={isMulti() ? 'checkbox' : 'radio'}
                            checked={selected()}
                            disabled={controlsDisabled()}
                          />
                        </View>
                        <View style={{ flex: 1, flexShrink: 1, gap: 2 }}>
                          <Text style={{ ...bodyTextStyle, color: C.text }}>{option().label}</Text>
                          <If when={Boolean(option().description?.trim())}>
                            <Text style={{ ...captionTextStyle, color: C.secondary }}>
                              {option().description!}
                            </Text>
                          </If>
                        </View>
                      </Button>
                    );
                  }}
                </Each>
              </View>
            }
          >
            {() => {
              const only = () => props.choices().options[0];
              return (
                <If when={Boolean(only()?.description?.trim())}>
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>
                    {only()!.description!}
                  </Text>
                </If>
              );
            }}
          </If>

          <If when={Boolean(props.choices().allowOther) && !readOnly()}>
            <Input
              value={draft().note}
              placeholder={tr('Add a note (optional)')}
              disabled={controlsDisabled()}
              readonly={controlsDisabled()}
              onChange={({ value }) => {
                if (controlsDisabled()) return;
                errorKey.set(null);
                draft.set(setChoiceNote(draft(), value));
              }}
              onCompositionChange={({ composing }) => {
                noteComposing = composing;
              }}
              onBlur={() => {
                noteComposing = false;
              }}
              onSubmit={() => {
                if (!noteComposing && canConfirm()) {
                  void onConfirm();
                }
              }}
              style={{
                ...inputTextStyle,
                alignSelf: 'stretch',
                minHeight: isTerminal() ? 24 : 32,
                paddingHorizontal: 10,
                paddingVertical: isTerminal() ? 2 : 6,
                borderRadius: inputBorderRadius(),
                borderWidth: lineWidth(),
                borderColor: C.line,
                backgroundColor: C.background,
                color: C.text,
              }}
            />
          </If>

          <If when={!readOnly()}>
            <View style={{ alignSelf: 'stretch', gap: isTerminal() ? 4 : 6 }}>
              <If when={errorKey() !== null}>
                <Text style={{ ...captionTextStyle, color: C.danger }}>{tr(errorKey()!)}</Text>
              </If>
              {() => {
                const singleOption = () =>
                  isSingleAction() ? props.choices().options[0] : undefined;
                const active = () =>
                  singleOption() ? !controlsDisabled() && !settled() : canConfirm();
                const label = () => {
                  if (submitting()) return tr('Submitting…');
                  const opt = singleOption();
                  return opt ? opt.label : tr('Confirm');
                };
                const press = () => {
                  const opt = singleOption();
                  if (opt) {
                    void onConfirm({ selectedIds: [opt.id], note: '' });
                  } else {
                    void onConfirm();
                  }
                };
                return (
                  <Button
                    accessibilityLabel={singleOption()?.label ?? tr('Submit decision')}
                    disabled={!active()}
                    onPress={press}
                    style={{
                      ...controlStyle(),
                      alignSelf: 'stretch',
                      width: '100%',
                      justifyContent: 'center',
                      alignItems: 'center',
                      minHeight: isTerminal() ? 24 : props.compact ? 30 : 34,
                      paddingHorizontal: 12,
                      paddingVertical: isTerminal() ? 4 : props.compact ? 6 : 8,
                      backgroundColor: active() ? C.action : C.card,
                      borderWidth: lineWidth(),
                      borderColor: active() ? C.action : C.line,
                    }}
                    surface={active() ? 'action' : 'filled'}
                    fill={active() ? C.action : C.card}
                    focusVisibleStyle={active() ? actionFocusStyle() : cardFocusStyle()}
                  >
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: fontWeights.semibold,
                        color: active() ? C.onAction : C.muted,
                      }}
                    >
                      {label()}
                    </Text>
                  </Button>
                );
              }}
            </View>
          </If>
        </View>
      }
    >
      {() => {
        const closed = dismissed();
        if (closed && !resolution()) {
          const reason = formatChoiceDismissalReason(closed);
          const closedLabel = closed.by === 'bot' ? tr('Dismissed by Maka') : tr('Dismissed');
          return (
            <View
              style={{
                alignSelf: 'stretch',
                backgroundColor: C.card,
                borderWidth: lineWidth(),
                borderColor: C.line,
                borderRadius: radius(8),
                paddingHorizontal: isTerminal() ? 8 : 12,
                paddingVertical: isTerminal() ? 6 : 10,
                gap: 4,
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    flex: 1,
                    flexShrink: 1,
                  }}
                >
                  <Icon name="close" color={C.muted} />
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: C.muted,
                      fontWeight: fontWeights.medium,
                      flexShrink: 1,
                    }}
                  >
                    {props.choices().prompt}
                  </Text>
                </View>
                <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                  {`#${props.choices().id} · ${closedLabel}`}
                </Text>
              </View>
              <If when={Boolean(reason)}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>{reason!}</Text>
              </If>
            </View>
          );
        }
        const settled = resolution()!;
        const hasSelectedLabels = settled.selectedLabels.some((label) => label.trim().length > 0);
        const summary = formatChoiceResolutionSummary(settled, props.choices());
        const note = settled.note?.trim() ?? '';
        return (
          <View
            style={{
              alignSelf: 'stretch',
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.line,
              borderRadius: radius(8),
              paddingHorizontal: isTerminal() ? 8 : 12,
              paddingVertical: isTerminal() ? 6 : 10,
              gap: 4,
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  flex: 1,
                  flexShrink: 1,
                }}
              >
                <Icon name="check" color={C.accentText} />
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.secondary,
                    fontWeight: fontWeights.medium,
                    flexShrink: 1,
                  }}
                >
                  {props.choices().prompt}
                </Text>
              </View>
              <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                {`#${props.choices().id} · ${tr('Decided')}`}
              </Text>
            </View>
            <If when={hasSelectedLabels}>
              <Text style={{ ...bodyTextStyle, color: C.text }}>
                {`${tr('Selected')}: ${summary}`}
              </Text>
            </If>
            <If when={note.length > 0}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {`${tr('Note')}: ${note}`}
              </Text>
            </If>
          </View>
        );
      }}
    </If>
  );
}
