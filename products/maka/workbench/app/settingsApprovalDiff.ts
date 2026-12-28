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

export interface QuickToolsPreferenceChangeInput {
  readonly field: string;
  readonly before: unknown;
  readonly after: unknown;
}

export interface SettingsApprovalChange {
  readonly field: string;
  readonly before: string;
  readonly after: string;
}

export interface FormattedQuickToolsChange {
  readonly field: string;
  readonly label: string;
  readonly before: string;
  readonly after: string;
  readonly swatchBefore?: string;
  readonly swatchAfter?: string;
}

export interface QuickToolsDiffFormatters {
  readonly translate: (key: string, values?: Record<string, string>) => string;
  readonly formatShortcut?: (shortcut: string) => string;
  readonly formatInputSource?: (id: string) => string;
  readonly resolveCommandTitle?: (entryKey: string) => string | undefined;
}

const FIELD_PATTERN = /^[a-zA-Z0-9_.:/-]+$/;

const SCREENSHOT_COLOR_NAMES: Readonly<Record<string, string>> = {
  '#FF3B30': 'Red',
  '#FFCC00': 'Yellow',
  '#34C759': 'Green',
  '#2A8FFF': 'Blue',
  '#FFFFFF': 'White',
  '#1C1C1E': 'Black',
};

const SCREENSHOT_SIZE_NAMES: Readonly<Record<string, string>> = {
  small: 'Thin',
  medium: 'Medium',
  large: 'Thick',
};

function scanJsonStringEnd(source: string, start: number): number {
  let index = start + 1;
  let escaped = false;
  while (index < source.length) {
    const ch = source[index]!;
    if (escaped) {
      escaped = false;
    } else if (ch === '\\') {
      escaped = true;
    } else if (ch === '"') {
      return index + 1;
    }
    index += 1;
  }
  return -1;
}

function scanJsonContainerEnd(source: string, start: number, open: '{' | '['): number {
  const close = open === '{' ? '}' : ']';
  let depth = 0;
  let index = start;
  while (index < source.length) {
    const ch = source[index]!;
    if (ch === '"') {
      const next = scanJsonStringEnd(source, index);
      if (next < 0) return -1;
      index = next;
      continue;
    }
    if (ch === open) {
      depth += 1;
    } else if (ch === close) {
      depth -= 1;
      if (depth === 0) return index + 1;
    }
    index += 1;
  }
  return -1;
}

function scanStrictJsonValueEnd(source: string, start: number, stopAtArrow: boolean): number {
  if (start >= source.length) return -1;
  const first = source[start]!;
  let end: number;
  if (first === '"') {
    end = scanJsonStringEnd(source, start);
  } else if (first === '{' || first === '[') {
    end = scanJsonContainerEnd(source, start, first);
  } else {
    end = start;
    while (end < source.length) {
      if (stopAtArrow && source.startsWith(' -> ', end)) break;
      if (!stopAtArrow && source.startsWith(', ', end)) break;
      end += 1;
    }
  }
  if (end <= start) return -1;
  if (stopAtArrow && !source.startsWith(' -> ', end)) return -1;
  if (!stopAtArrow && end !== source.length && !source.startsWith(', ', end)) return -1;

  const raw = source.slice(start, end);
  try {
    JSON.parse(raw);
  } catch {
    return -1;
  }
  return end;
}

/**
 * Parse the Host-generated `update[field: before -> after, ...]` summary from a
 * `SettingsUpdate` or `QuickToolsSettingsUpdate` approval string into structured diff rows.
 * Each value must be a valid JSON literal (matching Host `serde_json::to_string`);
 * malformed or trailing-token inputs return null so callers fall back safely.
 */
export function parseSettingsApprovalChanges(method: string): SettingsApprovalChange[] | null {
  if (!method.startsWith('update[') || !method.endsWith(']')) {
    return null;
  }
  const inner = method.slice('update['.length, -1);
  if (!inner.trim()) {
    return null;
  }

  const changes: SettingsApprovalChange[] = [];
  let cursor = 0;

  while (cursor < inner.length) {
    const colon = inner.indexOf(': ', cursor);
    if (colon <= cursor) return null;

    const field = inner.slice(cursor, colon);
    if (!FIELD_PATTERN.test(field)) return null;

    const beforeStart = colon + 2;
    const arrowIndex = scanStrictJsonValueEnd(inner, beforeStart, true);
    if (arrowIndex < 0) return null;

    const before = inner.slice(beforeStart, arrowIndex);
    const afterStart = arrowIndex + 4;
    const afterEnd = scanStrictJsonValueEnd(inner, afterStart, false);
    if (afterEnd < 0) return null;

    const after = inner.slice(afterStart, afterEnd);
    changes.push({ field, before, after });

    if (afterEnd === inner.length) {
      break;
    }
    if (!inner.startsWith(', ', afterEnd)) {
      return null;
    }
    cursor = afterEnd + 2;
    if (cursor >= inner.length) {
      return null;
    }
  }

  return changes.length > 0 ? changes : null;
}

