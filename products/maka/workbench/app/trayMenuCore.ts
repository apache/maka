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

export const TRAY_MENU_CONFIG_VERSION = 1 as const;
export const TRAY_MENU_STORAGE_KEY = 'tray-menu-preferences';
export const MAX_INLINE_TRAY_TOOLS = 5;
export const MORE_TRAY_TOOLS_SYMBOL = 'ellipsis.circle';
export const DEFAULT_TRAY_TOOL_SYMBOL = 'bolt';
export const FLOATING_CAPSULE_HIDE_SYMBOL = 'eye.slash';
export const FLOATING_CAPSULE_SHOW_SYMBOL = 'eye';

export type TrayClickMode = 'menu' | 'focus' | 'quick-launcher';

export const ALL_TRAY_SYSTEM_ACTIONS = [
  'open-maka',
  'new-conversation',
  'quick-launcher',
  'maka-baka',
  'settings',
  'customize-menu',
  'check-updates',
  'restart',
  'quit',
] as const;

export type TraySystemActionId = (typeof ALL_TRAY_SYSTEM_ACTIONS)[number];

export const TRAY_SYSTEM_ACTION_SYMBOLS: Readonly<Record<TraySystemActionId, string>> = {
  'open-maka': 'macwindow',
  'new-conversation': 'square.and.pencil',
  'quick-launcher': 'command',
  'maka-baka': 'sparkles',
  settings: 'gearshape',
  'customize-menu': 'slider.horizontal.3',
  'check-updates': 'arrow.triangle.2.circlepath',
  restart: 'arrow.clockwise',
  quit: 'power',
};

export const TRAY_TOOL_SYMBOLS: Readonly<Record<string, string>> = {
  'screenshot-ui/tool/capture': 'camera.viewfinder',
  'clipboard-history-ui/tool/history': 'doc.on.clipboard',
  'quick-notes-ui/tool/notes': 'note.text',
  'quick-notes-ui/todos/todos': 'checklist',
  'calculator-ui/tool/calc': 'plus.forwardslash.minus',
  'quick-library-ui/links/links': 'link',
  'quick-library-ui/snippets/snippets': 'chevron.left.forwardslash.chevron.right',
  'quick-chat-ui/tool/baka': 'sparkles',
  'quick-chat-ui/tool/sessions': 'bubble.left.and.bubble.right',
  'quick-qa-ui/tool/history': 'questionmark.circle',
  'dictation-ui/tool/start': 'mic',
  'applications-ui/tool/search': 'square.grid.2x2',
  'file-search-ui/tool/search': 'doc.text.magnifyingglass',
  'symbols-ui/tool/symbols': 'number',
};

export function traySystemActionSymbol(id: TraySystemActionId, os = 'macos'): string | undefined {
  return os === 'macos' ? TRAY_SYSTEM_ACTION_SYMBOLS[id] : undefined;
}

export function trayToolSymbol(key: string, os = 'macos'): string | undefined {
  if (os !== 'macos') return undefined;
  return TRAY_TOOL_SYMBOLS[key] ?? DEFAULT_TRAY_TOOL_SYMBOL;
}

const PROTECTED_TRAY_SYSTEM_ACTION: TraySystemActionId = 'quit';

export type TrayMenuEntry =
  | { readonly kind: 'system'; readonly id: TraySystemActionId }
  | { readonly kind: 'tool'; readonly key: string }
  | { readonly kind: 'separator'; readonly id: string };

export interface TrayMenuConfig {
  readonly version: typeof TRAY_MENU_CONFIG_VERSION;
  readonly clickMode: TrayClickMode;
  readonly items: readonly TrayMenuEntry[];
}

export type TrayUpdateMenuState =
  | 'hidden'
  | 'check'
  | 'checking'
  | 'downloading'
  | 'ready'
  | 'installing';

export interface TrayQuickToolDescriptor {
  readonly key: string;
  readonly title: string;
  readonly pluginTitle?: string;
  readonly shortcut?: string;
}

export type NativeTrayMenuItem =
  | { readonly type: 'separator' }
  | {
      readonly label: string;
      readonly shortcut?: string;
      readonly symbol?: string;
      readonly disabled?: boolean;
      readonly onSelect?: () => void;
      readonly submenu?: readonly NativeTrayMenuItem[];
    };

