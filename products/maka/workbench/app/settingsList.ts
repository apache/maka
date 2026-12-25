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

import { cleanup, computed, effect, keymap, platform, signal, untracked, type ViewRef } from 'nsh';
import { hasOpenModalSurface } from './ModalDialog';

export function createSettingsList(keys: () => readonly string[], enabled: () => boolean) {
  const terminal = platform.idiom === 'terminal';
  const active = signal<string | null>(null);
  const keyboardActive = signal(terminal);
  const focused = signal(false);
  const rootNode = signal<ViewRef | null>(null);
  const laidOut = signal(false);
  const nodes = new Map<string, ViewRef>();
  const enter = new Map<string, () => void>();
  const focusFrame = signal<ReturnType<typeof requestAnimationFrame> | undefined>(undefined);
  let lastRoot: ViewRef | null = null;
  let hadKeys = false;
  let wasEnabled = false;
  let wasLaidOut = false;
  let userLeftFocus = false;

  const cancelFocusFrame = () => {
    const frame = untracked(focusFrame);
    if (frame !== undefined) {
      cancelAnimationFrame(frame);
      focusFrame.set(undefined);
    }
  };
  cleanup(cancelFocusFrame);

  const selectedKey = () => {
    const key = active();
    return key && keys().includes(key) ? key : null;
  };
  const current = () => selectedKey() ?? keys()[0];
  const focusTarget = (node: ViewRef) => {
    const key = terminal ? current() : selectedKey();
    ((key ? nodes.get(key) : undefined) ?? node).focus();
  };
  const claimInitialFocus = (node: ViewRef) => {
    focusTarget(node);
    cancelFocusFrame();
    // On macOS, focus() issued in the mount batch or as WorkspaceSurface flips
    // display: none -> flex can be dropped by is_key_stop() before layout gives
    // the view a non-zero frame; retry once on the next frame if focus has not
    // landed or been moved elsewhere.
    const frame = requestAnimationFrame(() => {
      focusFrame.set(undefined);
      if (
        rootNode() !== node ||
        focused() ||
        userLeftFocus ||
        !enabled() ||
        hasOpenModalSurface() ||
        keys().length === 0
      )
        return;
      focusTarget(node);
    });
    focusFrame.set(frame);
  };
  const move = (delta: number) => {
    const items = keys();
    if (items.length === 0) return;
    const existing = terminal ? current() : selectedKey();
    const index =
      existing === null || existing === undefined
        ? delta > 0
          ? 0
          : items.length - 1
        : Math.max(0, Math.min(items.length - 1, items.indexOf(existing) + delta));
    const key = items[index];
    if (!key) return;
    keyboardActive.set(true);
    active.set(key);
    nodes.get(key)?.focus();
    nodes.get(key)?.reveal({ vertical: 'nearest' });
  };
  effect(() => {
    const node = rootNode();
    const isEnabled = enabled();
    const hasKeys = keys().length > 0;
    const isLaidOut = laidOut();
    const modal = hasOpenModalSurface();
    const mountedNow = node !== null && node !== lastRoot;
    const becameEnabled = isEnabled && !wasEnabled;
    const loadedKeys = hasKeys && !hadKeys;
    const becameLaidOut = isLaidOut && !wasLaidOut;
    lastRoot = node;
    wasEnabled = isEnabled;
    hadKeys = hasKeys;
    wasLaidOut = isLaidOut;
    if (mountedNow) userLeftFocus = false;
    if (!node || !isEnabled || !hasKeys || modal) {
      cancelFocusFrame();
      return;
    }
    if (
      (mountedNow || becameEnabled || loadedKeys || becameLaidOut) &&
      !untracked(focused) &&
      !userLeftFocus
    ) {
      claimInitialFocus(node);
    }
  });
  // A key can arrive after the row's onFocus but before the parent's onFocusIn.
  // Mount bindings with the focus request and keep their IDs stable through confirmation.
  const listening = computed(
    () =>
      (focused() || focusFrame() !== undefined) &&
      enabled() &&
      !hasOpenModalSurface() &&
      keys().length > 0,
  );
  effect(() => {
    if (!listening()) return;
    const opts = { repeat: true, when: 'notEditing' } as const;
    cleanup(keymap.bind('up', () => focused() && move(-1), opts));
    cleanup(keymap.bind('down', () => focused() && move(1), opts));
    cleanup(
      keymap.bind(
        'enter',
        () => {
          if (!focused()) return;
          const key = terminal ? current() : selectedKey();
          if (key) enter.get(key)?.();
        },
        {
          when: 'notEditing',
        },
      ),
    );
  });
  const onFocus = () => {
    focused.set(true);
    userLeftFocus = false;
    cancelFocusFrame();
  };
  return {
    active: () => (terminal ? current() : keyboardActive() ? selectedKey() : null),
    select(key: string | null) {
      active.set(key);
      if (key === null && !terminal) keyboardActive.set(false);
    },
    onRowFocus(key: string) {
      active.set(key);
      onFocus();
    },
    focus(key: string, highlight = false) {
      if (highlight || terminal) keyboardActive.set(true);
      active.set(key);
      userLeftFocus = false;
      cancelFocusFrame();
      (nodes.get(key) ?? rootNode())?.focus();
    },
    root(node: ViewRef) {
      laidOut.set(false);
      rootNode.set(node);
      cleanup(() => {
        cancelFocusFrame();
        if (rootNode() === node) rootNode.set(null);
        laidOut.set(false);
        focused.set(false);
        if (!terminal) keyboardActive.set(false);
      });
    },
    focusProps: {
      onFocus,
      onFocusIn: onFocus,
      onFocusOut: () => {
        focused.set(false);
        if (!terminal) keyboardActive.set(false);
        if (keys().length > 0 && enabled()) userLeftFocus = true;
        cancelFocusFrame();
      },
      onLayout: ({ bounds }: { bounds: { size: { width: number; height: number } } }) => {
        laidOut.set(bounds.size.width > 0 && bounds.size.height > 0);
      },
    },
    row(key: string, node: ViewRef, open: () => void) {
      nodes.set(key, node);
      enter.set(key, open);
      if (active() === key) node.reveal({ vertical: 'nearest' });
      cleanup(() => {
        nodes.delete(key);
        enter.delete(key);
      });
    },
  };
}
