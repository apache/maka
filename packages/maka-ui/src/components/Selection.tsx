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
  signal,
  split,
  Text,
  View,
  type JSX,
  type TextStyle,
  type ViewStyle,
} from 'nsh';
import {
  Select as BaseSelect,
  Switch as BaseSwitch,
  Tab,
  Tabs,
  type SelectItem,
  type SelectProps as BaseSelectProps,
  type SwitchProps as BaseSwitchProps,
  type TabProps as BaseTabProps,
  type TabsProps as BaseTabsProps,
} from 'nsh/base';
import {
  FONT_WEIGHTS,
  concentricRadius,
  layeredColor,
  proportionalLineHeight,
} from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { UiIcon, useResolvedTheme, useUiOverlays, useUiShared } from '../runtime/context.tsx';
import { dropdownMotionConfig } from './Overlays.tsx';
import { resolveSegmentedRecipe, resolveSwitchRecipe, resolveTabStripRecipe } from './recipes.ts';

export type SwitchProps = Omit<BaseSwitchProps, 'onChange'> & {
  checked: boolean;
  onChange: (checked: boolean) => void;
  size?: 'compact' | 'touch';
  label?: string;
  description?: string;
  containerStyle?: ViewStyle;
};

/**
 * Layer 3 boolean switch built directly over `nsh/base` `Switch`.
 * Provides >= 3.0:1 non-text contrast in checked and unchecked states, smooth color/thumb
 * transitions (respecting reducedMotion), touch-ergonomic sizing on mobile idioms, and
 * clickable label/description toggling.
 */
export function Switch(props: SwitchProps): JSX.Element {
  const [own, rest] = split(props, [
    'checked',
    'onChange',
    'size',
    'label',
    'description',
    'containerStyle',
    'style',
    'trackStyle',
    'thumbStyle',
    'focusVisibleStyle',
    'accessibilityLabel',
  ]);
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const isTouch = () => own.size === 'touch' || (own.size === undefined && shared.isTouchIdiom());
  const recipe = () =>
    resolveSwitchRecipe(theme(), {
      checked: own.checked,
      disabled: rest.disabled,
      rtl: shared.isRtl(),
      touch: isTouch(),
    });
  const animated = () => !theme().terminal && !theme().reducedMotion;
  const labelSize = () => theme().typography.fontSizes.body;
  const descSize = () => theme().typography.fontSizes.small;

  const toggle = () => {
    if (!rest.disabled) own.onChange(!own.checked);
  };

  const control = () => (
    <BaseSwitch
      {...rest}
      checked={own.checked}
      accessibilityLabel={own.accessibilityLabel ?? own.label ?? undefined}
      onChange={(event) => own.onChange(event.checked)}
      style={[
        isTouch() && !theme().terminal
          ? {
              flexShrink: 0,
              minWidth: 44,
              minHeight: 44,
              alignItems: 'center',
              justifyContent: 'center',
            }
          : undefined,
        own.style,
      ]}
      trackStyle={[
        {
          width: recipe().trackWidth,
          height: recipe().trackHeight,
          padding: Math.max(
            0,
            recipe().trackPadding - (recipe().trackBorderColor ? theme().geometry.lineWidth : 0),
          ),
          borderRadius: recipe().trackRadius,
          flexDirection: 'row',
          direction: shared.isRtl() ? 'rtl' : 'ltr',
          alignItems: 'center',
          backgroundColor: recipe().trackBackgroundColor,
          ...(recipe().trackBorderColor
            ? { borderWidth: theme().geometry.lineWidth, borderColor: recipe().trackBorderColor }
            : {}),
          ...(animated()
            ? {
                transition: `colors ${theme().motion.hoverIn}ms ${theme().motion.easeOut}`,
              }
            : {}),
          ...(rest.disabled && !theme().terminal ? { opacity: 0.45 } : {}),
        },
        own.trackStyle,
      ]}
      thumbStyle={[
        {
          width: recipe().thumbSize,
          height: recipe().thumbSize,
          borderRadius: recipe().thumbRadius,
          backgroundColor: recipe().thumbBackgroundColor,
          translate: [recipe().thumbTranslateX, 0],
          ...(animated()
            ? {
                transition: `transform ${theme().motion.hoverIn}ms ${theme().motion.ease}, colors ${theme().motion.hoverIn}ms ${theme().motion.easeOut}`,
              }
            : {}),
        },
        own.thumbStyle,
      ]}
      focusVisibleStyle={
        own.focusVisibleStyle ??
        (theme().terminal
          ? { backgroundColor: theme().colors.pressed }
          : {
              outlineWidth: 2,
              outlineStyle: 'solid',
              outlineColor: theme().states.focusRing,
              outlineOffset: 2,
            })
      }
    />
  );

  return (
    <If when={Boolean(own.label || own.description)} else={control()}>
      <View
        style={[
          {
            flexDirection: 'row',
            alignItems: 'center',
            gap: 10,
          },
          own.containerStyle,
        ]}
      >
        {control()}
        <View
          onPress={rest.disabled ? undefined : toggle}
          style={{
            flex: 1,
            minWidth: 0,
            gap: 2,
            ...(rest.disabled || theme().terminal ? {} : { cursor: 'pointer' as const }),
          }}
        >
          <If when={Boolean(own.label)}>
            <Text
              style={{
                fontSize: labelSize(),
                lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
                color: rest.disabled ? theme().colors.muted : theme().colors.text,
              }}
            >
              {own.label}
            </Text>
          </If>
          <If when={Boolean(own.description)}>
            <Text
              style={{
                fontSize: descSize(),
                lineHeight: proportionalLineHeight(descSize(), theme().terminal),
                color: theme().colors.muted,
              }}
            >
              {own.description}
            </Text>
          </If>
        </View>
      </View>
    </If>
  );
}