interface TrayMenuBuildContext {
  readonly os?: string;
  readonly appReady: boolean;
  readonly canRestart?: boolean;
  readonly quickToolsEnabled: boolean;
  readonly launcherShortcut?: string;
  readonly updateState: TrayUpdateMenuState;
  readonly tools: readonly TrayQuickToolDescriptor[];
  readonly systemLabel: (id: TraySystemActionId) => string;
  readonly updateLabel: (state: Exclude<TrayUpdateMenuState, 'hidden'>) => string;
  readonly moreToolsLabel?: string;
  readonly maxInlineTools?: number;
  readonly floatingCapsule?: {
    readonly hidden: boolean;
    readonly label: string;
    readonly toggle: () => void;
  } | null;
  readonly runSystem: (id: TraySystemActionId) => void;
  readonly runTool: (key: string) => void;
}

const VALID_SYSTEM_ACTIONS = new Set<string>(ALL_TRAY_SYSTEM_ACTIONS);
const VALID_CLICK_MODES = new Set<string>(['menu', 'focus', 'quick-launcher']);

// Mirrors nsh-core::desktop::Shortcut::parse so Tray.set never throws on damaged shortcuts.
const NAMED_SHORTCUT_KEYS = new Set([
  'enter',
  'return',
  'escape',
  'esc',
  'tab',
  'space',
  'backspace',
  'delete',
  'del',
  'insert',
  'up',
  'arrowup',
  'down',
  'arrowdown',
  'left',
  'arrowleft',
  'right',
  'arrowright',
  'home',
  'end',
  'pageup',
  'pagedown',
  'plus',
  'minus',
]);
const SHIFTED_US_CHARS = new Set('~!@#$%^&*()_+{}|:"<>?');

export function sanitizeTrayMenuShortcut(
  shortcut: string | undefined,
  os = 'macos',
): string | undefined {
  if (typeof shortcut !== 'string' || shortcut.length === 0) return undefined;
  if (/\s/.test(shortcut)) return undefined;
  const lower = shortcut.toLowerCase();
  if (lower === '+' || lower.endsWith('++')) return undefined;
  const lastPlus = lower.lastIndexOf('+');
  const mods = lastPlus === -1 ? [] : lower.slice(0, lastPlus).split('+');
  const key = lastPlus === -1 ? lower : lower.slice(lastPlus + 1);
  if (key.length === 0) return undefined;

  const modIsMeta = os === 'macos';
  const seen = new Set<'ctrl' | 'alt' | 'shift' | 'meta'>();
  for (const mod of mods) {
    let flag: 'ctrl' | 'alt' | 'shift' | 'meta' | null = null;
    if (mod === 'ctrl' || mod === 'control') flag = 'ctrl';
    else if (mod === 'alt' || mod === 'option' || mod === 'opt') flag = 'alt';
    else if (mod === 'shift') flag = 'shift';
    else if (
      mod === 'cmd' ||
      mod === 'command' ||
      mod === 'meta' ||
      mod === 'super' ||
      mod === 'win'
    )
      flag = 'meta';
    else if (mod === 'mod' || mod === 'cmdorctrl' || mod === 'commandorcontrol')
      flag = modIsMeta ? 'meta' : 'ctrl';
    if (!flag || seen.has(flag)) return undefined;
    seen.add(flag);
  }

  if (NAMED_SHORTCUT_KEYS.has(key)) return shortcut;
  if (/^f([1-9]|1[0-9]|2[0-4])$/.test(key)) return shortcut;
  if (key.length === 1) {
    const code = key.charCodeAt(0);
    if (code >= 0x21 && code <= 0x7e && !SHIFTED_US_CHARS.has(key)) return shortcut;
  }
  return undefined;
}

export function defaultTrayClickMode(os: string): TrayClickMode {
  return os === 'macos' ? 'menu' : 'focus';
}

export interface TrayWindowTarget {
  state(): {
    readonly visible: boolean;
    readonly minimized: boolean;
    readonly focused: boolean;
  } | null;
  focus(): void;
  hide(): void;
}

export function resolveEffectiveTrayClickMode(
  mode: TrayClickMode,
  context: { readonly appReady: boolean; readonly quickToolsEnabled: boolean },
): TrayClickMode {
  if (mode === 'quick-launcher' && (!context.appReady || !context.quickToolsEnabled)) {
    return 'menu';
  }
  return mode;
}

const TRAY_LAUNCHER_BLUR_SUPPRESS_MS = 300;

export function activateTrayMainWindow(win: TrayWindowTarget, os: string): void {
  if (os === 'macos') {
    const state = win.state();
    if (state && state.visible && !state.minimized && state.focused) {
      win.hide();
      return;
    }
  }
  win.focus();
}

