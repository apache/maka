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

import type {
  ClipboardHistoryLimit,
  QuickCommandChoice,
  QuickCommandChoicePatch,
  QuickToolsPlatform,
  QuickToolsPreferenceChange,
  QuickToolsPreferences,
  QuickToolsPreferencesPatch,
  QuickToolsScreenshotPreferences,
  QuickToolsSettingsAnswer,
  QuickToolsShortcutFailure,
  ScreenshotInkColor,
  ScreenshotInkSize,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  MAX_ALIAS_LENGTH,
  migrateChoices,
  normalAlias,
  parseChoices,
  recordable,
} from './quick-commands.ts';

export const QUICK_TOOLS_STORAGE_KEYS = {
  toolsEnabled: 'maka.quick-launcher.tools-enabled',
  launcherShortcut: 'maka.quick-launcher.shortcut',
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
  commands: {},
  clipboardHistoryLimit: DEFAULT_CLIPBOARD_LIMIT,
  quickQaSyncQuestions: false,
  screenshot: { ...DEFAULT_SCREENSHOT_PREFERENCES },
};

const ENTRY_KEY_PATTERN = /^[a-zA-Z0-9._:/-]+$/;
const MAX_ENTRY_KEY_LENGTH = 160;
const MAX_COMMANDS = 256;

const recordableCache = new Map<boolean, ReadonlySet<string>>();

export function isRecordableShortcut(shortcut: string, apple: boolean): boolean {
  let set = recordableCache.get(apple);
  if (!set) {
    set = new Set(recordable(apple));
    recordableCache.set(apple, set);
  }
  return set.has(shortcut);
}

export interface StorageBackend {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export type ShortcutRegisterOutcome = 'ok' | 'taken_by_another_app' | 'registration_failed';

export interface GlobalShortcutAdapter {
  register(shortcut: string, onPress: () => void): Promise<boolean>;
  unregister(shortcut: string): void;
}

export interface StoredScreenshotDocument {
  folder: string | null;
  color: ScreenshotInkColor;
  size: ScreenshotInkSize;
  pictureBoxes: boolean;
}

function parseScreenshotDocument(raw: string | null): StoredScreenshotDocument {
  const defaults: StoredScreenshotDocument = {
    folder: null,
    ...DEFAULT_SCREENSHOT_PREFERENCES,
  };
  if (raw === null) return defaults;
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown> | null;
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return defaults;
    return {
      folder: typeof parsed.folder === 'string' ? parsed.folder : null,
      color: SCREENSHOT_COLORS.includes(parsed.color as ScreenshotInkColor)
        ? (parsed.color as ScreenshotInkColor)
        : defaults.color,
      size: SCREENSHOT_SIZES.includes(parsed.size as ScreenshotInkSize)
        ? (parsed.size as ScreenshotInkSize)
        : defaults.size,
      pictureBoxes:
        typeof parsed.pictureBoxes === 'boolean' ? parsed.pictureBoxes : defaults.pictureBoxes,
    };
  } catch {
    return defaults;
  }
}

function normalizeCommandsForPlatform(
  raw: Record<string, QuickCommandChoice>,
  launcherShortcut: string,
  apple: boolean,
): Record<string, QuickCommandChoice> {
  const out: Record<string, QuickCommandChoice> = {};
  const usedShortcuts = new Set<string>([launcherShortcut]);
  const usedAliases = new Set<string>();
  const keys = Object.keys(raw).sort();
  for (const key of keys) {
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
      const normalized = normalAlias(choice.alias);
      if (normalized && !usedAliases.has(normalized)) {
        next.alias = normalized;
        usedAliases.add(normalized);
      }
    }
    if (next.shortcut || next.alias) {
      out[key] = next;
    }
  }
  return out;
}

