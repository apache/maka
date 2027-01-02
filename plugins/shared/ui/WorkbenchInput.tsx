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

import { signal, split, type GestureResponderEvent, type InputRef, type JSX } from 'nsh';
import { Input as BaseInput } from 'nsh/base';
import { bindHoldDictationTarget, isHoldDictationListeningEnabled } from './holdDictationBridge';

type BaseInputProps = Parameters<typeof BaseInput>[0];

export type WorkbenchInputProps = BaseInputProps & {
  /** Explicitly disable click-and-hold dictation (for example, revealable secret fields). */
  holdToDictate?: boolean;
};

type InputHoldSnapshot = {
  editEpoch: number;
  selection: { start: number; end: number } | null;
  value: string | undefined;
};

function assignInputRef(refProp: BaseInputProps['ref'], node: InputRef) {
  if (typeof refProp === 'function') refProp(node);
}

/** Standard Workbench text input with optional click-and-hold voice dictation. */
export function WorkbenchInput(props: WorkbenchInputProps): JSX.Element {
  const [own, rest] = split(props, [
    'holdToDictate',
    'ref',
    'onLayout',
    'onChange',
    'onCompositionChange',
    'onSelectionChange',
    'onTouchStartCapture',
    'onTouchMoveCapture',
    'onTouchEndCapture',
    'onTouchCancelCapture',
    'onFocus',
    'onBlur',
    'onKeyPress',
  ]);
  let node: InputRef | null = null;
  let editEpoch = 0;
  const focused = signal(Boolean(rest.autoFocus));
  const composing = signal(false);
  const selection = signal<{ start: number; end: number } | null>(null);

  const holdEnabled = () =>
    own.holdToDictate !== false &&
    !rest.masked &&
    !rest.readonly &&
    !rest.disabled &&
    isHoldDictationListeningEnabled();

  const hold = bindHoldDictationTarget(
    {
      readonly: () => Boolean(rest.readonly),
      masked: () => Boolean(rest.masked) || own.holdToDictate === false,
      disabled: () => Boolean(rest.disabled),
      composing,
      scrollable: () => Boolean(rest.multiline),
      selection,
      captureSnapshot: (): InputHoldSnapshot => ({
        editEpoch,
        selection: selection() ? { ...selection()! } : null,
        value: rest.value,
      }),
      insertText(text, rawSnapshot) {
        const snap = rawSnapshot as InputHoldSnapshot | null;
        if (
          !node ||
          !snap ||
          !focused() ||
          composing() ||
          rest.readonly ||
          rest.masked ||
          own.holdToDictate === false ||
          rest.disabled
        ) {
          return false;
        }
        if (editEpoch !== snap.editEpoch) return false;
        if (snap.value !== undefined && rest.value !== snap.value) return false;
        const curSel = selection();
        if (
          snap.selection &&
          curSel &&
          (curSel.start !== snap.selection.start || curSel.end !== snap.selection.end)
        ) {
          return false;
        }
        node.insertText(text);
        return true;
      },
    },
    holdEnabled,
  );

  const handleLayout: BaseInputProps['onLayout'] = (event) => {
    hold.onLayout(event);
    own.onLayout?.(event);
  };
  const handleChange: BaseInputProps['onChange'] = (event) => {
    editEpoch += 1;
    own.onChange?.(event);
  };
  const handleCompositionChange: BaseInputProps['onCompositionChange'] = (event) => {
    editEpoch += 1;
    composing.set(event.composing);
    own.onCompositionChange?.(event);
  };
  const handleSelectionChange: BaseInputProps['onSelectionChange'] = (event) => {
    selection.set(event);
    own.onSelectionChange?.(event);
  };
  const handleTouchStartCapture = (event: GestureResponderEvent) => {
    focused.set(true);
    hold.onTouchStartCapture(event);
    own.onTouchStartCapture?.(event);
  };
  const handleTouchMoveCapture = (event: GestureResponderEvent) => {
    hold.onTouchMoveCapture(event);
    own.onTouchMoveCapture?.(event);
  };
  const handleTouchEndCapture = (event: GestureResponderEvent) => {
    hold.onTouchEndCapture();
    own.onTouchEndCapture?.(event);
  };
  const handleTouchCancelCapture = (event: GestureResponderEvent) => {
    hold.onTouchCancelCapture();
    own.onTouchCancelCapture?.(event);
  };
  const handleFocus = () => {
    focused.set(true);
    own.onFocus?.();
  };
  const handleBlur = () => {
    focused.set(false);
    editEpoch += 1;
    hold.onBlur();
    own.onBlur?.();
  };
  const handleKeyPress: BaseInputProps['onKeyPress'] = (event) => {
    editEpoch += 1;
    hold.onKeyPress(event.key);
    own.onKeyPress?.(event);
  };

  return (
    <BaseInput
      {...rest}
      ref={(el) => {
        node = el;
        assignInputRef(own.ref, el);
      }}
      onLayout={holdEnabled() ? handleLayout : own.onLayout}
      onChange={holdEnabled() ? handleChange : own.onChange}
      onCompositionChange={holdEnabled() ? handleCompositionChange : own.onCompositionChange}
      onSelectionChange={holdEnabled() ? handleSelectionChange : own.onSelectionChange}
      onTouchStartCapture={holdEnabled() ? handleTouchStartCapture : own.onTouchStartCapture}
      onTouchMoveCapture={holdEnabled() ? handleTouchMoveCapture : own.onTouchMoveCapture}
      onTouchEndCapture={holdEnabled() ? handleTouchEndCapture : own.onTouchEndCapture}
      onTouchCancelCapture={holdEnabled() ? handleTouchCancelCapture : own.onTouchCancelCapture}
      onFocus={holdEnabled() ? handleFocus : own.onFocus}
      onBlur={holdEnabled() ? handleBlur : own.onBlur}
      captureKeys={
        holdEnabled() && hold.shortcut()
          ? Array.isArray(rest.captureKeys)
            ? [...rest.captureKeys, hold.shortcut()!]
            : rest.captureKeys === 'all'
              ? 'all'
              : [hold.shortcut()!]
          : rest.captureKeys
      }
      onKeyDown={
        holdEnabled() && hold.shortcut()
          ? (event) => {
              hold.onKeyDown(event);
              rest.onKeyDown?.(event);
            }
          : rest.onKeyDown
      }
      onKeyUp={
        holdEnabled() && hold.shortcut()
          ? (event) => {
              hold.onKeyUp(event);
              rest.onKeyUp?.(event);
            }
          : rest.onKeyUp
      }
      onKeyPress={holdEnabled() ? handleKeyPress : own.onKeyPress}
    />
  );
}
