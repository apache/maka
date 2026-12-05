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

import { randomUUID } from 'crypto';
import { signal, Storage } from 'nsh';
import type { AgentFileEntry, WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';
import type { Host } from '../../../../products/maka/workbench/app/host';
import {
  extractDocumentTitle,
  extractWikiLinks,
  parseFrontmatterMeta,
  updateFrontmatterStatus,
  type NoteFrontmatterMeta,
  type NoteStatus,
} from './markdownCodec';

export interface PersonalNote {
  id: string;
  title: string;
  content: string;
  updatedAt: number;
}

export interface CollectionDocSummary {
  key: string;
  scope: 'personal' | 'workspace';
  title: string;
  subtitle: string;
  meta: NoteFrontmatterMeta;
  links: string[];
  personalId?: string;
  workspacePath?: WorkspacePath;
  workspaceLabel?: string;
}

const STORAGE_KEY = 'maka.notes.personal.v1';

function parsePersonalNotes(raw: string | null): PersonalNote[] {
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is PersonalNote =>
        typeof item === 'object' &&
        item !== null &&
        typeof (item as PersonalNote).id === 'string' &&
        typeof (item as PersonalNote).title === 'string' &&
        typeof (item as PersonalNote).content === 'string' &&
        typeof (item as PersonalNote).updatedAt === 'number',
    );
  } catch {
    return [];
  }
}

export function createPersonalNotesStore() {
  const notes = signal<readonly PersonalNote[]>([]);
  const loaded = signal(false);
  let persistQueue: Promise<void> = Promise.resolve();

  const ready = Storage.getItem(STORAGE_KEY)
    .then((raw) => {
      const items = parsePersonalNotes(raw);
      notes.set(items.sort((a, b) => b.updatedAt - a.updatedAt));
      loaded.set(true);
    })
    .catch(() => {
      loaded.set(true);
    });

  const persist = (next: readonly PersonalNote[]) => {
    const serialized = JSON.stringify(next);
    persistQueue = persistQueue
      .then(() => Storage.setItem(STORAGE_KEY, serialized))
      .catch(() => undefined);
  };

  const createNote = (title = 'Untitled', content = ''): PersonalNote => {
    const note: PersonalNote = {
      id: randomUUID().slice(0, 12),
      title,
      content,
      updatedAt: Date.now(),
    };
    const next = [note, ...notes()];
    notes.set(next);
    persist(next);
    return note;
  };

  const getNote = (id: string): PersonalNote | undefined => notes().find((n) => n.id === id);

  const updateNote = (id: string, content: string): PersonalNote | undefined => {
    const existing = getNote(id);
    if (!existing) return undefined;
    const title = extractDocumentTitle(content, existing.title || 'Untitled');
    const updated: PersonalNote = { ...existing, title, content, updatedAt: Date.now() };
    const next = [updated, ...notes().filter((n) => n.id !== id)];
    notes.set(next);
    persist(next);
    return updated;
  };

  const setNoteStatus = (id: string, status: NoteStatus): PersonalNote | undefined => {
    const existing = getNote(id);
    if (!existing) return undefined;
    return updateNote(id, updateFrontmatterStatus(existing.content, status));
  };

  const deleteNote = (id: string) => {
    const next = notes().filter((n) => n.id !== id);
    notes.set(next);
    persist(next);
  };

  const searchPersonal = (query: string): PersonalNote[] => {
    const q = query.trim().toLowerCase();
    if (!q) return [...notes()];
    return notes().filter(
      (note) => note.title.toLowerCase().includes(q) || note.content.toLowerCase().includes(q),
    );
  };

  return {
    notes,
    loaded,
    ready,
    createNote,
    getNote,
    updateNote,
    setNoteStatus,
    deleteNote,
    searchPersonal,
  };
}

export type PersonalNotesStore = ReturnType<typeof createPersonalNotesStore>;

