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
  enqueueLauncherPreference,
  INPUT_SOURCE_STORAGE_KEYS,
  KEEP_INPUT_SOURCE_VALUE,
  normalizeInputSourceId,
} from './inputSourceCore.ts';
import type {
  ClipboardHistoryLimit,
  QuickCommandChoice,
  QuickToolCommandInfo,
  QuickToolsPlatform,
  QuickToolsPreferenceChange,
  QuickToolsPreferences,
  QuickToolsScreenshotPreferences,
  QuickToolsSettingsAnswer,
  QuickToolsShortcutFailure,
  QuickToolsShortcutReconciler,
  ScreenshotInkColor,
  ScreenshotInkSize,
} from './quickToolsSettingsBus.ts';
import {
  getQuickToolsShortcutReconciler,
  publishQuickToolsExternalApply,
  registerQuickToolsAgentBridge,
  subscribeQuickToolsLocalChange,
  updateQuickToolsAgentBridge,
} from './quickToolsSettingsBus.ts';
import {
  interceptGlobalShortcut,
  MAX_ALIAS_LENGTH,
  loadChoices,
  normalAlias,
  parseChoices,
  recordable,
} from './quick-commands.ts';

export const QUICK_TOOLS_STORAGE_KEYS = {
  toolsEnabled: 'maka.quick-launcher.tools-enabled',
  launcherShortcut: 'maka.quick-launcher.shortcut',
  defaultInputSource: INPUT_SOURCE_STORAGE_KEYS.quickLauncher,
  commands: 'maka.quick-launcher.commands',
  clipboardHistoryLimit: 'maka.clipboard-history.limit',
  quickQaSyncQuestions: 'maka.quick-launcher.sync-questions',
  screenshot: 'maka.screenshot.preferences',
} as const;

export const DEFAULT_LAUNCHER_SHORTCUT = 'alt+space';
export const DEFAULT_CLIPBOARD_LIMIT: ClipboardHistoryLimit = 50;
export const CLIPBOARD_LIMITS: readonly ClipboardHistoryLimit[] = [20, 50, 100, 200];
export const SCREENSHOT_COLORS: readonly ScreenshotInkColor[] = [
  '#FF3B30',
  '#FFCC00',
  '#34C759',
  '#2A8FFF',
  '#FFFFFF',
  '#1C1C1E',
];
export const SCREENSHOT_SIZES: readonly ScreenshotInkSize[] = ['small', 'medium', 'large'];

export const DEFAULT_SCREENSHOT_PREFERENCES: QuickToolsScreenshotPreferences = {
  color: '#FF3B30',
  size: 'medium',
  pictureBoxes: true,
};

export const DEFAULT_QUICK_TOOLS_PREFERENCES: QuickToolsPreferences = {
  toolsEnabled: false,
  launcherShortcut: DEFAULT_LAUNCHER_SHORTCUT,
  defaultInputSource: null,
  commands: {},
  clipboardHistoryLimit: DEFAULT_CLIPBOARD_LIMIT,
  quickQaSyncQuestions: false,
  screenshot: { ...DEFAULT_SCREENSHOT_PREFERENCES },
};

export const MAX_COMMANDS = 256;
export const MAX_ENTRY_KEY_LENGTH = 160;
export const MAX_COMMAND_TITLE_LENGTH = 160;
export const MAX_COMMAND_KEYWORDS = 32;
export const MAX_COMMAND_KEYWORD_LENGTH = 64;
const MAX_APPLY_FAILURE_MESSAGE_LENGTH = 1024;

const ENTRY_KEY_PATTERN = /^[a-zA-Z0-9._:/-]+$/;
const CONTROL_CHARS_PATTERN = /\p{Cc}/gu;

const recordableCache = new Map<boolean, ReadonlySet<string>>();

export function isRecordableShortcut(shortcut: string, apple: boolean): boolean {
  let set = recordableCache.get(apple);
  if (!set) {
    set = new Set(recordable(apple));
    recordableCache.set(apple, set);
  }
  return set.has(shortcut);
}

function stripControlChars(value: string): string {
  return value.replace(CONTROL_CHARS_PATTERN, '');
}

function truncateCodePoints(value: string, max: number): string {
  const chars = Array.from(value);
  return chars.length <= max ? value : chars.slice(0, max).join('');
}

export interface RawQuickToolCommandEntry {
  readonly key: string;
  readonly title: string;
  readonly keywords?: readonly string[];
}

