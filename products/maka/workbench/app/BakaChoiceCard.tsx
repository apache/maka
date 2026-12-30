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
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type ViewRef,
} from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import {
  buildChoiceRespondInput,
  canSubmitChoice,
  clampChoiceFocusIndex,
  createChoiceDraft,
  createChoicePointerClickState,
  formatChoiceResolutionSummary,
  handleBakaChoiceOptionPress,
  initialChoiceFocusIndex,
  isBakaChoiceDismissed,
  isSingleActionChoice,
  mapBakaChoiceErrorKey,
  resolveChoiceSubmitDraft,
  setChoiceNote,
  stepBakaChoiceKeyboard,
  type BakaChoiceDismissInput,
  type BakaChoiceDismissResultLike,
  type BakaChoiceDraft,
  type BakaChoiceKeyboardKey,
  type BakaChoiceNavPosition,
  type BakaChoicePointerClickState,
  type BakaChoicePromptLike,
  type BakaChoiceRespondInput,
  type BakaChoiceRespondResultLike,
  type BakaOpenChoiceLike,
} from './bakaChoicesCore';
import { controlRadius } from './floating/FloatingOverlayController';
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
  motion,
  focusRingColor,
  fontWeights,
  ink,
  isDark,
  inputBorderRadius,
  inputTextStyle,
  isTouchIdiom,
  layered,
  lineWidth,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  stateLayer,
  textTooltip,
} from './ui';

export type BakaChoiceSubmitHandler = (
  input: BakaChoiceRespondInput,
) => Promise<BakaChoiceRespondResultLike>;

export type BakaChoiceDismissHandler = (
  input: BakaChoiceDismissInput,
) => Promise<BakaChoiceDismissResultLike>;