export function shouldSuppressTrayLauncherReopen(
  lastBlurCloseAt: number | null,
  now: number,
  windowMs = TRAY_LAUNCHER_BLUR_SUPPRESS_MS,
): boolean {
  return lastBlurCloseAt !== null && now >= lastBlurCloseAt && now - lastBlurCloseAt <= windowMs;
}

export function resolveTrayOnClick(
  mode: TrayClickMode,
  context: {
    readonly appReady: boolean;
    readonly quickToolsEnabled: boolean;
    readonly toggleWindow: () => void;
    readonly toggleLauncher: () => void;
  },
): (() => void) | undefined {
  const effective = resolveEffectiveTrayClickMode(mode, context);
  if (effective === 'menu') return undefined;
  if (effective === 'focus') return context.toggleWindow;
  return context.toggleLauncher;
}

function defaultTrayMenuItems(): TrayMenuEntry[] {
  return [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'new-conversation' },
    { kind: 'system', id: 'quick-launcher' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'tool', key: 'screenshot-ui/tool/capture' },
    { kind: 'tool', key: 'clipboard-history-ui/tool/history' },
    { kind: 'tool', key: 'quick-notes-ui/tool/notes' },
    { kind: 'separator', id: 'sep-2' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'customize-menu' },
    { kind: 'system', id: 'restart' },
    { kind: 'system', id: 'quit' },
  ];
}

export function defaultTrayMenuConfig(os: string): TrayMenuConfig {
  return {
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: defaultTrayClickMode(os),
    items: defaultTrayMenuItems(),
  };
}

export function trayMenuEntryKey(entry: TrayMenuEntry): string {
  switch (entry.kind) {
    case 'system':
      return `system:${entry.id}`;
    case 'tool':
      return `tool:${entry.key}`;
    case 'separator':
      return `separator:${entry.id}`;
  }
}

export function isProtectedTrayMenuEntry(entry: TrayMenuEntry): boolean {
  return entry.kind === 'system' && entry.id === PROTECTED_TRAY_SYSTEM_ACTION;
}

function nextTraySeparatorId(items: readonly TrayMenuEntry[]): string {
  const used = new Set<string>();
  for (const item of items) {
    if (item.kind === 'separator') used.add(item.id);
  }
  let index = 1;
  while (used.has(`sep-${index}`)) index += 1;
  return `sep-${index}`;
}

function collapseTraySeparators(items: readonly TrayMenuEntry[]): TrayMenuEntry[] {
  const result: TrayMenuEntry[] = [];
  for (const item of items) {
    if (item.kind === 'separator') {
      if (result.length === 0 || result[result.length - 1]?.kind === 'separator') continue;
      result.push(item);
      continue;
    }
    result.push(item);
  }
  while (result.length > 0 && result[result.length - 1]?.kind === 'separator') {
    result.pop();
  }
  return result;
}

function hasValidSeparatorPlacement(items: readonly TrayMenuEntry[]): boolean {
  if (items.length === 0) return true;
  if (items[0]?.kind === 'separator' || items[items.length - 1]?.kind === 'separator') {
    return false;
  }
  for (let i = 1; i < items.length; i += 1) {
    if (items[i]?.kind === 'separator' && items[i - 1]?.kind === 'separator') {
      return false;
    }
  }
  return true;
}

function normalizeTrayClickMode(raw: unknown, os: string): TrayClickMode {
  return typeof raw === 'string' && VALID_CLICK_MODES.has(raw)
    ? (raw as TrayClickMode)
    : defaultTrayClickMode(os);
}

const LEGACY_TRAY_TOOL_KEYS: Readonly<Record<string, string>> = {
  'quick-chat-ui/tool/bot': 'quick-chat-ui/tool/baka',
  'conversations-ui/quickConversations/bot': 'quick-chat-ui/tool/baka',
  'maka.quick-chat/bot': 'maka.quick-chat/baka',
};

function migrateLegacyTrayMenuItems(raw: unknown): { items: unknown; migrated: boolean } {
  if (!Array.isArray(raw)) return { items: raw, migrated: false };
  let migrated = false;
  const next = raw.map((candidate) => {
    if (!candidate || typeof candidate !== 'object') return candidate;
    const record = candidate as Record<string, unknown>;
    if (record.kind === 'system' && record.id === 'maka-bot') {
      migrated = true;
      return { ...record, id: 'maka-baka' };
    }
    if (record.kind === 'tool' && typeof record.key === 'string') {
      const mapped = LEGACY_TRAY_TOOL_KEYS[record.key.trim()];
      if (mapped) {
        migrated = true;
        return { ...record, key: mapped };
      }
    }
    return candidate;
  });
  return { items: migrated ? next : raw, migrated };
}