export function sanitizeCommandCatalog(
  entries: readonly RawQuickToolCommandEntry[],
): QuickToolCommandInfo[] {
  const out: QuickToolCommandInfo[] = [];
  const seenKeys = new Set<string>();
  for (const item of entries) {
    if (out.length >= MAX_COMMANDS) break;
    if (
      typeof item.key !== 'string' ||
      item.key.length === 0 ||
      item.key.length > MAX_ENTRY_KEY_LENGTH ||
      !ENTRY_KEY_PATTERN.test(item.key) ||
      seenKeys.has(item.key)
    ) {
      continue;
    }
    const title = truncateCodePoints(
      stripControlChars(typeof item.title === 'string' ? item.title : '').trim(),
      MAX_COMMAND_TITLE_LENGTH,
    ).trim();
    if (!title) continue;

    const keywords: string[] = [];
    for (const rawKeyword of item.keywords ?? []) {
      if (keywords.length >= MAX_COMMAND_KEYWORDS) break;
      if (typeof rawKeyword !== 'string') continue;
      const cleaned = truncateCodePoints(
        stripControlChars(rawKeyword).trim(),
        MAX_COMMAND_KEYWORD_LENGTH,
      ).trim();
      if (cleaned) keywords.push(cleaned);
    }

    seenKeys.add(item.key);
    out.push({ key: item.key, title, keywords });
  }
  return out;
}

export interface StorageBackend {
  removeItem(key: string): Promise<void>;
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface GlobalShortcutAdapter {
  register(shortcut: string, onPress: () => void): Promise<boolean>;
  unregister(shortcut: string): void;
}

function parseRawJsonObject(raw: string | null): Record<string, unknown> {
  if (raw === null) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // Fall back to defaults when on-disk JSON is corrupt.
  }
  return {};
}

function parseScreenshotPreferences(raw: string | null): QuickToolsScreenshotPreferences {
  const parsed = parseRawJsonObject(raw);
  return {
    color: SCREENSHOT_COLORS.includes(parsed.color as ScreenshotInkColor)
      ? (parsed.color as ScreenshotInkColor)
      : DEFAULT_SCREENSHOT_PREFERENCES.color,
    size: SCREENSHOT_SIZES.includes(parsed.size as ScreenshotInkSize)
      ? (parsed.size as ScreenshotInkSize)
      : DEFAULT_SCREENSHOT_PREFERENCES.size,
    pictureBoxes:
      typeof parsed.pictureBoxes === 'boolean'
        ? parsed.pictureBoxes
        : DEFAULT_SCREENSHOT_PREFERENCES.pictureBoxes,
  };
}

function normalizeCommandsForPlatform(
  raw: Record<string, QuickCommandChoice>,
  launcherShortcut: string,
  apple: boolean,
): Record<string, QuickCommandChoice> {
  const out: Record<string, QuickCommandChoice> = {};
  const usedShortcuts = new Set<string>([launcherShortcut]);
  const usedAliases = new Set<string>();
  let count = 0;
  for (const key of Object.keys(raw).sort()) {
    if (count >= MAX_COMMANDS) break;
    if (!key || key.length > MAX_ENTRY_KEY_LENGTH || !ENTRY_KEY_PATTERN.test(key)) continue;
    const choice = raw[key];
    if (!choice) continue;
    const next: QuickCommandChoice = {};
    if (
      typeof choice.shortcut === 'string' &&
      isRecordableShortcut(choice.shortcut, apple) &&
      !usedShortcuts.has(choice.shortcut)
    ) {
      next.shortcut = choice.shortcut;
      usedShortcuts.add(choice.shortcut);
    }
    if (typeof choice.alias === 'string') {
      const normalized = truncateCodePoints(
        normalAlias(stripControlChars(choice.alias)),
        MAX_ALIAS_LENGTH,
      );
      if (normalized && !usedAliases.has(normalized)) {
        next.alias = normalized;
        usedAliases.add(normalized);
      }
    }
    if (next.shortcut || next.alias) {
      out[key] = next;
      count += 1;
    }
  }
  return out;
}

export async function readQuickToolsPreferences(
  storage: StorageBackend,
  platform: QuickToolsPlatform,
): Promise<QuickToolsPreferences> {
  return (await readQuickToolsSnapshot(storage, platform)).settings;
}

