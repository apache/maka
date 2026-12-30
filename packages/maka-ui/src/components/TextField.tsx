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
import { Input as BaseInput, type InputProps as BaseInputProps } from 'nsh/base';
import { FONT_WEIGHTS } from '../tokens/index.ts';
import { useResolvedTheme, useUiShared } from '../runtime/context.tsx';
import { IconButton } from './Button.tsx';
import { resolveTextFieldRecipe } from './recipes.ts';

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
 * inline error/helper copy, leading/trailing adornments, and optional clear control.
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
  const uncontrolledValue = signal(rest.defaultValue ?? '');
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
    Boolean(own.clearable) && !rest.disabled && !rest.readonly && currentValue().length > 0;

  return (
    <View style={[{ gap: 6 }, own.containerStyle]}>
      <If when={Boolean(own.label)}>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.secondary,
            lineHeight: 18,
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
          value={isControlled() ? rest.value : own.clearable ? uncontrolledValue() : undefined}
          ref={(node) => {
            inputRef = node;
            own.ref?.(node);
          }}
          accessibilityLabel={own.accessibilityLabel ?? own.label ?? rest.placeholder ?? undefined}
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
              fontSize: theme().typography.fontSizes.body,
              lineHeight: 20,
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
              if (!isControlled()) uncontrolledValue.set('');
              own.onChange?.('');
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
            fontSize: theme().typography.fontSizes.small,
            lineHeight: 16,
            color: theme().colors.danger,
          }}
        >
          {own.error}
        </Text>
      </If>
      <If when={!own.error && Boolean(own.description)}>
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
  );
}
