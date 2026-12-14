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
  LEGACY_LIBRARY_ITEMS_KEY,
  migrateUsage,
  parseLibraryToolKinds,
  parseUsage,
} from './quick-results.ts';

const USAGE_KEY = 'maka.quick-launcher.usage';
const QUEUE_SYMBOL = Symbol.for('maka.quick-library.storage-queue');

interface LegacyLibraryEntry {
  readonly id: string;
  readonly kind: string;
  readonly name: string;
  readonly value: string;
}

export interface LegacyNotesMigrationStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface LegacyNotesMigrationDeps {
  readonly storage: LegacyNotesMigrationStorage;
  createNote(input: { id: string; title: string; content: string }): Promise<void>;
}

// Workbench and the quick-library plugin bundle separately inside one JS isolate,
// so Symbol.for shares one serial queue across both bundles without extra locks.
export function runQuickLibraryStorageOp<T>(op: () => Promise<T>): Promise<T> {
  const host = globalThis as Record<symbol, Promise<unknown> | undefined>;
  const tail = host[QUEUE_SYMBOL] ?? Promise.resolve();
  const next = tail.catch(() => undefined).then(op);
  host[QUEUE_SYMBOL] = next.then(
    () => undefined,
    () => undefined,
  );
  return next;
}

export function formatLegacyQuickNoteMarkdown(name: string, value: string): string {
  const title = name.trim() || 'Untitled';
  const body = value.replace(/\r\n/g, '\n');
  if (body.trim() === '') return `# ${title}\n\n`;
  const leading = body.trimStart();
  const heading = `# ${title}`;
  if (
    leading === heading ||
    leading.startsWith(`${heading}\n`) ||
    leading.startsWith(`${heading} \n`)
  ) {
    return body;
  }
  return `${heading}\n\n${body}`;
}

export function isNoteAlreadyExistsError(reason: unknown): boolean {
  const text = reason instanceof Error ? reason.message : String(reason);
  return text.includes('notes_already_exists');
}

function parseLegacyEntries(stored: string | null): LegacyLibraryEntry[] | null {
  if (stored === null) return null;
  const parsed: unknown = JSON.parse(stored);
  if (!Array.isArray(parsed)) return null;
  return parsed as LegacyLibraryEntry[];
}

export async function migrateLegacyQuickNotes(
  deps: LegacyNotesMigrationDeps,
): Promise<{ migratedCount: number; cleanedLibrary: boolean }> {
  const rawLibrary = await runQuickLibraryStorageOp(() =>
    deps.storage.getItem(LEGACY_LIBRARY_ITEMS_KEY),
  );
  let entries: LegacyLibraryEntry[] | null;
  try {
    entries = parseLegacyEntries(rawLibrary);
  } catch {
    return { migratedCount: 0, cleanedLibrary: false };
  }
  if (!entries) return { migratedCount: 0, cleanedLibrary: false };

  const legacyNotes = entries.filter(
    (entry) =>
      typeof entry === 'object' &&
      entry !== null &&
      entry.kind === 'note' &&
      typeof entry.id === 'string' &&
      entry.id.trim().length > 0 &&
      typeof entry.name === 'string' &&
      typeof entry.value === 'string',
  );
  if (legacyNotes.length === 0) return { migratedCount: 0, cleanedLibrary: false };

  // Rewrite legacy usage keys before removing note kinds from LEGACY_LIBRARY_ITEMS_KEY.
  try {
    const rawUsage = await deps.storage.getItem(USAGE_KEY);
    if (rawUsage !== null) {
      const parsedUsage = parseUsage(rawUsage);
      const kinds = parseLibraryToolKinds(rawLibrary);
      const { value, migrated } = migrateUsage(parsedUsage, kinds);
      if (migrated) {
        await deps.storage.setItem(USAGE_KEY, JSON.stringify(value));
      }
    }
  } catch {
    // Damaged usage JSON must not block migrating the user's note content.
  }

  const migratedIds = new Set<string>();
  for (const item of legacyNotes) {
    const title = item.name.trim() || 'Untitled';
    try {
      await deps.createNote({
        id: item.id,
        title,
        content: formatLegacyQuickNoteMarkdown(title, item.value),
      });
      migratedIds.add(item.id);
    } catch (reason) {
      if (isNoteAlreadyExistsError(reason)) {
        migratedIds.add(item.id);
      } else {
        throw reason;
      }
    }
  }

  await runQuickLibraryStorageOp(async () => {
    const latestRaw = await deps.storage.getItem(LEGACY_LIBRARY_ITEMS_KEY);
    const latest = parseLegacyEntries(latestRaw) ?? [];
    const remaining = latest.filter(
      (entry) => !(entry?.kind === 'note' && migratedIds.has(entry.id)),
    );
    await deps.storage.setItem(LEGACY_LIBRARY_ITEMS_KEY, JSON.stringify(remaining));
  });
  return { migratedCount: migratedIds.size, cleanedLibrary: true };
}

export function createLegacyQuickNotesMigrator(
  storage: LegacyNotesMigrationStorage,
  createNote: LegacyNotesMigrationDeps['createNote'],
  canRun: () => boolean | Promise<boolean>,
): () => Promise<void> {
  let done = false;
  let inFlight: Promise<void> | null = null;
  return () => {
    if (done) return Promise.resolve();
    if (inFlight !== null) return inFlight;
    const run = Promise.resolve()
      .then(() => canRun())
      .then(async (allowed) => {
        if (!allowed) return;
        await migrateLegacyQuickNotes({ storage, createNote });
        done = true;
      })
      .catch((reason) => {
        console.warn('Could not migrate legacy quick notes:', reason);
      })
      .finally(() => {
        if (inFlight === run) inFlight = null;
      });
    inFlight = run;
    return run;
  };
}