export function normalizeTrayMenuItems(raw: unknown): TrayMenuEntry[] {
  if (!Array.isArray(raw)) return defaultTrayMenuItems();
  const seenSystem = new Set<TraySystemActionId>();
  const seenTools = new Set<string>();
  const seenSeparators = new Set<string>();
  const kept: TrayMenuEntry[] = [];
  let sepCounter = 1;
  const allocateSeparatorId = (preferred?: string): string => {
    if (preferred && !seenSeparators.has(preferred)) {
      seenSeparators.add(preferred);
      return preferred;
    }
    while (seenSeparators.has(`sep-${sepCounter}`)) sepCounter += 1;
    const id = `sep-${sepCounter}`;
    seenSeparators.add(id);
    sepCounter += 1;
    return id;
  };

  for (const candidate of raw) {
    if (!candidate || typeof candidate !== 'object') continue;
    const record = candidate as Record<string, unknown>;
    if (record.kind === 'system') {
      if (typeof record.id !== 'string' || !VALID_SYSTEM_ACTIONS.has(record.id)) continue;
      const id = record.id as TraySystemActionId;
      if (seenSystem.has(id)) continue;
      seenSystem.add(id);
      kept.push({ kind: 'system', id });
      continue;
    }
    if (record.kind === 'tool') {
      if (typeof record.key !== 'string') continue;
      const key = record.key.trim();
      if (!key || seenTools.has(key)) continue;
      seenTools.add(key);
      kept.push({ kind: 'tool', key });
      continue;
    }
    if (record.kind === 'separator') {
      const preferred =
        typeof record.id === 'string' && record.id.trim().length > 0 ? record.id.trim() : undefined;
      kept.push({ kind: 'separator', id: allocateSeparatorId(preferred) });
    }
  }

  const collapsed = collapseTraySeparators(kept);
  if (!seenSystem.has(PROTECTED_TRAY_SYSTEM_ACTION)) {
    collapsed.push({ kind: 'system', id: PROTECTED_TRAY_SYSTEM_ACTION });
  }
  return collapsed;
}

export function serializeTrayMenuConfig(config: TrayMenuConfig): string {
  return JSON.stringify({
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: config.clickMode,
    items: config.items,
  });
}

function sameTrayMenuEntry(left: TrayMenuEntry, right: TrayMenuEntry): boolean {
  if (left.kind !== right.kind) return false;
  if (left.kind === 'system' && right.kind === 'system') return left.id === right.id;
  if (left.kind === 'tool' && right.kind === 'tool') return left.key === right.key;
  if (left.kind === 'separator' && right.kind === 'separator') return left.id === right.id;
  return false;
}

function sameTrayMenuItems(
  left: readonly TrayMenuEntry[],
  right: readonly TrayMenuEntry[],
): boolean {
  return (
    left.length === right.length &&
    left.every((entry, index) => sameTrayMenuEntry(entry, right[index]!))
  );
}

function sameTrayMenuConfig(left: TrayMenuConfig, right: TrayMenuConfig): boolean {
  return (
    left.version === right.version &&
    left.clickMode === right.clickMode &&
    sameTrayMenuItems(left.items, right.items)
  );
}

export function isDefaultTrayMenuConfig(config: TrayMenuConfig, os: string): boolean {
  const baseline = defaultTrayMenuConfig(os);
  if (config.clickMode !== baseline.clickMode || config.items.length !== baseline.items.length) {
    return false;
  }
  return config.items.every((entry, index) => {
    const expected = baseline.items[index]!;
    if (entry.kind !== expected.kind) return false;
    if (entry.kind === 'separator') return true;
    return sameTrayMenuEntry(entry, expected);
  });
}

export function hasTraySystemAction(
  items: readonly TrayMenuEntry[],
  id: TraySystemActionId,
): boolean {
  return items.some((entry) => entry.kind === 'system' && entry.id === id);
}

export function hasTrayToolAction(items: readonly TrayMenuEntry[], key: string): boolean {
  return items.some((entry) => entry.kind === 'tool' && entry.key === key);
}

function findTrayToolInsertIndex(items: readonly TrayMenuEntry[]): number {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    if (items[i]?.kind === 'tool') return i + 1;
  }
  for (let i = 0; i < items.length; i += 1) {
    if (items[i]?.kind === 'separator') return i + 1;
  }
  const last = items[items.length - 1];
  if (last && isProtectedTrayMenuEntry(last)) return items.length - 1;
  return items.length;
}

