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
  batch,
  effect,
  Image,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type Bounds,
  type InputRef,
  type JSX,
  type StyleProp,
  type TextStyle,
  type ViewRef,
  type ViewStyle,
} from 'nsh';
import { Input } from 'nsh/base';
import { preserveLineEndings } from './lib/contentDigest';
import { randomUuid } from './lib/webRpc';
import { pickBrowserFiles, type PickedBrowserFile } from './webBridge';

import { Button, C } from '../../workbench/app/ui';

const MAX_COMPOSER_HEIGHT = 176;

export type ComposerInputState = {
  readonly value: string;
  readonly selection: { start: number; end: number };
  readonly composing: boolean;
  readonly count: number;
};

export type ComposerReplacement = {
  start: number;
  end: number;
  text: string;
  expectedText: string;
  expectedSelection: { start: number; end: number };
};

export type ComposerPastePayload = {
  uris: string[];
  files: { name: string; mime: string; data: Uint8Array }[];
  tooLarge?: { name: string }[];
};

export type ComposerInputRef = {
  node: ViewRef | InputRef | undefined;
  focus(): void;
  blur(): void;
  status(): Promise<ComposerInputState>;
  setSelection(start: number, end?: number): void;
  replaceRange(request: ComposerReplacement): Promise<boolean>;
  insertText(text: string): void;
  contentHeight(): Promise<number | null>;
  caretBounds(): Promise<Bounds | null>;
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
  onOpenSessionReference?(event: { sessionId: string; rootId?: string | null }): void;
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
  onContentSizeChange?(event: { contentSize: { width: number; height: number } }): void;
  onChange?(event: { value: string; count: number }): void;
  onSelectionChange?(event: { start: number; end: number }): void;
  onCompositionChange?(event: { composing: boolean }): void;
  onSubmit?(event: { text: string }): void;
  onKey?(event: { key: string }): void;
  onPasteFiles?(event: ComposerPastePayload): void;
  onFocus?(): void;
  onBlur?(): void;
};