function parseCommandField(field: string): { entryKey: string; kind: 'shortcut' | 'alias' } | null {
  if (!field.startsWith('commands.')) return null;
  const rest = field.slice('commands.'.length);
  if (rest.endsWith('.shortcut')) {
    return { entryKey: rest.slice(0, -'.shortcut'.length), kind: 'shortcut' };
  }
  if (rest.endsWith('.alias')) {
    return { entryKey: rest.slice(0, -'.alias'.length), kind: 'alias' };
  }
  return null;
}

function fallbackCommandLabel(entryKey: string): string {
  const parts = entryKey.split('/').filter(Boolean);
  return parts[parts.length - 1] ?? entryKey;
}

function formatQuickToolsValue(
  field: string,
  value: unknown,
  formatters: QuickToolsDiffFormatters,
): { text: string; swatch?: string } {
  const { translate, formatShortcut, formatInputSource } = formatters;
  if (field === 'defaultInputSource') {
    if (value === null || value === undefined || value === '' || value === 'keep') {
      return { text: translate('Keep current') };
    }
    const raw = String(value);
    return { text: formatInputSource ? formatInputSource(raw) : raw };
  }
  if (value === null || value === undefined || value === '') {
    return { text: translate('None') };
  }
  if (
    field === 'toolsEnabled' ||
    field === 'quickQaSyncQuestions' ||
    field === 'screenshot.pictureBoxes'
  ) {
    return { text: value ? translate('On') : translate('Off') };
  }
  if (field === 'launcherShortcut' || field.endsWith('.shortcut')) {
    const raw = String(value);
    return { text: formatShortcut ? formatShortcut(raw) : raw };
  }
  if (field === 'screenshot.color') {
    const hex = String(value);
    const colorKey = SCREENSHOT_COLOR_NAMES[hex];
    return { text: colorKey ? translate(colorKey) : hex, swatch: hex };
  }
  if (field === 'screenshot.size') {
    const raw = String(value);
    const sizeKey = SCREENSHOT_SIZE_NAMES[raw];
    return { text: sizeKey ? translate(sizeKey) : raw };
  }
  if (typeof value === 'number' || typeof value === 'string') {
    return { text: String(value) };
  }
  return { text: JSON.stringify(value) };
}

function formatQuickToolsFieldLabel(field: string, formatters: QuickToolsDiffFormatters): string {
  const { translate, resolveCommandTitle } = formatters;
  switch (field) {
    case 'toolsEnabled':
      return translate('Quick tools');
    case 'launcherShortcut':
      return translate('Quick launcher shortcut');
    case 'defaultInputSource':
      return translate('Default input method');
    case 'clipboardHistoryLimit':
      return translate('Clipboard history limit');
    case 'quickQaSyncQuestions':
      return translate('Sync quick questions');
    case 'screenshot.color':
      return translate('Screenshot mark color');
    case 'screenshot.size':
      return translate('Screenshot line width');
    case 'screenshot.pictureBoxes':
      return translate('Snap to boxes in the picture');
    default: {
      const command = parseCommandField(field);
      if (command) {
        const title =
          resolveCommandTitle?.(command.entryKey) || fallbackCommandLabel(command.entryKey);
        return command.kind === 'shortcut'
          ? translate('Command shortcut · {command}', { command: title })
          : translate('Command alias · {command}', { command: title });
      }
      return field;
    }
  }
}

/**
 * Format structured `QuickToolsSettingsUpdate` diff items into user-friendly,
 * localized before/after rows with zero internal storage or protocol jargon.
 */
const QUICK_TOOLS_BINDING_PREFIX = 'quick_tools:update:';

export function parseQuickToolsBindingClientId(binding: string): string | null {
  if (!binding.startsWith(QUICK_TOOLS_BINDING_PREFIX)) return null;
  const rest = binding.slice(QUICK_TOOLS_BINDING_PREFIX.length);
  const colon = rest.indexOf(':');
  if (colon <= 0) return null;
  const revision = rest.slice(0, colon);
  if (!/^\d+$/.test(revision)) return null;
  const clientId = rest.slice(colon + 1);
  return clientId.length > 0 ? clientId : null;
}

export function formatQuickToolsApprovalRows(
  changes: readonly QuickToolsPreferenceChangeInput[],
  formatters: QuickToolsDiffFormatters,
): FormattedQuickToolsChange[] {
  return changes.map((change) => {
    const before = formatQuickToolsValue(change.field, change.before, formatters);
    const after = formatQuickToolsValue(change.field, change.after, formatters);
    return {
      field: change.field,
      label: formatQuickToolsFieldLabel(change.field, formatters),
      before: before.text,
      after: after.text,
      ...(before.swatch ? { swatchBefore: before.swatch } : {}),
      ...(after.swatch ? { swatchAfter: after.swatch } : {}),
    };
  });
}

export function parseQuickToolsApprovalRows(
  method: string,
  formatters: QuickToolsDiffFormatters,
): FormattedQuickToolsChange[] | null {
  const parsed = parseSettingsApprovalChanges(method);
  if (!parsed) return null;
  const changes: QuickToolsPreferenceChangeInput[] = parsed.map((item) => ({
    field: item.field,
    before: JSON.parse(item.before),
    after: JSON.parse(item.after),
  }));
  return formatQuickToolsApprovalRows(changes, formatters);
}
