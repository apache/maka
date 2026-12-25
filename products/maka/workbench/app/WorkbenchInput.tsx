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

import { signal, split, type InputRef, type JSX } from 'nsh';
import { Input as BaseInput } from 'nsh/base';
import { bindHoldDictationTarget } from './holdDictation';

type BaseInputProps = Parameters<typeof BaseInput>[0];

function assignInputRef(refProp: BaseInputProps['ref'], node: InputRef) {
  if (typeof refProp === 'function') refProp(node);
}

/** Standard Workbench text input with optional click-and-hold voice dictation. */
export function WorkbenchInput(props: BaseInputProps): JSX.Element {
  const [own, rest] = split(props, [
    'ref',
    'onLayout',
    'onCompositionChange',
    'onSelectionChange',
    'onTouchStartCapture',
    'onTouchMoveCapture',
    'onTouchEndCapture',
    'onTouchCancelCapture',
    'onBlur',
    'onKeyPress',
  ]);
  let node: InputRef | null = null;
  const composing = signal(false);
  const selection = signal<{ start: number; end: number } | null>(null);

  const hold = bindHoldDictationTarget({
    readonly: () => Boolean(rest.readonly),
    masked: () => Boolean(rest.masked),
    disabled: () => Boolean(rest.disabled),
    composing,
    scrollable: () => Boolean(rest.multiline),
    selection,
    insertText(text) {
      if (!node || composing() || rest.readonly || rest.masked || rest.disabled) return false;
      node.insertText(text);
      return true;
    },
  });

  return (
    <BaseInput
      {...rest}
      ref={(el) => {
        node = el;
        assignInputRef(own.ref, el);
      }}
      onLayout={(event) => {
        hold.onLayout(event);
        own.onLayout?.(event);
      }}
      onCompositionChange={(event) => {
        composing.set(event.composing);
        own.onCompositionChange?.(event);
      }}
      onSelectionChange={(event) => {
        selection.set(event);
        own.onSelectionChange?.(event);
      }}
      onTouchStartCapture={(event) => {
        hold.onTouchStartCapture(event);
        own.onTouchStartCapture?.(event);
      }}
      onTouchMoveCapture={(event) => {
        hold.onTouchMoveCapture(event);
        own.onTouchMoveCapture?.(event);
      }}
      onTouchEndCapture={(event) => {
        hold.onTouchEndCapture();
        own.onTouchEndCapture?.(event);
      }}
      onTouchCancelCapture={(event) => {
        hold.onTouchCancelCapture();
        own.onTouchCancelCapture?.(event);
      }}
      onBlur={() => {
        hold.onBlur();
        own.onBlur?.();
      }}
      onKeyPress={(event) => {
        hold.onKeyPress(event.key);
        own.onKeyPress?.(event);
      }}
    />
  );
}
