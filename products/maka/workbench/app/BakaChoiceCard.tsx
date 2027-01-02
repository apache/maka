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
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  MOTION_TOKENS,
  MOTION_TW,
  layeredColor,
  resolveActionFocusStyle,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveInputBorderRadius,
  resolveOnSolidColor,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';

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

  const theme = () => useResolvedTheme();
  const isTerminal = () => theme().terminal;
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: isTerminal() ? 16 : 20,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: isTerminal() ? 16 : 20,
  });
  const inputStyle = () => ({
    fontSize: isTouch() ? 16 : FONT_SIZES.body,
    lineHeight: isTerminal() ? 16 : isTouch() ? 22 : 20,
  });
  const resolution = () => props.choices().resolution ?? null;
  const readOnly = () => !props.sessionId || !props.onSubmit;
  const busy = () => submitting() || dismissing();
  const controlsDisabled = () => busy() || readOnly();
  const isMulti = () => props.choices().mode === 'multi';
  const singleAction = () => isSingleActionChoice(props.choices());
  const modeLabel = () => (isMulti() ? tr('Multiple choice') : tr('Single choice'));

  const optionWash = (selected: boolean) => {
    const t = theme();
    return selected ? withAlpha(t.colors.accent, 0.15) : t.surfaces.inline.background;
  };
  const confirmFill = () => {
    const t = theme();
    if (!props.floating) {
      return canConfirm()
        ? resolveOnSolidColor(t.colors.action, t).fill
        : t.surfaces.group.background;
    }
    if (!canConfirm()) return t.surfaces.group.background;
    return resolveOnSolidColor(t.colors.accent, t).fill;
  };
  const confirmInk = () => {
    const t = theme();
    if (!props.floating) {
      if (canConfirm()) return resolveOnSolidColor(t.colors.action, t).foreground;
      return resolveReadableToneForeground(t.colors.muted, t.surfaces.group.background, t);
    }
    if (!canConfirm()) {
      return resolveReadableToneForeground(t.colors.secondary, t.surfaces.group.background, t);
    }
    return resolveOnSolidColor(t.colors.accent, t).foreground;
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
              ? `transition-colors duration-${MOTION_TOKENS.release} ${MOTION_TW.ease} ${MOTION_TW.reduce}`
              : undefined
          }
          style={{
            alignSelf: 'stretch',
            ...(!props.floating && {
              backgroundColor: theme().surfaces.group.background,
              borderWidth: theme().geometry.lineWidth,
              borderColor: highlighted() ? theme().colors.accent : theme().colors.line,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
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
                  outlineColor: theme().states.focusRing,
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
                  ...bodyStyle(),
                  color: theme().colors.text,
                  fontWeight: FONT_WEIGHTS.semibold,
                }}
              >
                {props.choices().prompt}
              </Text>
              <If when={singleAction() && Boolean(props.choices().options[0]?.description?.trim())}>
                <Text
                  style={{
                    ...captionStyle(),
                    color: resolveReadableToneForeground(
                      theme().colors.secondary,
                      props.floating
                        ? theme().surfaces.floating.background
                        : theme().surfaces.group.background,
                      theme(),
                    ),
                  }}
                >
                  {props.choices().options[0]!.description!}
                </Text>
              </If>
            </View>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0 }}>
              <If when={!props.floating}>
                <Text
                  style={{
                    ...captionStyle(),
                    color: resolveReadableToneForeground(
                      theme().colors.muted,
                      theme().surfaces.group.background,
                      theme(),
                    ),
                    flexShrink: 0,
                  }}
                >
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
                  const btnSize = () => (isTerminal() ? 18 : isTouch() ? 36 : 22);
                  const navIconColor = () => {
                    const t = theme();
                    const bg = props.floating
                      ? t.surfaces.floating.background
                      : t.surfaces.group.background;
                    return resolveReadableToneAcross(
                      t.colors.secondary,
                      [
                        bg,
                        resolveOpaqueLayer(t.states.hover, bg),
                        resolveOpaqueLayer(t.states.press, bg),
                      ],
                      { dark: t.dark, highContrast: t.highContrast },
                    );
                  };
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
                            width: theme().geometry.lineWidth,
                            height: 12,
                            backgroundColor: theme().colors.lineSoft,
                            marginHorizontal: 3,
                            flexShrink: 0,
                          }}
                        />
                      </If>
                      <Text
                        style={{
                          ...captionStyle(),
                          color: navIconColor(),
                          fontWeight: FONT_WEIGHTS.medium,
                          fontVariant: ['tabular-nums'],
                          paddingHorizontal: 2,
                          flexShrink: 0,
                        }}
                      >
                        {navLabel()}
                      </Text>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Previous pending choice')}
                        tooltip={isTerminal() ? undefined : tr('Previous pending choice')}
                        onPress={() => {
                          const p = nav();
                          if (p) props.onNavigateChoice?.(p.prev);
                        }}
                        style={{
                          width: btnSize(),
                          height: btnSize(),
                          minHeight: btnSize(),
                          paddingHorizontal: 0,
                          paddingVertical: 0,
                          borderRadius: resolveThemeNominalRadius(theme(), 5),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="send" size={12} color={navIconColor()} />
                      </Button>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Next pending choice')}
                        tooltip={isTerminal() ? undefined : tr('Next pending choice')}
                        onPress={() => {
                          const p = nav();
                          if (p) props.onNavigateChoice?.(p.next);
                        }}
                        style={{
                          width: btnSize(),
                          height: btnSize(),
                          minHeight: btnSize(),
                          paddingHorizontal: 0,
                          paddingVertical: 0,
                          borderRadius: resolveThemeNominalRadius(theme(), 5),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="latest" size={12} color={navIconColor()} />
                      </Button>
                    </View>
                  );
                }}
              </If>
              <If when={Boolean(props.onDismiss) && !readOnly()}>
                <Button
                  emphasis="quiet"
                  accessibilityLabel={tr('Dismiss item')}
                  tooltip={isTerminal() ? undefined : tr('Dismiss item')}
                  disabled={!canDismiss()}
                  onPress={() => void onDismiss()}
                  style={{
                    width: isTerminal() ? 20 : 24,
                    height: isTerminal() ? 20 : 24,
                    minHeight: isTerminal() ? 20 : 24,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  focusStyle={resolveFocusRingStyle(theme())}
                >
                  <Icon
                    name="close"
                    color={resolveReadableToneAcross(
                      theme().colors.muted,
                      [
                        props.floating
                          ? theme().surfaces.floating.background
                          : theme().surfaces.group.background,
                        resolveOpaqueLayer(
                          theme().states.hover,
                          props.floating
                            ? theme().surfaces.floating.background
                            : theme().surfaces.group.background,
                        ),
                        resolveOpaqueLayer(
                          theme().states.press,
                          props.floating
                            ? theme().surfaces.floating.background
                            : theme().surfaces.group.background,
                        ),
                      ],
                      { dark: theme().dark, highContrast: theme().highContrast },
                    )}
                  />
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
                  const fillColor = () => {
                    const t = theme();
                    return props.floating
                      ? optionWash(selected())
                      : selected()
                        ? layeredColor(
                            t.surfaces.group.background,
                            t.colors.text,
                            'selected',
                            t.dark,
                            t.highContrast,
                          )
                        : keyboardFocused()
                          ? isTerminal()
                            ? t.colors.raised
                            : layeredColor(
                                t.colors.background,
                                t.colors.text,
                                'hover',
                                t.dark,
                                t.highContrast,
                              )
                          : t.colors.background;
                  };
                  const optionDescColor = () => {
                    const t = theme();
                    const hostBg = props.floating
                      ? t.surfaces.floating.background
                      : t.surfaces.group.background;
                    const restBg = resolveOpaqueLayer(fillColor(), hostBg);
                    const hoverBg = props.floating
                      ? selected()
                        ? resolveOpaqueLayer(withAlpha(t.colors.accent, 0.19), hostBg)
                        : layeredColor(restBg, t.colors.text, 'hover', t.dark, t.highContrast)
                      : layeredColor(restBg, t.colors.text, 'hover', t.dark, t.highContrast);
                    const pressBg = props.floating
                      ? resolveOpaqueLayer(withAlpha(t.colors.accent, 0.22), hostBg)
                      : layeredColor(restBg, t.colors.text, 'press', t.dark, t.highContrast);
                    return resolveReadableToneAcross(
                      t.colors.secondary,
                      [restBg, hoverBg, pressBg],
                      { dark: t.dark, highContrast: t.highContrast },
                    );
                  };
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
                      emphasis="default"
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
                        justifyContent: 'flex-start',
                        gap: props.floating ? 8 : 10,
                        paddingHorizontal: props.floating ? 12 : isTerminal() ? 6 : 10,
                        paddingVertical: isTerminal() ? 4 : 8,
                        borderRadius: props.floating
                          ? controlRadius
                          : resolveThemeNominalRadius(theme(), 6),
                        borderWidth: props.floating ? 0 : theme().geometry.lineWidth,
                        borderColor:
                          selected() || keyboardFocused()
                            ? theme().colors.accent
                            : theme().colors.line,
                        backgroundColor: fillColor(),
                        ...(keyboardFocused() && !isTerminal() && !props.floating
                          ? {
                              outlineStyle: 'solid' as const,
                              outlineWidth: 2,
                              outlineColor: theme().states.focusRing,
                              outlineOffset: -2,
                            }
                          : {}),
                      }}
                      fill={fillColor()}
                      {...(props.floating
                        ? {
                            hoverStyle: {
                              backgroundColor: selected()
                                ? withAlpha(theme().colors.accent, 0.19)
                                : layeredColor(
                                    theme().surfaces.inline.background,
                                    theme().colors.text,
                                    'hover',
                                    theme().dark,
                                    theme().highContrast,
                                  ),
                            },
                            activeStyle: {
                              backgroundColor: withAlpha(theme().colors.accent, 0.22),
                            },
                          }
                        : {})}
                    >
                      <View style={{ paddingTop: isTerminal() ? 0 : 2 }}>
                        <ChoiceIndicator
                          kind={isMulti() ? 'checkbox' : 'radio'}
                          checked={selected()}
                          disabled={controlsDisabled()}
                        />
                      </View>
                      <View style={{ flex: 1, flexShrink: 1, gap: 2 }}>
                        <Text style={{ ...bodyStyle(), color: theme().colors.text }}>
                          {option().label}
                        </Text>
                        <If when={Boolean(option().description?.trim())}>
                          <Text style={{ ...captionStyle(), color: optionDescColor() }}>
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
              emphasis="quiet"
              disabled={controlsDisabled()}
              onPress={async () => {
                const note = await props.editNote!(draft().note);
                if (note !== null) draft.set(setChoiceNote(draft(), note));
              }}
            >
              <Text
                style={{
                  ...bodyStyle(),
                  color: resolveReadableToneForeground(
                    theme().colors.secondary,
                    theme().surfaces.floating.background,
                    theme(),
                  ),
                }}
              >
                {draft().note || tr('Add a note')}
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
                ...inputStyle(),
                alignSelf: 'stretch',
                minHeight: isTerminal() ? 24 : 32,
                maxHeight: 120,
                paddingHorizontal: 10,
                paddingVertical: isTerminal() ? 2 : 6,
                borderRadius: resolveInputBorderRadius(theme()),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.line,
                backgroundColor: theme().colors.background,
                color: theme().colors.text,
              }}
            />
          </If>

          <If when={!readOnly()}>
            <View style={{ alignSelf: 'stretch', gap: isTerminal() ? 4 : 6 }}>
              <If when={errorKey() !== null}>
                <Text
                  style={{
                    ...captionStyle(),
                    color: resolveReadableToneForeground(
                      theme().colors.danger,
                      props.floating
                        ? theme().surfaces.floating.background
                        : theme().surfaces.group.background,
                      theme(),
                    ),
                  }}
                >
                  {tr(errorKey()!)}
                </Text>
              </If>
              <View style={{ flexDirection: 'row', gap: 8, alignSelf: 'stretch' }}>
                <Button
                  emphasis={!props.floating && canConfirm() ? 'primary' : 'default'}
                  accessibilityLabel={tr('Submit decision')}
                  disabled={!canConfirm()}
                  onPress={() => void onConfirm(undefined, singleAction())}
                  style={{
                    ...resolveControlStyle(theme(), { touch: isTouch() }),
                    flex: 1,
                    justifyContent: 'center',
                    alignItems: 'center',
                    minHeight: isTerminal() ? 24 : 34,
                    paddingHorizontal: 12,
                    paddingVertical: isTerminal() ? 4 : 8,
                    backgroundColor: confirmFill(),
                    ...(props.floating && { borderRadius: controlRadius }),
                    borderWidth: props.floating ? 0 : theme().geometry.lineWidth,
                    borderColor: canConfirm() ? theme().colors.action : theme().colors.line,
                  }}
                  fill={confirmFill()}
                  focusStyle={
                    canConfirm()
                      ? resolveActionFocusStyle(theme())
                      : resolveControlFocusStyle(theme())
                  }
                >
                  <Text
                    style={{
                      ...captionStyle(),
                      fontWeight: FONT_WEIGHTS.semibold,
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
                    emphasis="default"
                    accessibilityLabel={tr('Confirm')}
                    disabled={!canSubmitNoteOnly()}
                    onPress={() => void onConfirm(undefined, false)}
                    style={{
                      ...resolveControlStyle(theme(), { touch: isTouch() }),
                      justifyContent: 'center',
                      alignItems: 'center',
                      minHeight: isTerminal() ? 24 : 34,
                      paddingHorizontal: 12,
                      paddingVertical: isTerminal() ? 4 : 8,
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.line,
                    }}
                    fill={theme().surfaces.group.background}
                    focusStyle={resolveControlFocusStyle(theme())}
                  >
                    <Text
                      style={{
                        ...captionStyle(),
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: theme().colors.text,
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
        const settledBg = () =>
          props.floating ? theme().surfaces.floating.background : theme().surfaces.group.background;
        const settledMuted = () =>
          resolveReadableToneForeground(theme().colors.muted, settledBg(), theme());
        const settledSecondary = () =>
          resolveReadableToneForeground(theme().colors.secondary, settledBg(), theme());
        const settledAccent = () =>
          resolveReadableToneForeground(theme().colors.accentText, settledBg(), theme());
        return (
          <View
            style={{
              alignSelf: 'stretch',
              ...(!props.floating && {
                backgroundColor: theme().surfaces.group.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.line,
                borderRadius: resolveThemeNominalRadius(theme(), 8),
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
                  color={dismissed ? settledMuted() : settledAccent()}
                />
                <Text
                  style={{
                    ...captionStyle(),
                    color: dismissed ? settledMuted() : settledSecondary(),
                    fontWeight: FONT_WEIGHTS.medium,
                    flexShrink: 1,
                  }}
                >
                  {props.choices().prompt}
                </Text>
              </View>
              <Text style={{ ...captionStyle(), color: settledMuted(), flexShrink: 0 }}>
                {props.floating ? settledLabel : `#${props.choices().id} · ${settledLabel}`}
              </Text>
            </View>
            <If when={hasSelectedLabels}>
              <Text style={{ ...bodyStyle(), color: theme().colors.text }}>
                {`${tr('Selected')}: ${summary}`}
              </Text>
            </If>
            <If when={note.length > 0}>
              <Text style={{ ...captionStyle(), color: settledSecondary() }}>
                {dismissed ? note : `${tr('Note')}: ${note}`}
              </Text>
            </If>
          </View>
        );
      }}
    </If>
  );
}
