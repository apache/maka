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

import { context, platform, signal, Storage } from 'nsh';

export type ComposerToolbarWidget =
  | 'permissions'
  | 'workspace'
  | 'usage'
  | 'context'
  | 'role'
  | 'model';
export type ComposerToolbarSlot = ComposerToolbarWidget | 'spacer';
export type ContextUsageDisplay = 'always' | 'high' | 'off';
export type BakaWorkerPillsMode = 'off' | 'when_sidebar_closed' | 'always';
export const DEFAULT_BAKA_WORKER_PILLS_MODE: BakaWorkerPillsMode = 'when_sidebar_closed';

export const DEFAULT_COMPOSER_TOOLBAR_LAYOUT: readonly ComposerToolbarSlot[] = [
  'permissions',
  'workspace',
  'spacer',
  'usage',
  'context',
  'role',
  'model',
];

export const NARROW_COMPOSER_TOOLBAR_WIDTH = 520;

const VALID_SLOTS = new Set<string>(DEFAULT_COMPOSER_TOOLBAR_LAYOUT);
const VALID_CONTEXT_MODES = new Set<string>(['always', 'high', 'off']);
const VALID_BAKA_WORKER_PILLS_MODES = new Set<string>(['off', 'when_sidebar_closed', 'always']);

export function normalizeBakaWorkerPillsMode(raw: unknown): BakaWorkerPillsMode {
  return typeof raw === 'string' && VALID_BAKA_WORKER_PILLS_MODES.has(raw)
    ? (raw as BakaWorkerPillsMode)
    : DEFAULT_BAKA_WORKER_PILLS_MODE;
}

export function normalizeComposerToolbarLayout(raw: unknown): ComposerToolbarSlot[] {
  if (!Array.isArray(raw)) return [...DEFAULT_COMPOSER_TOOLBAR_LAYOUT];
  const seen = new Set<ComposerToolbarSlot>();
  const kept: ComposerToolbarSlot[] = [];
  for (const entry of raw) {
    if (typeof entry !== 'string' || !VALID_SLOTS.has(entry)) continue;
    const slot = entry as ComposerToolbarSlot;
    if (seen.has(slot)) continue;
    seen.add(slot);
    kept.push(slot);
  }
  if (!kept.length) return [...DEFAULT_COMPOSER_TOOLBAR_LAYOUT];
  for (const slot of DEFAULT_COMPOSER_TOOLBAR_LAYOUT) {
    if (!seen.has(slot)) kept.push(slot);
  }
  return kept;
}

export function moveComposerToolbarSlot(
  layout: readonly ComposerToolbarSlot[],
  widget: ComposerToolbarWidget,
  targetIndex: number,
): ComposerToolbarSlot[] {
  const from = layout.indexOf(widget);
  if (from === -1) return [...layout];
  const next = [...layout];
  next.splice(from, 1);
  const adjusted = targetIndex > from ? targetIndex - 1 : targetIndex;
  next.splice(Math.max(0, Math.min(next.length, adjusted)), 0, widget);
  return next;
}

export function stepComposerToolbarSlot(
  layout: readonly ComposerToolbarSlot[],
  widget: ComposerToolbarWidget,
  delta: -1 | 1,
): ComposerToolbarSlot[] {
  const from = layout.indexOf(widget);
  const to = from + delta;
  if (from === -1 || to < 0 || to >= layout.length) return [...layout];
  const next = [...layout];
  next.splice(to, 0, next.splice(from, 1)[0]!);
  return next;
}

export function isDefaultComposerToolbarLayout(layout: readonly ComposerToolbarSlot[]): boolean {
  return (
    layout.length === DEFAULT_COMPOSER_TOOLBAR_LAYOUT.length &&
    layout.every((slot, index) => slot === DEFAULT_COMPOSER_TOOLBAR_LAYOUT[index])
  );
}

const STORAGE_KEY = 'composer-toolbar';
type Field = 'layout' | 'contextUsage' | 'usageLimits' | 'rolePicker' | 'bakaWorkerPills';

