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
  Canvas,
  cleanup,
  computed,
  context,
  effect,
  keymap,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import type { InputRef, ScrollRef, ViewRef } from 'nsh';
import { Checkbox, Input, Select, Switch } from 'nsh/base';
import { ChoiceIndicator } from './ChoiceIndicator';
import { Icon } from './Icon';
import { DialogFooter, DialogHeader, hasOpenModalSurface, ModalDialog } from './ModalDialog';
import { tr } from './locale';
import { nextSettingsTabKey, rovingTabKey, type SettingsTabStatusTone } from './settingsTabsCore';
import {
  ActionButton,
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  controlFocusStyle,
  controlStyle,
  filledActiveStyle,
  filledHoverStyle,
  floatingStyle,
  focusRingColor,
  inputBorderRadius,
  inputTextStyle,
  ink,
  interactiveTransition,
  isDark,
  layered,
  lineWidth,
  menuDetailTextStyle,
  menuLabelStyle,
  menuRowStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  raisedShadow,
  controlShadow,
  sheetStyle,
  stateLayer,
  textTooltip,
  fontSizes,
  fontWeights,
  sectionHeaderTextStyle,
} from './ui';

const terminal = platform.idiom === 'terminal';
const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
/** The page's side margin; groups start here. */
export const settingsGutter = terminal ? 0 : 24;
/** Where text starts inside a group; the title, section names and notes align to it. */
export const settingsInset = terminal ? 0 : 12;
/** Maximum width of a settings card on desktop; 680 + 24px gutters = 728px column. */
export const settingsContentWidth = 680;
export const settingsColumnWidth = settingsContentWidth + 2 * 24;
/** Wide two-column layout (e.g. ThemeEditor beside preview): 24 + 680 + 32 + 440 + 24. */
export const settingsWideColumnWidth = 1200;
/** Centered reading column used by settings content, headers, callouts, and footers. */
export const settingsColumnStyle = (wide = false) =>
  terminal
    ? ({ width: '100%' } as const)
    : ({
        width: '100%',
        maxWidth: wide ? settingsWideColumnWidth : settingsColumnWidth,
        alignSelf: 'center',
        paddingHorizontal: windowSize().width < 640 ? 12 : settingsGutter,
      } as const);

type SettingsWideContext = (wide: boolean) => void;
// Plugins can bundle their own copy of this module in the shared UI VM.
const wideSlot = Symbol.for('maka.settings.wide-context');
const sharedWide = globalThis as typeof globalThis & {
  [wideSlot]?: ReturnType<typeof context<SettingsWideContext>>;
};
const wideTarget = (sharedWide[wideSlot] ??= context<SettingsWideContext>(() => {}));
export const SettingsWideProvider = wideTarget.Provider;
export function useSettingsWide() {
  return wideTarget();
}
const inset = settingsInset;
const rowBoxStyle = {
  minHeight: terminal ? 16 : 44,
  paddingHorizontal: inset,
  paddingVertical: terminal ? 0 : 8,
} as const;
const rowStyle = {
  ...rowBoxStyle,
  flexDirection: 'row',
  alignItems: 'center',
  gap: 12,
} as const;
const belowRowStyle = {
  ...rowBoxStyle,
  flexDirection: 'column',
  alignItems: 'stretch',
  justifyContent: 'center',
} as const;
const labelStyle = { fontSize: fontSizes.body, lineHeight: terminal ? 16 : 20 };
const textGap = terminal ? 0 : 2;
export const cardRaisedHoverStyle = () =>
  terminal ? { backgroundColor: C.pressed } : filledHoverStyle(C.cardRaised);
export const cardRaisedActiveStyle = () => filledActiveStyle(C.cardRaised);

function SettingsFooter(props: { render: () => JSX.Element | undefined; constrained?: boolean }) {
  const content = props.render();
  return (
    <View
      style={{
        borderTopWidth: 1,
        borderTopColor: C.lineSoft,
      }}
    >
      <View
        style={{
          ...(props.constrained !== false
            ? settingsColumnStyle()
            : { paddingHorizontal: settingsGutter }),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          flexWrap: 'wrap',
          gap: 8,
          paddingVertical: terminal ? 0 : 12,
        }}
      >
        {content}
      </View>
    </View>
  );
}

/**
 * A settings page below the panel's title row: its sections scroll, its footer
 * (Save, Cancel) stays in view.
 */
export function SettingsBody(props: {
  children: JSX.Element;
  footer?: JSX.Element;
  footerShown?: boolean;
  /** Disable centering when an outer layout owns the page's column width (e.g. two-column editor). */
  constrained?: boolean;
  ref?: (node: ScrollRef) => void;
  onScroll?: () => void;
  accessibilityLabel?: string;
}) {
  const hasFooter = 'footer' in props;
  const constrain = () => props.constrained !== false;
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Scroll
        ref={props.ref}
        onScroll={props.onScroll}
        accessibilityLabel={props.accessibilityLabel}
        style={{ flex: 1, minHeight: 0 }}
      >
        <View
          style={{
            ...(constrain() ? settingsColumnStyle() : { paddingHorizontal: settingsGutter }),
            paddingTop: terminal ? 0 : 12,
            paddingBottom: terminal ? 0 : 40,
            gap: terminal ? 16 : 24,
          }}
        >
          {props.children}
        </View>
      </Scroll>
      <If when={'footerShown' in props ? props.footerShown : hasFooter}>
        <SettingsFooter render={() => props.footer} constrained={constrain()} />
      </If>
    </View>
  );
}

export type { SettingsTabStatusTone } from './settingsTabsCore';

export type SettingsTabItem<K extends string = string> = {
  key: K;
  label: string;
  accessibilityLabel?: string | undefined;
  statusTone?: SettingsTabStatusTone | undefined;
  count?: number | undefined;
  disabled?: boolean | undefined;
};

export type SettingsTabsProps<K extends string = string> = {
  items: readonly SettingsTabItem<K>[];
  value: K | null;
  onChange(key: K): void;
  disabled?: boolean | undefined;
  constrained?: boolean | undefined;
  wide?: boolean | undefined;
  accessibilityLabel?: string | undefined;
};