export function BakaChoiceCard(props: {
  compact?: boolean;
  floating?: boolean;
  // The editor owns temporary focus and restores it before resolving. Escape returns null.
  editNote?: (note: string) => Promise<string | null>;
  sessionId?: string;
  sequence: number;
  choices: () => BakaChoicePromptLike;
  onSubmit?: BakaChoiceSubmitHandler;
  onDismiss?: BakaChoiceDismissHandler;
  navigation?: () => BakaChoiceNavPosition | null;
  onNavigateChoice?: (target: BakaOpenChoiceLike) => void;
  highlighted?: () => boolean;
  cardRef?: (node: ViewRef | null, previous?: ViewRef | null) => void;
}) {
  const draft = signal<BakaChoiceDraft>(createChoiceDraft());
  const submitting = signal(false);
  const dismissing = signal(false);
  const errorKey = signal<ReturnType<typeof mapBakaChoiceErrorKey> | null>(null);
  const optionListFocused = signal(false);
  const focusedIndex = signal(-1);
  const optionRefsVersion = signal(0);

  const optionRefs = new Map<string, ViewRef>();
  let optionListRef: ViewRef | null = null;
  let pointerClickState: BakaChoicePointerClickState = createChoicePointerClickState();
  let noteComposing = false;

  const isTerminal = () => platform.idiom === 'terminal';
  const resolution = () => props.choices().resolution ?? null;
  const readOnly = () => !props.sessionId || !props.onSubmit;
  const busy = () => submitting() || dismissing();
  const controlsDisabled = () => busy() || readOnly();
  const isMulti = () => props.choices().mode === 'multi';
  const singleAction = () => isSingleActionChoice(props.choices());
  const modeLabel = () => (isMulti() ? tr('Multiple choice') : tr('Single choice'));

  const optionWash = (selected: boolean) =>
    selected ? `${C.accent}26` : ink(isDark() ? 0.075 : 0.05);
  const confirmFill = () => {
    if (!props.floating) return canConfirm() ? C.action : C.card;
    if (!canConfirm()) return ink(0.08);
    return isDark() ? '#9ac6ff' : '#245ac2';
  };
  const confirmInk = () => {
    if (!props.floating) return canConfirm() ? C.onAction : C.muted;
    if (!canConfirm()) return C.secondary;
    return isDark() ? '#0b203c' : '#ffffff';
  };
  const canSubmitDraft = () =>
    Boolean(!controlsDisabled() && !resolution() && canSubmitChoice(props.choices(), draft()));
  const canConfirm = () => {
    if (controlsDisabled() || resolution()) return false;
    if (singleAction()) return true;
    return canSubmitChoice(props.choices(), draft());
  };
  const canSubmitNoteOnly = () =>
    Boolean(
      singleAction() &&
        props.choices().allowOther &&
        draft().note.trim().length > 0 &&
        canSubmitDraft(),
    );
  const canDismiss = () => Boolean(!busy() && !resolution() && props.sessionId && props.onDismiss);

  const activeDescendant = (): ViewRef | null => {
    optionRefsVersion();
    if (!optionListFocused() || controlsDisabled() || resolution()) return null;
    const options = props.choices().options;
    const index = clampChoiceFocusIndex(options.length, focusedIndex());
    const option = index >= 0 ? options[index] : undefined;
    return option ? (optionRefs.get(option.id) ?? null) : null;
  };

  const onConfirm = async (draftOverride?: BakaChoiceDraft, selectSingleAction = false) => {
    if (busy() || readOnly() || resolution() || !props.sessionId || !props.onSubmit) return;
    const currentPrompt = props.choices();
    const activeDraft = resolveChoiceSubmitDraft(
      currentPrompt,
      draftOverride ?? draft(),
      selectSingleAction,
    );
    const payload = buildChoiceRespondInput(
      props.sessionId,
      props.sequence,
      currentPrompt,
      activeDraft,
    );
    if (!payload) return;
    pointerClickState = createChoicePointerClickState();
    submitting.set(true);
    errorKey.set(null);
    try {
      const result = await props.onSubmit(payload);
      if (result.kind === 'rejected') {
        errorKey.set(mapBakaChoiceErrorKey(result.reason));
      }
    } catch (reason) {
      errorKey.set(mapBakaChoiceErrorKey(reason));
    } finally {
      submitting.set(false);
    }
  };

  const onDismiss = async () => {
    if (!canDismiss() || !props.sessionId || !props.onDismiss) return;
    pointerClickState = createChoicePointerClickState();
    dismissing.set(true);
    errorKey.set(null);
    try {
      await props.onDismiss({
        sessionId: props.sessionId,
        sequence: props.sequence,
        choiceId: props.choices().id,
      });
    } catch (reason) {
      errorKey.set(mapBakaChoiceErrorKey(reason));
    } finally {
      dismissing.set(false);
    }
  };

  const onOptionPress = (optionId: string, optionIndex: number) => {
    if (controlsDisabled() || resolution()) return;
    focusedIndex.set(optionIndex);
    if (!untracked(optionListFocused)) {
      optionListRef?.focus();
    }
    const outcome = handleBakaChoiceOptionPress(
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
    if (controlsDisabled() || resolution()) return;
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

  const dispatchOptionKey = (key: BakaChoiceKeyboardKey) => {
    if (!optionListFocused() || controlsDisabled() || resolution()) return;
    pointerClickState = createChoicePointerClickState();
    const currentDraft = draft();
    const transition = stepBakaChoiceKeyboard(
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
    if (
      !optionListFocused() ||
      controlsDisabled() ||
      Boolean(resolution()) ||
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
    if (resolution() || controlsDisabled()) {
      optionListFocused.set(false);
      pointerClickState = createChoicePointerClickState();
      noteComposing = false;
    }
  });

  const nav = () => (resolution() ? null : (props.navigation?.() ?? null));
  const highlighted = () => Boolean(props.highlighted?.());

  return (
    <If
      when={resolution()}
      else={
        <View
          ref={(node) => {
            props.cardRef?.(node);
            cleanup(() => {
              props.cardRef?.(null, node);
            });
          }}
          class={
            !reduceMotion()
              ? `transition-colors duration-${motion.release} ease-[cubic-bezier(${motion.easeCurve.join(',')})]`
              : undefined
          }
          style={{
            alignSelf: 'stretch',
            ...(!props.floating && {
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: highlighted() ? C.accent : C.line,
              borderRadius: radius(8),
              padding: props.compact ? (isTerminal() ? 6 : 10) : isTerminal() ? 8 : 12,
            }),
            gap: props.floating
              ? 12
              : props.compact
                ? isTerminal()
                  ? 4
                  : 8
                : isTerminal()
                  ? 6
                  : 10,
            ...(highlighted() && !isTerminal()
              ? {
                  outlineStyle: 'solid' as const,
                  outlineWidth: 2,
                  outlineColor: focusRingColor(),
                  outlineOffset: -1,
                }
              : {}),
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
            <View style={{ flex: 1, flexShrink: 1, gap: 2 }}>
              <Text
                style={{
                  ...bodyTextStyle,
                  color: C.text,
                  fontWeight: fontWeights.semibold,
                }}
              >
                {props.choices().prompt}
              </Text>
              <If when={singleAction() && Boolean(props.choices().options[0]?.description?.trim())}>
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  {props.choices().options[0]!.description!}
                </Text>
              </If>
            </View>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0 }}>
              <If when={!props.floating}>
                <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                  {singleAction()
                    ? `#${props.choices().id}`
                    : `#${props.choices().id} · ${modeLabel()}`}
                </Text>
              </If>
              <If when={nav() !== null && Boolean(props.onNavigateChoice)}>
                {() => {
                  const navLabel = () => {
                    const p = nav();
                    return p ? `${p.index}/${p.total}` : '';
                  };
                  const btnSize = () => (isTerminal() ? 18 : isTouchIdiom() ? 36 : 22);
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 2,
                        flexShrink: 0,
                      }}
                    >
                      <If when={!isTerminal()}>
                        <View
                          style={{
                            width: lineWidth(),
                            height: 12,
                            backgroundColor: C.lineSoft,
                            marginHorizontal: 3,
                            flexShrink: 0,
                          }}
                        />
                      </If>
                      <Text
                        style={{
                          ...captionTextStyle,
                          color: C.secondary,
                          fontWeight: fontWeights.medium,
                          paddingHorizontal: 2,
                          flexShrink: 0,
                        }}
                      >
                        {navLabel()}
                      </Text>
                      <Button
                        accessibilityLabel={tr('Previous pending choice')}
                        tooltip={
                          isTerminal()
                            ? undefined
                            : textTooltip(() => tr('Previous pending choice'))
                        }
                        onPress={() => {
                          const p = nav();
                          if (p) props.onNavigateChoice?.(p.prev);
                        }}
                        style={{
                          width: btnSize(),
                          height: btnSize(),
                          borderRadius: radius(5),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        hoverStyle={quietHoverStyle()}
                        activeStyle={quietActiveStyle()}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="send" size={12} color={C.secondary} />
                      </Button>
                      <Button
                        accessibilityLabel={tr('Next pending choice')}
                        tooltip={
                          isTerminal() ? undefined : textTooltip(() => tr('Next pending choice'))
                        }
                        onPress={() => {
                          const p = nav();
                          if (p) props.onNavigateChoice?.(p.next);
                        }}
                        style={{
                          width: btnSize(),
                          height: btnSize(),
                          borderRadius: radius(5),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        hoverStyle={quietHoverStyle()}
                        activeStyle={quietActiveStyle()}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="latest" size={12} color={C.secondary} />
                      </Button>
                    </View>
                  );
                }}
              </If>
              <If when={Boolean(props.onDismiss) && !readOnly()}>
                <Button
                  accessibilityLabel={tr('Dismiss item')}
                  tooltip={isTerminal() ? undefined : textTooltip(() => tr('Dismiss item'))}
                  disabled={!canDismiss()}
                  onPress={() => void onDismiss()}
                  style={{
                    width: isTerminal() ? 20 : 24,
                    height: isTerminal() ? 20 : 24,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  hoverStyle={{ backgroundColor: stateLayer('hover') }}
                  activeStyle={{ backgroundColor: stateLayer('press') }}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="close" color={C.muted} />
                </Button>
              </If>
            </View>
          </View>

          <If when={!singleAction()}>
            <View
              ref={(node) => {
                optionListRef = node;
                cleanup(() => {
                  if (optionListRef === node) optionListRef = null;
                });
              }}
              focusable={!controlsDisabled() && !resolution() && props.choices().options.length > 0}
              accessible
              role={isMulti() ? 'group' : 'radiogroup'}
              accessibilityLabel={props.choices().prompt}
              accessibilityActiveDescendant={activeDescendant()}
              onFocus={onOptionListFocus}
              onBlur={onOptionListBlur}
              style={{ gap: props.floating ? 8 : isTerminal() ? 4 : 6 }}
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
                    props.floating
                      ? optionWash(selected())
                      : selected()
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
                        gap: props.floating ? 8 : 10,
                        paddingHorizontal: props.floating ? 12 : isTerminal() ? 6 : 10,
                        paddingVertical: isTerminal() ? 4 : 8,
                        borderRadius: props.floating ? controlRadius : radius(6),
                        borderWidth: props.floating ? 0 : lineWidth(),
                        borderColor: selected() || keyboardFocused() ? C.accent : C.line,
                        backgroundColor: fillColor(),
                        ...(keyboardFocused() && !isTerminal() && !props.floating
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
                      {...(props.floating && {
                        hoverStyle: { backgroundColor: selected() ? `${C.accent}30` : ink(0.1) },
                        activeStyle: { backgroundColor: `${C.accent}38` },
                      })}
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
          </If>

          <If when={props.floating && props.editNote && props.choices().allowOther && !readOnly()}>
            <Button
              disabled={controlsDisabled()}
              onPress={async () => {
                const note = await props.editNote!(draft().note);
                if (note !== null) draft.set(setChoiceNote(draft(), note));
              }}
            >
              <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                {draft().note || tr('Add a note (optional)')}
              </Text>
            </Button>
          </If>
          <If when={!props.floating && Boolean(props.choices().allowOther) && !readOnly()}>
            <Input
              multiline
              submitBehavior="submit"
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
                if (!noteComposing && canSubmitDraft()) {
                  void onConfirm(undefined, false);
                }
              }}
              style={{
                ...inputTextStyle,
                alignSelf: 'stretch',
                minHeight: isTerminal() ? 24 : 32,
                maxHeight: 120,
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
              <View style={{ flexDirection: 'row', gap: 8, alignSelf: 'stretch' }}>
                <Button
                  accessibilityLabel={tr('Submit decision')}
                  disabled={!canConfirm()}
                  onPress={() => void onConfirm(undefined, singleAction())}
                  style={{
                    ...controlStyle(),
                    flex: 1,
                    justifyContent: 'center',
                    alignItems: 'center',
                    minHeight: isTerminal() ? 24 : 34,
                    paddingHorizontal: 12,
                    paddingVertical: isTerminal() ? 4 : 8,
                    backgroundColor: confirmFill(),
                    ...(props.floating && { borderRadius: controlRadius }),
                    borderWidth: props.floating ? 0 : lineWidth(),
                    borderColor: canConfirm() ? C.action : C.line,
                  }}
                  surface={!props.floating && canConfirm() ? 'action' : 'filled'}
                  fill={confirmFill()}
                  focusStyle={canConfirm() ? actionFocusStyle() : cardFocusStyle()}
                >
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontWeight: fontWeights.semibold,
                      color: confirmInk(),
                    }}
                  >
                    {submitting()
                      ? tr('Submitting…')
                      : singleAction()
                        ? props.choices().options[0]!.label
                        : tr('Confirm')}
                  </Text>
                </Button>
                <If when={canSubmitNoteOnly()}>
                  <Button
                    accessibilityLabel={tr('Confirm')}
                    disabled={!canSubmitNoteOnly()}
                    onPress={() => void onConfirm(undefined, false)}
                    style={{
                      ...controlStyle(),
                      justifyContent: 'center',
                      alignItems: 'center',
                      minHeight: isTerminal() ? 24 : 34,
                      paddingHorizontal: 12,
                      paddingVertical: isTerminal() ? 4 : 8,
                      backgroundColor: C.card,
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                    }}
                    surface="filled"
                    fill={C.card}
                    focusStyle={cardFocusStyle()}
                  >
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: fontWeights.semibold,
                        color: C.text,
                      }}
                    >
                      {tr('Confirm')}
                    </Text>
                  </Button>
                </If>
              </View>
            </View>
          </If>
        </View>
      }
    >
      {() => {
        const settled = resolution()!;
        const dismissed = isBakaChoiceDismissed(settled);
        const hasSelectedLabels =
          !dismissed && settled.selectedLabels.some((label) => label.trim().length > 0);
        const summary = dismissed ? '' : formatChoiceResolutionSummary(settled, props.choices());
        const note = settled.dismissedBy === 'system' ? '' : (settled.note?.trim() ?? '');
        const settledLabel = dismissed
          ? settled.dismissedBy === 'baka'
            ? tr('Dismissed by Baka')
            : settled.dismissedBy === 'system'
              ? tr('Expired')
              : tr('Dismissed')
          : tr('Decided');
        return (
          <View
            style={{
              alignSelf: 'stretch',
              ...(!props.floating && {
                backgroundColor: C.card,
                borderWidth: lineWidth(),
                borderColor: C.line,
                borderRadius: radius(8),
                paddingHorizontal: isTerminal() ? 8 : 12,
                paddingVertical: isTerminal() ? 6 : 10,
              }),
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
                <Icon
                  name={dismissed ? 'close' : 'check'}
                  color={dismissed ? C.muted : C.accentText}
                />
                <Text
                  style={{
                    ...captionTextStyle,
                    color: dismissed ? C.muted : C.secondary,
                    fontWeight: fontWeights.medium,
                    flexShrink: 1,
                  }}
                >
                  {props.choices().prompt}
                </Text>
              </View>
              <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>
                {props.floating ? settledLabel : `#${props.choices().id} · ${settledLabel}`}
              </Text>
            </View>
            <If when={hasSelectedLabels}>
              <Text style={{ ...bodyTextStyle, color: C.text }}>
                {`${tr('Selected')}: ${summary}`}
              </Text>
            </If>
            <If when={note.length > 0}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {dismissed ? note : `${tr('Note')}: ${note}`}
              </Text>
            </If>
          </View>
        );
      }}
    </If>
  );
}