export function ComposerInput(props: ComposerInputProps) {
  let inputRef: InputRef | undefined;
  let containerRef: ViewRef | undefined;
  let count = props.valueCount ?? 0;
  let currentValue = props.value;
  let selection = { start: props.value.length, end: props.value.length };
  let composing = false;
  let measuredContentHeight = 0;
  let lastLocalCaret: Bounds | null = null;
  let lastPageCaret: Bounds | null = null;
  const focused = signal(false);

  const lineHeight = () => props.styles?.root?.lineHeight ?? 20;

  // Keep internal shadow in sync when the parent resets or restores the controlled draft.
  effect(() => {
    const next = props.value;
    if (next !== currentValue) {
      currentValue = next;
      const len = next.length;
      if (selection.start > len || selection.end > len) {
        selection = { start: len, end: len };
      }
    }
  });

  // Web Input.onKeyPress only emits printable chars, Backspace, Enter, and Escape — never arrow
  // keys. Bind navigation captureKeys (up/down) via keymap ONLY while this input holds focus so
  // completion menus can be navigated by keyboard without hijacking arrow keys elsewhere.
  effect(() => {
    const keys = (props.captureKeys ?? [])
      .map((entry) => entry.key)
      .filter((key) => key === 'up' || key === 'down');
    if (!focused() || keys.length === 0) return;
    const unbinds = keys.map((key) =>
      keymap.bind(
        key,
        () => {
          if (!composing && focused()) {
            props.onKey?.({ key });
          }
        },
        { when: 'always', repeat: true },
      ),
    );
    return () => {
      for (const unbind of unbinds) unbind();
    };
  });

  const liveState: ComposerInputState = {
    get value() {
      return currentValue;
    },
    get selection() {
      return { ...selection };
    },
    get composing() {
      return composing;
    },
    get count() {
      return count;
    },
  };

  const applyEdit = (start: number, end: number, text: string) => {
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
  };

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
      return liveState;
    },
    setSelection(start: number, end?: number) {
      const s = Math.max(0, Math.min(start, currentValue.length));
      const e = Math.max(0, Math.min(end ?? s, currentValue.length));
      selection = { start: s, end: e };
      inputRef?.setSelection(s, e);
      props.onSelectionChange?.({ ...selection });
    },
    async replaceRange(request: ComposerReplacement): Promise<boolean> {
      if (props.readOnly || composing) return false;
      if (
        currentValue !== request.expectedText ||
        selection.start !== request.expectedSelection.start ||
        selection.end !== request.expectedSelection.end ||
        request.start < 0 ||
        request.start > request.end ||
        request.end > currentValue.length
      ) {
        return false;
      }
      applyEdit(request.start, request.end, request.text);
      return true;
    },
    insertText(text: string) {
      applyEdit(selection.start, selection.end, text);
    },
    async contentHeight() {
      const base = measuredContentHeight > 0 ? measuredContentHeight : lineHeight();
      return Math.min(MAX_COMPOSER_HEIGHT, Math.max(lineHeight(), base));
    },
    async caretBounds(): Promise<Bounds | null> {
      if (lastPageCaret && lastPageCaret.size.height > 0) {
        return lastPageCaret;
      }
      const target = inputRef ?? containerRef;
      const measured = target ? await target.measure() : null;
      if (!measured) return null;
      if (lastLocalCaret && lastLocalCaret.size.height > 0) {
        return {
          origin: {
            x: measured.pagePosition.x + lastLocalCaret.origin.x,
            y: measured.pagePosition.y + lastLocalCaret.origin.y,
          },
          size: { ...lastLocalCaret.size },
        };
      }
      return {
        origin: { ...measured.pagePosition },
        size: { width: 1, height: lineHeight() },
      };
    },
  };

  const publishRef = () => {
    props.ref?.(handle);
  };

  return (
    <View
      ref={(node) => {
        containerRef = node;
        publishRef();
      }}
      style={[{ flex: 1, minHeight: lineHeight() }, props.style]}
    >
      <Input
        ref={(node) => {
          inputRef = node;
          publishRef();
        }}
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        multiline
        submitBehavior={
          (platform.idiom === 'phone' || platform.idiom === 'pad') &&
          !props.captureKeys?.some((entry) => entry.key === 'enter')
            ? 'newline'
            : 'submit'
        }
        pasteBehavior="insert"
        readonly={Boolean(props.readOnly)}
        value={props.value}
        placeholder={props.placeholder}
        style={[
          {
            flex: 1,
            minHeight: lineHeight(),
            maxHeight: MAX_COMPOSER_HEIGHT,
            backgroundColor: 'transparent',
            borderWidth: 0,
            padding: 0,
          },
          props.styles?.root,
        ]}
        onContentSizeChange={({ size }) => {
          if (size.height > 0) {
            measuredContentHeight = size.height;
            const nextHeight = props.readOnly
              ? Math.max(lineHeight(), size.height)
              : Math.min(MAX_COMPOSER_HEIGHT, Math.max(lineHeight(), size.height));
            props.onContentSizeChange?.({ contentSize: { width: size.width, height: nextHeight } });
          }
        }}
        onChange={({ value }) => {
          const prev = currentValue;
          currentValue = value;
          count += 1;
          // Preserve caret position when editing mid-string if selectionChange hasn't fired yet.
          if (selection.start === selection.end && selection.start === prev.length) {
            selection = { start: value.length, end: value.length };
          } else {
            const delta = value.length - prev.length;
            const nextPos = Math.max(0, Math.min(value.length, selection.start + delta));
            selection = { start: nextPos, end: nextPos };
          }
          props.onChange?.({ value, count });
          props.onSelectionChange?.({ ...selection });
        }}
        onSelectionChange={(range) => {
          if (range && typeof range.start === 'number' && typeof range.end === 'number') {
            selection = { start: range.start, end: range.end };
            props.onSelectionChange?.({ ...selection });
          }
        }}
        onCaretMove={(event) => {
          if (event?.bounds) lastLocalCaret = event.bounds;
          if (event?.pageBounds) lastPageCaret = event.pageBounds;
        }}
        onCompositionChange={(event) => {
          composing = Boolean(event?.composing);
          props.onCompositionChange?.({ composing });
        }}
        onPaste={(event) => {
          const rawFiles = event?.files ?? [];
          const uris = event?.uris ?? [];
          const tooLarge = (event?.tooLarge ?? []).map((entry) => ({
            name: entry.name || 'attachment',
          }));
          if (rawFiles.length === 0 && uris.length === 0 && tooLarge.length === 0) return;
          void Promise.all(
            rawFiles.map(async (file) => ({
              name: file.name || 'attachment',
              mime: file.type || 'application/octet-stream',
              data: new Uint8Array(await file.arrayBuffer()),
            })),
          ).then((files) => {
            props.onPasteFiles?.({
              uris,
              files,
              ...(tooLarge.length > 0 ? { tooLarge } : {}),
            });
          });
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
          if (key === 'escape') {
            if (props.captureKeys?.some((entry) => entry.key === 'escape')) {
              props.onKey?.({ key: 'escape' });
            }
          }
        }}
        onFocus={() => {
          focused.set(true);
          props.onFocus?.();
        }}
        onBlur={() => {
          focused.set(false);
          props.onBlur?.();
        }}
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
        <Text style={[{ fontSize: 13, color: C.secondary }, props.textStyle]}>
          {busy()
            ? (props.uploadingLabel ?? 'Uploading…')
            : (props.uploadLabel ?? props.label ?? '+')}
        </Text>
      </Button>
    </If>
  );
}

const MERMAID_FENCE_RE = /```mermaid\s*\r?\n([\s\S]*?)\r?\n```/g;