function createComposerToolbarOwner() {
  const supported = platform.idiom !== 'terminal';
  const layout = signal<ComposerToolbarSlot[]>([...DEFAULT_COMPOSER_TOOLBAR_LAYOUT]);
  const contextUsage = signal<ContextUsageDisplay>('always');
  const usageLimits = signal(true);
  const rolePicker = signal(true);
  const bakaWorkerPills = signal<BakaWorkerPillsMode>(
    supported ? DEFAULT_BAKA_WORKER_PILLS_MODE : 'off',
  );

  const dirty = new Set<Field>();
  let loading: Promise<void> | null = null;
  let initialized = false;
  let malformed: string | null = null;
  let saving: Promise<void> | null = null;
  let queued = false;

  const persist = () => {
    queued = true;
    if (saving) return;
    saving = Promise.resolve().then(async () => {
      try {
        await owner.initialize();
        if (!initialized) return;
        while (queued) {
          queued = false;
          const payload = JSON.stringify({
            layout: layout(),
            contextUsage: contextUsage(),
            usageLimits: usageLimits(),
            rolePicker: rolePicker(),
            bakaWorkerPills: bakaWorkerPills(),
          });
          try {
            if (malformed !== null) {
              await Storage.setItem(`${STORAGE_KEY}.invalid`, malformed);
              malformed = null;
            }
            await Storage.setItem(STORAGE_KEY, payload);
          } catch (reason) {
            console.error('Saving composer toolbar preferences', reason);
          }
        }
      } finally {
        saving = null;
      }
    });
  };

  const setLayout = (next: readonly ComposerToolbarSlot[]) => {
    dirty.add('layout');
    layout.set(normalizeComposerToolbarLayout(next));
    persist();
  };

  const owner = {
    supported,
    layout: () => layout(),
    contextUsage: () => contextUsage(),
    usageLimits: () => usageLimits(),
    rolePicker: () => rolePicker(),
    bakaWorkerPills: () => bakaWorkerPills(),
    setLayout,
    moveWidget(widget: ComposerToolbarWidget, targetIndex: number) {
      setLayout(moveComposerToolbarSlot(layout(), widget, targetIndex));
    },
    stepWidget(widget: ComposerToolbarWidget, delta: -1 | 1) {
      setLayout(stepComposerToolbarSlot(layout(), widget, delta));
    },
    resetLayout() {
      setLayout(DEFAULT_COMPOSER_TOOLBAR_LAYOUT);
    },
    chooseContextUsage(mode: ContextUsageDisplay) {
      if (!VALID_CONTEXT_MODES.has(mode)) return;
      dirty.add('contextUsage');
      contextUsage.set(mode);
      persist();
    },
    setUsageLimits(enabled: boolean) {
      dirty.add('usageLimits');
      usageLimits.set(enabled);
      persist();
    },
    setRolePicker(enabled: boolean) {
      dirty.add('rolePicker');
      rolePicker.set(enabled);
      persist();
    },
    chooseBakaWorkerPills(mode: BakaWorkerPillsMode) {
      if (!VALID_BAKA_WORKER_PILLS_MODES.has(mode)) return;
      dirty.add('bakaWorkerPills');
      bakaWorkerPills.set(mode);
      persist();
    },
    whenIdle: () => saving ?? Promise.resolve(),
    initialize(): Promise<void> {
      if (!supported) return Promise.resolve();
      if (loading) return loading;
      if (initialized) return Promise.resolve();
      loading = Storage.getItem(STORAGE_KEY)
        .then((raw) => {
          let parsed: Record<string, unknown> = {};
          if (raw !== null) {
            try {
              parsed = JSON.parse(raw);
              if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
                throw new Error('Invalid composer toolbar preferences');
              }
            } catch (reason) {
              console.error('Parsing composer toolbar preferences', reason);
              malformed = raw;
              parsed = {};
            }
          }
          if (!dirty.has('layout') && 'layout' in parsed) {
            layout.set(normalizeComposerToolbarLayout(parsed.layout));
          }
          if (
            !dirty.has('contextUsage') &&
            typeof parsed.contextUsage === 'string' &&
            VALID_CONTEXT_MODES.has(parsed.contextUsage)
          ) {
            contextUsage.set(parsed.contextUsage as ContextUsageDisplay);
          }
          if (!dirty.has('usageLimits') && typeof parsed.usageLimits === 'boolean') {
            usageLimits.set(parsed.usageLimits);
          }
          if (!dirty.has('rolePicker') && typeof parsed.rolePicker === 'boolean') {
            rolePicker.set(parsed.rolePicker);
          }
          if (!dirty.has('bakaWorkerPills') && 'bakaWorkerPills' in parsed) {
            bakaWorkerPills.set(normalizeBakaWorkerPillsMode(parsed.bakaWorkerPills));
          }
          initialized = true;
          if (queued) persist();
        })
        .catch((reason) => console.error('Loading composer toolbar preferences', reason))
        .finally(() => {
          loading = null;
        });
      return loading;
    },
  };
  return owner;
}

// Independent UI bundles share the window owner, including its in-flight reads and writes.
const OWNER = Symbol.for('maka.composerToolbar');
const shared = globalThis as { [OWNER]?: ReturnType<typeof createComposerToolbarOwner> };
export const composerToolbar = (shared[OWNER] ??= createComposerToolbarOwner());
export const initializeComposerToolbar = composerToolbar.initialize;

const COMPACT_CONTEXT = Symbol.for('maka.composerToolbarCompact');
const sharedCompact = globalThis as {
  [COMPACT_CONTEXT]?: ReturnType<typeof context<() => boolean>>;
};
const toolbarCompactContext = (sharedCompact[COMPACT_CONTEXT] ??= context<() => boolean>(
  () => false,
));
export const ToolbarCompactProvider = toolbarCompactContext.Provider;
export function useToolbarCompact(): boolean {
  return toolbarCompactContext()();
}
