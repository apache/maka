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

import { ComposerInput, type ComposerInputRef, type ComposerInputState } from 'maka/host';
import { cleanup, computed, effect, keymap, platform, signal, Text, untracked, View } from 'nsh';
import type { CaretEvent, StyleProp, TextStyle } from 'nsh';
import type { ComposerEditor, EditorKeyOptions } from './ComposerEditor';
import type { ComposerPaste } from '../../../../packages/plugin-sdk/src/composer-view.js';
import { bindHoldDictationTarget, isHoldDictationListeningEnabled } from './holdDictation';
import { Icon } from './Icon';
import { FONT_SIZES, useResolvedTheme, withAlpha } from '@maka-agent/ui';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const COMPOSER_INPUT_STYLE = { flexGrow: 1, flexShrink: 1, minHeight: 0 } as const;

type Selection = { start: number; end: number };
type Props = {
  ref?(node: ComposerEditor): void;
  testID?: string;
  accessibilityLabel: string;
  value: string;
  readonly: boolean;
  sourceId?: string;
  sourceOffset?: number;
  placeholder: string;
  autoFocus: boolean;
  fill?: boolean;
  contentPaddingRight?: number;
  style?: StyleProp<TextStyle>;
  onChange?(event: { value: string }): void;
  onSelectionChange?(event: Selection): void;
  onCaretMove?(event: CaretEvent): void;
  onSubmit?(event: { text: string }): void;
  onOpenSessionReference?(event: { sessionId: string; rootId?: string | null }): void;
  onPaste?(event: ComposerPaste): void;
  onFocus?(): void;
  onBlur?(): void;
  onEscape?(): void;
  onFileDrop?(event: {
    uris: string[];
    files?: { file: File | null; name: string; type: string; size: number; status?: string }[];
  }): void;
  onFileDragEnter?(): void;
  onFileDragLeave?(): void;
};
type Binding = { key: string; action: () => void; options?: EditorKeyOptions };

