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

import { cleanup, effect, keymap, signal, type ViewRef } from 'nsh';
import { hasOpenModalSurface } from './ModalDialog';

export function createSettingsList(keys: () => readonly string[], enabled: () => boolean) {
  const active = signal<string | null>(null);
  const focused = signal(false);
  const nodes = new Map<string, ViewRef>();
  const enter = new Map<string, () => void>();
  const current = () => {
    const key = active();
    return key && keys().includes(key) ? key : keys()[0];
  };
  const move = (delta: number) => {
    const items = keys();
    const index = Math.max(0, Math.min(items.length - 1, items.indexOf(current() ?? '') + delta));
    const key = items[index];
    if (!key) return;
    active.set(key);
    nodes.get(key)?.focus();
    nodes.get(key)?.reveal({ vertical: 'nearest' });
  };
  effect(() => {
    if (!focused() || !enabled() || hasOpenModalSurface()) return;
    const opts = { repeat: true, when: 'notEditing' } as const;
    cleanup(keymap.bind('up', () => move(-1), opts));
    cleanup(keymap.bind('down', () => move(1), opts));
    cleanup(keymap.bind('enter', () => enter.get(current() ?? '')?.(), { when: 'notEditing' }));
  });
  return {
    active: current,
    select: active.set,
    focus(key: string) {
      nodes.get(key)?.focus();
    },
    root(node: ViewRef) {
      focused.set(true);
      node.focus();
      cleanup(() => focused.set(false));
    },
    focusProps: {
      onFocusIn: () => focused.set(true),
      onFocusOut: () => focused.set(false),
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