function extractMermaidBlocks(markdown: string): string[] {
  const blocks: string[] = [];
  for (const match of markdown.matchAll(MERMAID_FENCE_RE)) {
    const body = match[1]?.trim();
    if (body) blocks.push(body);
  }
  return blocks;
}

export function MarkdownFileEditor(props: {
  initialValue?: string;
  value?: string;
  readOnly?: boolean;
  accessibilityLabel?: string;
  linkColor?: string;
  renderDiagram?(source: string): JSX.Element;
  styles?: {
    root?: TextStyle;
    content?: ViewStyle;
    caret?: ViewStyle;
    nodes?: Record<string, TextStyle>;
  };
  style?: StyleProp<ViewStyle>;
  onChange?(event: { value: string }): void;
  onSave?(): void;
  onFind?(): void;
}) {
  // Retain the original line endings (e.g. CRLF) separately so <textarea>'s LF normalization
  // does not rewrite untouched lines across the whole file when saving a small edit.
  let sourceWithEndings = props.initialValue ?? props.value ?? '';
  const text = signal(sourceWithEndings);

  effect(() => {
    if (props.value !== undefined && props.value !== sourceWithEndings) {
      sourceWithEndings = props.value;
      text.set(props.value);
    }
  });

  const diagrams = () => (props.renderDiagram ? extractMermaidBlocks(text()) : []);

  return (
    <View style={[{ flex: 1, minHeight: 0 }, props.style]}>
      <Scroll style={{ flex: 1, minHeight: 0 }}>
        <View style={[{ gap: 12 }, props.styles?.content]}>
          <Input
            accessibilityLabel={props.accessibilityLabel}
            multiline
            readonly={Boolean(props.readOnly)}
            value={text()}
            onChange={({ value }) => {
              const preserved = preserveLineEndings(sourceWithEndings, value);
              sourceWithEndings = preserved;
              text.set(preserved);
              props.onChange?.({ value: preserved });
            }}
            style={[
              {
                flex: 1,
                minHeight: 240,
                backgroundColor: 'transparent',
                borderWidth: 0,
                padding: 0,
              },
              props.styles?.root,
            ]}
          />
          <Each of={diagrams()} key={(source, index) => `${index}:${source}`}>
            {(source) => props.renderDiagram!(source())}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}

export function TerminalGrid(props: { text?: string; style?: StyleProp<ViewStyle> }) {
  return (
    <Scroll style={[{ flex: 1, minHeight: 0 }, props.style]}>
      <Text style={{ fontFamily: 'monospace', fontSize: 12, color: C.text }}>
        {props.text ?? ''}
      </Text>
    </Scroll>
  );
}

export type LiveImageFrame = {
  mimeType: string;
  dataBase64: string;
  width: number;
  height: number;
};

type LiveSlot = {
  id: number;
  uri: string;
};

export function LiveImage(props: {
  frame?: LiveImageFrame | null;
  onLoad?(event: { width: number; height: number }): void;
  onError?(event: { message: string }): void;
  style?: StyleProp<ViewStyle>;
}) {
  let nextId = 0;
  let shown: LiveSlot | null = null;
  let pending: LiveSlot | null = null;
  const shownId = signal<number | null>(null);
  const entries = signal<LiveSlot[]>([]);

  const sync = () => {
    const next: LiveSlot[] = [];
    if (shown) next.push(shown);
    if (pending) next.push(pending);
    batch(() => {
      shownId.set(shown?.id ?? null);
      entries.set(next);
    });
  };

  const clearAll = () => {
    shown = null;
    pending = null;
    sync();
  };

  effect(() => {
    const frame = props.frame;
    untracked(() => {
      if (!frame || !frame.mimeType || !frame.dataBase64) {
        clearAll();
        return;
      }
      nextId += 1;
      pending = {
        id: nextId,
        uri: `data:${frame.mimeType};base64,${frame.dataBase64}`,
      };
      sync();
    });
  });

  return (
    <View
      style={[
        { width: '100%', height: '100%', position: 'relative', overflow: 'hidden' },
        props.style,
      ]}
    >
      <Each of={entries()} key={(entry) => entry.id}>
        {(entry) => {
          const { id, uri } = untracked(entry);
          return (
            <Image
              src={uri}
              fadeDuration={0}
              style={{
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                width: '100%',
                height: '100%',
                objectFit: 'contain',
                pointerEvents: 'none',
                opacity: shownId() === id ? 1 : 0,
              }}
              onLoad={({ size }) => {
                if (pending?.id === id) {
                  shown = pending;
                  pending = null;
                  sync();
                } else if (pending !== null || shown?.id !== id) {
                  return;
                }
                props.onLoad?.({ width: size.width, height: size.height });
              }}
              onError={({ message }) => {
                if (pending?.id === id || (pending === null && shown?.id === id)) {
                  clearAll();
                  props.onError?.({ message });
                } else if (shown?.id === id) {
                  shown = null;
                  sync();
                }
              }}
            />
          );
        }}
      </Each>
    </View>
  );
}
