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

import { context, signal, effect, cleanup, View, type JSX, type ViewRef } from 'nsh';
import type { ReadingPlace } from '../readingPlace';
import { resolveThemeCornerRadius, useResolvedTheme } from '@maka-agent/ui';

export type AnchorRequest = { id: string; finish(): void };
type AnchorContext = () => AnchorRequest | null;
type AnchorHighlightContext = (id: string | null) => void;
type ReadingPlaceContext = () => ReadingPlace | null;
// Plugins can bundle their own copy of this component in the shared UI VM.
const slot = Symbol.for('maka.settings.anchor-context');
const highlightSlot = Symbol.for('maka.settings.anchor-highlight-context');
const placeSlot = Symbol.for('maka.settings.reading-place-context');
const shared = globalThis as typeof globalThis & {
  [slot]?: ReturnType<typeof context<AnchorContext>>;
  [highlightSlot]?: ReturnType<typeof context<AnchorHighlightContext>>;
  [placeSlot]?: ReturnType<typeof context<ReadingPlaceContext>>;
};
const target = (shared[slot] ??= context<AnchorContext>(() => null));
const highlightTarget = (shared[highlightSlot] ??= context<AnchorHighlightContext>(() => {}));
const placeTarget = (shared[placeSlot] ??= context<ReadingPlaceContext>(() => null));
export const SettingsAnchorProvider = target.Provider;
export const SettingsReadingPlaceProvider = placeTarget.Provider;
/** The place of the page being drawn; null for a page that always starts at its top. */
export function useSettingsReadingPlace() {
  return placeTarget()();
}
export const SettingsAnchorHighlightProvider = highlightTarget.Provider;
export function useSettingsAnchorHighlight() {
  return highlightTarget();
}

export function SettingsAnchor(props: {
  id: string;
  includes?: readonly string[];
  onReveal?(): void;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const request = target();
  const ready = signal(false);
  const highlighted = signal(false);
  let node: ViewRef | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(timer));
  effect(() => {
    const current = request();
    if (
      !ready() ||
      !node ||
      !current ||
      (current.id !== props.id && !props.includes?.includes(current.id))
    )
      return;
    props.onReveal?.();
    node.reveal({ vertical: 'nearest' });
    highlighted.set(true);
    clearTimeout(timer);
    timer = setTimeout(() => highlighted.set(false), 1000);
    current.finish();
  });
  return (
    <View
      ref={(ref) => {
        node = ref;
      }}
      onLayout={() => ready.set(true)}
    >
      {props.children}
      <If when={highlighted()}>
        <View
          testID={`settings-highlight-${props.id}`}
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            borderWidth: 2,
            borderColor: theme().colors.accent,
            borderRadius: theme().terminal
              ? 0
              : resolveThemeCornerRadius(theme(), { kind: 'tooltip' }),
            pointerEvents: 'none',
          }}
        />
      </If>
    </View>
  );
}