async function readQuickToolsSnapshot(storage: StorageBackend, platform: QuickToolsPlatform) {
  const apple = platform === 'macos';
  const [rawEnabled, rawLauncher, rawInputSource, rawCommands, rawLimit, rawSync, rawScreenshot] =
    await Promise.all([
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.toolsEnabled),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.defaultInputSource),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.commands),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.quickQaSyncQuestions),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.screenshot),
    ]);

  const toolsEnabled = rawEnabled === 'true';
  const launcherShortcut =
    rawLauncher !== null && isRecordableShortcut(rawLauncher, apple)
      ? rawLauncher
      : DEFAULT_LAUNCHER_SHORTCUT;

  let parsedCommands: Record<string, QuickCommandChoice> = {};
  let commandState: 'ready' | 'partial' | 'unreadable';
  try {
    const damaged = new Map<string, unknown>();
    const { value } = loadChoices(rawCommands, damaged);
    parsedCommands = normalizeCommandsForPlatform(value, launcherShortcut, apple);
    commandState = damaged.size ? 'partial' : 'ready';
  } catch {
    commandState = 'unreadable';
  }

  const numericLimit = Number(rawLimit);
  const clipboardHistoryLimit: ClipboardHistoryLimit = CLIPBOARD_LIMITS.includes(
    numericLimit as ClipboardHistoryLimit,
  )
    ? (numericLimit as ClipboardHistoryLimit)
    : DEFAULT_CLIPBOARD_LIMIT;

  const quickQaSyncQuestions = rawSync === 'true';
  const screenshot = parseScreenshotPreferences(rawScreenshot);

  const defaultInputSource = apple ? normalizeInputSourceId(rawInputSource) : null;

  const settings: QuickToolsPreferences = {
    toolsEnabled,
    launcherShortcut,
    ...(defaultInputSource ? { defaultInputSource } : {}),
    commands: parsedCommands,
    clipboardHistoryLimit,
    quickQaSyncQuestions,
    screenshot,
  };
  return { settings, commandState };
}

export async function writeQuickToolsPreferences(
  storage: StorageBackend,
  next: QuickToolsPreferences,
  changedFields: ReadonlySet<string>,
): Promise<void> {
  const keys = QUICK_TOOLS_STORAGE_KEYS;
  const writes = new Map<string, string>();
  if (changedFields.has('toolsEnabled')) writes.set(keys.toolsEnabled, String(next.toolsEnabled));
  if (changedFields.has('launcherShortcut'))
    writes.set(keys.launcherShortcut, next.launcherShortcut);
  if (changedFields.has('defaultInputSource')) {
    writes.set(
      keys.defaultInputSource,
      normalizeInputSourceId(next.defaultInputSource) ?? KEEP_INPUT_SOURCE_VALUE,
    );
  }
  if ([...changedFields].some((field) => field.startsWith('commands.'))) {
    writes.set(keys.commands, JSON.stringify(next.commands ?? {}));
  }
  if (changedFields.has('clipboardHistoryLimit')) {
    writes.set(keys.clipboardHistoryLimit, String(next.clipboardHistoryLimit));
  }
  if (changedFields.has('quickQaSyncQuestions')) {
    writes.set(keys.quickQaSyncQuestions, String(next.quickQaSyncQuestions));
  }
  const batch = await Promise.all(
    Array.from(writes, async ([key, value]) => {
      const before = await storage.getItem(key);
      if (key === keys.commands) parseChoices(before);
      return { key, value, before };
    }),
  );
  if ([...changedFields].some((field) => field.startsWith('screenshot.'))) {
    const key = keys.screenshot;
    const before = await storage.getItem(key);
    const value = JSON.stringify({
      ...parseRawJsonObject(before),
      color: next.screenshot.color,
      size: next.screenshot.size,
      pictureBoxes: next.screenshot.pictureBoxes,
    });
    batch.push({ key, value, before });
  }

  const results = await Promise.allSettled(
    batch.map(async ({ key, value }) => storage.setItem(key, value)),
  );
  const failure = results.find((entry) => entry.status === 'rejected');
  if (!failure) return;

  // NSH can expose an in-memory change even when its disk write rejected.
  const restored = await Promise.allSettled(
    batch.map(async ({ key, value, before }) => {
      if (before === value || (await storage.getItem(key)) !== value) return;
      if (before === null) await storage.removeItem(key);
      else await storage.setItem(key, before);
    }),
  );
  const errors = restored.filter((entry) => entry.status === 'rejected');
  if (errors.length) {
    throw new AggregateError(
      [failure.reason, ...errors.map((entry) => entry.reason)],
      'Quick Tools preference write and rollback failed',
    );
  }
  throw failure.reason;
}

function valueAtField(settings: QuickToolsPreferences, field: string): unknown {
  if (field === 'toolsEnabled') return settings.toolsEnabled;
  if (field === 'launcherShortcut') return settings.launcherShortcut;
  if (field === 'defaultInputSource') {
    return normalizeInputSourceId(settings.defaultInputSource);
  }
  if (field === 'clipboardHistoryLimit') return settings.clipboardHistoryLimit;
  if (field === 'quickQaSyncQuestions') return settings.quickQaSyncQuestions;
  if (field === 'screenshot.color') return settings.screenshot.color;
  if (field === 'screenshot.size') return settings.screenshot.size;
  if (field === 'screenshot.pictureBoxes') return settings.screenshot.pictureBoxes;
  if (field.startsWith('commands.')) {
    const rest = field.slice('commands.'.length);
    if (rest.endsWith('.shortcut')) {
      const key = rest.slice(0, -'.shortcut'.length);
      return settings.commands?.[key]?.shortcut ?? null;
    }
    if (rest.endsWith('.alias')) {
      const key = rest.slice(0, -'.alias'.length);
      return settings.commands?.[key]?.alias ?? null;
    }
  }
  return undefined;
}