export type SelectOption<T extends string = string> = {
  readonly value: T;
  readonly label: string;
  readonly detail?: string;
  readonly disabled?: boolean;
  readonly group?: string | null;
  readonly keywords?: readonly string[];
};

export type SelectProps<T extends string = string> = Omit<
  BaseSelectProps,
  'items' | 'value' | 'defaultValue' | 'onChange'
> & {
  options: readonly SelectOption<T>[];
  value?: T | null;
  defaultValue?: T | null;
  onChange?: (value: T | null) => void;
  invalid?: boolean;
  size?: 'sm' | 'md';
  triggerStyle?: ViewStyle;
};

/**
 * Layer 3 adaptive select built directly on `nsh/base` `Select` (automatically presenting
 * as an anchored popup on desktop and bottom sheet on compact/mobile viewports without platform
 * hard-branching). Coordinates with host hover-peek sidebar holds via `UiContext.ui.overlays`.
 */
export function Select<T extends string = string>(props: SelectProps<T>): JSX.Element {
  const [own, rest] = split(props, [
    'options',
    'value',
    'defaultValue',
    'onChange',
    'invalid',
    'size',
    'triggerStyle',
    'popupStyle',
    'backdropStyle',
    'itemClass',
    'itemStyle',
    'onOpenChange',
    'trigger',
    'renderItem',
  ]);
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const shared = useUiShared();
  const internalOpen = signal(Boolean(rest.defaultOpen));
  const internalValue = signal<T | null>(own.defaultValue ?? null);
  const currentValue = () => (own.value !== undefined ? own.value : internalValue());
  const isOpen = () => (rest.open !== undefined && rest.open !== null ? rest.open : internalOpen());

  effect(() => {
    if (!isOpen()) return;
    const release = overlays.holdHoverSidebar();
    cleanup(release);
  });

  const items = (): SelectItem[] =>
    own.options.map((opt) => ({
      value: opt.value,
      title: opt.label,
      disabled: opt.disabled,
      group: opt.group ?? null,
      keywords: opt.keywords ? [...opt.keywords] : undefined,
    }));

  const selectedOption = () => own.options.find((opt) => opt.value === currentValue());
  const motionCfg = () =>
    dropdownMotionConfig(theme(), rest.placement ?? 'bottom', rest.align ?? 'start');

  const triggerFill = () => theme().surfaces.inline.background;
  const triggerHeight = () =>
    shared.isTouchIdiom() && !theme().terminal ? 36 : own.size === 'sm' ? 26 : 30;
  const triggerFontSize = () => theme().typography.fontSizes.secondary;
  const popupOuterRadius = () =>
    theme().terminal ? 0 : resolveThemeCornerRadius(theme(), { kind: 'floating' });
  const rowRadius = () => (theme().terminal ? 0 : concentricRadius(popupOuterRadius(), 4, 4));
  const rowMinHeight = () =>
    shared.isTouchIdiom() && !theme().terminal ? 36 : theme().terminal ? 22 : 28;
  const rowTitleSize = () => theme().typography.fontSizes.secondary;
  const rowDetailSize = () => theme().typography.fontSizes.small;

  // Keep reactive getters inside JSX attributes so theme/selection changes update in-place
  // without recreating the trigger subtree.
  const defaultTrigger = (
    <View
      style={[
        {
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
          minHeight: triggerHeight(),
          paddingHorizontal: theme().terminal ? 6 : 10,
          paddingVertical: 4,
          backgroundColor: triggerFill(),
          borderWidth: theme().geometry.lineWidth,
          borderColor: own.invalid ? theme().colors.danger : theme().colors.line,
          borderRadius: theme().terminal ? 0 : resolveThemeCornerRadius(theme(), { kind: 'row' }),
          ...(!theme().terminal && !theme().reducedMotion
            ? {
                transition: `colors ${theme().motion.hoverOut}ms ${theme().motion.easeOut}`,
              }
            : {}),
        },
        own.triggerStyle,
      ]}
      hoverStyle={
        rest.disabled
          ? undefined
          : {
              backgroundColor: theme().terminal
                ? theme().colors.pressed
                : layeredColor(
                    triggerFill(),
                    theme().colors.text,
                    'hover',
                    theme().dark,
                    theme().highContrast,
                  ),
            }
      }
      activeStyle={
        rest.disabled
          ? undefined
          : {
              backgroundColor: theme().terminal
                ? theme().colors.pressed
                : layeredColor(
                    triggerFill(),
                    theme().colors.text,
                    'press',
                    theme().dark,
                    theme().highContrast,
                  ),
            }
      }
      focusVisibleStyle={
        theme().terminal
          ? { backgroundColor: theme().colors.pressed }
          : {
              outlineWidth: 2,
              outlineStyle: 'solid',
              outlineColor: own.invalid ? theme().colors.danger : theme().states.focusRing,
              outlineOffset: 0,
            }
      }
      disabledStyle={theme().terminal ? undefined : { opacity: 0.45 }}
    >
      <Text
        style={{
          flex: 1,
          minWidth: 0,
          fontSize: triggerFontSize(),
          lineHeight: proportionalLineHeight(triggerFontSize(), theme().terminal),
          color: selectedOption() ? theme().colors.text : theme().colors.muted,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {selectedOption() ? selectedOption()!.label : (rest.placeholder ?? '')}
      </Text>
      <UiIcon name="down" size={12} color={() => theme().colors.muted} />
    </View>
  );

  const floatingPopupStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    return {
      backgroundColor: floating.background,
      borderColor: floating.border,
      borderWidth: floating.borderWidth,
      borderRadius: popupOuterRadius(),
      padding: 4,
      ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
      ...motionCfg().popupTransitionStyle,
    };
  };

  return (
    <BaseSelect
      presentation="auto"
      popupStartingStyle={motionCfg().popupStartingStyle}
      popupEndingStyle={motionCfg().popupEndingStyle}
      {...rest}
      items={items()}
      value={own.value}
      defaultValue={own.defaultValue}
      trigger={own.trigger ?? defaultTrigger}
      itemClass={
        own.itemClass ??
        (theme().terminal ? undefined : `focus:bg-[${theme().surfaces.floating.states.hover}]`)
      }
      itemStyle={[{ borderRadius: rowRadius() }, own.itemStyle]}
      backdropStyle={[{ backgroundColor: theme().colors.scrim }, own.backdropStyle]}
      popupStyle={[floatingPopupStyle(), own.popupStyle]}
      renderItem={
        own.renderItem ??
        ((entry) => {
          const opt = () => own.options[entry.index];
          const isSelected = () => currentValue() === entry.value;
          return (
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                minHeight: rowMinHeight(),
                paddingHorizontal: 8,
                paddingVertical: 6,
                borderRadius: rowRadius(),
                backgroundColor: isSelected()
                  ? theme().surfaces.floating.states.selected
                  : undefined,
              }}
            >
              <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                <Text
                  style={{
                    fontSize: rowTitleSize(),
                    lineHeight: proportionalLineHeight(rowTitleSize(), theme().terminal),
                    fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    color: entry.disabled
                      ? theme().surfaces.floating.foregrounds.muted
                      : theme().surfaces.floating.foregrounds.text,
                    numberOfLines: 1,
                  }}
                >
                  {entry.title}
                </Text>
                <If when={Boolean(opt()?.detail)}>
                  <Text
                    style={{
                      fontSize: rowDetailSize(),
                      lineHeight: proportionalLineHeight(rowDetailSize(), theme().terminal),
                      color: theme().surfaces.floating.foregrounds.muted,
                      numberOfLines: 1,
                    }}
                  >
                    {opt()?.detail}
                  </Text>
                </If>
              </View>
              <If when={isSelected()}>
                <UiIcon
                  name="check"
                  size={13}
                  color={() => theme().surfaces.floating.foregrounds.accentText}
                />
              </If>
            </View>
          );
        })
      }
      onOpenChange={(event) => {
        internalOpen.set(event.open);
        own.onOpenChange?.(event);
      }}
      onChange={(event) => {
        const next = (event.value as T | null) ?? null;
        internalValue.set(next);
        own.onChange?.(next);
      }}
    />
  );
}