export function addTrayMenuItem(
  items: readonly TrayMenuEntry[],
  entry: Extract<TrayMenuEntry, { kind: 'system' | 'tool' }>,
): TrayMenuEntry[] {
  if (entry.kind === 'system' && hasTraySystemAction(items, entry.id)) return [...items];
  if (entry.kind === 'tool') {
    const key = entry.key.trim();
    if (!key || hasTrayToolAction(items, key)) return [...items];
    const next = [...items];
    next.splice(findTrayToolInsertIndex(next), 0, { kind: 'tool', key });
    return normalizeTrayMenuItems(next);
  }
  const next = [...items];
  const last = next[next.length - 1];
  if (last && isProtectedTrayMenuEntry(last)) {
    next.splice(next.length - 1, 0, entry);
  } else {
    next.push(entry);
  }
  return normalizeTrayMenuItems(next);
}

export function removeTrayMenuItem(
  items: readonly TrayMenuEntry[],
  index: number,
): TrayMenuEntry[] {
  if (index < 0 || index >= items.length) return [...items];
  const target = items[index];
  if (!target || isProtectedTrayMenuEntry(target)) return [...items];
  const next = items.filter((_, i) => i !== index);
  return normalizeTrayMenuItems(next);
}

export function moveTrayMenuItem(
  items: readonly TrayMenuEntry[],
  index: number,
  delta: -1 | 1,
): TrayMenuEntry[] {
  const target = index + delta;
  if (index < 0 || index >= items.length || target < 0 || target >= items.length) {
    return [...items];
  }
  const current = items[index];
  if (!current) return [...items];

  const adjacent = [...items];
  const [moved] = adjacent.splice(index, 1);
  if (!moved) return [...items];
  adjacent.splice(target, 0, moved);
  if (hasValidSeparatorPlacement(adjacent)) {
    return adjacent;
  }

  // Separators cannot move to leading, trailing, or adjacent-separator positions.
  if (current.kind === 'separator') {
    return [...items];
  }

  // For non-separators blocked by a single-item group boundary, swap with the next non-separator
  // in the requested direction so items stay freely reorderable without producing invalid dividers.
  for (
    let swapIndex = target + delta;
    swapIndex >= 0 && swapIndex < items.length;
    swapIndex += delta
  ) {
    if (items[swapIndex]?.kind === 'separator') continue;
    const swapped = [...items];
    const other = swapped[swapIndex]!;
    swapped[swapIndex] = current;
    swapped[index] = other;
    if (hasValidSeparatorPlacement(swapped)) {
      return swapped;
    }
    break;
  }

  return [...items];
}

export function canMoveTrayMenuItem(
  items: readonly TrayMenuEntry[],
  index: number,
  delta: -1 | 1,
): boolean {
  return !sameTrayMenuItems(items, moveTrayMenuItem(items, index, delta));
}

function findSeparatorInsertIndex(items: readonly TrayMenuEntry[]): number {
  for (let i = items.length - 1; i >= 1; i -= 1) {
    if (items[i]?.kind !== 'separator' && items[i - 1]?.kind !== 'separator') {
      return i;
    }
  }
  return -1;
}

export function canInsertTraySeparator(items: readonly TrayMenuEntry[]): boolean {
  return findSeparatorInsertIndex(items) !== -1;
}

export function insertTraySeparator(items: readonly TrayMenuEntry[]): TrayMenuEntry[] {
  const index = findSeparatorInsertIndex(items);
  if (index === -1) return [...items];
  const next = [...items];
  next.splice(index, 0, { kind: 'separator', id: nextTraySeparatorId(items) });
  return next;
}

function isSystemActionAvailable(id: TraySystemActionId, context: TrayMenuBuildContext): boolean {
  switch (id) {
    case 'open-maka':
    case 'quit':
      return true;
    case 'restart':
      return Boolean(context.canRestart);
    case 'new-conversation':
    case 'maka-baka':
    case 'settings':
    case 'customize-menu':
      return context.appReady;
    case 'quick-launcher':
      return context.appReady && context.quickToolsEnabled;
    case 'check-updates':
      return context.appReady && context.updateState !== 'hidden';
  }
}

export function countVisibleTrayTools(
  items: readonly TrayMenuEntry[],
  quickToolsEnabled: boolean,
  availableToolKeys: ReadonlySet<string>,
): number {
  if (!quickToolsEnabled) return 0;
  let count = 0;
  for (const entry of items) {
    if (entry.kind === 'tool' && availableToolKeys.has(entry.key)) {
      count += 1;
    }
  }
  return count;
}