export function applyChangesToPreferences(
  current: QuickToolsPreferences,
  changes: readonly QuickToolsPreferenceChange[],
): QuickToolsPreferences {
  const nextCommands: Record<string, QuickCommandChoice> = {};
  for (const [key, choice] of Object.entries(current.commands ?? {})) {
    nextCommands[key] = { ...choice };
  }
  const initialInputSource = normalizeInputSourceId(current.defaultInputSource);
  const next: QuickToolsPreferences = {
    toolsEnabled: current.toolsEnabled,
    launcherShortcut: current.launcherShortcut,
    ...(initialInputSource ? { defaultInputSource: initialInputSource } : {}),
    commands: nextCommands,
    clipboardHistoryLimit: current.clipboardHistoryLimit,
    quickQaSyncQuestions: current.quickQaSyncQuestions,
    screenshot: { ...current.screenshot },
  };

  for (const change of changes) {
    if (change.field === 'toolsEnabled') {
      next.toolsEnabled = Boolean(change.after);
    } else if (change.field === 'launcherShortcut') {
      next.launcherShortcut = String(change.after);
    } else if (change.field === 'defaultInputSource') {
      const updatedSource = normalizeInputSourceId(change.after);
      if (updatedSource) {
        next.defaultInputSource = updatedSource;
      } else {
        delete next.defaultInputSource;
      }
    } else if (change.field === 'clipboardHistoryLimit') {
      next.clipboardHistoryLimit = change.after as ClipboardHistoryLimit;
    } else if (change.field === 'quickQaSyncQuestions') {
      next.quickQaSyncQuestions = Boolean(change.after);
    } else if (change.field === 'screenshot.color') {
      next.screenshot.color = change.after as ScreenshotInkColor;
    } else if (change.field === 'screenshot.size') {
      next.screenshot.size = change.after as ScreenshotInkSize;
    } else if (change.field === 'screenshot.pictureBoxes') {
      next.screenshot.pictureBoxes = Boolean(change.after);
    } else if (change.field.startsWith('commands.')) {
      const rest = change.field.slice('commands.'.length);
      const isShortcut = rest.endsWith('.shortcut');
      const isAlias = rest.endsWith('.alias');
      if (!isShortcut && !isAlias) {
        throw new Error(`Unsupported quick tools change field: ${change.field}`);
      }
      const entryKey = rest.slice(0, -(isShortcut ? '.shortcut'.length : '.alias'.length));
      const existing = nextCommands[entryKey] ? { ...nextCommands[entryKey] } : {};
      if (isShortcut) {
        if (change.after === null || change.after === undefined) {
          delete existing.shortcut;
        } else {
          existing.shortcut = String(change.after);
        }
      } else if (change.after === null || change.after === undefined) {
        delete existing.alias;
      } else {
        existing.alias = String(change.after);
      }
      if (existing.shortcut || existing.alias) {
        nextCommands[entryKey] = existing;
      } else {
        delete nextCommands[entryKey];
      }
    } else {
      throw new Error(`Unsupported quick tools change field: ${change.field}`);
    }
  }

  return next;
}

export function detectCasConflicts(
  currentRevision: number,
  currentSettings: QuickToolsPreferences,
  expectedRevision: number,
  expectedBefore: QuickToolsPreferences,
  changes: readonly QuickToolsPreferenceChange[],
): { conflict: boolean; conflictingFields: string[] } {
  const conflictingFields: string[] = [];
  for (const change of changes) {
    const liveValue = valueAtField(currentSettings, change.field);
    const expectedValue = valueAtField(expectedBefore, change.field);
    if (
      JSON.stringify(liveValue) !== JSON.stringify(expectedValue) ||
      JSON.stringify(liveValue) !== JSON.stringify(change.before)
    ) {
      conflictingFields.push(change.field);
    }
  }
  const conflict = currentRevision !== expectedRevision || conflictingFields.length > 0;
  return { conflict, conflictingFields };
}

export interface ShortcutBindingTarget {
  readonly shortcut: string;
  readonly field: string;
  readonly ownerId: string;
  readonly onPress: () => void;
}

type ShortcutStatusCallback = (
  shortcut: string,
  problem: 'Taken by another app' | 'Could not register shortcut' | null,
) => void;