export interface WorkspaceMarkdownFile {
  path: WorkspacePath;
  label: string;
  title: string;
  meta: NoteFrontmatterMeta;
  links: string[];
}

const MD_EXT_RE = /\.(md|markdown|mdx)$/i;

async function listDirectoryOnce(
  host: Host,
  sessionId: string,
  directory: WorkspacePath | null,
): Promise<AgentFileEntry[]> {
  let sub: Awaited<ReturnType<typeof host.subscribe>> | null = null;
  try {
    sub = await host.subscribe('agent', 'fileCandidates', {
      target: { kind: 'session', sessionId },
      directory,
      query: '',
    });
    const next = await sub.next();
    return ((next?.entries ?? []) as AgentFileEntry[]) || [];
  } catch {
    return [];
  } finally {
    void sub?.close().catch(() => undefined);
  }
}

export async function listWorkspaceMarkdownFiles(
  host: Host,
  sessionId: string,
  query = '',
): Promise<WorkspaceMarkdownFile[]> {
  const seen = new Map<string, WorkspacePath>();
  const q = query.trim().toLowerCase();

  // 1. If a search query is given, ask fileCandidates directly first
  if (q) {
    let sub: Awaited<ReturnType<typeof host.subscribe>> | null = null;
    try {
      sub = await host.subscribe('agent', 'fileCandidates', {
        target: { kind: 'session', sessionId },
        directory: null,
        query: q,
      });
      const next = await sub.next();
      for (const e of (next?.entries ?? []) as AgentFileEntry[]) {
        if (e.kind === 'file') {
          const label = host.pathLabel(e.path);
          if (MD_EXT_RE.test(label)) seen.set(label, e.path);
        }
      }
    } catch {
      // Ignore transient query failure.
    } finally {
      void sub?.close().catch(() => undefined);
    }
  }

  // 2. Scan root + common doc directories (depth 2) so all workspace .md files appear reliably
  const rootEntries = await listDirectoryOnce(host, sessionId, null);
  const dirsToScan: WorkspacePath[] = [];
  for (const entry of rootEntries) {
    const label = host.pathLabel(entry.path);
    if (entry.kind === 'file' && MD_EXT_RE.test(label)) {
      if (!q || label.toLowerCase().includes(q)) seen.set(label, entry.path);
    } else if (
      entry.kind === 'directory' &&
      !label.startsWith('.') &&
      label !== 'node_modules' &&
      label !== 'target'
    ) {
      dirsToScan.push(entry.path);
    } else if (entry.kind === 'directory' && label === '.maka') {
      dirsToScan.push(entry.path);
    }
  }

  const nestedBatches = await Promise.all(
    dirsToScan.slice(0, 10).map((dir) => listDirectoryOnce(host, sessionId, dir)),
  );
  for (const entries of nestedBatches) {
    for (const entry of entries) {
      const label = host.pathLabel(entry.path);
      if (entry.kind === 'file' && MD_EXT_RE.test(label)) {
        if (!q || label.toLowerCase().includes(q)) seen.set(label, entry.path);
      }
    }
  }

  const results: WorkspaceMarkdownFile[] = [];
  const entriesList = [...seen.entries()].slice(0, 30);

  await Promise.all(
    entriesList.map(async ([label, path]) => {
      let title = label.split('/').at(-1) || label;
      let meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
      let links: string[] = [];
      try {
        const sub = await host.readFile({ sessionId, path });
        try {
          const view = await sub.readFile();
          if (view.kind === 'text') {
            const raw = view.rows.originalText();
            title = extractDocumentTitle(raw, title);
            meta = parseFrontmatterMeta(raw);
            links = extractWikiLinks(raw);
          }
        } finally {
          await sub.close().catch(() => undefined);
        }
      } catch {
        // Keep filename fallback if unreadable.
      }
      results.push({ path, label, title, meta, links });
    }),
  );

  return results.sort((a, b) => a.label.localeCompare(b.label));
}