export interface TrayMenuRowMeta {
  readonly subtitle?: string | undefined;
  readonly statusBadge?: string | undefined;
  readonly shortcut?: string | undefined;
  readonly hidden: boolean;
}

export function describeTraySystemRow(options: {
  readonly id: TraySystemActionId;
  readonly quickToolsEnabled: boolean;
  readonly updatesAvailable: boolean;
  readonly canRestart: boolean;
  readonly shortcut?: string | undefined;
  readonly labels: {
    readonly hidden: string;
    readonly alwaysKept: string;
    readonly quickToolsOff: string;
    readonly updatesUnavailable: string;
    readonly restartUnavailable: string;
  };
}): TrayMenuRowMeta {
  if (options.id === 'quit') {
    return { subtitle: options.labels.alwaysKept, hidden: false };
  }
  if (options.id === 'quick-launcher' && !options.quickToolsEnabled) {
    return {
      subtitle: options.labels.quickToolsOff,
      statusBadge: options.labels.hidden,
      hidden: true,
    };
  }
  if (options.id === 'check-updates' && !options.updatesAvailable) {
    return {
      subtitle: options.labels.updatesUnavailable,
      statusBadge: options.labels.hidden,
      hidden: true,
    };
  }
  if (options.id === 'restart' && !options.canRestart) {
    return {
      subtitle: options.labels.restartUnavailable,
      statusBadge: options.labels.hidden,
      hidden: true,
    };
  }
  return {
    shortcut: options.shortcut,
    hidden: false,
  };
}

export function describeTrayToolRow(options: {
  readonly quickToolsEnabled: boolean;
  readonly tool?: { readonly title: string; readonly pluginTitle?: string | undefined } | undefined;
  readonly shortcut?: string | undefined;
  readonly labels: {
    readonly hidden: string;
    readonly quickToolsOff: string;
    readonly toolUnavailable: string;
  };
}): TrayMenuRowMeta {
  if (!options.quickToolsEnabled) {
    return {
      subtitle: options.labels.quickToolsOff,
      statusBadge: options.labels.hidden,
      hidden: true,
    };
  }
  if (!options.tool) {
    return {
      subtitle: options.labels.toolUnavailable,
      statusBadge: options.labels.hidden,
      hidden: true,
    };
  }
  const source =
    options.tool.pluginTitle && options.tool.pluginTitle !== options.tool.title
      ? options.tool.pluginTitle
      : undefined;
  return {
    subtitle: source,
    shortcut: options.shortcut,
    hidden: false,
  };
}