/** Single-row scrollable page-level tab bar with underline indicator and keyboard navigation. */
export function SettingsTabs<K extends string = string>(props: SettingsTabsProps<K>) {
  const constrain = () => props.constrained !== false;
  const tabBarFocused = signal(false);
  const tabNodes = new Map<string, ViewRef>();
  const focusableKey = computed(() =>
    props.disabled ? null : rovingTabKey(props.items, props.value),
  );
  let alive = true;
  let pendingFocusKey: string | null = null;
  let sawModal = false;
  cleanup(() => {
    alive = false;
    pendingFocusKey = null;
    sawModal = false;
  });

  const revealTab = (key: string) => {
    tabNodes.get(key)?.reveal({
      horizontal: 'nearest',
      vertical: 'nearest',
      animated: !reduceMotion(),
    });
  };

  const scheduleFocus = (key: string) => {
    // NSH ignores focus() while focusable is false; wait for reactive focusable prop flush.
    queueMicrotask(() => {
      if (!alive || untracked(() => props.disabled) || untracked(() => props.value) !== key) {
        return;
      }
      tabNodes.get(key)?.focus();
      revealTab(key);
    });
  };

  const activateTab = (targetKey: K) => {
    if (props.disabled) return;
    const target = props.items.find((item) => item.key === targetKey);
    if (!target || target.disabled) return;
    pendingFocusKey = targetKey;
    sawModal = false;
    props.onChange(targetKey);
    if (untracked(() => props.value) === targetKey) {
      pendingFocusKey = null;
      sawModal = false;
      tabNodes.get(targetKey)?.focus();
      revealTab(targetKey);
      scheduleFocus(targetKey);
      return;
    }
    if (untracked(hasOpenModalSurface)) {
      sawModal = true;
      return;
    }
    queueMicrotask(() => {
      if (
        !alive ||
        pendingFocusKey !== targetKey ||
        untracked(() => props.value) === targetKey ||
        untracked(hasOpenModalSurface)
      ) {
        return;
      }
      pendingFocusKey = null;
      sawModal = false;
    });
  };

  effect(() => {
    const current = props.value;
    const disabled = Boolean(props.disabled);
    const modalOpen = hasOpenModalSurface();
    if (current !== null) revealTab(current);
    if (disabled) {
      pendingFocusKey = null;
      sawModal = false;
      return;
    }
    if (pendingFocusKey === null) return;
    if (current === pendingFocusKey) {
      pendingFocusKey = null;
      sawModal = false;
      scheduleFocus(current);
    } else if (modalOpen) {
      sawModal = true;
    } else if (sawModal) {
      pendingFocusKey = null;
      sawModal = false;
    }
  });

  effect(() => {
    if (!tabBarFocused() || props.disabled || hasOpenModalSurface() || props.items.length <= 1) {
      return;
    }
    const opts = { when: 'notEditing' } as const;
    for (const [stroke, key] of [
      ['left', 'ArrowLeft'],
      ['right', 'ArrowRight'],
      ['home', 'Home'],
      ['end', 'End'],
    ] as const) {
      cleanup(
        keymap.bind(
          stroke,
          () => {
            const next = nextSettingsTabKey(props.items, props.value, key);
            if (next !== null) activateTab(next as K);
          },
          opts,
        ),
      );
    }
  });

  const indicatorHeight = () => (terminal ? 0 : Math.max(2, lineWidth()));
  const baselineHeight = () => (terminal ? 1 : lineWidth());
  const toneColor = (tone: SettingsTabStatusTone | undefined) => {
    switch (tone) {
      case 'success':
        return C.success;
      case 'warning':
        return C.warning;
      case 'danger':
        return C.danger;
      default:
        return undefined;
    }
  };

  return (
    <View
      style={{
        ...(constrain()
          ? settingsColumnStyle(Boolean(props.wide))
          : { paddingHorizontal: settingsGutter }),
        ...(terminal ? { paddingBottom: 8 } : {}),
      }}
    >
      <View
        role="tablist"
        accessibilityLabel={props.accessibilityLabel}
        ref={() => {
          // NSH does not dispatch onFocusOut when a focused subtree unmounts.
          cleanup(() => tabBarFocused.set(false));
        }}
        onFocusIn={() => tabBarFocused.set(true)}
        onFocusOut={() => {
          tabBarFocused.set(false);
          if (!untracked(hasOpenModalSurface)) {
            pendingFocusKey = null;
            sawModal = false;
          }
        }}
        style={{ position: 'relative' }}
      >
        <View
          style={[
            {
              position: 'absolute',
              left: 0,
              right: 0,
              bottom: 0,
              height: baselineHeight(),
              backgroundColor: C.lineSoft,
            },
            { pointerEvents: 'none' },
          ]}
        />
        <Scroll
          horizontal
          scrollbar={false}
          focusable={false}
          style={{ flexShrink: 0 }}
          contentStyle={{
            flexDirection: 'row',
            alignItems: 'stretch',
            gap: terminal ? 8 : 4,
            paddingHorizontal: terminal ? 0 : Math.max(0, inset - 10),
          }}
        >
          <Each of={props.items} key={(item) => item.key}>
            {(item) => {
              const active = () => props.value === item().key;
              const itemDisabled = () => Boolean(props.disabled || item().disabled);
              return (
                <View onFocusIn={() => revealTab(item().key)}>
                  <Button
                    role="tab"
                    ref={(node) => {
                      const key = item().key;
                      tabNodes.set(key, node);
                      if (untracked(() => props.value) === key) revealTab(key);
                      cleanup(() => {
                        if (tabNodes.get(key) === node) tabNodes.delete(key);
                      });
                    }}
                    surface="quiet"
                    focusable={focusableKey() === item().key}
                    accessibilityLabel={item().accessibilityLabel ?? item().label}
                    disabled={itemDisabled()}
                    selected={active()}
                    onPress={() => activateTab(item().key)}
                    style={{
                      position: 'relative',
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'center',
                      minHeight: terminal ? 16 : touch ? 40 : 36,
                      paddingHorizontal: terminal ? 4 : 10,
                      paddingTop: terminal ? 0 : 6,
                      paddingBottom: terminal ? 0 : 8,
                      borderRadius: terminal ? 0 : radius(6),
                      backgroundColor: terminal && active() ? C.cardRaised : 'transparent',
                      ...interactiveTransition(),
                    }}
                    focusVisibleStyle={
                      terminal && active() ? { backgroundColor: C.pressed } : quietFocusStyle()
                    }
                    disabledStyle={controlDisabledStyle}
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <If when={item().statusTone !== undefined}>
                        <View
                          style={{
                            width: terminal ? 4 : 6,
                            height: terminal ? 4 : 6,
                            borderRadius: 999,
                            backgroundColor: toneColor(item().statusTone),
                            flexShrink: 0,
                          }}
                        />
                      </If>
                      <Text
                        style={[
                          {
                            fontSize: fontSizes.secondary,
                            lineHeight: terminal ? 16 : 20,
                            fontWeight: fontWeights.medium,
                            color: active() ? C.text : C.muted,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {item().label}
                      </Text>
                      <If when={item().count !== undefined}>
                        <Text
                          style={[
                            {
                              fontSize: fontSizes.caption,
                              lineHeight: terminal ? 16 : 16,
                              fontWeight: fontWeights.medium,
                              color: active() ? C.secondary : C.muted,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {String(item().count)}
                        </Text>
                      </If>
                    </View>
                    <If when={!terminal && active()}>
                      <View
                        style={[
                          {
                            position: 'absolute',
                            left: 10,
                            right: 10,
                            bottom: 0,
                            height: indicatorHeight(),
                            borderRadius: radius(1),
                            backgroundColor: C.text,
                          },
                          { pointerEvents: 'none' },
                        ]}
                      />
                    </If>
                  </Button>
                </View>
              );
            }}
          </Each>
        </Scroll>
      </View>
    </View>
  );
}

/** Text under the title that explains the whole page. */
export function SettingsLede(props: { children: string }) {
  return (
    <Text
      style={{
        ...captionTextStyle,
        lineHeight: terminal ? 16 : 20,
        color: C.muted,
        paddingHorizontal: inset,
      }}
    >
      {props.children}
    </Text>
  );
}

/** A group of rows on `card`, optionally named, with an optional note below. */
export function SettingsSection(props: {
  title?: string;
  titleTag?: string;
  subtitle?: string;
  description?: JSX.Element;
  trailing?: JSX.Element;
  note?: string;
  /** The note reports something that went wrong, not how the section works. */
  noteWarns?: boolean;
  children: JSX.Element;
}) {
  return (
    <View style={{ gap: terminal ? 0 : 8 }}>
      <If when={props.title || props.titleTag || props.subtitle || props.trailing}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: 8,
            minHeight: terminal ? 16 : 28,
            paddingLeft: inset,
          }}
        >
          <View
            style={{
              flex: 1,
              minWidth: props.subtitle ? 120 : 0,
              gap: terminal ? 0 : 2,
            }}
          >
            <If when={props.title || props.titleTag}>
              <View style={{ minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text
                  style={{
                    ...sectionHeaderTextStyle(),
                    lineHeight: terminal ? 16 : 20,
                  }}
                >
                  {props.title ?? ''}
                </Text>
                <If when={props.titleTag}>
                  <View
                    style={{
                      backgroundColor: C.raised,
                      borderRadius: radius(4),
                      paddingHorizontal: 6,
                      flexShrink: 1,
                    }}
                  >
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.secondary },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {props.titleTag}
                    </Text>
                  </View>
                </If>
              </View>
            </If>
            <If when={props.subtitle}>
              <Text
                style={{
                  ...captionTextStyle,
                  lineHeight: terminal ? 16 : 18,
                  color: C.muted,
                }}
              >
                {props.subtitle}
              </Text>
            </If>
          </View>
          <If when={props.trailing}>
            <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}>
              {props.trailing}
            </View>
          </If>
        </View>
      </If>
      {props.description}
      <View
        style={{
          ...(terminal ? { borderRadius: 0, ...raisedShadow() } : sheetStyle(12)),
          overflow: 'hidden',
        }}
      >
        {/* Every row draws its top hairline at -1 so the first row's line falls outside the clip
            without shifting the first row's vertical padding upward. */}
        <View>{props.children}</View>
      </View>
      <If when={props.note}>
        <Text
          style={{
            ...captionTextStyle,
            color: props.noteWarns ? C.warning : C.muted,
            paddingHorizontal: inset,
          }}
        >
          {props.note}
        </Text>
      </If>
    </View>
  );
}

export function RowLine() {
  return (
    <If when={!terminal}>
      <View
        style={[
          {
            position: 'absolute',
            top: -1,
            left: inset,
            right: 0,
            height: 1,
            backgroundColor: C.lineSoft,
          },
          { pointerEvents: 'none' },
        ]}
      />
    </If>
  );
}

export type SettingsRowProps = {
  label: string;
  description?: string;
  strongLabel?: boolean;
  /** Compact subtext stacked under description beside `trailing`. */
  detail?: JSX.Element;
  /** Full-width content placed under the top header row, aligned with `label`. Layout checks prop-key presence (`'below' in props`), so gate dynamic visibility with `<If>` inside rather than passing `undefined`. */
  below?: JSX.Element;
  /** Something that needs action, in `warning`. */
  status?: string;
  /** Leading icon or glyph. When `below` is used, layout checks prop-key presence (`'leading' in props`), so omit the prop rather than passing `undefined`. */
  leading?: JSX.Element;
  trailing?: JSX.Element;
  tone?: 'muted' | 'danger';
  /** A page below: draws the chevron. */
  opens?: boolean;
  /** Draws the hairline above the row (default true). Pass false when an outer split row owns the line. */
  line?: boolean;
  onPress?: () => void;
  accessibilityLabel?: string;
  disabled?: boolean;
  selected?: boolean;
};

function renderSettingsRow(
  props: Omit<SettingsRowProps, 'onPress' | 'trailing'>,
  trailing: () => JSX.Element | undefined,
  onPress?: () => SettingsRowProps['onPress'],
) {
  const clickable = Boolean(onPress?.());
  const hasBelow = 'below' in props;
  const hasLeading = 'leading' in props;
  const passThrough = clickable ? ({ pointerEvents: 'none' } as const) : undefined;
  const labelBlock = () => (
    <View style={[{ flex: 1, minWidth: 0, gap: textGap }, passThrough]}>
      <Text
        style={[
          {
            ...labelStyle,
            fontWeight: props.strongLabel ? fontWeights.medium : undefined,
            color: props.tone === 'danger' ? C.danger : props.tone === 'muted' ? C.muted : C.text,
          },
          { numberOfLines: 1, textOverflow: 'ellipsis' },
        ]}
      >
        {props.label}
      </Text>
      <If when={props.description}>
        <Text style={{ ...captionTextStyle, color: C.muted }}>{props.description}</Text>
      </If>
      {props.detail}
    </View>
  );
  const trailingBlock = () => (
    <>
      <If when={props.status}>
        <Text style={[{ ...captionTextStyle, color: C.warning }, passThrough]}>{props.status}</Text>
      </If>
      {trailing()}
      <If when={props.opens}>
        <Icon name="right" color={C.muted} />
      </If>
    </>
  );
  const header = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12, minWidth: 0 }}>
      {labelBlock()}
      {trailingBlock()}
    </View>
  );
  const belowBlock = () => (
    // box-none keeps child tooltips interactive inside clickable rows while clicks bubble to Button.
    <View
      style={[{ minWidth: 0 }, clickable ? ({ pointerEvents: 'box-none' } as const) : undefined]}
    >
      {props.below}
    </View>
  );
  const content = !hasBelow ? (
    <>
      {props.leading}
      {labelBlock()}
      {trailingBlock()}
    </>
  ) : !hasLeading ? (
    <>
      {header()}
      {belowBlock()}
    </>
  ) : (
    <View
      style={{
        display: 'grid',
        gridTemplateColumns: 'max-content minmax(0, 1fr)',
        columnGap: 12,
        rowGap: 0,
      }}
    >
      <View style={[{ alignSelf: 'center' }, passThrough]}>{props.leading}</View>
      {header()}
      {/* Explicit cell keeps column 2 alignment in terminal grids (sequential auto-placement). */}
      <View accessibilityElementsHidden style={{ pointerEvents: 'none' }} />
      {belowBlock()}
    </View>
  );
  return clickable ? (
    <Button
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      disabled={props.disabled}
      selected={props.selected}
      onPress={
        typeof onPress?.() === 'function'
          ? () => {
              clearDraftFocus();
              onPress?.()?.();
            }
          : onPress?.()
      }
      style={{
        ...(hasBelow ? belowRowStyle : { ...rowStyle, justifyContent: 'flex-start' }),
        ...interactiveTransition(),
      }}
      focusVisibleStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <If when={props.line !== false}>
        <RowLine />
      </If>
      {content}
    </Button>
  ) : (
    <View style={hasBelow ? belowRowStyle : rowStyle}>
      <If when={props.line !== false}>
        <RowLine />
      </If>
      {content}
    </View>
  );
}

export function SettingsRow(props: SettingsRowProps) {
  return renderSettingsRow(
    props,
    () => props.trailing,
    () => props.onPress,
  );
}

/** A standalone on/off switch control; only the switch itself is interactive. */
export function SettingsSwitchControl(props: {
  accessibilityLabel: string;
  checked: boolean;
  disabled?: boolean;
  onChange(): void;
}) {
  return (
    <Switch
      accessibilityLabel={props.accessibilityLabel}
      checked={props.checked}
      disabled={props.disabled}
      onChange={
        typeof props.onChange === 'function'
          ? () => {
              clearDraftFocus();
              props.onChange();
            }
          : props.onChange
      }
      hitSlop={terminal ? undefined : 6}
      style={{
        flexShrink: 0,
        borderRadius: terminal ? 0 : radius(PILL),
        alignItems: 'center',
        justifyContent: 'center',
        cursor: props.disabled || terminal ? undefined : 'pointer',
      }}
      trackClass="w-[32px] h-[16px] p-[3px] flex-row items-center checked:justify-end"
      trackStyle={{
        borderRadius: radius(PILL),
        backgroundColor: props.checked && !props.disabled ? C.accent : C.pressed,
        ...interactiveTransition(),
      }}
      thumbClass="size-[10px]"
      thumbStyle={{
        // Inside the track's 3pt padding, so the two corners stay concentric.
        borderRadius: Math.max(0, radius(PILL) - 3),
        backgroundColor:
          props.checked && !props.disabled ? C.onAccent : isDark() ? C.secondary : C.background,
      }}
      hoverStyle={terminal || props.disabled ? undefined : { opacity: 0.85 }}
      activeStyle={terminal || props.disabled ? undefined : { opacity: 0.72 }}
      focusVisibleStyle={
        terminal
          ? { backgroundColor: C.raised }
          : {
              outlineStyle: 'solid' as const,
              outlineWidth: 2,
              outlineColor: focusRingColor(),
              outlineOffset: 2,
            }
      }
      disabledStyle={controlDisabledStyle}
    />
  );
}

/** An immediate on/off setting: the label and detail stay static while the switch toggles it. */
export function SettingsSwitch(props: {
  label: string;
  description?: string;
  detail?: JSX.Element;
  below?: JSX.Element;
  leading?: JSX.Element;
  tone?: 'muted';
  checked: boolean;
  disabled?: boolean;
  onPress(): void;
  trailing?: JSX.Element;
  status?: string;
  /** Overrides the switch's accessible name when the row label alone is not specific enough. */
  accessibilityLabel?: string;
}) {
  return renderSettingsRow(props, () => (
    <>
      {props.trailing}
      <SettingsSwitchControl
        accessibilityLabel={props.accessibilityLabel ?? props.label}
        checked={props.checked}
        disabled={props.disabled}
        onChange={props.onPress}
      />
    </>
  ));
}

export type SettingsChoice = {
  value: string;
  title: string;
  disabled?: boolean;
  group?: string;
  detail?: string;
};

/** One of several values, chosen from a menu at the row's end. */
export function SettingsSelect(props: {
  label: string;
  description?: string;
  value: string | null;
  choices: SettingsChoice[];
  disabled?: boolean;
  placeholder?: string;
  /** Drawn before the current value, such as a palette swatch. */
  preview?: JSX.Element;
  /** Drawn before each choice in the menu. */
  choicePreview?(value: string): JSX.Element;
  trailing?: JSX.Element;
  flush?: boolean;
  onOpen?(): void;
  change(value: string): void;
}) {
  const current = () => props.choices.find((choice) => choice.value === props.value);
  return (
    <View
      style={
        props.flush
          ? { ...rowStyle, paddingHorizontal: 0, paddingVertical: 0, minHeight: terminal ? 16 : 32 }
          : rowStyle
      }
    >
      <If when={!props.flush}>
        <RowLine />
      </If>
      <View style={[{ flex: 1, minWidth: 0, gap: textGap }, { pointerEvents: 'none' }]}>
        <Text style={{ ...labelStyle, color: C.text }}>{props.label}</Text>
        <If when={props.description}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{props.description}</Text>
        </If>
      </View>
      <Select
        items={props.choices}
        onOpenChange={({ open }) => {
          if (open) {
            clearDraftFocus();
            props.onOpen?.();
          }
        }}
        value={props.value}
        onChange={({ value }) => {
          clearDraftFocus();
          if (value !== null && value !== props.value) props.change(value);
        }}
        accessibilityLabel={props.label}
        disabled={props.disabled}
        offset={4}
        margin={8}
        align="end"
        popupStyle={{
          ...floatingStyle(),
          minWidth: 200,
          maxHeight: Math.min(360, Math.max(0, windowSize().height - 16)),
        }}
        renderGroup={(group) => (
          <Text style={[menuLabelStyle(), { numberOfLines: 1, textOverflow: 'ellipsis' }]}>
            {group.title}
          </Text>
        )}
        style={{ flexShrink: 1, minWidth: 0, maxWidth: '60%' }}
        trigger={
          <View
            style={{
              ...interactiveTransition(),
              minHeight: terminal ? 16 : 28,
              paddingLeft: terminal ? 0 : 10,
              paddingRight: terminal ? 0 : 6,
              borderRadius: terminal ? radius(8) : radius(PILL),
              backgroundColor: terminal ? undefined : C.cardRaised,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              minWidth: 0,
            }}
            hoverStyle={cardRaisedHoverStyle()}
            activeStyle={cardRaisedActiveStyle()}
            focusVisibleStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
          >
            {props.preview}
            <Text
              style={[
                { ...captionTextStyle, lineHeight: terminal ? 16 : 20, color: C.text, minWidth: 0 },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {current()?.title ?? props.placeholder ?? ''}
            </Text>
            <If when={current()?.detail}>
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    lineHeight: 20,
                    color: C.muted,
                    flexShrink: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {`· ${current()?.detail}`}
              </Text>
            </If>
            <Icon name="down" color={C.muted} size={14} />
          </View>
        }
        itemClass={`rounded-lg focus:bg-[${stateLayer('hover')}]`}
        renderItem={(item) => (
          <View style={menuRowStyle()}>
            {props.choicePreview?.(item.value)}
            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
              <Text style={{ ...captionTextStyle, color: item.disabled ? C.muted : C.text }}>
                {item.title}
              </Text>
              <If when={(item as SettingsChoice).detail}>
                <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                  {(item as SettingsChoice).detail}
                </Text>
              </If>
            </View>
            <View style={{ width: 16 }}>
              <If when={item.value === props.value}>
                <Icon name="check" color={C.accentText} />
              </If>
            </View>
          </View>
        )}
      />
      {props.trailing}
    </View>
  );
}

const fieldStyle = (disabled?: boolean, error?: boolean) => ({
  ...inputTextStyle,
  ...(touch ? { fontSize: 16, lineHeight: 22 } : {}),
  color: disabled ? C.muted : C.text,
  placeholderColor: C.muted,
  backgroundColor: C.panel,
  borderWidth: lineWidth(),
  borderColor: error ? C.danger : C.line,
  borderRadius: inputBorderRadius(),
  paddingHorizontal: terminal ? 0 : 10,
  paddingVertical: terminal ? 0 : 4,
  ...controlShadow(),
});

/** Two or three short choices shown side by side; each is a button named by its title. */
export function SettingsSegmented(props: {
  label: string;
  description?: string;
  value: string | null;
  choices: SettingsChoice[];
  disabled?: boolean;
  change(value: string): void;
}) {
  return (
    <SettingsRow
      label={props.label}
      description={props.description}
      trailing={
        <View
          style={{
            flexDirection: 'row',
            gap: terminal ? 4 : 2,
            flexShrink: 1,
            // A well the selected choice sits in, a white key lifted from it.
            ...(terminal
              ? {}
              : { padding: 2, borderRadius: radius(PILL), backgroundColor: ink(0.055) }),
          }}
        >
          <Each of={props.choices} key={(choice) => choice.value}>
            {(choice) => (
              <SettingsButton
                label={choice().title}
                selected={choice().value === props.value}
                tone={choice().value === props.value ? undefined : 'quiet'}
                disabled={props.disabled || choice().disabled}
                onPress={() => props.change(choice().value)}
              />
            )}
          </Each>
        </View>
      }
    />
  );
}

/** Several fields that belong together in one row, such as a name and its value. */
export function SettingsFields(props: { children: JSX.Element }) {
  return (
    <View style={rowStyle}>
      <RowLine />
      {props.children}
    </View>
  );
}

type DraftField = {
  node: InputRef;
  editable(): boolean;
  selection?: { start: number; end: number };
};
type DraftFocusScope = { field?: DraftField };
// Plugins can bundle their own copy of this module in the shared UI VM.
const draftFocusSlot = Symbol.for('maka.settings.draft-focus-context');
const sharedDraftFocus = globalThis as typeof globalThis & {
  [draftFocusSlot]?: ReturnType<typeof context<DraftFocusScope | null>>;
};
const draftFocusTarget = (sharedDraftFocus[draftFocusSlot] ??= context<DraftFocusScope | null>(
  null,
));
export const SettingsDraftFocusProvider = draftFocusTarget.Provider;

function clearDraftFocus() {
  const scope = draftFocusTarget();
  if (scope) scope.field = undefined;
}

/** A sidebar click can blur the editor before the native dialog records its previous focus. */
export function draftFieldFocus(editable: () => boolean, onFocus?: () => void) {
  const scope = draftFocusTarget();
  if (!scope) return { onFocus };
  let field: DraftField | undefined;
  cleanup(() => {
    if (scope.field === field) scope.field = undefined;
  });
  return {
    ref: (node: InputRef) => {
      field = { node, editable };
    },
    onFocus() {
      scope.field = field;
      onFocus?.();
    },
    onSelectionChange({ start, end }: { start: number; end: number }) {
      if (field) field.selection = { start, end };
    },
  };
}

/** A field inside `SettingsFields`, named only for assistive technology and its placeholder. */
export function SettingsInlineInput(props: {
  ref?: (node: InputRef) => void;
  label: string;
  value: string;
  change(value: string): void;
  placeholder?: string;
  masked?: boolean;
  disabled?: boolean;
  grow?: number;
  onFocus?: () => void;
  onBlur?: () => void;
}) {
  const focus = draftFieldFocus(() => !props.disabled, props.onFocus);
  return (
    <Input
      {...focus}
      onBlur={props.onBlur}
      ref={(node) => {
        focus.ref?.(node);
        props.ref?.(node);
      }}
      accessibilityLabel={props.label}
      value={props.value}
      placeholder={props.placeholder ?? props.label}
      onChange={({ value }) => props.change(value)}
      masked={props.masked}
      readonly={props.disabled}
      autoCapitalize="none"
      autoCorrect={false}
      style={{
        ...fieldStyle(props.disabled),
        flex: props.grow ?? 1,
        minWidth: 0,
        height: terminal ? 16 : 28,
      }}
      focusStyle={{ borderColor: C.accent }}
    />
  );
}

/** Filters the groups below it; shown only once a list is too long to scan. */
export function SettingsSearch(props: {
  label: string;
  value: string;
  change(value: string): void;
  autoFocus?: boolean;
  composing?(value: boolean): void;
  ref?: (node: InputRef) => void;
  onSubmit?(): void;
  onFocus?: () => void;
  onBlur?: () => void;
  contained?: boolean;
}) {
  if (terminal) {
    return (
      <Input
        onFocus={props.onFocus}
        onBlur={props.onBlur}
        ref={props.ref}
        accessibilityLabel={props.label}
        autoFocus={props.autoFocus}
        placeholder={`${props.label}…`}
        value={props.value}
        onChange={({ value }) => props.change(value)}
        onCompositionChange={({ composing }) => props.composing?.(composing)}
        onSubmit={props.onSubmit}
        submitBehavior="submit"
        autoCapitalize="none"
        autoCorrect={false}
        style={{
          ...fieldStyle(),
          backgroundColor: props.contained ? C.panel : C.background,
          height: 16,
          paddingHorizontal: inset,
          ...(props.contained ? { flex: 1, minWidth: 160 } : {}),
        }}
        focusStyle={{ borderColor: C.accent }}
      />
    );
  }
  const focused = signal(false);
  let input: InputRef | undefined;
  return (
    <View
      onPress={() => input?.focus()}
      focusable={false}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        height: touch ? 36 : props.contained ? 28 : 32,
        paddingHorizontal: 10,
        backgroundColor: focused() ? C.background : props.contained ? C.panel : C.surface,
        borderWidth: lineWidth(),
        borderColor: focused() ? ink(isDark() ? 0.32 : 0.24) : C.line,
        borderRadius: inputBorderRadius(),
        ...controlShadow(),
        ...interactiveTransition(),
        ...(props.contained ? { flex: 1, minWidth: 160 } : {}),
      }}
    >
      <Icon name="search" size={14} color={focused() ? C.text : C.muted} />
      <Input
        ref={(node) => {
          input = node;
          props.ref?.(node);
        }}
        accessibilityLabel={props.label}
        autoFocus={!touch && props.autoFocus}
        placeholder={`${props.label}…`}
        value={props.value}
        onChange={({ value }) => props.change(value)}
        onCompositionChange={({ composing }) => props.composing?.(composing)}
        onFocus={() => {
          focused.set(true);
          props.onFocus?.();
        }}
        onBlur={() => {
          focused.set(false);
          props.onBlur?.();
        }}
        onSubmit={props.onSubmit}
        submitBehavior="submit"
        autoCapitalize="none"
        autoCorrect={false}
        style={{
          ...inputTextStyle,
          ...(touch ? { fontSize: 16, lineHeight: 22 } : {}),
          flex: 1,
          minWidth: 0,
          height: '100%',
          color: C.text,
          placeholderColor: C.muted,
          backgroundColor: 'transparent',
          borderWidth: 0,
          paddingHorizontal: 0,
          paddingVertical: 0,
        }}
      />
    </View>
  );
}

/** A typed value in a row: label on the left, the field filling the right. */
export function SettingsInput(props: {
  label: string;
  description?: string;
  stacked?: boolean;
  inputMaxWidth?: number;
  value: string;
  change(value: string): void;
  /** The value typed is done: Return, or the focus left the field. */
  commit?(): void;
  /** Return pressed in the field (does not run on blur). */
  onSubmit?(): void;
  placeholder?: string;
  masked?: boolean;
  readonly?: boolean;
  disabled?: boolean;
  autoFocus?: boolean;
  error?: string;
  note?: string;
  action?: {
    label: string;
    accessibilityLabel?: string;
    disabled?: boolean;
    onPress(): void;
  };
}) {
  const revealed = signal(false);
  const focused = signal(false);
  const focus = draftFieldFocus(
    () => !props.readonly && !props.disabled,
    () => {
      if (props.masked) focused.set(true);
    },
  );
  let input: InputRef | undefined;
  effect(() => {
    const masked = Boolean(props.masked);
    if (!masked) focused.set(false);
    if (!masked || props.disabled || (!props.value && !focused())) revealed.set(false);
  });
  const isMasked = () => Boolean(props.masked) && !revealed();
  const toggleLabel = () =>
    revealed()
      ? tr('Hide {label}', { label: props.label })
      : tr('Reveal {label}', { label: props.label });
  const submit = () => {
    if (props.disabled || props.readonly) return;
    props.commit?.();
    props.onSubmit?.();
  };
  return (
    <View
      style={{
        ...rowStyle,
        flexDirection: props.stacked ? 'column' : 'row',
        alignItems: props.stacked
          ? 'stretch'
          : props.error || props.note || props.action
            ? 'flex-start'
            : 'center',
      }}
    >
      <RowLine />
      <View
        style={[
          { width: props.stacked ? '100%' : '36%', minWidth: 0, gap: textGap },
          { pointerEvents: 'none' },
        ]}
      >
        <Text style={{ ...labelStyle, color: C.text }}>{props.label}</Text>
        <If when={props.description}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{props.description}</Text>
        </If>
      </View>
      <View
        style={{
          flex: props.stacked ? undefined : 1,
          minWidth: 0,
          maxWidth: props.inputMaxWidth,
          gap: 4,
        }}
      >
        <If
          when={props.masked}
          else={
            <Input
              {...focus}
              ref={(node) => {
                focus.ref?.(node);
                input = node;
              }}
              accessibilityLabel={props.label}
              autoFocus={!touch && props.autoFocus}
              value={props.value}
              placeholder={props.placeholder}
              onChange={({ value }) => props.change(value)}
              onSubmit={props.onSubmit || props.commit ? submit : undefined}
              onBlur={props.commit && (() => props.commit?.())}
              readonly={props.readonly || props.disabled}
              autoCapitalize="none"
              autoCorrect={false}
              style={{
                ...fieldStyle(props.disabled, !!props.error),
                ...(touch ? { fontSize: 16, lineHeight: 22 } : {}),
                height: terminal ? 16 : touch ? 36 : 28,
              }}
              focusStyle={{ borderColor: C.accent }}
            />
          }
        >
          <View
            style={
              terminal
                ? { flexDirection: 'row', alignItems: 'center', gap: 8 }
                : {
                    flexDirection: 'row',
                    alignItems: 'center',
                    height: touch ? 36 : 28,
                    paddingRight: 2,
                    backgroundColor: C.panel,
                    borderWidth: lineWidth(),
                    borderColor: props.error ? C.danger : focused() ? C.accent : C.line,
                    borderRadius: inputBorderRadius(),
                    ...controlShadow(),
                  }
            }
          >
            <Input
              {...focus}
              ref={(node) => {
                focus.ref?.(node);
                input = node;
              }}
              accessibilityLabel={props.label}
              autoFocus={!touch && props.autoFocus}
              value={props.value}
              placeholder={props.placeholder}
              onChange={({ value }) => props.change(value)}
              onSubmit={props.onSubmit || props.commit ? submit : undefined}
              onBlur={() => {
                focused.set(false);
                props.commit?.();
              }}
              masked={isMasked()}
              readonly={props.readonly || props.disabled}
              autoCapitalize="none"
              autoCorrect={false}
              style={
                terminal
                  ? {
                      ...fieldStyle(props.disabled, !!props.error),
                      flex: 1,
                      minWidth: 0,
                      height: 16,
                    }
                  : {
                      ...inputTextStyle,
                      ...(touch ? { fontSize: 16, lineHeight: 22 } : {}),
                      color: props.disabled ? C.muted : C.text,
                      placeholderColor: C.muted,
                      flex: 1,
                      minWidth: 0,
                      alignSelf: 'stretch',
                      paddingLeft: 10,
                      paddingRight: 4,
                      paddingVertical: 0,
                    }
              }
              focusStyle={terminal ? { borderColor: C.accent } : undefined}
            />
            <Button
              accessibilityLabel={toggleLabel()}
              tooltip={textTooltip(toggleLabel)}
              selected={revealed()}
              disabled={props.disabled}
              onPress={() => revealed.set(!revealed())}
              style={
                terminal
                  ? {
                      height: 16,
                      paddingHorizontal: 4,
                      alignItems: 'center',
                      justifyContent: 'center',
                      flexShrink: 0,
                    }
                  : {
                      width: 24,
                      height: 22,
                      borderRadius: radius(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                      flexShrink: 0,
                    }
              }
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <Icon
                name={revealed() ? 'eyeOff' : 'eye'}
                color={revealed() ? C.text : C.muted}
                size={14}
              />
            </Button>
          </View>
        </If>
        <If when={props.error}>
          <Text style={{ ...captionTextStyle, color: C.danger }}>{props.error}</Text>
        </If>
        <If when={!props.error && props.note}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{props.note}</Text>
        </If>
        <If when={!props.error && props.action}>
          <View style={{ flexDirection: 'row', alignItems: 'center' }}>
            <SettingsButton
              label={props.action!.label}
              accessibilityLabel={props.action!.accessibilityLabel}
              disabled={props.action!.disabled}
              onPress={() => {
                props.action!.onPress();
                input?.focus();
              }}
            />
          </View>
        </If>
      </View>
    </View>
  );
}

/**
 * Multi-line text sized in whole lines. While it is not being edited and holds
 * more than it shows, its last line fades into the background.
 */
export function SettingsTextArea(props: {
  label: string;
  value: string;
  change(value: string): void;
  lines?: number;
  placeholder?: string;
  readonly?: boolean;
  disabled?: boolean;
  autoFocus?: boolean;
  monospace?: boolean;
  error?: string;
}) {
  const lineHeight = terminal ? 16 : touch ? 22 : 20;
  const padding = terminal ? 0 : 8;
  const visible = () => (props.lines ?? 8) * lineHeight;
  const focused = signal(false);
  const focus = draftFieldFocus(
    () => !props.readonly && !props.disabled,
    () => focused.set(true),
  );
  const measured = signal(0);
  const text = () => ({
    ...inputTextStyle,
    ...(touch ? { fontSize: 16 } : {}),
    lineHeight,
    ...(props.monospace
      ? { fontFamily: 'monospace', fontSize: touch ? 16 : fontSizes.secondary }
      : {}),
  });
  return (
    <View style={{ gap: 4, padding: inset }}>
      <RowLine />
      <View style={{ height: visible() + 2 * padding + 2, minHeight: 0 }}>
        <Input
          {...focus}
          accessibilityLabel={props.label}
          autoFocus={props.autoFocus}
          value={props.value}
          placeholder={props.placeholder}
          onChange={({ value }) => props.change(value)}
          onBlur={() => focused.set(false)}
          multiline
          submitBehavior="newline"
          readonly={props.readonly || props.disabled}
          autoCapitalize="none"
          autoCorrect={false}
          style={{
            ...fieldStyle(props.disabled, !!props.error),
            ...text(),
            paddingVertical: padding,
            paddingHorizontal: terminal ? 0 : 12,
            borderRadius: terminal ? 0 : radius(12),
            flex: 1,
          }}
          focusStyle={{ borderColor: C.accent }}
        />
        <If when={!terminal}>
          {/* Lays the text out at the editor's width to learn whether it overflows. */}
          <Text
            accessibilityElementsHidden
            onLayout={(event) => measured.set(event.bounds.size.height)}
            style={[
              {
                ...text(),
                position: 'absolute',
                left: 13,
                right: 13,
                top: 0,
                opacity: 0,
              },
              { pointerEvents: 'none' },
            ]}
          >
            {props.value}
          </Text>
          <If when={!focused() && measured() > visible()}>
            <Canvas
              accessibilityElementsHidden
              style={[
                { position: 'absolute', left: 1, right: 1, bottom: 1, height: 2 * lineHeight },
                { pointerEvents: 'none' },
              ]}
              draw={(cx, size) => {
                const fade = cx.createLinearGradient(0, 0, 0, size.height);
                fade.addColorStop(0, `${C.panel}00`);
                fade.addColorStop(1, C.panel);
                cx.fillStyle = fade;
                cx.beginPath();
                cx.roundRect(0, 0, size.width, size.height, [0, 0, 11, 11]);
                cx.fill();
              }}
            />
          </If>
        </If>
      </View>
      <If when={props.error}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>{props.error}</Text>
      </If>
    </View>
  );
}

/** A command in a section header, a row or the footer. */
export const SettingsButton = ActionButton;

/** Editors close on Cancel. An in-place discard keeps the settings section open. */
export function SettingsFormFooter(
  props: {
    saveLabel: string;
    canSave: boolean;
    busy: boolean;
    save(): void;
    extra?: JSX.Element;
  } & ({ cancel(): void } | { discard(): void; section: string }),
) {
  const staysOnPage = 'discard' in props;
  return (
    <>
      {props.extra}
      <SettingsButton
        label={staysOnPage ? tr('Discard changes') : tr('Cancel')}
        accessibilityLabel={
          staysOnPage
            ? tr('Discard changes to {section} settings', { section: props.section })
            : undefined
        }
        tone="quiet"
        disabled={props.busy}
        onPress={staysOnPage ? props.discard : props.cancel}
      />
      <SettingsButton
        label={tr('Save')}
        accessibilityLabel={props.saveLabel}
        tone="primary"
        disabled={!props.canSave}
        onPress={props.save}
      />
    </>
  );
}

/** A failed read, where its data would be, with the way back. */
export function SettingsProblem(props: { message?: string; retry?: () => void }) {
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 12,
        paddingHorizontal: inset,
        minHeight: terminal ? 16 : 28,
      }}
    >
      <If when={props.message}>
        <Text style={[{ ...captionTextStyle, color: C.danger, flex: 1 }, { userSelect: 'text' }]}>
          {props.message}
        </Text>
      </If>
      <If when={props.retry}>
        <SettingsButton label={tr('Retry')} onPress={props.retry!} />
      </If>
    </View>
  );
}

