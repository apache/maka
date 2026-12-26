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
  createAnimatedValue,
  Easing,
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import { Presence } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { draftFieldFocus, settingsControlFill } from './SettingsPage';
import {
  C,
  compact,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  motion,
  controlShadow,
  fontSizes,
  fontWeights,
  menuDetailTextStyle,
} from './ui';

type SettingsInputProps = {
  label: string;
  value: string;
  change(value: string): void;
  composing?(value: boolean): void;
  readonly?: boolean;
  disabled?: boolean;
  autoFocus?: boolean;
  selectedRange?: { start: number; end?: number };
  placeholder?: string;
};

export const settingsFieldInputStyle = (disabled?: boolean) => ({
  borderWidth: lineWidth(),
  borderColor: C.line,
  borderRadius: inputBorderRadius(),
  backgroundColor: settingsControlFill(),
  color: disabled ? C.muted : C.text,
  placeholderColor: C.muted,
  paddingHorizontal: platform.idiom === 'terminal' ? 0 : 10,
  paddingVertical: platform.idiom === 'terminal' ? 0 : 4,
  ...inputTextStyle,
  ...(platform.idiom === 'terminal' || platform.idiom === 'phone' || platform.idiom === 'pad'
    ? {}
    : { fontSize: fontSizes.secondary, lineHeight: 18 }),
  ...controlShadow(),
});

/** Single-line text input style for modal dialogs (28pt desktop, 36pt touch). */
export const modalInputStyle = (disabled?: boolean) => ({
  ...settingsFieldInputStyle(disabled),
  height:
    platform.idiom === 'terminal'
      ? 16
      : platform.idiom === 'phone' || platform.idiom === 'pad'
        ? 36
        : 28,
});

export function SettingsEditor(props: SettingsInputProps) {
  const focus = draftFieldFocus(() => !props.readonly && !props.disabled);
  return (
    <Input
      {...focus}
      accessibilityLabel={props.label}
      autoFocus={props.autoFocus}
      selectedRange={props.selectedRange}
      value={props.value}
      placeholder={props.placeholder}
      onChange={({ value }) => props.change(value)}
      onCompositionChange={({ composing }) => props.composing?.(composing)}
      multiline
      submitBehavior="newline"
      readonly={props.readonly || props.disabled}
      autoCapitalize="none"
      autoCorrect={false}
      style={{
        ...settingsFieldInputStyle(props.disabled),
        flex: 1,
        minHeight: inputTextStyle.lineHeight + 2 * (compact() ? 4 : 8) + 2,
      }}
      focusStyle={{ borderColor: C.accent }}
    />
  );
}

export function SettingsField(
  props: SettingsInputProps & {
    hint?: string;
    masked?: boolean;
    error?: string;
    /** Optional monotonic trigger incremented on failed submit to replay error shake. */
    errorTick?: number;
  },
) {
  const terminal = platform.idiom === 'terminal';
  const focus = draftFieldFocus(() => !props.readonly && !props.disabled);
  const shakeX = createAnimatedValue(0);
  const displayedError = signal(untracked(() => props.error ?? ''));
  let lastTick = untracked(() => props.errorTick ?? 0);
  effect(() => {
    const nextError = props.error ?? '';
    if (nextError.length > 0) displayedError.set(nextError);
    const nextTick = props.errorTick ?? 0;
    const submitFailed = nextError.length > 0 && nextTick > 0 && nextTick !== lastTick;
    lastTick = nextTick;
    if (!submitFailed || terminal || reduceMotion()) return;
    shakeX.stop();
    shakeX.set(0);
    void shakeX.keyframes([0, -6, 6, -4, 4, -2, 0], {
      duration: motion.shake,
      easing: Easing.bezier(...motion.easeCurve),
    });
  });
  cleanup(() => shakeX.stop());
  return (
    <View style={{ gap: 8 }}>
      <Text
        style={{
          color: C.secondary,
          fontSize: fontSizes.secondary,
          fontWeight: fontWeights.medium,
        }}
      >
        {props.label}
      </Text>
      <View style={terminal ? undefined : { transform: [{ translateX: shakeX }] }}>
        <Input
          {...focus}
          accessibilityLabel={props.label}
          autoFocus={props.autoFocus}
          selectedRange={props.selectedRange}
          value={props.value}
          placeholder={props.placeholder}
          onChange={({ value }) => props.change(value)}
          onCompositionChange={({ composing }) => props.composing?.(composing)}
          masked={props.masked}
          holdToDictate={!props.masked}
          readonly={props.readonly || props.disabled}
          autoCapitalize="none"
          autoCorrect={false}
          style={{
            ...settingsFieldInputStyle(props.disabled),
            ...(props.error ? { borderColor: C.danger } : {}),
            height: terminal
              ? 16
              : platform.idiom === 'phone' || platform.idiom === 'pad'
                ? 36
                : 28,
            ...(terminal
              ? {}
              : { transition: `border-color ${motion.indicatorIn}ms ${motion.easeOut}` }),
          }}
          focusStyle={{ borderColor: C.accent }}
        />
      </View>
      <Presence
        when={Boolean(props.error)}
        onClose={() => {
          if (!props.error) displayedError.set('');
        }}
        class={
          terminal
            ? undefined
            : `transition-[opacity,transform] duration-${motion.indicatorIn} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
        }
        startingClass={terminal ? undefined : 'opacity-0 -translate-y-[2px]'}
        endingClass={terminal ? undefined : `opacity-0 duration-${motion.indicatorOut}`}
      >
        <Text style={{ color: C.danger, ...menuDetailTextStyle }}>{displayedError()}</Text>
      </Presence>
      <If when={props.hint}>
        <Text style={{ color: C.muted, ...menuDetailTextStyle }}>{props.hint}</Text>
      </If>
    </View>
  );
}