export function buildNativeTrayMenu(
  items: readonly TrayMenuEntry[],
  context: TrayMenuBuildContext,
): NativeTrayMenuItem[] {
  const os = context.os ?? 'macos';
  const maxInlineTools = Math.max(0, context.maxInlineTools ?? MAX_INLINE_TRAY_TOOLS);
  const toolsByKey = new Map<string, TrayQuickToolDescriptor>();
  for (const tool of context.tools) {
    if (!toolsByKey.has(tool.key)) toolsByKey.set(tool.key, tool);
  }

  const raw: NativeTrayMenuItem[] = [];
  const overflowTools: NativeTrayMenuItem[] = [];
  let inlineToolCount = 0;
  let firstToolInsertIndex = -1;
  let lastInlineToolIndex = -1;
  let makaBakaItem: NativeTrayMenuItem | null = null;
  let topSystemEndItem: NativeTrayMenuItem | null = null;
  let hasQuit = false;

  for (const entry of items) {
    if (entry.kind === 'separator') {
      raw.push({ type: 'separator' });
      continue;
    }
    if (entry.kind === 'system') {
      if (!isSystemActionAvailable(entry.id, context)) continue;
      if (entry.id === 'quit') hasQuit = true;
      const symbol = traySystemActionSymbol(entry.id, os);
      if (entry.id === 'check-updates') {
        const state = context.updateState;
        if (state === 'hidden') continue;
        raw.push({
          label: context.updateLabel(state),
          ...(symbol ? { symbol } : {}),
          ...(state === 'installing'
            ? { disabled: true }
            : { onSelect: () => context.runSystem('check-updates') }),
        });
        continue;
      }
      if (entry.id === 'restart') {
        raw.push({
          label: context.systemLabel('restart'),
          ...(symbol ? { symbol } : {}),
          ...(context.updateState === 'installing'
            ? { disabled: true }
            : { onSelect: () => context.runSystem('restart') }),
        });
        continue;
      }
      const rawShortcut =
        entry.id === 'settings'
          ? 'mod+,'
          : entry.id === 'quick-launcher'
            ? context.launcherShortcut
            : undefined;
      const shortcut = sanitizeTrayMenuShortcut(rawShortcut, os);
      const item: NativeTrayMenuItem = {
        label: context.systemLabel(entry.id),
        ...(symbol ? { symbol } : {}),
        ...(shortcut ? { shortcut } : {}),
        onSelect: () => context.runSystem(entry.id),
      };
      raw.push(item);
      if (entry.id === 'maka-baka') {
        makaBakaItem = item;
      } else if (
        entry.id === 'open-maka' ||
        entry.id === 'new-conversation' ||
        entry.id === 'quick-launcher'
      ) {
        topSystemEndItem = item;
      }
      continue;
    }
    if (!context.appReady || !context.quickToolsEnabled) continue;
    const tool = toolsByKey.get(entry.key);
    if (!tool) continue;
    const shortcut = sanitizeTrayMenuShortcut(tool.shortcut, os);
    const symbol = trayToolSymbol(tool.key, os);
    const toolItem: NativeTrayMenuItem = {
      label: tool.title,
      ...(symbol ? { symbol } : {}),
      ...(shortcut ? { shortcut } : {}),
      onSelect: () => context.runTool(tool.key),
    };
    if (firstToolInsertIndex === -1) {
      firstToolInsertIndex = raw.length;
    }
    if (inlineToolCount < maxInlineTools) {
      raw.push(toolItem);
      lastInlineToolIndex = raw.length - 1;
      inlineToolCount += 1;
    } else {
      overflowTools.push(toolItem);
    }
  }

  if (overflowTools.length > 0) {
    const moreItem: NativeTrayMenuItem = {
      label: context.moreToolsLabel ?? 'More quick tools',
      ...(os === 'macos' ? { symbol: MORE_TRAY_TOOLS_SYMBOL } : {}),
      submenu: overflowTools,
    };
    if (lastInlineToolIndex >= 0) {
      raw.splice(lastInlineToolIndex + 1, 0, moreItem);
    } else if (firstToolInsertIndex >= 0) {
      raw.splice(firstToolInsertIndex, 0, moreItem);
    } else {
      raw.push(moreItem);
    }
  }

  if (context.appReady && context.floatingCapsule) {
    const capsuleItem: NativeTrayMenuItem = {
      label: context.floatingCapsule.label,
      ...(os === 'macos'
        ? {
            symbol: context.floatingCapsule.hidden
              ? FLOATING_CAPSULE_SHOW_SYMBOL
              : FLOATING_CAPSULE_HIDE_SYMBOL,
          }
        : {}),
      onSelect: context.floatingCapsule.toggle,
    };
    const anchor = makaBakaItem ?? topSystemEndItem;
    const anchorIndex = anchor ? raw.indexOf(anchor) : -1;
    raw.splice(anchorIndex >= 0 ? anchorIndex + 1 : 0, 0, capsuleItem);
  }

  if (!hasQuit) {
    const quitSymbol = traySystemActionSymbol('quit', os);
    raw.push({
      label: context.systemLabel('quit'),
      ...(quitSymbol ? { symbol: quitSymbol } : {}),
      onSelect: () => context.runSystem('quit'),
    });
  }

  const collapsed: NativeTrayMenuItem[] = [];
  for (const item of raw) {
    if ('type' in item && item.type === 'separator') {
      if (
        collapsed.length === 0 ||
        ('type' in collapsed[collapsed.length - 1]! &&
          (collapsed[collapsed.length - 1] as { type: string }).type === 'separator')
      ) {
        continue;
      }
      collapsed.push(item);
      continue;
    }
    collapsed.push(item);
  }
  while (
    collapsed.length > 0 &&
    'type' in collapsed[collapsed.length - 1]! &&
    (collapsed[collapsed.length - 1] as { type: string }).type === 'separator'
  ) {
    collapsed.pop();
  }
  return collapsed;
}

