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

export interface SettingsApprovalChange {
  readonly field: string;
  readonly before: string;
  readonly after: string;
}

const FIELD_PATTERN = /^[a-zA-Z0-9_.]+$/;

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
 * `SettingsUpdate` `service_approval` method string into structured diff rows.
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
