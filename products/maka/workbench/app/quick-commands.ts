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

// What the user gives each quick tool entry: a global shortcut that runs it from anywhere, and
// an alias typed in place of its keyword.

/** A user's choices for one entry; an entry without any has no record. */
export type CommandChoice = { readonly shortcut?: string; readonly alias?: string };
/** By entry key: the tool's plugin path and contribution, then the entry's first keyword. */
export type CommandChoices = Readonly<Record<string, CommandChoice>>;

export const MAX_ALIAS_LENGTH = 32;
export const typingShortcut = 'mod+alt+shift+b';

export type RealtimeShortcutField = 'typing' | 'hold' | 'call';

export type RealtimeShortcuts = {
  readonly typing: string | null;
  readonly hold: string | null;
  readonly call: string | null;
};

export type ShortcutConflict =
  | { readonly kind: 'launcher' }
  | { readonly kind: 'realtime'; readonly field: RealtimeShortcutField }
  | { readonly kind: 'command'; readonly key: string }
  | { readonly kind: 'disabled' };

export function resolveShortcut(key: string, apple: boolean): string {
  return key
    .split('+')
    .map((part) => (part === 'mod' ? (apple ? 'cmd' : 'ctrl') : part))
    .join('+');
}

export function sameShortcut(
  a: string | null | undefined,
  b: string | null | undefined,
  apple: boolean,
): boolean {
  if (!a || !b) return false;
  return resolveShortcut(a, apple) === resolveShortcut(b, apple);
}

export function isRecordableShortcut(
  key: string,
  apple: boolean,
  keys?: readonly string[],
): boolean {
  return (keys ?? recordable(apple)).includes(resolveShortcut(key, apple));
}

export function canonicalTypingShortcut(key: string | null, apple: boolean): string | null {
  if (key === null) return null;
  return sameShortcut(key, typingShortcut, apple) ? typingShortcut : key;
}

type ShortcutRecorderHandler = (shortcut: string) => void;
const RECORDER_SLOT = Symbol.for('maka.activeShortcutRecorder');
const recorderGlobals = globalThis as Record<symbol, ShortcutRecorderHandler | null | undefined>;

export function claimShortcutRecording(onShortcut: ShortcutRecorderHandler): () => void {
  recorderGlobals[RECORDER_SLOT] = onShortcut;
  return () => {
    if (recorderGlobals[RECORDER_SLOT] === onShortcut) recorderGlobals[RECORDER_SLOT] = null;
  };
}

export function interceptGlobalShortcut(shortcut: string): boolean {
  const handler = recorderGlobals[RECORDER_SLOT];
  if (!handler) return false;
  handler(shortcut);
  return true;
}

export function findShortcutConflict(
  shortcut: string,
  state: {
    readonly apple: boolean;
    readonly launcher?: string | null;
    readonly realtime: RealtimeShortcuts;
    readonly commands?: readonly { readonly key: string; readonly shortcut: string }[];
    readonly reserved?: (shortcut: string) => boolean;
    readonly excludeRealtime?: RealtimeShortcutField;
    readonly excludeCommandKey?: string;
    readonly excludeLauncher?: boolean;
  },
): ShortcutConflict | null {
  const { apple, realtime } = state;
  if (!state.excludeLauncher && sameShortcut(shortcut, state.launcher, apple)) {
    return { kind: 'launcher' };
  }
  if (state.excludeRealtime !== 'typing' && sameShortcut(shortcut, realtime.typing, apple)) {
    return { kind: 'realtime', field: 'typing' };
  }
  if (state.excludeRealtime !== 'hold' && sameShortcut(shortcut, realtime.hold, apple)) {
    return { kind: 'realtime', field: 'hold' };
  }
  if (state.excludeRealtime !== 'call' && sameShortcut(shortcut, realtime.call, apple)) {
    return { kind: 'realtime', field: 'call' };
  }
  const other = state.commands?.find(
    (item) => item.key !== state.excludeCommandKey && sameShortcut(item.shortcut, shortcut, apple),
  );
  if (other) {
    return { kind: 'command', key: other.key };
  }
  if (state.reserved?.(shortcut)) {
    return { kind: 'disabled' };
  }
  return null;
}

const isChoice = (value: unknown): value is CommandChoice => {
  const choice = value as Record<string, unknown> | null;
  return (
    typeof choice === 'object' &&
    choice !== null &&
    !Array.isArray(choice) &&
    (choice.shortcut === undefined || typeof choice.shortcut === 'string') &&
    (choice.alias === undefined || typeof choice.alias === 'string')
  );
};

const LEGACY_ENTRY_KEYS: readonly (readonly [legacy: string, current: string])[] = [
  ['conversations-ui/quickConversations/history', 'quick-qa-ui/tool/history'],
  ['quick-chat-ui/tool/bot', 'quick-chat-ui/tool/baka'],
  ['conversations-ui/quickConversations/bot', 'quick-chat-ui/tool/baka'],
  ['maka.quick-chat/bot', 'maka.quick-chat/baka'],
  ['conversations-ui/quickConversations/sessions', 'quick-chat-ui/tool/sessions'],
  ['quick-library-ui/tool/links', 'quick-library-ui/links/links'],
  ['quick-library-ui/tool/snippets', 'quick-library-ui/snippets/snippets'],
  ['quick-library-ui/tool/notes', 'quick-notes-ui/tool/notes'],
  ['quick-library-ui/notes/notes', 'quick-notes-ui/tool/notes'],
];