interface TrayStorageLike {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface TrayStateCell<T> {
  get(): T;
  set(next: T): void;
}

function defaultStateCell<T>(initial: T): TrayStateCell<T> {
  let value = initial;
  return {
    get: () => value,
    set(next: T) {
      value = next;
    },
  };
}

export function createTrayMenuStore(options: {
  storage: TrayStorageLike;
  os: string;
  supported: boolean;
  createCell?: <T>(initial: T) => TrayStateCell<T>;
  onError?: (operation: 'load' | 'save', reason: unknown) => void;
}) {
  const { storage, os, supported } = options;
  const makeCell = options.createCell ?? defaultStateCell;
  const reportError =
    options.onError ??
    ((operation, reason) => {
      console.warn(`tray-menu-preferences ${operation} failed:`, reason);
    });
  const configCell = makeCell<TrayMenuConfig>(defaultTrayMenuConfig(os));
  const readyCell = makeCell<boolean>(!supported);
  let initialized = false;
  let loading: Promise<void> | null = null;
  let saving: Promise<void> | null = null;
  let queued = false;

  const setConfig = (next: TrayMenuConfig) => {
    // Emit a fresh object and array reference so reactive signals never skip same-reference updates.
    configCell.set({
      version: TRAY_MENU_CONFIG_VERSION,
      clickMode: next.clickMode,
      items: [...next.items],
    });
  };

  const persist = () => {
    if (!supported) return;
    queued = true;
    if (saving) return;
    saving = Promise.resolve().then(async () => {
      try {
        if (loading) await loading;
        while (queued) {
          queued = false;
          const payload = serializeTrayMenuConfig(configCell.get());
          try {
            await storage.setItem(TRAY_MENU_STORAGE_KEY, payload);
          } catch (reason) {
            reportError('save', reason);
          }
        }
      } finally {
        saving = null;
      }
    });
  };

  const mutateItems = (updater: (items: readonly TrayMenuEntry[]) => TrayMenuEntry[]) => {
    const current = configCell.get();
    const nextItems = updater(current.items);
    const next: TrayMenuConfig = {
      version: TRAY_MENU_CONFIG_VERSION,
      clickMode: current.clickMode,
      items: nextItems,
    };
    if (sameTrayMenuConfig(current, next)) return;
    setConfig(next);
    persist();
  };

  return {
    supported,
    os,
    config: () => configCell.get(),
    clickMode: () => configCell.get().clickMode,
    items: () => configCell.get().items,
    ready: () => readyCell.get(),
    isDefault: () => isDefaultTrayMenuConfig(configCell.get(), os),
    canInsertSeparator: () => canInsertTraySeparator(configCell.get().items),
    setClickMode(mode: TrayClickMode) {
      const normalized = normalizeTrayClickMode(mode, os);
      const current = configCell.get();
      if (current.clickMode === normalized) return;
      setConfig({
        version: TRAY_MENU_CONFIG_VERSION,
        clickMode: normalized,
        items: current.items,
      });
      persist();
    },
    addItem(entry: Extract<TrayMenuEntry, { kind: 'system' | 'tool' }>) {
      mutateItems((items) => addTrayMenuItem(items, entry));
    },
    removeItem(index: number) {
      mutateItems((items) => removeTrayMenuItem(items, index));
    },
    moveItem(index: number, delta: -1 | 1) {
      mutateItems((items) => moveTrayMenuItem(items, index, delta));
    },
    insertSeparator() {
      mutateItems((items) => insertTraySeparator(items));
    },
    resetDefault() {
      setConfig(defaultTrayMenuConfig(os));
      persist();
    },
    whenIdle: async () => {
      for (;;) {
        const pendingLoad = loading;
        const pendingSave = saving;
        if (pendingLoad) await pendingLoad;
        if (pendingSave) await pendingSave;
        if (loading === null && saving === null) break;
      }
    },
    initialize(): Promise<void> {
      if (!supported) return Promise.resolve();
      if (initialized) return loading ?? Promise.resolve();
      initialized = true;
      loading = storage
        .getItem(TRAY_MENU_STORAGE_KEY)
        .then((raw) => {
          if (!raw) return;
          let parsed: unknown;
          try {
            parsed = JSON.parse(raw);
          } catch (reason) {
            reportError('load', reason);
            return;
          }
          if (!parsed || typeof parsed !== 'object') return;
          const record = parsed as Record<string, unknown>;
          const current = configCell.get();
          const legacyItems =
            'items' in record
              ? migrateLegacyTrayMenuItems(record.items)
              : { items: undefined, migrated: false };
          const loaded: TrayMenuConfig = {
            version: TRAY_MENU_CONFIG_VERSION,
            clickMode: normalizeTrayClickMode(record.clickMode, os),
            items: 'items' in record ? normalizeTrayMenuItems(legacyItems.items) : current.items,
          };
          if (!sameTrayMenuConfig(current, loaded)) {
            setConfig(loaded);
          }
          if (legacyItems.migrated) {
            persist();
          }
        })
        .catch((reason) => {
          reportError('load', reason);
        })
        .finally(() => {
          loading = null;
          readyCell.set(true);
        });
      return loading;
    },
  };
}