export type SegmentedOption<T extends string = string> = {
  readonly value: T;
  readonly label: string;
  readonly icon?: string;
  readonly count?: number;
  readonly disabled?: boolean;
  readonly testID?: string;
  readonly accessibilityLabel?: string;
};

export type SegmentedControlProps<T extends string = string> = {
  options: readonly SegmentedOption<T>[];
  value: T;
  onChange: (value: T) => void;
  disabled?: boolean;
  fullWidth?: boolean;
  size?: 'sm' | 'md';
  accessibilityLabel?: string;
  style?: ViewStyle;
  segmentStyle?: ViewStyle;
  textStyle?: TextStyle;
};

/**
 * Layer 3 segmented control built on `nsh/base` `Tabs` / `Tab`.
 * Uses dedicated `selected` thumb geometry and surface elevation (NEVER reusing hover fill)
 * and `tabular-nums` on optional count badges.
 */
export function SegmentedControl<T extends string = string>(
  props: SegmentedControlProps<T>,
): JSX.Element {
  const theme = () => useResolvedTheme();
  const recipe = () => resolveSegmentedRecipe(theme(), { size: props.size ?? 'md' });
  const labelSize = () => theme().typography.fontSizes.secondary;
  const countSize = () => theme().typography.fontSizes.caption;

  return (
    <Tabs
      orientation="horizontal"
      accessibilityLabel={props.accessibilityLabel}
      style={[
        {
          flexDirection: 'row',
          alignItems: 'center',
          gap: 2,
          padding: recipe().wellPadding,
          borderRadius: recipe().wellRadius,
          backgroundColor: recipe().wellBackgroundColor,
          ...(recipe().wellBorderWidth > 0 && recipe().wellBorderColor
            ? {
                borderWidth: recipe().wellBorderWidth,
                borderColor: recipe().wellBorderColor,
              }
            : {}),
          ...(recipe().wellBoxShadow ? { boxShadow: recipe().wellBoxShadow } : {}),
          ...(props.fullWidth ? { width: '100%' } : { alignSelf: 'flex-start' }),
        },
        props.style,
      ]}
      indicatorStyle={{
        top: recipe().wellPadding,
        bottom: recipe().wellPadding,
        borderRadius: recipe().segmentRadius,
        backgroundColor: recipe().selectedBackgroundColor,
        ...(recipe().selectedBoxShadow ? { boxShadow: recipe().selectedBoxShadow } : {}),
      }}
    >
      <Each of={props.options} key={(option) => option.value}>
        {(option) => {
          const isSelected = () => option().value === props.value;
          const isDisabled = () => Boolean(props.disabled || option().disabled);
          return (
            <Tab
              testID={option().testID}
              accessibilityLabel={option().accessibilityLabel ?? option().label}
              selected={isSelected()}
              disabled={isDisabled()}
              onPress={() => {
                if (!isDisabled()) props.onChange(option().value);
              }}
              hoverStyle={
                isSelected() ? undefined : { backgroundColor: recipe().hoverBackgroundColor }
              }
              activeStyle={
                isSelected() ? undefined : { backgroundColor: recipe().pressBackgroundColor }
              }
              focusVisibleStyle={
                theme().terminal
                  ? { backgroundColor: theme().colors.pressed }
                  : {
                      outlineWidth: 2,
                      outlineStyle: 'solid',
                      outlineColor: theme().states.focusRing,
                      outlineOffset: 0,
                    }
              }
              style={[
                {
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 5,
                  minHeight: recipe().segmentMinHeight,
                  paddingHorizontal: props.size === 'sm' ? 8 : 10,
                  paddingVertical: 2,
                  borderRadius: recipe().segmentRadius,
                  ...(props.fullWidth ? { flex: 1, minWidth: 0 } : {}),
                  ...(isDisabled() && !theme().terminal ? { opacity: 0.45 } : {}),
                },
                props.segmentStyle,
              ]}
            >
              <If when={Boolean(option().icon)}>
                <UiIcon
                  name={option().icon!}
                  size={13}
                  color={() =>
                    isSelected()
                      ? recipe().selectedForegroundColor
                      : recipe().unselectedForegroundColor
                  }
                />
              </If>
              <Text
                style={[
                  {
                    fontSize: labelSize(),
                    lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: isSelected()
                      ? recipe().selectedForegroundColor
                      : recipe().unselectedForegroundColor,
                    numberOfLines: 1,
                  },
                  props.textStyle,
                ]}
              >
                {option().label}
              </Text>
              <If when={option().count !== undefined}>
                <Text
                  style={{
                    fontSize: countSize(),
                    lineHeight: proportionalLineHeight(countSize(), theme().terminal),
                    fontVariant: ['tabular-nums'],
                    color: recipe().countColor,
                  }}
                >
                  {String(option().count)}
                </Text>
              </If>
            </Tab>
          );
        }}
      </Each>
    </Tabs>
  );
}

