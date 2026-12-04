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
  Scroll,
  signal,
  Text,
  View,
  type InputRef,
  type StyleProp,
  type TextStyle,
  type ViewRef,
  type ViewStyle,
} from 'nsh';
import { Button, Input } from 'nsh/base';
import { randomUuid } from './lib/webRpc';
import { pickBrowserFiles, type PickedBrowserFile } from './webBridge';

export type ComposerInputState = {
  value: string;
  selection: { start: number; end: number };
  composing: boolean;
  count: number;
};

export type ComposerInputRef = {
  node: ViewRef | InputRef | undefined;
  focus(): void;
  blur(): void;
  status(): Promise<ComposerInputState>;
  setSelection(start: number, end?: number): void;
  replaceRange(start: number, end: number, text: string): void;
  insertText(text: string): void;
  contentHeight(): Promise<number | null>;
  caretBounds(): Promise<{ x: number; y: number; width: number; height: number } | null>;
};

export type ComposerInputProps = {
  ref?(node: ComposerInputRef | null): void;
  testID?: string;
  accessibilityLabel?: string;
  value: string;
  sourceId?: string;
  sourceOffset?: number;
  valueCount?: number;
  readOnly?: boolean;
  openSessionReferences?: boolean;
  onOpenSessionReference?(event: { sessionId: string }): void;
  placeholder?: string;
  tokenColor?: string;
  tokenBackgroundColor?: string;
  tokenIcon?: string;
  captureKeys?: { key: string; fallback: boolean }[];
  styles?: {
    root?: TextStyle;
    content?: ViewStyle;
    caret?: ViewStyle;
    placeholder?: TextStyle;
    nodes?: Record<string, TextStyle>;
  };
  style?: StyleProp<ViewStyle>;
  onChange?(event: { value: string; count: number }): void;
  onSelectionChange?(event: { start: number; end: number }): void;
  onCompositionChange?(event: { composing: boolean }): void;
  onSubmit?(event: { text: string }): void;
  onKey?(event: { key: string }): void;
  onPasteFiles?(event: unknown): void;
  onFocus?(): void;
  onBlur?(): void;
};

export function ComposerInput(props: ComposerInputProps) {
  let inputRef: InputRef | undefined;
  let containerRef: ViewRef | undefined;
  let count = props.valueCount ?? 0;
  let selection = { start: props.value.length, end: props.value.length };
  let currentValue = props.value;
  let composing = false;
  let measuredHeight = 24;

  const publishRef = () => {
    const handle: ComposerInputRef = {
      get node() {
        return inputRef ?? containerRef;
      },
      focus() {
        inputRef?.focus();
      },
      blur() {
        inputRef?.blur();
      },
      async status() {
        return { value: currentValue, selection: { ...selection }, composing, count };
      },
      setSelection(start: number, end?: number) {
        const s = Math.max(0, Math.min(start, currentValue.length));
        const e = Math.max(0, Math.min(end ?? s, currentValue.length));
        selection = { start: s, end: e };
        inputRef?.setSelection(s, e);
        props.onSelectionChange?.({ ...selection });
      },
      replaceRange(start: number, end: number, text: string) {
        const s = Math.max(0, Math.min(start, currentValue.length));
        const e = Math.max(s, Math.min(end, currentValue.length));
        const next = currentValue.slice(0, s) + text + currentValue.slice(e);
        currentValue = next;
        count += 1;
        const caret = s + text.length;
        selection = { start: caret, end: caret };
        props.onChange?.({ value: next, count });
        inputRef?.setSelection(caret, caret);
        props.onSelectionChange?.({ ...selection });
      },
      insertText(text: string) {
        handle.replaceRange(selection.start, selection.end, text);
      },
      async contentHeight() {
        return measuredHeight;
      },
      async caretBounds() {
        return null;
      },
    };
    props.ref?.(handle);
  };

  return (
    <View
      ref={(node) => {
        containerRef = node;
        publishRef();
      }}
      onLayout={({ bounds }) => {
        if (bounds.size.height > 0) measuredHeight = bounds.size.height;
      }}
      style={[{ flex: 1, minHeight: 24 }, props.style]}
    >
      <Input
        ref={(node) => {
          inputRef = node;
          publishRef();
        }}
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        multiline
        submitBehavior="submit"
        readonly={Boolean(props.readOnly)}
        value={props.value}
        placeholder={props.placeholder}
        style={[
          {
            flex: 1,
            minHeight: 24,
            maxHeight: 176,
            backgroundColor: 'transparent',
            borderWidth: 0,
            padding: 0,
          },
          props.styles?.root,
        ]}
        onChange={({ value }) => {
          currentValue = value;
          count += 1;
          selection = { start: value.length, end: value.length };
          props.onChange?.({ value, count });
          props.onSelectionChange?.(selection);
        }}
        onSelectionChange={(range) => {
          if (range && typeof range.start === 'number' && typeof range.end === 'number') {
            selection = { start: range.start, end: range.end };
            props.onSelectionChange?.(selection);
          }
        }}
        onCompositionChange={(event) => {
          composing = Boolean(event?.composing);
          props.onCompositionChange?.({ composing });
        }}
        onSubmit={(event) => {
          // Platform Input only emits onSubmit on bare Return when NOT Shift/Alt+Return
          // and NOT during IME composition, preserving newlines and IME candidate selection.
          const text = typeof event?.text === 'string' ? event.text : currentValue;
          currentValue = text;
          if (props.captureKeys?.some((entry) => entry.key === 'enter')) {
            props.onKey?.({ key: 'enter' });
          } else {
            props.onSubmit?.({ text });
          }
        }}
        onKeyPress={(event) => {
          if (composing) return;
          const key = String(event.key ?? '').toLowerCase();
          if (key === 'escape' || key === 'arrowup' || key === 'arrowdown' || key === 'tab') {
            const mapped = key === 'arrowup' ? 'up' : key === 'arrowdown' ? 'down' : key;
            if (props.captureKeys?.some((entry) => entry.key === mapped)) {
              props.onKey?.({ key: mapped });
            }
          }
        }}
        onFocus={props.onFocus}
        onBlur={props.onBlur}
      />
    </View>
  );
}

