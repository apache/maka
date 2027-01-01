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
  windowSize,
} from 'nsh';
import { Presence } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { draftFieldFocus, settingsControlFill } from './SettingsPage';
import {
  FONT_WEIGHTS,
  lookRadius,
  lookShadow,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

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

const fieldControlShadow = () => {
  const theme = useResolvedTheme();
  const shadow = theme.terminal ? null : lookShadow(theme.look, theme.dark, 0.5);
  return shadow ? { boxShadow: shadow } : {};
};

const fieldInputTextStyle = () => {
  const theme = useResolvedTheme();
  const touch = useUiShared().isTouchIdiom();
  return {
    fontSize: touch ? 16 : theme.typography.fontSizes.body,
    lineHeight: theme.terminal ? 16 : touch ? 22 : 20,
  };
};

export const settingsFieldInputStyle = (disabled?: boolean) => {
  const theme = useResolvedTheme();
  const touch = useUiShared().isTouchIdiom();
  return {
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.line,
    borderRadius: theme.terminal ? 0 : lookRadius(theme.look, 8),
    backgroundColor: settingsControlFill(),
    color: disabled
      ? theme.surfaces.inline.foregrounds.muted
      : theme.surfaces.inline.foregrounds.text,
    placeholderColor: theme.surfaces.inline.foregrounds.muted,
    paddingHorizontal: theme.terminal ? 0 : 10,
    paddingVertical: theme.terminal ? 0 : 4,
    ...fieldInputTextStyle(),
    ...(theme.terminal || touch
      ? {}
      : { fontSize: theme.typography.fontSizes.secondary, lineHeight: 18 }),
    ...fieldControlShadow(),
  };
};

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
  const theme = () => useResolvedTheme();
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
        minHeight: fieldInputTextStyle().lineHeight + 2 * (windowSize().height < 480 ? 4 : 8) + 2,
      }}
      focusStyle={{ borderColor: theme().colors.accent }}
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
  const theme = () => useResolvedTheme();
  const terminal = platform.idiom === 'terminal';
  const focus = draftFieldFocus(() => !props.readonly && !props.disabled);
  const shakeX = createAnimatedValue(0);
  const displayedError = signal(untracked(() => props.error ?? ''));
  let lastTick = untracked(() => props.errorTick ?? 0);
  const detailTextStyle = () => ({
    fontSize: theme().typography.fontSizes.small,
    lineHeight: terminal ? 16 : 18,
  });
  effect(() => {
    const nextError = props.error ?? '';
    if (nextError.length > 0) displayedError.set(nextError);
    const nextTick = props.errorTick ?? 0;
    const submitFailed = nextError.length > 0 && nextTick > 0 && nextTick !== lastTick;
    lastTick = nextTick;
    if (!submitFailed || terminal || reduceMotion()) return;
    const m = theme().motion;
    shakeX.stop();
    shakeX.set(0);
    void shakeX.keyframes([0, -6, 6, -4, 4, -2, 0], {
      duration: m.shake,
      easing: Easing.bezier(...m.easeCurve),
    });
  });
  cleanup(() => shakeX.stop());
  return (
    <View style={{ gap: 8 }}>
      <Text
        style={{
          color: theme().surfaces.group.foregrounds.secondary,
          fontSize: theme().typography.fontSizes.secondary,
          fontWeight: FONT_WEIGHTS.medium,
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
            ...(props.error ? { borderColor: theme().colors.danger } : {}),
            height: terminal
              ? 16
              : platform.idiom === 'phone' || platform.idiom === 'pad'
                ? 36
                : 28,
            ...(terminal
              ? {}
              : {
                  transition: `border-color ${theme().motion.indicatorIn}ms ${theme().motion.easeOut}`,
                }),
          }}
          focusStyle={{ borderColor: theme().colors.accent }}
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
            : `transition-[opacity,transform] duration-${theme().motion.indicatorIn} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
        }
        startingClass={terminal ? undefined : 'opacity-0 -translate-y-[2px]'}
        endingClass={terminal ? undefined : `opacity-0 duration-${theme().motion.indicatorOut}`}
      >
        <Text
          style={{
            color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
            ...detailTextStyle(),
          }}
        >
          {displayedError()}
        </Text>
      </Presence>
      <If when={props.hint}>
        <Text style={{ color: theme().surfaces.group.foregrounds.muted, ...detailTextStyle() }}>
          {props.hint}
        </Text>
      </If>
    </View>
  );
}