export async function readQuickToolsPreferences(
  storage: StorageBackend,
  platform: QuickToolsPlatform,
): Promise<QuickToolsPreferences> {
  const apple = platform === 'macos';
  const [rawEnabled, rawLauncher, rawCommands, rawLimit, rawSync, rawScreenshot] =
    await Promise.all([
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.toolsEnabled),
      storage.getItem(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut),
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
  try {
    const migrated = migrateChoices(parseChoices(rawCommands));
    parsedCommands = normalizeCommandsForPlatform(migrated.value, launcherShortcut, apple);
  } catch {
    parsedCommands = {};
  }

  const numericLimit = Number(rawLimit);
  const clipboardHistoryLimit: ClipboardHistoryLimit = CLIPBOARD_LIMITS.includes(
    numericLimit as ClipboardHistoryLimit,
  )
    ? (numericLimit as ClipboardHistoryLimit)
    : DEFAULT_CLIPBOARD_LIMIT;

  const quickQaSyncQuestions = rawSync === 'true';
  const screenshotDoc = parseScreenshotDocument(rawScreenshot);

  return {
    toolsEnabled,
    launcherShortcut,
    commands: parsedCommands,
    clipboardHistoryLimit,
    quickQaSyncQuestions,
    screenshot: {
      color: screenshotDoc.color,
      size: screenshotDoc.size,
      pictureBoxes: screenshotDoc.pictureBoxes,
    },
  };
}

export async function writeQuickToolsPreferences(
  storage: StorageBackend,
  next: QuickToolsPreferences,
  changedFields: ReadonlySet<string>,
): Promise<void> {
  const writes: Promise<void>[] = [];
  if (changedFields.has('toolsEnabled')) {
    writes.push(storage.setItem(QUICK_TOOLS_STORAGE_KEYS.toolsEnabled, String(next.toolsEnabled)));
  }
  if (changedFields.has('launcherShortcut')) {
    writes.push(storage.setItem(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut, next.launcherShortcut));
  }
  if ([...changedFields].some((field) => field.startsWith('commands.'))) {
    writes.push(
      storage.setItem(QUICK_TOOLS_STORAGE_KEYS.commands, JSON.stringify(next.commands ?? {})),
    );
  }
  if (changedFields.has('clipboardHistoryLimit')) {
    writes.push(
      storage.setItem(
        QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit,
        String(next.clipboardHistoryLimit),
      ),
    );
  }
  if (changedFields.has('quickQaSyncQuestions')) {
    writes.push(
      storage.setItem(
        QUICK_TOOLS_STORAGE_KEYS.quickQaSyncQuestions,
        String(next.quickQaSyncQuestions),
      ),
    );
  }
  if ([...changedFields].some((field) => field.startsWith('screenshot.'))) {
    // Preserve excluded device-local folder untouched on disk.
    const existingDoc = parseScreenshotDocument(
      await storage.getItem(QUICK_TOOLS_STORAGE_KEYS.screenshot),
    );
    const merged: StoredScreenshotDocument = {
      folder: existingDoc.folder,
      color: next.screenshot.color,
      size: next.screenshot.size,
      pictureBoxes: next.screenshot.pictureBoxes,
    };
    writes.push(storage.setItem(QUICK_TOOLS_STORAGE_KEYS.screenshot, JSON.stringify(merged)));
  }
  await Promise.all(writes);
}

function valueAtField(settings: QuickToolsPreferences, field: string): unknown {
  if (field === 'toolsEnabled') return settings.toolsEnabled;
  if (field === 'launcherShortcut') return settings.launcherShortcut;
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

const ALLOWED_TOP_KEYS = new Set([
  'toolsEnabled',
  'launcherShortcut',
  'commands',
  'clipboardHistoryLimit',
  'quickQaSyncQuestions',
  'screenshot',
]);
const ALLOWED_SCREENSHOT_KEYS = new Set(['color', 'size', 'pictureBoxes']);
const ALLOWED_COMMAND_KEYS = new Set(['shortcut', 'alias']);

function validateAndApplyPatch(
  current: QuickToolsPreferences,
  patch: QuickToolsPreferencesPatch,
  platform: QuickToolsPlatform,
): { next: QuickToolsPreferences; changes: QuickToolsPreferenceChange[] } {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) {
    throw new Error('Quick tools patch must be an object.');
  }
  for (const key of Object.keys(patch)) {
    if (!ALLOWED_TOP_KEYS.has(key)) {
      throw new Error(`Field "${key}" is not allowed in QuickTools settings.`);
    }
  }
  const apple = platform === 'macos';
  const nextCommands: Record<string, QuickCommandChoice> = {};
  for (const [key, value] of Object.entries(current.commands ?? {})) {
    if (value) nextCommands[key] = { ...value };
  }
  const next: QuickToolsPreferences = {
    toolsEnabled: current.toolsEnabled,
    launcherShortcut: current.launcherShortcut,
    commands: nextCommands,
    clipboardHistoryLimit: current.clipboardHistoryLimit,
    quickQaSyncQuestions: current.quickQaSyncQuestions,
    screenshot: { ...current.screenshot },
  };
  const changes: QuickToolsPreferenceChange[] = [];

  if (patch.toolsEnabled !== undefined) {
    if (typeof patch.toolsEnabled !== 'boolean') {
      throw new Error('toolsEnabled must be a boolean.');
    }
    if (next.toolsEnabled !== patch.toolsEnabled) {
      changes.push({
        field: 'toolsEnabled',
        before: next.toolsEnabled,
        after: patch.toolsEnabled,
      });
      next.toolsEnabled = patch.toolsEnabled;
    }
  }

  if (patch.launcherShortcut !== undefined) {
    if (
      typeof patch.launcherShortcut !== 'string' ||
      !isRecordableShortcut(patch.launcherShortcut, apple)
    ) {
      throw new Error(`Unsupported launcherShortcut "${String(patch.launcherShortcut)}".`);
    }
    if (next.launcherShortcut !== patch.launcherShortcut) {
      changes.push({
        field: 'launcherShortcut',
        before: next.launcherShortcut,
        after: patch.launcherShortcut,
      });
      next.launcherShortcut = patch.launcherShortcut;
    }
  }

  if (patch.commands !== undefined) {
    if (!patch.commands || typeof patch.commands !== 'object' || Array.isArray(patch.commands)) {
      throw new Error('commands must be an object.');
    }
    const keys = Object.keys(patch.commands).sort();
    if (keys.length > MAX_COMMANDS) {
      throw new Error(`commands exceeds maximum of ${MAX_COMMANDS} entries.`);
    }
    for (const key of keys) {
      if (!key || key.length > MAX_ENTRY_KEY_LENGTH || !ENTRY_KEY_PATTERN.test(key)) {
        throw new Error(`Invalid command entryKey "${key}".`);
      }
      const entryPatch = patch.commands[key] as QuickCommandChoicePatch | undefined;
      if (!entryPatch || typeof entryPatch !== 'object' || Array.isArray(entryPatch)) {
        throw new Error(`Invalid command patch for "${key}".`);
      }
      for (const field of Object.keys(entryPatch)) {
        if (!ALLOWED_COMMAND_KEYS.has(field)) {
          throw new Error(`Field "commands.${key}.${field}" is not allowed.`);
        }
      }
      const prev = nextCommands[key] ?? {};
      const updated: QuickCommandChoice = { ...prev };

      if (Object.hasOwn(entryPatch, 'shortcut')) {
        if (entryPatch.shortcut === null) {
          delete updated.shortcut;
        } else if (
          typeof entryPatch.shortcut === 'string' &&
          isRecordableShortcut(entryPatch.shortcut, apple)
        ) {
          updated.shortcut = entryPatch.shortcut;
        } else {
          throw new Error(`Unsupported shortcut "${String(entryPatch.shortcut)}" for "${key}".`);
        }
      }

      if (Object.hasOwn(entryPatch, 'alias')) {
        if (entryPatch.alias === null) {
          delete updated.alias;
        } else if (typeof entryPatch.alias === 'string') {
          const trimmed = entryPatch.alias.trim();
          if (trimmed === '') {
            delete updated.alias;
          } else {
            if (/s/.test(trimmed)) {
              throw new Error(`Alias for "${key}" must not contain whitespace.`);
            }
            const normalized = trimmed.toLowerCase();
            if ([...normalized].length > MAX_ALIAS_LENGTH) {
              throw new Error(`Alias for "${key}" exceeds ${MAX_ALIAS_LENGTH} characters.`);
            }
            updated.alias = normalized;
          }
        } else {
          throw new Error(`Invalid alias for "${key}".`);
        }
      }

      const prevShortcut = prev.shortcut ?? null;
      const nextShortcut = updated.shortcut ?? null;
      if (prevShortcut !== nextShortcut) {
        changes.push({
          field: `commands.${key}.shortcut`,
          before: prevShortcut,
          after: nextShortcut,
        });
      }
      const prevAlias = prev.alias ?? null;
      const nextAlias = updated.alias ?? null;
      if (prevAlias !== nextAlias) {
        changes.push({
          field: `commands.${key}.alias`,
          before: prevAlias,
          after: nextAlias,
        });
      }

      if (!updated.shortcut && !updated.alias) {
        delete nextCommands[key];
      } else {
        nextCommands[key] = updated;
      }
    }
  }

  if (patch.clipboardHistoryLimit !== undefined) {
    const limit = patch.clipboardHistoryLimit;
    if (limit === null || !CLIPBOARD_LIMITS.includes(limit)) {
      throw new Error(`Unsupported clipboardHistoryLimit "${String(limit)}".`);
    }
    if (next.clipboardHistoryLimit !== limit) {
      changes.push({
        field: 'clipboardHistoryLimit',
        before: next.clipboardHistoryLimit,
        after: limit,
      });
      next.clipboardHistoryLimit = limit;
    }
  }

  if (patch.quickQaSyncQuestions !== undefined) {
    if (typeof patch.quickQaSyncQuestions !== 'boolean') {
      throw new Error('quickQaSyncQuestions must be a boolean.');
    }
    if (next.quickQaSyncQuestions !== patch.quickQaSyncQuestions) {
      changes.push({
        field: 'quickQaSyncQuestions',
        before: next.quickQaSyncQuestions,
        after: patch.quickQaSyncQuestions,
      });
      next.quickQaSyncQuestions = patch.quickQaSyncQuestions;
    }
  }

  if (patch.screenshot !== undefined) {
    if (
      !patch.screenshot ||
      typeof patch.screenshot !== 'object' ||
      Array.isArray(patch.screenshot)
    ) {
      throw new Error('screenshot must be an object.');
    }
    for (const key of Object.keys(patch.screenshot)) {
      if (!ALLOWED_SCREENSHOT_KEYS.has(key)) {
        throw new Error(`Field "screenshot.${key}" is not allowed in QuickTools settings.`);
      }
    }
    if (patch.screenshot.color !== undefined) {
      const color = patch.screenshot.color;
      if (color === null || !SCREENSHOT_COLORS.includes(color)) {
        throw new Error(`Unsupported screenshot.color "${String(color)}".`);
      }
      if (next.screenshot.color !== color) {
        changes.push({
          field: 'screenshot.color',
          before: next.screenshot.color,
          after: color,
        });
        next.screenshot.color = color;
      }
    }
    if (patch.screenshot.size !== undefined) {
      const size = patch.screenshot.size;
      if (size === null || !SCREENSHOT_SIZES.includes(size)) {
        throw new Error(`Unsupported screenshot.size "${String(size)}".`);
      }
      if (next.screenshot.size !== size) {
        changes.push({
          field: 'screenshot.size',
          before: next.screenshot.size,
          after: size,
        });
        next.screenshot.size = size;
      }
    }
    if (patch.screenshot.pictureBoxes !== undefined) {
      if (typeof patch.screenshot.pictureBoxes !== 'boolean') {
        throw new Error('screenshot.pictureBoxes must be a boolean.');
      }
      if (next.screenshot.pictureBoxes !== patch.screenshot.pictureBoxes) {
        changes.push({
          field: 'screenshot.pictureBoxes',
          before: next.screenshot.pictureBoxes,
          after: patch.screenshot.pictureBoxes,
        });
        next.screenshot.pictureBoxes = patch.screenshot.pictureBoxes;
      }
    }
  }

  // Cross-field uniqueness validation on the final state (supports atomic swaps).
  const shortcuts = new Set<string>([next.launcherShortcut]);
  const aliases = new Set<string>();
  for (const [key, choice] of Object.entries(nextCommands)) {
    if (choice?.shortcut) {
      if (shortcuts.has(choice.shortcut)) {
        throw new Error(`Shortcut "${choice.shortcut}" is already assigned.`);
      }
      shortcuts.add(choice.shortcut);
    }
    if (choice?.alias) {
      if (aliases.has(choice.alias)) {
        throw new Error(`Alias "${choice.alias}" is already assigned.`);
      }
      aliases.add(choice.alias);
    }
    if (!choice?.shortcut && !choice?.alias) {
      delete nextCommands[key];
    }
  }

  return { next, changes };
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

/**
 * Serialized global-shortcut coordinator shared by QuickLauncher and Agent CAS apply.
 * Supports transactional apply with full rollback to previous OS registrations on failure.
 */
export function createShortcutCoordinator(adapter: GlobalShortcutAdapter) {
  let active = new Map<string, ShortcutBindingTarget>();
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

  return {
    activeShortcuts(): ReadonlyMap<string, ShortcutBindingTarget> {
      return new Map(active);
    },

    /** Non-transactional sync used by reactive launcher startup/UI updates. */
    sync(
      desiredList: readonly ShortcutBindingTarget[],
      onStatus?: (
        shortcut: string,
        problem: 'Taken by another app' | 'Could not register shortcut' | null,
      ) => void,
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
            const ok = await adapter.register(shortcut, next.onPress);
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

    /**
     * Transactional shortcut update for Agent applies.
     * Unregisters replaced shortcuts, registers new ones, and rolls back to the exact
     * prior OS bindings if any shortcut fails registration.
     */
    applyTransactional(
      desiredList: readonly ShortcutBindingTarget[],
      onStatus?: (
        shortcut: string,
        problem: 'Taken by another app' | 'Could not register shortcut' | null,
      ) => void,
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

        for (const [shortcut, next] of desired.entries()) {
          if (active.has(shortcut)) continue;
          try {
            const ok = await adapter.register(shortcut, next.onPress);
            if (ok) {
              active.set(shortcut, next);
              added.push(next);
            } else {
              failures.push({
                field: next.field,
                shortcut,
                reason: 'taken_by_another_app',
              });
            }
          } catch (reason) {
            failures.push({
              field: next.field,
              shortcut,
              reason: 'registration_failed',
              detail: reason instanceof Error ? reason.message : String(reason),
            });
          }
        }

        if (failures.length > 0) {
          for (const item of added) {
            adapter.unregister(item.shortcut);
            active.delete(item.shortcut);
          }
          for (const item of removed) {
            try {
              const ok = await adapter.register(item.shortcut, item.onPress);
              if (ok) active.set(item.shortcut, item);
            } catch {
              // Best-effort restore of previous OS shortcut.
            }
          }
          // Restore status markers for prior bindings.
          for (const [shortcut] of previous) {
            if (active.has(shortcut)) onStatus?.(shortcut, null);
          }
          return failures;
        }

        for (const item of added) {
          onStatus?.(item.shortcut, null);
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
  readonly patch: QuickToolsPreferencesPatch;
  readonly changes: readonly QuickToolsPreferenceChange[];
  readonly reconcileShortcuts?: (
    next: QuickToolsPreferences,
  ) => Promise<QuickToolsShortcutFailure[]>;
  readonly onApplied?: (next: QuickToolsPreferences, revision: number) => void;
  readonly onConflict?: (current: QuickToolsPreferences, revision: number) => void;
}

/**
 * Performs desktop-local CAS verification, OS global shortcut registration with rollback,
 * and atomic nsh::Storage persistence for a QuickToolsSettingsUpdate.
 */
export async function applyQuickToolsSettingsLocally(
  params: LocalQuickToolsApplyParams,
): Promise<QuickToolsSettingsAnswer> {
  const currentRevision = params.getRevision();
  const currentSettings = await readQuickToolsPreferences(params.storage, params.platform);

  const { conflict, conflictingFields } = detectCasConflicts(
    currentRevision,
    currentSettings,
    params.expectedRevision,
    params.expectedBefore,
    params.changes,
  );
  if (conflict) {
    params.onConflict?.(currentSettings, currentRevision);
    return {
      status: 'conflict',
      expectedRevision: params.expectedRevision,
      actualRevision: currentRevision,
      settings: currentSettings,
      conflictingFields,
    };
  }

  const { next, changes } = validateAndApplyPatch(currentSettings, params.patch, params.platform);
  if (changes.length === 0) {
    params.onConflict?.(currentSettings, currentRevision);
    return {
      status: 'conflict',
      expectedRevision: params.expectedRevision,
      actualRevision: currentRevision,
      settings: currentSettings,
      conflictingFields: params.changes.map((item) => item.field),
    };
  }

  const affectsShortcuts = changes.some(
    (change) =>
      change.field === 'toolsEnabled' ||
      change.field === 'launcherShortcut' ||
      (change.field.startsWith('commands.') && change.field.endsWith('.shortcut')),
  );

  if (affectsShortcuts && params.reconcileShortcuts) {
    const failures = await params.reconcileShortcuts(next);
    if (failures.length > 0) {
      return {
        status: 'shortcut_failed',
        revision: currentRevision,
        settings: currentSettings,
        failures,
      };
    }
  }

  const changedFields = new Set(changes.map((change) => change.field));
  try {
    await writeQuickToolsPreferences(params.storage, next, changedFields);
  } catch (reason) {
    // Roll back OS shortcuts if disk persistence failed.
    if (affectsShortcuts && params.reconcileShortcuts) {
      await params.reconcileShortcuts(currentSettings).catch(() => {});
    }
    throw reason;
  }

  const nextRevision = params.advanceRevision();
  params.onApplied?.(next, nextRevision);
  return {
    status: 'applied',
    revision: nextRevision,
    settings: next,
    changes,
  };
}