export function createShortcutCoordinator(adapter: GlobalShortcutAdapter) {
  const active = new Map<string, ShortcutBindingTarget>();
  let queue: Promise<void> = Promise.resolve();

  const enqueue = <T>(work: () => Promise<T>): Promise<T> => {
    const run = queue.then(work, work);
    queue = run.then(
      () => {},
      () => {},
    );
    return run;
  };

  const sameTarget = (a: ShortcutBindingTarget, b: ShortcutBindingTarget) =>
    a.shortcut === b.shortcut && a.ownerId === b.ownerId;

  const dispatch = (target: ShortcutBindingTarget) => () => {
    if (interceptGlobalShortcut(target.shortcut)) return;
    target.onPress();
  };

  return {
    activeShortcuts(): ReadonlyMap<string, ShortcutBindingTarget> {
      return new Map(active);
    },

    sync(
      desiredList: readonly ShortcutBindingTarget[],
      onStatus?: ShortcutStatusCallback,
    ): Promise<void> {
      return enqueue(async () => {
        const desired = new Map<string, ShortcutBindingTarget>();
        for (const item of desiredList) desired.set(item.shortcut, item);

        for (const [shortcut, prev] of [...active.entries()]) {
          const next = desired.get(shortcut);
          if (!next || !sameTarget(prev, next)) {
            adapter.unregister(shortcut);
            active.delete(shortcut);
          }
        }

        for (const [shortcut, next] of desired.entries()) {
          if (active.has(shortcut)) continue;
          try {
            const ok = await adapter.register(shortcut, dispatch(next));
            if (ok) {
              active.set(shortcut, next);
              onStatus?.(shortcut, null);
            } else {
              onStatus?.(shortcut, 'Taken by another app');
            }
          } catch {
            onStatus?.(shortcut, 'Could not register shortcut');
          }
        }
      });
    },

    applyTransactional(
      desiredList: readonly ShortcutBindingTarget[],
      onStatus?: ShortcutStatusCallback,
      requiredFields?: ReadonlySet<string>,
    ): Promise<QuickToolsShortcutFailure[]> {
      return enqueue(async () => {
        const previous = new Map(active);
        const desired = new Map<string, ShortcutBindingTarget>();
        for (const item of desiredList) desired.set(item.shortcut, item);

        const removed: ShortcutBindingTarget[] = [];
        for (const [shortcut, prev] of [...active.entries()]) {
          const next = desired.get(shortcut);
          if (!next || !sameTarget(prev, next)) {
            adapter.unregister(shortcut);
            active.delete(shortcut);
            removed.push(prev);
          }
        }

        const added: ShortcutBindingTarget[] = [];
        const failures: QuickToolsShortcutFailure[] = [];
        const softStatuses: [
          shortcut: string,
          problem: 'Taken by another app' | 'Could not register shortcut',
        ][] = [];

        for (const [shortcut, next] of desired.entries()) {
          if (active.has(shortcut)) continue;
          const isRequired = !requiredFields || requiredFields.has(next.field);
          try {
            const ok = await adapter.register(shortcut, dispatch(next));
            if (ok) {
              active.set(shortcut, next);
              added.push(next);
            } else if (isRequired) {
              failures.push({
                field: next.field,
                shortcut,
                reason: 'taken_by_another_app',
              });
            } else {
              softStatuses.push([shortcut, 'Taken by another app']);
            }
          } catch (reason) {
            if (isRequired) {
              failures.push({
                field: next.field,
                shortcut,
                reason: 'registration_failed',
                detail: reason instanceof Error ? reason.message : String(reason),
              });
            } else {
              softStatuses.push([shortcut, 'Could not register shortcut']);
            }
          }
        }

        if (failures.length > 0) {
          for (const item of added) {
            adapter.unregister(item.shortcut);
            active.delete(item.shortcut);
          }
          for (const item of removed) {
            try {
              const ok = await adapter.register(item.shortcut, dispatch(item));
              if (ok) {
                active.set(item.shortcut, item);
              } else {
                onStatus?.(item.shortcut, 'Taken by another app');
              }
            } catch {
              onStatus?.(item.shortcut, 'Could not register shortcut');
            }
          }
          for (const [shortcut] of previous) {
            if (active.has(shortcut)) onStatus?.(shortcut, null);
          }
          return failures;
        }

        for (const item of added) {
          onStatus?.(item.shortcut, null);
        }
        for (const [shortcut, problem] of softStatuses) {
          onStatus?.(shortcut, problem);
        }
        return [];
      });
    },

    clearAll(): Promise<void> {
      return enqueue(async () => {
        for (const shortcut of active.keys()) {
          adapter.unregister(shortcut);
        }
        active.clear();
      });
    },
  };
}

