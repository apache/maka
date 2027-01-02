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

import type { QuickToolsScreenshotPreferences } from './quickToolsSettingsBus.ts';

// A Quick Tools snapshot can predate a local edit. Apply only the fields it changed.
export function screenshotPatch(
  next: QuickToolsScreenshotPreferences,
  fields?: ReadonlySet<string>,
): Partial<QuickToolsScreenshotPreferences> | undefined {
  if (!fields) return next;
  const edits = Object.entries(next).filter(([key]) => fields.has('screenshot.' + key));
  return edits.length ? Object.fromEntries(edits) : undefined;
}

export function parseScreenshotObject(raw: string | null): Record<string, unknown> {
  if (raw === null) return {};
  const parsed: unknown = JSON.parse(raw);
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new TypeError('Invalid screenshot preferences');
  }
  return parsed as Record<string, unknown>;
}

/** Only an explicit edit may replace a readable but malformed preference. */
export function editableScreenshotObject(raw: string | null): Record<string, unknown> {
  try {
    return parseScreenshotObject(raw);
  } catch {
    return {};
  }
}

export async function restorePreference(
  storage: {
    getItem(key: string): Promise<string | null>;
    setItem(key: string, value: string): Promise<void>;
    removeItem(key: string): Promise<void>;
  },
  key: string,
  value: string,
  before: string | null,
) {
  // NSH may expose an in-memory change even if the flush rejected.
  if (before === value || (await storage.getItem(key)) !== value) return;
  if (before === null) await storage.removeItem(key);
  else await storage.setItem(key, before);
}

// The plugin and workbench can be separate bundles in one JS isolate.
// A flush can fail after NSH updates memory, so include rollback in the turn.
const SCREENSHOT_QUEUE = Symbol.for('maka.screenshot.preferences.queue');

export function runScreenshotPreferenceOp<T>(op: () => Promise<T>): Promise<T> {
  const shared = globalThis as { [SCREENSHOT_QUEUE]?: Promise<void> };
  const result = (shared[SCREENSHOT_QUEUE] ?? Promise.resolve()).then(op);
  shared[SCREENSHOT_QUEUE] = result.then(
    () => {},
    () => {},
  );
  return result;
}