/** Editors can retain unreadable entries verbatim. Whole-map replacements must fail closed. */
export function parseChoices(
  stored: string | null,
  damaged?: Map<string, unknown>,
): CommandChoices {
  if (stored === null) return {};
  const value: unknown = JSON.parse(stored);
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    throw new Error('The quick tool shortcuts are damaged.');
  for (const [key, choice] of Object.entries(value)) {
    if (isChoice(choice)) continue;
    if (!damaged) throw new Error('The quick tool shortcuts are damaged.');
    damaged.set(key, choice);
    Reflect.deleteProperty(value, key);
  }
  return value as CommandChoices;
}

export function loadChoices(stored: string | null, damaged: Map<string, unknown>) {
  const parsed = parseChoices(stored, damaged);
  // A legacy key could otherwise migrate over an unreadable destination.
  return damaged.size ? { value: parsed, migrated: false } : migrateChoices(parsed);
}

export function migrateChoices(choices: CommandChoices): {
  value: CommandChoices;
  migrated: boolean;
} {
  let migrated = false;
  let next: Record<string, CommandChoice> | null = null;
  for (const [legacyKey, currentKey] of LEGACY_ENTRY_KEYS) {
    if (!Object.hasOwn(choices, legacyKey)) continue;
    if (next === null) next = { ...choices };
    const legacy = next[legacyKey];
    delete next[legacyKey];
    if (legacy !== undefined) {
      const current = next[currentKey];
      if (current === undefined) {
        next[currentKey] = legacy;
      } else {
        const merged: { shortcut?: string; alias?: string } = {};
        const shortcut = current.shortcut ?? legacy.shortcut;
        const alias = current.alias ?? legacy.alias;
        if (shortcut) merged.shortcut = shortcut;
        if (alias) merged.alias = alias;
        if (merged.shortcut || merged.alias) {
          next[currentKey] = merged;
        }
      }
    }
    migrated = true;
  }
  return { value: next ?? choices, migrated };
}

/** `choices` with `key`'s choice changed; an emptied choice is dropped. */
export function choose(
  choices: CommandChoices,
  key: string,
  patch: Partial<Record<keyof CommandChoice, string | null>>,
): CommandChoices {
  const merged = { ...choices[key], ...patch };
  const next: { shortcut?: string; alias?: string } = {};
  if (merged.shortcut) next.shortcut = merged.shortcut;
  if (merged.alias) next.alias = merged.alias;
  const { [key]: _, ...rest } = choices;
  return next.shortcut || next.alias ? { ...rest, [key]: next } : rest;
}

/** An alias as typed: one lowercase word, since a space ends it in the query. */
export const normalAlias = (text: string) =>
  text.trim().toLowerCase().replace(/\s+/g, '').slice(0, MAX_ALIAS_LENGTH);

/** Exact aliases and keywords rank ahead of search results. */
export function entryMatch(
  text: string,
  alias: string | undefined,
  keywords: readonly string[],
): number | null {
  const word = text.trim().toLowerCase();
  if (!word) return null;
  if (word === alias) return -2;
  return keywords.some((keyword) => keyword.toLowerCase() === word) ? -1 : null;
}

const KEYS = [
  ...'abcdefghijklmnopqrstuvwxyz0123456789',
  ...Array.from({ length: 12 }, (_, index) => `f${index + 1}`),
  'space',
  'enter',
  'up',
  'down',
  'left',
  'right',
  ',',
  '.',
  '/',
  ';',
  "'",
  '[',
  ']',
  '\\',
  '-',
  'plus',
  '`',
];

/** What the platform keeps for quitting, hiding, minimizing and full screen; never bindable. */
const RESERVED = {
  apple: ['cmd+q', 'cmd+h', 'cmd+alt+h', 'cmd+m', 'cmd+ctrl+f'],
  other: ['ctrl+q', 'alt+f4', 'f11'],
};

/**
 * Every shortcut a recorder can take: a key with Command, Control or Option (and maybe Shift),
 * or a function key alone. Bare keys and Shift alone type text, so they are left out, and so
 * are the keys the platform keeps.
 */
export function recordable(apple: boolean): string[] {
  const reserved = new Set(apple ? RESERVED.apple : RESERVED.other);
  const held = ['cmd', 'ctrl', 'alt'];
  const sets: string[][] = [];
  for (let mask = 1; mask < 1 << held.length; mask += 1) {
    const set = held.filter((_, index) => mask & (1 << index));
    sets.push(set, [...set, 'shift']);
  }
  const functionKeys = KEYS.filter((key) => /^f\d+$/.test(key));
  return [
    ...functionKeys,
    ...sets.flatMap((set) => KEYS.map((key) => [...set, key].join('+'))),
  ].filter((keystroke) => !reserved.has(keystroke));
}