export interface LocalQuickToolsApplyParams {
  readonly storage: StorageBackend;
  readonly platform: QuickToolsPlatform;
  readonly getRevision: () => number;
  readonly advanceRevision: () => number;
  readonly expectedRevision: number;
  readonly expectedBefore: QuickToolsPreferences;
  readonly changes: readonly QuickToolsPreferenceChange[];
  readonly reconcileShortcuts?: QuickToolsShortcutReconciler;
  readonly onApplied?: (
    next: QuickToolsPreferences,
    revision: number,
    changedFields: ReadonlySet<string>,
  ) => void | Promise<void>;
  readonly onConflict?: (current: QuickToolsPreferences, revision: number) => void | Promise<void>;
}

export async function applyQuickToolsSettingsLocally(
  params: LocalQuickToolsApplyParams,
): Promise<QuickToolsSettingsAnswer> {
  if (params.changes.some((change) => change.field === 'defaultInputSource')) {
    return enqueueLauncherPreference(() => applyLocalChanges(params));
  }
  return applyLocalChanges(params);
}

async function applyLocalChanges(
  params: LocalQuickToolsApplyParams,
): Promise<QuickToolsSettingsAnswer> {
  const currentRevision = params.getRevision();
  const { settings: currentSettings, commandState } = await readQuickToolsSnapshot(
    params.storage,
    params.platform,
  );

  const { conflict, conflictingFields } = detectCasConflicts(
    currentRevision,
    currentSettings,
    params.expectedRevision,
    params.expectedBefore,
    params.changes,
  );
  if (conflict || params.changes.length === 0) {
    await params.onConflict?.(currentSettings, currentRevision);
    return {
      status: 'conflict',
      expectedRevision: params.expectedRevision,
      actualRevision: currentRevision,
      settings: currentSettings,
      conflictingFields,
    };
  }

  const next = applyChangesToPreferences(currentSettings, params.changes);
  const changedFields = new Set(params.changes.map((change) => change.field));
  const affectsShortcuts = params.changes.some(
    (change) =>
      change.field === 'toolsEnabled' ||
      change.field === 'launcherShortcut' ||
      (change.field.startsWith('commands.') && change.field.endsWith('.shortcut')),
  );

  if (affectsShortcuts && params.reconcileShortcuts) {
    if (
      commandState === 'unreadable' ||
      (commandState === 'partial' &&
        params.changes.some(({ field }) => field.startsWith('commands.')))
    ) {
      throw new Error('The quick tool shortcuts are damaged.');
    }
    const failures = await params.reconcileShortcuts(next, changedFields);
    if (failures.length > 0) {
      return {
        status: 'shortcut_failed',
        revision: currentRevision,
        settings: currentSettings,
        failures,
      };
    }
  }

  try {
    await writeQuickToolsPreferences(params.storage, next, changedFields);
  } catch (reason) {
    if (affectsShortcuts && params.reconcileShortcuts) {
      await params.reconcileShortcuts(currentSettings, new Set()).catch(() => {});
    }
    throw reason;
  }

  const nextRevision = params.advanceRevision();
  await params.onApplied?.(next, nextRevision, changedFields);
  return {
    status: 'applied',
    revision: nextRevision,
    settings: next,
    changes: [...params.changes],
  };
}

export type QuickToolsClientStreamEvent =
  | { kind: 'connected'; clientId: string; revision: number }
  | {
      kind: 'apply';
      requestId: string;
      expectedRevision: number;
      expectedBefore: QuickToolsPreferences;
      changes: QuickToolsPreferenceChange[];
    };

export interface QuickToolsClientStream {
  next(): Promise<QuickToolsClientStreamEvent | null>;
  close(): Promise<void>;
}

export interface QuickToolsSyncHost {
  subscribe(
    service: 'agent',
    method: 'quickToolsConnect',
    input: {
      clientId: string;
      platform: QuickToolsPlatform;
      revision: number;
      settings: QuickToolsPreferences;
      commands: QuickToolCommandInfo[];
    },
  ): Promise<QuickToolsClientStream>;
  query(
    service: 'agent',
    method: 'quickToolsSync',
    input: {
      clientId: string;
      platform: QuickToolsPlatform;
      revision: number;
      settings: QuickToolsPreferences;
      commands: QuickToolCommandInfo[];
    },
  ): Promise<{ accepted?: boolean; revision?: number } | unknown>;
  query(
    service: 'agent',
    method: 'quickToolsApplyResult',
    input: {
      clientId: string;
      requestId: string;
      result: QuickToolsSettingsAnswer;
    },
  ): Promise<unknown>;
}