function styleMaxHeight(style: StyleProp<TextStyle> | undefined): number | undefined {
  if (!style || typeof style !== 'object') return undefined;
  if (Array.isArray(style)) {
    let result: number | undefined;
    for (const item of style) {
      const value = styleMaxHeight(item);
      if (value !== undefined) result = value;
    }
    return result;
  }
  const value = (style as { maxHeight?: unknown }).maxHeight;
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

/** A source-preserving Markdown composer with native reference tokens. */
export function RichInput(props: Props) {
  const native = signal<ComposerInputRef | null>(null);
  const status = signal<ComposerInputState | null>(null);
  const composition = signal(false);
  const liveSelection = signal<Selection>({ start: 0, end: 0 });
  const valueCount = signal(0);
  const theme = () => useResolvedTheme();
  const inputStyle = () => ({
    fontSize: isTouchIdiom() ? 16 : FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : isTouchIdiom() ? 22 : 20,
  });
  let cachedStylesKey = '';
  let cachedStyles: {
    root: { fontSize: number; lineHeight: number; color: string };
    content: { padding: number; paddingRight: number };
    caret: { backgroundColor: string };
    placeholder: { color: string };
    nodes: {
      paragraph: { fontSize: number; lineHeight: number };
      skill: { verticalAlign: 'text-bottom' };
      session: { verticalAlign: 'text-bottom' };
    };
  } | null = null;
  const composerStyles = computed(() => {
    const base = inputStyle();
    const colors = theme().colors;
    const paddingRight = props.contentPaddingRight ?? 0;
    const key = `${base.fontSize}|${base.lineHeight}|${colors.text}|${colors.muted}|${paddingRight}`;
    if (cachedStyles !== null && cachedStylesKey === key) return cachedStyles;
    cachedStylesKey = key;
    cachedStyles = {
      root: { ...base, color: colors.text },
      content: { padding: 0, paddingRight },
      caret: { backgroundColor: colors.text },
      placeholder: { color: colors.muted },
      nodes: {
        paragraph: base,
        skill: { verticalAlign: 'text-bottom' },
        session: { verticalAlign: 'text-bottom' },
      },
    };
    return cachedStyles;
  });
  const height = signal(inputStyle().lineHeight);
  let alive = true;
  let frame: ReturnType<typeof requestAnimationFrame> | undefined;
  const focused = signal(false);
  let focusEpoch = 0;
  const captureKeys = signal<{ key: string; fallback: boolean }[]>([]);
  const bindings = new Map<object, Binding>();
  const keymapBindings = new Map<object, Binding>();
  const keymapRevision = signal(0);
  const refreshKeys = () => {
    const current = new Map<string, Binding>();
    for (const binding of bindings.values()) current.set(binding.key, binding);
    captureKeys.set([
      ...(!props.readonly && !current.has('escape') ? [{ key: 'escape', fallback: false }] : []),
      ...Array.from(current.values(), (binding) => ({
        key: binding.key,
        fallback: binding.options?.fallback ?? false,
      })),
    ]);
  };
  cleanup(() => {
    alive = false;
    bindings.clear();
    keymapBindings.clear();
    if (frame !== undefined) cancelAnimationFrame(frame);
  });
  effect(() => {
    keymapRevision();
    if (!focused()) return;
    for (const binding of keymapBindings.values()) {
      const { fallback: _, ...rest } = binding.options ?? {};
      cleanup(
        keymap.bind(binding.key, binding.action, { when: 'always', overFocused: true, ...rest }),
      );
    }
  });
  effect(() => {
    props.readonly;
    untracked(refreshKeys);
  });
  const bindKey = (key: string, action: () => void, options?: EditorKeyOptions) => {
    // These keystrokes reach the native input instead of RichEditor's key table.
    if (key === 'mod+v' || key === 'alt+v' || key === 'tab') {
      const ticket = {};
      keymapBindings.set(ticket, { key, action, options });
      untracked(() => keymapRevision.set(keymapRevision() + 1));
      return () => {
        if (!alive) return;
        keymapBindings.delete(ticket);
        untracked(() => keymapRevision.set(keymapRevision() + 1));
      };
    }
    const ticket = {};
    bindings.set(ticket, { key, action, options });
    untracked(refreshKeys);
    return () => {
      if (!alive) return;
      bindings.delete(ticket);
      untracked(refreshKeys);
    };
  };
  effect(() => {
    const node = native();
    if (!node) return;
    let current = true;
    void node.status().then(
      (state) => {
        if (current && alive) {
          status.set(state);
          liveSelection.set(state.selection);
          caretMoved();
        }
      },
      (error) => {
        if (current && alive) throw error;
      },
    );
    return () => {
      current = false;
    };
  });
  effect(() => {
    const node = native();
    const state = status();
    if (!node || !state) return;
    untracked(() => {
      props.ref?.({
        anchor: node.node,
        undoableReplace: true,
        focus: () => node.focus(),
        blur: () => node.blur(),
        composing: () => {
          if (!alive) return false;
          // Subscribe to transitions while reading the native state for action guards.
          composition();
          return state.composing;
        },
        replaceRange: (request) => node.replaceRange(request),
        bindKey,
      });
      props.onSelectionChange?.(state.selection);
    });
  });
  effect(() => {
    const node = native();
    if (node && status() && props.autoFocus && !isTouchIdiom()) node.focus();
  });
  const caretMoved = () => {
    if (!props.onCaretMove || frame !== undefined || !alive) return;
    frame = requestAnimationFrame(async () => {
      frame = undefined;
      if (!alive) return;
      const node = native();
      if (!node) return;
      try {
        const pageBounds = await node.caretBounds();
        if (!alive || native() !== node) return;
        if (pageBounds) props.onCaretMove?.({ bounds: pageBounds, pageBounds });
      } catch (error) {
        if (alive) throw error;
      }
    });
  };
  const key = ({ key }: { key: string }) => {
    if (status()?.composing) return;
    const binding = Array.from(bindings.values())
      .reverse()
      .find((binding) => binding.key === key);
    if (binding) binding.action();
    else if (key === 'escape') props.onEscape?.();
  };
  const boxHeight = () => {
    const cap = styleMaxHeight(props.style);
    return cap !== undefined ? Math.min(height(), cap) : height();
  };
  type RichHoldSnapshot = {
    expectedText: string;
    expectedSelection: Selection;
    focusEpoch: number;
  };
  const holdEnabled = () => !props.readonly && isHoldDictationListeningEnabled();
  const hold = bindHoldDictationTarget(
    {
      readonly: () => props.readonly,
      composing: () => Boolean(composition() || status()?.composing),
      scrollable: () => true,
      selection: () => liveSelection(),
      captureSnapshot: (): RichHoldSnapshot => ({
        expectedText: props.value,
        expectedSelection: { ...liveSelection() },
        focusEpoch,
      }),
      async insertText(text, rawSnapshot) {
        const node = native();
        const snap = rawSnapshot as RichHoldSnapshot | null;
        if (
          !node ||
          !snap ||
          !focused() ||
          focusEpoch !== snap.focusEpoch ||
          props.readonly ||
          composition() ||
          status()?.composing
        ) {
          return false;
        }
        return node.replaceRange({
          expectedText: snap.expectedText,
          expectedSelection: snap.expectedSelection,
          start: snap.expectedSelection.start,
          end: snap.expectedSelection.end,
          text,
        });
      },
    },
    holdEnabled,
  );
  return (
    <View
      style={[
        props.style,
        props.fill
          ? { minHeight: inputStyle().lineHeight }
          : { height: boxHeight(), minHeight: inputStyle().lineHeight },
      ]}
      onFileDrop={props.onFileDrop}
      onFileDragEnter={props.onFileDragEnter}
      onFileDragLeave={props.onFileDragLeave}
      onLayout={(event) => {
        hold.onLayout(event);
        caretMoved();
      }}
      onTouchStartCapture={holdEnabled() ? hold.onTouchStartCapture : undefined}
      onTouchMoveCapture={holdEnabled() ? hold.onTouchMoveCapture : undefined}
      onTouchEndCapture={holdEnabled() ? hold.onTouchEndCapture : undefined}
      onTouchCancelCapture={holdEnabled() ? hold.onTouchCancelCapture : undefined}
      captureKeys={holdEnabled() && hold.shortcut() ? [hold.shortcut()!] : undefined}
      onKeyDown={
        holdEnabled()
          ? (event) => {
              hold.onKeyPress(event.key);
              hold.onKeyDown(event);
            }
          : undefined
      }
      onKeyUp={holdEnabled() ? hold.onKeyUp : undefined}
    >
      <ComposerInput
        ref={(node) => native.set(node)}
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        value={props.value}
        sourceId={props.sourceId}
        sourceOffset={props.sourceOffset ?? 0}
        valueCount={valueCount()}
        readOnly={props.readonly}
        pasteFiles={props.onPaste !== undefined}
        placeholder={props.placeholder}
        linkColor={theme().colors.accentText}
        renderReference={({ name, session }) => {
          const open = computed(() => {
            const handler = props.onOpenSessionReference;
            return session && props.readonly && handler ? () => handler(session) : undefined;
          });
          return (
            <View
              role={open() ? 'link' : undefined}
              accessibilityLabel={open() ? name : undefined}
              onPress={open()}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                verticalAlign: 'text-bottom',
                gap: 4,
                paddingHorizontal: props.readonly ? 0 : 4,
                borderRadius: 4,
                backgroundColor: props.readonly
                  ? 'transparent'
                  : withAlpha(theme().colors.accent, 0.13),
                cursor: open() ? 'pointer' : undefined,
                pointerEvents: open() ? 'auto' : 'none',
              }}
            >
              <If when={!session}>
                <Icon name="book" size={13} color={theme().colors.accentText} />
              </If>
              <Text style={{ color: theme().colors.accentText, lineHeight: 16 }}>{name}</Text>
            </View>
          );
        }}
        captureKeys={captureKeys()}
        styles={composerStyles()}
        style={COMPOSER_INPUT_STYLE}
        onContentSizeChange={({ contentSize }) => {
          if (contentSize.height > 0) height.set(contentSize.height);
          caretMoved();
        }}
        onChange={(event) => {
          hold.onKeyPress('change');
          valueCount.set(event.count);
          props.onChange?.({ value: event.value });
          caretMoved();
        }}
        onSelectionChange={(event) => {
          liveSelection.set(event);
          props.onSelectionChange?.(event);
          caretMoved();
        }}
        onCompositionChange={({ composing }) => composition.set(composing)}
        onSubmit={props.onSubmit}
        onKey={(event) => {
          hold.onKeyPress(event.key);
          key(event);
        }}
        onPasteFiles={props.onPaste}
        onFocus={() => {
          focused.set(true);
          props.onFocus?.();
        }}
        onBlur={() => {
          focused.set(false);
          focusEpoch += 1;
          hold.onBlur();
          props.onBlur?.();
        }}
      />
    </View>
  );
}