export type AttachmentPickerClient = {
  uploadBrowserFiles?(
    files: PickedBrowserFile[],
    onStatus?: (status: {
      kind: 'reading' | 'uploading' | 'failed' | 'complete';
      operationId: string;
      name: string;
      error?: string;
    }) => void,
  ): Promise<unknown>;
};

export function AttachmentPicker(props: {
  client?: AttachmentPickerClient;
  label?: string;
  uploadLabel?: string;
  uploadingLabel?: string;
  pathLabel?: string;
  pathPlaceholder?: string;
  visible?: boolean;
  disabled?: boolean;
  textStyle?: StyleProp<TextStyle>;
  borderColor?: string;
  onStatus?(status: unknown): void;
  onPick?(files: PickedBrowserFile[]): void;
}) {
  const busy = signal(false);
  const pick = () => {
    if (props.disabled || busy()) return;
    busy.set(true);
    let reportedByUpload = false;
    void pickBrowserFiles({ multiple: true })
      .then(async (files) => {
        if (files.length === 0) return;
        props.onPick?.(files);
        if (props.client?.uploadBrowserFiles) {
          await props.client.uploadBrowserFiles(files, (status) => {
            if (status.kind === 'failed') reportedByUpload = true;
            props.onStatus?.(status);
          });
        }
      })
      .catch((cause) => {
        if (reportedByUpload) return;
        props.onStatus?.({
          kind: 'failed',
          operationId: randomUuid(),
          name: 'attachment',
          error: cause instanceof Error ? cause.message : String(cause),
        });
      })
      .finally(() => busy.set(false));
  };
  return (
    <If when={props.visible !== false}>
      <Button
        disabled={Boolean(props.disabled) || busy()}
        accessibilityLabel={props.uploadLabel ?? props.label ?? 'Attach files'}
        onPress={pick}
        style={{
          alignSelf: 'flex-start',
          height: 28,
          paddingHorizontal: 10,
          borderRadius: 8,
          borderWidth: props.borderColor ? 1 : 0,
          borderColor: props.borderColor,
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <Text style={[{ fontSize: 13 }, props.textStyle]}>
          {busy()
            ? (props.uploadingLabel ?? 'Uploading…')
            : (props.uploadLabel ?? props.label ?? '+')}
        </Text>
      </Button>
    </If>
  );
}

export function MarkdownFileEditor(props: {
  value?: string;
  readOnly?: boolean;
  onChange?(event: { value: string }): void;
  style?: StyleProp<ViewStyle>;
}) {
  return (
    <View style={[{ flex: 1, minHeight: 0 }, props.style]}>
      <Input
        multiline
        readonly={Boolean(props.readOnly)}
        value={props.value ?? ''}
        onChange={({ value }) => props.onChange?.({ value })}
        style={{ flex: 1, minHeight: 160, backgroundColor: 'transparent' }}
      />
    </View>
  );
}

export function TerminalGrid(props: { text?: string; style?: StyleProp<ViewStyle> }) {
  return (
    <Scroll style={[{ flex: 1, minHeight: 0 }, props.style]}>
      <Text style={{ fontFamily: 'monospace', fontSize: 12 }}>{props.text ?? ''}</Text>
    </Scroll>
  );
}

export function LiveImage(props: { source?: string | null; style?: StyleProp<ViewStyle> }) {
  return <View style={[{ flex: 1, minHeight: 0 }, props.style]} />;
}
