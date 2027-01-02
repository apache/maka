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

import { signal, split, Text, View, type InputRef, type JSX, type ViewStyle } from 'nsh';
import { Input as BaseInput, Presence, type InputProps as BaseInputProps } from 'nsh/base';
import { FONT_WEIGHTS, proportionalLineHeight, type SurfaceLevel } from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { UiIcon, useResolvedTheme, useUiShared } from '../runtime/context.tsx';
import { Button, IconButton } from './Button.tsx';
import {
  resolveButtonRecipe,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveTextFieldRecipe,
} from './recipes.ts';
import { Tooltip } from './Tooltip.tsx';

export type TextFieldProps = Omit<BaseInputProps, 'onChange' | 'style'> & {
  label?: string;
  description?: string;
  error?: string;
  invalid?: boolean;
  leading?: JSX.Element;
  trailing?: JSX.Element;
  /** Render a trailing clear button when the field is non-empty and editable. */
  clearable?: boolean;
  clearLabel?: string;
  surface?: 'inline' | 'sheet' | 'group';
  onChange?: (value: string) => void;
  onChangeEvent?: BaseInputProps['onChange'];
  containerStyle?: ViewStyle;
  fieldStyle?: ViewStyle;
  inputStyle?: BaseInputProps['style'];
  ref?: (node: InputRef) => void;
};

/**
 * Layer 3 text input built over `nsh/base` `Input` with Look-derived focus ring,
 * WCAG-verified error text, CJK IME-safe uncontrolled clearable support, and proportional lineHeight.
 */
export function TextField(props: TextFieldProps): JSX.Element {
  const [own, rest] = split(props, [
    'label',
    'description',
    'error',
    'invalid',
    'leading',
    'trailing',
    'clearable',
    'clearLabel',
    'surface',
    'onChange',
    'onChangeEvent',
    'onCompositionChange',
    'onFocus',
    'onBlur',
    'containerStyle',
    'fieldStyle',
    'inputStyle',
    'ref',
    'accessibilityLabel',
  ]);

  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const focused = signal(Boolean(rest.autoFocus));
  const composing = signal(false);
  const uncontrolledValue = signal(rest.defaultValue ?? '');
  const clearEpoch = signal(0);
  const isControlled = () => rest.value !== undefined;
  const currentValue = () => (isControlled() ? (rest.value ?? '') : uncontrolledValue());
  const invalid = () => Boolean(own.invalid || own.error);
  let inputRef: InputRef | null = null;

  const recipe = () =>
    resolveTextFieldRecipe(theme(), {
      focused: focused(),
      invalid: invalid(),
      disabled: Boolean(rest.disabled),
      surface: own.surface ?? 'inline',
    });

  const canClear = () =>
    Boolean(own.clearable) &&
    !rest.disabled &&
    !rest.readonly &&
    (currentValue().length > 0 || composing());

  const labelSize = () => theme().typography.fontSizes.secondary;
  const bodySize = () => theme().typography.fontSizes.body;
  const helperSize = () => theme().typography.fontSizes.small;

  return (
    <View style={[{ gap: 6 }, own.containerStyle]}>
      <If when={Boolean(own.label)}>
        <Text
          style={{
            fontSize: labelSize(),
            lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.text,
          }}
        >
          {own.label}
        </Text>
      </If>
      <View
        style={[
          {
            flexDirection: 'row',
            alignItems: rest.multiline ? 'flex-start' : 'center',
            gap: 8,
            minHeight: shared.isTouchIdiom() && !theme().terminal ? 38 : recipe().minHeight,
            paddingHorizontal: theme().terminal ? 6 : 10,
            paddingVertical: rest.multiline ? 8 : 4,
            backgroundColor: recipe().backgroundColor,
            borderWidth: recipe().borderWidth,
            borderColor: recipe().borderColor,
            borderRadius: recipe().borderRadius,
            ...(focused() && !theme().terminal
              ? {
                  outlineWidth: 2,
                  outlineStyle: 'solid',
                  outlineColor: recipe().focusRingColor,
                  outlineOffset: 0,
                }
              : {}),
            ...(rest.disabled && !theme().terminal ? { opacity: 0.55 } : {}),
          },
          own.fieldStyle,
        ]}
      >
        <If when={own.leading !== undefined}>{own.leading}</If>
        <BaseInput
          {...rest}
          // Avoid feeding value back during uncontrolled CJK IME composition; only push empty
          // value explicitly when user triggers the clear button.
          value={
            isControlled()
              ? rest.value
              : own.clearable && clearEpoch() > 0 && !composing() && uncontrolledValue() === ''
                ? ''
                : undefined
          }
          ref={(node) => {
            inputRef = node;
            own.ref?.(node);
          }}
          accessibilityLabel={own.accessibilityLabel ?? own.label ?? rest.placeholder ?? undefined}
          onCompositionChange={(event) => {
            composing.set(event.composing);
            own.onCompositionChange?.(event);
          }}
          onFocus={() => {
            focused.set(true);
            own.onFocus?.();
          }}
          onBlur={() => {
            focused.set(false);
            own.onBlur?.();
          }}
          onChange={(event) => {
            if (!isControlled()) uncontrolledValue.set(event.value);
            own.onChange?.(event.value);
            own.onChangeEvent?.(event);
          }}
          style={[
            {
              flex: 1,
              minWidth: 0,
              fontSize: bodySize(),
              lineHeight: proportionalLineHeight(bodySize(), theme().terminal),
              color: recipe().textColor,
              placeholderColor: recipe().placeholderColor,
              backgroundColor: 'transparent',
              borderWidth: 0,
              padding: 0,
            },
            own.inputStyle,
          ]}
        />
        <If when={canClear()}>
          <IconButton
            size="sm"
            emphasis="quiet"
            icon="close"
            iconSize={12}
            label={own.clearLabel ?? 'Clear'}
            onPress={() => {
              inputRef?.commitComposition();
              composing.set(false);
              if (!isControlled()) {
                uncontrolledValue.set('');
                clearEpoch.set(clearEpoch() + 1);
              }
              own.onChange?.('');
              own.onChangeEvent?.({ value: '' });
              inputRef?.focus();
            }}
          />
        </If>
        <If when={own.trailing !== undefined}>{own.trailing}</If>
      </View>
      <If when={Boolean(own.error)}>
        <Text
          role="alert"
          style={{
            fontSize: helperSize(),
            lineHeight: proportionalLineHeight(helperSize(), theme().terminal),
            color: recipe().errorTextColor,
          }}
        >
          {own.error}
        </Text>
      </If>
      <If when={!own.error && Boolean(own.description)}>
        <Text
          style={{
            fontSize: helperSize(),
            lineHeight: proportionalLineHeight(helperSize(), theme().terminal),
            color: theme().colors.muted,
          }}
        >
          {own.description}
        </Text>
      </If>
    </View>
  );
}