export interface QuickToolsSyncEngineParams {
  readonly host: QuickToolsSyncHost;
  readonly storage: StorageBackend;
  readonly platform: QuickToolsPlatform;
  readonly clientId: string;
  readonly getCommands: () => readonly RawQuickToolCommandEntry[];
  readonly subscribeCommands: (onChanged: () => void) => () => void;
  readonly resolveCommandTitle: (entryKey: string) => string | undefined;
  readonly reconnectDelaysMs?: readonly number[];
  readonly onWarn?: (message: string, reason: unknown) => void;
}

const DEFAULT_RECONNECT_DELAYS_MS = [500, 1000, 2000, 5000] as const;

function commandsSignature(commands: readonly QuickToolCommandInfo[]): string {
  return commands
    .map((item) => `${item.key}\t${item.title}\t${(item.keywords ?? []).join(',')}`)
    .join('\n');
}

function isTransientTransportError(reason: unknown): boolean {
  const message = (reason instanceof Error ? reason.message : String(reason)).toLowerCase();
  return (
    message.includes('closed') ||
    message.includes('disconnect') ||
    message.includes('abort') ||
    message.includes('econnreset') ||
    message.includes('econnrefused') ||
    message.includes('epipe') ||
    message.includes('socket') ||
    message.includes('network') ||
    message.includes('timed out') ||
    message.includes('timeout') ||
    message.includes('unavailable') ||
    message.includes('offline')
  );
}

function formatApplyFailureMessage(reason: unknown): string {
  const raw = reason instanceof Error ? reason.message : String(reason);
  const cleaned = truncateCodePoints(
    stripControlChars(raw).trim(),
    MAX_APPLY_FAILURE_MESSAGE_LENGTH,
  ).trim();
  return cleaned || 'Local quick tools apply failed';
}