export type TabStripProps = Omit<BaseTabsProps, 'orientation'> & {
  orientation?: 'horizontal' | 'vertical';
};

/**
 * Layer 3 tab strip built on `nsh/base` `Tabs`.
 * Supports both horizontal (bottom underline) and vertical (leading side-bar) orientations,
 * with contrast-verified indicator colors via `resolveTabStripRecipe` across all 36 built-in
 * themes and 0px sharp corners in bauhaus/zero-radius/terminal looks.
 */
export function TabStrip(props: TabStripProps): JSX.Element {
  const [own, rest] = split(props, ['orientation', 'style', 'indicatorStyle', 'children']);
  const theme = () => useResolvedTheme();
  const orientation = () => own.orientation ?? 'horizontal';
  const recipe = () => resolveTabStripRecipe(theme());

  return (
    <Tabs
      {...rest}
      orientation={orientation()}
      style={[{ flexDirection: orientation() === 'vertical' ? 'column' : 'row' }, own.style]}
      indicatorStyle={[
        orientation() === 'vertical'
          ? {
              left: 0,
              marginVertical: 6,
              width: recipe().indicatorThickness,
              borderRadius: recipe().indicatorRadius,
              backgroundColor: recipe().indicatorColor,
            }
          : {
              bottom: 0,
              marginHorizontal: 8,
              height: recipe().indicatorThickness,
              borderRadius: recipe().indicatorRadius,
              backgroundColor: recipe().indicatorColor,
            },
        own.indicatorStyle,
      ]}
    >
      {own.children}
    </Tabs>
  );
}

export type TabStripItemProps = BaseTabProps;

/**
 * Layer 3 tab item for `TabStrip`, built on `nsh/base` `Tab`.
 * Enforces touch-ergonomic 44px minimum target on touch idioms, semantic focus ring,
 * and reduced-motion-safe color transitions.
 */
export function TabStripItem(props: TabStripItemProps): JSX.Element {
  const [own, rest] = split(props, ['style', 'focusVisibleStyle', 'children']);
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const animated = () => !theme().terminal && !theme().reducedMotion;

  return (
    <Tab
      {...rest}
      focusVisibleStyle={
        own.focusVisibleStyle ??
        (theme().terminal
          ? { backgroundColor: theme().colors.pressed }
          : {
              outlineWidth: 2,
              outlineStyle: 'solid',
              outlineColor: theme().states.focusRing,
              outlineOffset: 0,
            })
      }
      style={[
        {
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'center',
          ...(shared.isTouchIdiom() && !theme().terminal ? { minWidth: 44, minHeight: 44 } : {}),
          ...(animated()
            ? { transition: `colors ${theme().motion.release}ms ${theme().motion.easeOut}` }
            : {}),
        },
        own.style,
      ]}
    >
      {own.children}
    </Tab>
  );
}
