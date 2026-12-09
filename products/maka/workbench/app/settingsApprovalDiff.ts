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

function scanValueEnd(source: string, start: number, stopAtArrow: boolean): number {
  let index = start;
  let inString = false;
  let escaped = false;
  let braceDepth = 0;
  let bracketDepth = 0;

  while (index < source.length) {
    const ch = source[index]!;
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      index += 1;
      continue;
    }

    if (ch === '"') {
      inString = true;
      index += 1;
      continue;
    }
    if (ch === '{') {
      braceDepth += 1;
      index += 1;
      continue;
    }
    if (ch === '}') {
      if (braceDepth === 0) return -1;
      braceDepth -= 1;
      index += 1;
      continue;
    }
    if (ch === '[') {
      bracketDepth += 1;
      index += 1;
      continue;
    }
    if (ch === ']') {
      if (bracketDepth === 0) return -1;
      bracketDepth -= 1;
      index += 1;
      continue;
    }

    if (braceDepth === 0 && bracketDepth === 0) {
      if (stopAtArrow && source.startsWith(' -> ', index)) {
        return index;
      }
      if (!stopAtArrow && source.startsWith(', ', index)) {
        return index;
      }
    }
    index += 1;
  }

  if (inString || braceDepth !== 0 || bracketDepth !== 0) {
    return -1;
  }
  return stopAtArrow ? -1 : index;
}

/**
 * Parse the Host-generated `update[field: before -> after, ...]` summary from a
 * `SettingsUpdate` `service_approval` method string into structured diff rows.
 * Returns null if the string does not match the expected format so callers can
 * fall back to displaying the raw method text.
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
    const arrowIndex = scanValueEnd(inner, beforeStart, true);
    if (arrowIndex < 0) return null;

    const before = inner.slice(beforeStart, arrowIndex).trim();
    if (!before) return null;

    const afterStart = arrowIndex + 4;
    const afterEnd = scanValueEnd(inner, afterStart, false);
    if (afterEnd < 0) return null;

    const after = inner.slice(afterStart, afterEnd).trim();
    if (!after) return null;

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