/** Keeps the decision and its actions together above the settings page. */
export function SettingsConfirm(props: {
  title: string;
  titleIcon?: JSX.Element;
  body?: string;
  note?: string;
  error?: string;
  confirm: string;
  confirmDisabled?: boolean;
  cancel?: string;
  cancelAccessibilityLabel?: string;
  destructive?: boolean;
  disabled?: boolean;
  children?: JSX.Element;
  onConfirm(): void;
  onCancel(): void;
}) {
  const cancel = () => {
    if (!props.disabled) props.onCancel();
  };
  return (
    <ModalDialog
      size="alert"
      role="alertdialog"
      accessibilityLabel={props.title}
      accessibilityDescription={props.body}
      onCancel={cancel}
    >
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <DialogHeader icon={props.titleIcon} title={props.title} detail={props.body} wrapTitle />
        {props.children}
        <If when={props.note}>
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{props.note}</Text>
        </If>
        <If when={props.error}>
          <SettingsProblem message={props.error} />
        </If>
      </Scroll>
      <DialogFooter>
        <SettingsButton
          label={props.cancel ?? tr('Cancel')}
          accessibilityLabel={props.cancelAccessibilityLabel}
          tone="quiet"
          autoFocus
          disabled={props.disabled}
          onPress={cancel}
        />
        <SettingsButton
          label={props.confirm}
          tone={props.destructive ? 'danger' : 'primary'}
          disabled={props.disabled || props.confirmDisabled}
          onPress={props.onConfirm}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

/** A deliberate pre-submit acknowledgement inside a confirmation dialog. */
export function SettingsConsentCheck(props: {
  label: string;
  accessibilityLabel?: string;
  checked: boolean;
  disabled?: boolean;
  onChange(): void;
}) {
  return (
    <Checkbox
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      checked={props.checked}
      indicator={
        <ChoiceIndicator kind="checkbox" checked={props.checked} disabled={props.disabled} />
      }
      disabled={props.disabled}
      onChange={
        typeof props.onChange === 'function'
          ? () => {
              clearDraftFocus();
              props.onChange();
            }
          : props.onChange
      }
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        minHeight: terminal ? 16 : 40,
        paddingHorizontal: terminal ? 4 : 12,
        paddingVertical: terminal ? 2 : 10,
        borderRadius: terminal ? radius(6) : radius(12),
        ...(terminal
          ? {}
          : {
              backgroundColor: C.raised,
              borderWidth: lineWidth(),
              borderColor: props.checked && !props.disabled ? C.line : C.lineSoft,
            }),
        cursor: props.disabled || terminal ? undefined : 'pointer',
      }}
      hoverStyle={
        terminal || props.disabled ? undefined : { backgroundColor: layered(C.raised, 'hover') }
      }
      focusStyle={controlFocusStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <Text style={{ ...labelStyle, color: C.text, flex: 1, minWidth: 0 }}>{props.label}</Text>
    </Checkbox>
  );
}

/** Asks before leaving a page with unsaved changes; the name says which draft. */
export function SettingsDiscard(props: { name?: string; onDiscard(): void; onKeep(): void }) {
  const scope = draftFocusTarget();
  const field = scope?.field;
  const selection = field?.selection;
  const keep = () => {
    props.onKeep();
    if (field?.editable())
      requestAnimationFrame(() => {
        if (scope?.field !== field || !field.editable() || hasOpenModalSurface()) return;
        field.node.focus();
        if (selection) field.node.setSelection(selection.start, selection.end);
      });
  };
  return (
    <SettingsConfirm
      title={tr('Discard unsaved changes?')}
      body={props.name}
      confirm={tr('Discard changes')}
      cancel={tr('Keep editing')}
      destructive
      onConfirm={props.onDiscard}
      onCancel={keep}
    />
  );
}