export function startQuickToolsSyncEngine(params: QuickToolsSyncEngineParams): () => void {
  const {
    host,
    storage,
    platform: desktopPlatform,
    clientId,
    getCommands,
    subscribeCommands,
    resolveCommandTitle,
    reconnectDelaysMs = DEFAULT_RECONNECT_DELAYS_MS,
    onWarn = (message, reason) => console.warn(message, reason),
  } = params;

  let alive = true;
  let revision = 1;
  let connected = false;
  let syncedRevision = -1;
  let syncedCommandsSignature: string | null = null;
  let activeStream: QuickToolsClientStream | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let workQueue: Promise<void> = Promise.resolve();

  const serialize = <T>(work: () => Promise<T>): Promise<T> => {
    const run = workQueue.then(work, work);
    workQueue = run.then(
      () => {},
      () => {},
    );
    return run;
  };

  const currentBridge = () => ({
    clientId,
    platform: desktopPlatform,
    connected,
    resolveCommandTitle,
  });

  const publishConnectionState = (nextConnected: boolean) => {
    if (connected === nextConnected) return;
    connected = nextConnected;
    updateQuickToolsAgentBridge(currentBridge());
  };

  const pushSnapshot = async (
    settings?: QuickToolsPreferences,
    currentRevision?: number,
    preCollectedCommands?: QuickToolCommandInfo[],
    preCollectedSignature?: string,
  ) => {
    if (!alive || !connected) return;
    try {
      const snapshot = settings ?? (await readQuickToolsPreferences(storage, desktopPlatform));
      const rev = currentRevision ?? revision;
      const commands = preCollectedCommands ?? sanitizeCommandCatalog(getCommands());
      const signature = preCollectedSignature ?? commandsSignature(commands);
      if (!alive || !connected) return;
      const response = (await host.query('agent', 'quickToolsSync', {
        clientId,
        platform: desktopPlatform,
        revision: rev,
        settings: snapshot,
        commands,
      })) as { accepted?: boolean } | undefined;
      if (response?.accepted !== false) {
        syncedRevision = Math.max(syncedRevision, rev);
        syncedCommandsSignature = signature;
      }
    } catch (reason) {
      if (!isTransientTransportError(reason)) {
        onWarn('QuickTools sync rejected:', reason);
      }
    }
  };

  const executeLocalApply = (
    expectedRevision: number,
    expectedBefore: QuickToolsPreferences,
    changes: readonly QuickToolsPreferenceChange[],
  ): Promise<QuickToolsSettingsAnswer> =>
    serialize(async () => {
      const result = await applyQuickToolsSettingsLocally({
        storage,
        platform: desktopPlatform,
        getRevision: () => revision,
        advanceRevision: () => {
          revision += 1;
          return revision;
        },
        expectedRevision,
        expectedBefore,
        changes,
        reconcileShortcuts: getQuickToolsShortcutReconciler() ?? undefined,
        onApplied: (next, _revision, changedFields) =>
          publishQuickToolsExternalApply(next, changedFields),
      });
      // Order remote snapshots on the sync queue without blocking local launcher writes.
      if (result.status === 'applied') await pushSnapshot(result.settings, result.revision);
      if (result.status === 'conflict') await pushSnapshot(result.settings, result.actualRevision);
      return result;
    });

  const stopBridge = registerQuickToolsAgentBridge(currentBridge());

  const stopLocalListener = subscribeQuickToolsLocalChange(() => {
    void serialize(async () => {
      if (!alive) return;
      revision += 1;
      await pushSnapshot(undefined, revision);
    });
  });

  // Keep the same revision on catalog metadata refreshes so pending CAS confirmations stay valid.
  let lastCommandsSignature = commandsSignature(sanitizeCommandCatalog(getCommands()));
  const stopCommandsListener = subscribeCommands(() => {
    const commands = sanitizeCommandCatalog(getCommands());
    const signature = commandsSignature(commands);
    if (signature === lastCommandsSignature) return;
    lastCommandsSignature = signature;
    if (connected) {
      updateQuickToolsAgentBridge(currentBridge());
      void serialize(async () => {
        if (!alive || !connected) return;
        const latestCommands = sanitizeCommandCatalog(getCommands());
        const latestSignature = commandsSignature(latestCommands);
        if (latestSignature !== syncedCommandsSignature) {
          await pushSnapshot(undefined, revision, latestCommands, latestSignature);
        }
      });
    }
  });

  const waitMs = (ms: number) =>
    new Promise<boolean>((resolve) => {
      if (!alive) {
        resolve(false);
        return;
      }
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        resolve(alive);
      }, ms);
    });

  void (async () => {
    let attempt = 0;
    while (alive) {
      let stream: QuickToolsClientStream | null = null;
      try {
        const initial = await serialize(async () => {
          const snapshot = await readQuickToolsPreferences(storage, desktopPlatform);
          const commands = sanitizeCommandCatalog(getCommands());
          return {
            connectRevision: revision,
            snapshot,
            commands,
            signature: commandsSignature(commands),
          };
        });
        if (!alive) return;
        stream = await host.subscribe('agent', 'quickToolsConnect', {
          clientId,
          platform: desktopPlatform,
          revision: initial.connectRevision,
          settings: initial.snapshot,
          commands: initial.commands,
        });
        if (!alive) {
          await stream.close().catch(() => {});
          return;
        }
        activeStream = stream;
        syncedRevision = initial.connectRevision;
        syncedCommandsSignature = initial.signature;
        publishConnectionState(true);
        // Reconcile any local edits or catalog updates that arrived while connect was in flight.
        void serialize(async () => {
          if (!alive || !connected) return;
          const latestCommands = sanitizeCommandCatalog(getCommands());
          const latestSignature = commandsSignature(latestCommands);
          if (revision > syncedRevision || latestSignature !== syncedCommandsSignature) {
            await pushSnapshot(undefined, revision, latestCommands, latestSignature);
          }
        });
        attempt = 0;
        for (;;) {
          const event = await stream.next();
          if (!alive || event === null) break;
          if (event.kind === 'apply') {
            let result: QuickToolsSettingsAnswer;
            try {
              result = await executeLocalApply(
                event.expectedRevision,
                event.expectedBefore,
                event.changes,
              );
            } catch (reason) {
              onWarn('QuickTools apply failed:', reason);
              result = {
                status: 'failed',
                message: formatApplyFailureMessage(reason),
              };
            }
            if (alive) {
              try {
                await host.query('agent', 'quickToolsApplyResult', {
                  clientId,
                  requestId: event.requestId,
                  result,
                });
              } catch (replyReason) {
                if (!isTransientTransportError(replyReason)) {
                  onWarn('QuickTools apply result reply rejected:', replyReason);
                }
              }
            }
          }
        }
      } catch (reason) {
        if (!isTransientTransportError(reason)) {
          onWarn('QuickTools connect rejected:', reason);
        }
      } finally {
        syncedRevision = -1;
        syncedCommandsSignature = null;
        publishConnectionState(false);
        if (stream) {
          if (activeStream === stream) activeStream = null;
          await stream.close().catch(() => {});
        }
      }
      if (!alive) return;
      const delay = reconnectDelaysMs[Math.min(attempt, reconnectDelaysMs.length - 1)]!;
      attempt += 1;
      if (!(await waitMs(delay))) return;
    }
  })();

  return () => {
    alive = false;
    connected = false;
    syncedRevision = -1;
    syncedCommandsSignature = null;
    stopCommandsListener();
    stopLocalListener();
    stopBridge();
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    const stream = activeStream;
    activeStream = null;
    void stream?.close().catch(() => {});
  };
}