export type SearchClearButtonProps = {
  visible: boolean;
  label?: string;
  size?: number;
  compact?: boolean;
  surface?: SurfaceLevel;
  onPress(): void;
};

/**
 * Search/filter clear button with Presence scale/fade and exit-window press guard.
 * Solves its muted close icon across rest/hover/press states on the host surface.
 */
export function SearchClearButton(props: SearchClearButtonProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const label = () => props.label ?? 'Clear';
  const surface = (): SurfaceLevel => props.surface ?? 'panel';
  const iconColor = () => {
    const t = theme();
    const hostSurface = t.surfaces[surface()];
    const btnSurface = surface() === 'modal' || surface() === 'inline' ? 'panel' : surface();
    const btn = resolveButtonRecipe(t, {
      emphasis: 'quiet',
      size: 'sm',
      surface: btnSurface as 'panel' | 'group' | 'sheet' | 'floating' | 'canvas',
    });
    const bg = hostSurface.background;
    return resolveReadableToneAcross(
      hostSurface.foregrounds.muted,
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const presenceMotion = () => {
    const t = theme();
    if (t.terminal || t.reducedMotion) return {};
    return {
      startingStyle: { opacity: 0, scale: 0.75 },
      endingStyle: { opacity: 0, scale: 0.75 },
      style: {
        transition: `opacity ${t.motion.indicatorIn}ms ${t.motion.easeOut}, transform ${t.motion.indicatorIn}ms ${t.motion.easeOut}`,
      },
    };
  };
  const buttonSurface = () => {
    const s = surface();
    return (s === 'modal' || s === 'inline' ? 'panel' : s) as
      | 'panel'
      | 'group'
      | 'sheet'
      | 'floating'
      | 'canvas';
  };
  return (
    <Presence
      when={props.visible}
      startingStyle={presenceMotion().startingStyle}
      endingStyle={presenceMotion().endingStyle}
      style={[
        { flexShrink: 0, pointerEvents: props.visible ? 'auto' : 'none' },
        presenceMotion().style,
      ]}
    >
      <Button
        emphasis="quiet"
        size="sm"
        surface={buttonSurface()}
        pressScale="icon"
        accessibilityLabel={label()}
        tooltip={<Tooltip content={label()} />}
        disabled={!props.visible}
        onPress={() => {
          if (props.visible) props.onPress();
        }}
        style={{
          width: props.compact ? 20 : 24,
          height: props.compact ? 20 : 24,
          minHeight: props.compact ? 20 : 24,
          paddingHorizontal: 0,
          paddingVertical: 0,
          borderRadius: theme().terminal
            ? 0
            : resolveThemeCornerRadius(theme(), { kind: 'control' }),
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        }}
      >
        <UiIcon name="close" size={props.size ?? 12} color={iconColor} />
      </Button>
    </Presence>
  );
}
