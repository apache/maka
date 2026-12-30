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
} from 'nsh/base';
import { FONT_WEIGHTS, resolveCornerRadius } from '../tokens/index.ts';
import { UiIcon, useResolvedTheme, useUiOverlays, useUiShared } from '../runtime/context.tsx';
import { resolveSegmentedRecipe, resolveSwitchRecipe } from './recipes.ts';

export type SwitchProps = Omit<BaseSwitchProps, 'onChange'> & {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label?: string;
  description?: string;
  containerStyle?: ViewStyle;
};

/**
 * Layer 3 boolean switch built directly over `nsh/base` `Switch`.
 */
export function Switch(props: SwitchProps): JSX.Element {
  const [own, rest] = split(props, [
    'checked',
    'onChange',
    'label',
    'description',
    'containerStyle',
    'trackStyle',
    'thumbStyle',
    'focusVisibleStyle',
    'accessibilityLabel',
  ]);
  const theme = () => useResolvedTheme();
  const recipe = () =>
    resolveSwitchRecipe(theme(), { checked: own.checked, disabled: rest.disabled });

  const control = () => (
    <BaseSwitch
      {...rest}
      checked={own.checked}
      accessibilityLabel={own.accessibilityLabel ?? own.label ?? undefined}
      onChange={(event) => own.onChange(event.checked)}
      trackStyle={[
        {
          width: recipe().trackWidth,
          height: recipe().trackHeight,
          padding: recipe().trackPadding,
          borderRadius: recipe().trackRadius,
          flexDirection: 'row',
          alignItems: 'center',
          backgroundColor: recipe().trackBackgroundColor,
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
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <If when={Boolean(own.label)}>
            <Text
              style={{
                fontSize: theme().typography.fontSizes.body,
                lineHeight: 20,
                color: rest.disabled ? theme().colors.muted : theme().colors.text,
              }}
            >
              {own.label}
            </Text>
          </If>
          <If when={Boolean(own.description)}>
            <Text
              style={{
                fontSize: theme().typography.fontSizes.small,
                lineHeight: 16,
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
  const optionByValue = (val: string) => own.options.find((opt) => opt.value === val);

  const defaultTrigger = () => {
    const t = theme();
    const chosen = selectedOption();
    const height = shared.isTouchIdiom() && !t.terminal ? 36 : own.size === 'sm' ? 26 : 30;
    return (
      <View
        style={[
          {
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
            minHeight: height,
            paddingHorizontal: t.terminal ? 6 : 10,
            paddingVertical: 4,
            backgroundColor: t.surfaces.inline.background,
            borderWidth: t.geometry.lineWidth,
            borderColor: own.invalid ? t.colors.danger : t.colors.line,
            borderRadius: t.terminal ? 0 : resolveCornerRadius(t.look, { kind: 'row' }),
            ...(rest.disabled && !t.terminal ? { opacity: 0.45 } : {}),
          },
          own.triggerStyle,
        ]}
      >
        <Text
          style={{
            flex: 1,
            minWidth: 0,
            fontSize: t.typography.fontSizes.secondary,
            lineHeight: 18,
            color: chosen ? t.colors.text : t.colors.muted,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {chosen ? chosen.label : (rest.placeholder ?? '')}
        </Text>
        <UiIcon name="chevronDown" size={12} color={() => t.colors.muted} />
      </View>
    );
  };

  const floatingPopupStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    return {
      backgroundColor: floating.background,
      borderColor: floating.border,
      borderWidth: floating.borderWidth,
      borderRadius: t.terminal ? 0 : resolveCornerRadius(t.look, { kind: 'floating' }),
      padding: 4,
      ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
    };
  };

  const dropdownMotion = () => {
    const t = theme();
    if (t.terminal || t.reducedMotion) return {};
    return {
      popupStartingStyle: { opacity: 0, scale: t.motion.scaleDropdownIn },
      popupEndingStyle: { opacity: 0, scale: t.motion.scaleDropdownOut },
    };
  };

  return (
    <BaseSelect
      presentation="auto"
      {...dropdownMotion()}
      {...rest}
      items={items()}
      value={own.value}
      defaultValue={own.defaultValue}
      trigger={own.trigger ?? defaultTrigger()}
      backdropStyle={[{ backgroundColor: theme().colors.scrim }, own.backdropStyle]}
      popupStyle={[floatingPopupStyle(), own.popupStyle]}
      renderItem={
        own.renderItem ??
        ((entry) => {
          const t = theme();
          const opt = optionByValue(entry.value);
          const isSelected = currentValue() === entry.value;
          return (
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                paddingVertical: 6,
                borderRadius: t.terminal ? 0 : resolveCornerRadius(t.look, { kind: 'row' }),
                backgroundColor: isSelected ? t.surfaces.floating.states.selected : undefined,
              }}
            >
              <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                <Text
                  style={{
                    fontSize: t.typography.fontSizes.secondary,
                    lineHeight: 18,
                    fontWeight: isSelected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    color: entry.disabled ? t.colors.muted : t.colors.text,
                    numberOfLines: 1,
                  }}
                >
                  {entry.title}
                </Text>
                <If when={Boolean(opt?.detail)}>
                  <Text
                    style={{
                      fontSize: t.typography.fontSizes.small,
                      lineHeight: 16,
                      color: t.colors.muted,
                      numberOfLines: 1,
                    }}
                  >
                    {opt?.detail}
                  </Text>
                </If>
              </View>
              <If when={isSelected}>
                <UiIcon name="check" size={13} color={() => t.colors.accentText} />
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
 * Uses dedicated `selected` thumb geometry and surface elevation (NEVER reusing hover fill).
 */
export function SegmentedControl<T extends string = string>(
  props: SegmentedControlProps<T>,
): JSX.Element {
  const theme = () => useResolvedTheme();
  const recipe = () => resolveSegmentedRecipe(theme(), { size: props.size ?? 'md' });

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
                    fontSize: theme().typography.fontSizes.secondary,
                    lineHeight: 18,
                    fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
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
                    fontSize: theme().typography.fontSizes.caption,
                    lineHeight: 14,
                    color: theme().colors.muted,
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
