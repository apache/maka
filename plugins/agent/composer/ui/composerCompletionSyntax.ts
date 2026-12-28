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

import type { AgentSession, WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';

export type FileDirectoryHint = { prefix: string; path: WorkspacePath };

/**
 * Whether `workspacePath` belongs to a Windows filesystem Host (drive path
 * such as `C:\...` / `C:/...` or UNC `\\server\...`). POSIX absolute paths
 * (`/...`) return `false` regardless of the local UI client OS.
 */
export function isWindowsWorkspacePath(workspacePath: string | null | undefined): boolean {
  if (!workspacePath || workspacePath.startsWith('/')) return false;
  return /^[a-zA-Z]:[\\/]/.test(workspacePath) || workspacePath.startsWith('\\\\');
}

export function parseFileCompletionQuery(
  typed: string,
  directoryHint: FileDirectoryHint | null,
  windows: boolean,
): { query: string; directory: WorkspacePath | null } {
  // `./` (and `.\` on Windows) names the workspace root; `~` is resolved by the Host.
  const normalized = windows ? typed.replaceAll('\\', '/') : typed;
  const value = normalized === '.' ? '' : normalized.replace(/^(\.\/)+/, '');
  const slash = value === '~' ? value.length : value.lastIndexOf('/');
  if (slash <= 0) return { query: value, directory: null };
  const prefix = value.slice(0, slash);
  if (directoryHint?.prefix === prefix) {
    return { query: value.slice(slash + 1), directory: directoryHint.path };
  }
  let binary = '';
  for (const byte of new TextEncoder().encode(prefix)) binary += String.fromCharCode(byte);
  return {
    query: value.slice(slash + 1),
    directory: { bytesBase64: btoa(binary) },
  };
}

export type Selection = { start: number; end: number };
export type CompletionToken = {
  kind: 'slash' | 'skill' | 'file';
  start: number;
  end: number;
  query: string;
  leading: boolean;
};

const whitespace = (character: string) => /\s/.test(character);
const boundary = (text: string, offset: number) =>
  Number.isInteger(offset) &&
  offset >= 0 &&
  offset <= text.length &&
  !(
    offset > 0 &&
    offset < text.length &&
    text.charCodeAt(offset - 1) >= 0xd800 &&
    text.charCodeAt(offset - 1) <= 0xdbff &&
    text.charCodeAt(offset) >= 0xdc00 &&
    text.charCodeAt(offset) <= 0xdfff
  );
export const validSelection = (text: string, selection: Selection) =>
  selection.start <= selection.end &&
  boundary(text, selection.start) &&
  boundary(text, selection.end);

function quotedPrefix(text: string): string {
  // Decode the scanner's quoting: only `\"` and `\\` collapse, so typed paths
  // such as `C:\Users` and `C:\temp` keep their backslashes (JSON escapes
  // reject or rewrite them).
  let decoded = '';
  for (let i = 0; i < text.length; i += 1) {
    const next = text[i + 1];
    if (text[i] === '\\' && (next === '"' || next === '\\')) {
      decoded += next;
      i += 1;
      continue;
    }
    decoded += text[i]!;
  }
  return decoded;
}

function tokenAt(text: string, caret: number, start: number): CompletionToken | null {
  const marker = text[start];
  if (
    start >= caret ||
    (marker !== '/' && marker !== '@' && marker !== '$') ||
    (start > 0 && !whitespace(text[start - 1]))
  )
    return null;
  let end = start + 1;
  let query: string | null;
  if (marker === '@' && text[end] === '"') {
    const content = ++end;
    let closed = false;
    for (; end < text.length && text[end] !== '\r' && text[end] !== '\n'; end++) {
      if (text[end] === '\\' && text[end + 1] !== '\r' && text[end + 1] !== '\n') end++;
      else if (text[end] === '"') {
        closed = true;
        break;
      }
    }
    if (closed) end++;
    // An unfinished quote does not identify where untouched following prose
    // ends. Only replace its typed prefix until a closing quote exists.
    else {
      if (end < caret) return null;
      end = caret;
    }
    if (caret > end) return null;
    const prefixEnd = closed ? Math.min(caret, end - 1) : caret;
    query = quotedPrefix(text.slice(content, Math.max(content, prefixEnd)));
  } else if (marker === '/' || marker === '$') {
    const name = /[\p{L}\p{N}\p{M}._:-]*/uy;
    name.lastIndex = end;
    name.exec(text);
    end = name.lastIndex;
    if (caret > end || (marker === '/' && text[end] === '/')) return null;
    query =
      marker === '/'
        ? text.slice(start + 1, caret).replace(/^skill:/, '')
        : text.slice(start + 1, caret);
  } else {
    while (end < caret && !whitespace(text[end]) && text[end] !== '"') end++;
    if (caret > end) return null;
    // Past the caret, only an ASCII path continues the reference: prose written
    // without a space, as in Chinese, is not replaced with it.
    while (end < text.length && /[!#-~]/.test(text[end])) end++;
    query = text.slice(start + 1, caret);
  }
  if (query === null) return null;
  return {
    kind:
      marker === '@'
        ? 'file'
        : marker === '$' || text.startsWith('/skill:', start)
          ? 'skill'
          : 'slash',
    start,
    end,
    query,
    leading: text.search(/\S/) === start,
  };
}

function quotedStart(text: string, before: number): number {
  if (before <= 0) return -1;
  let start = text.lastIndexOf('@"', before - 1);
  while (start > 0 && !whitespace(text[start - 1])) start = text.lastIndexOf('@"', start - 1);
  return start;
}

/** Finds a completion at the actual UTF-16 caret, including its remaining suffix. */
export function completionToken(text: string, selection: Selection): CompletionToken | null {
  if (!validSelection(text, selection) || selection.start !== selection.end) return null;
  const caret = selection.start;
  const quoted = quotedStart(text, caret);
  let excluded = -1;
  if (quoted >= 0) {
    // A quoted filename may contain spaces and even a final " @". In that
    // case the nearest @" is the outer reference's closing quote.
    const previous = quotedStart(text, quoted);
    const enclosing = previous >= 0 ? tokenAt(text, quoted + 1, previous) : null;
    if (enclosing && enclosing.end > quoted) {
      const outer = tokenAt(text, caret, previous);
      if (outer) return outer;
      excluded = quoted;
    } else {
      const token = tokenAt(text, caret, quoted);
      if (token) return token;
    }
  }
  let start = caret;
  while (start > 0 && !whitespace(text[start - 1])) start--;
  return start === excluded ? null : tokenAt(text, caret, start);
}

/** One native replacement keeps the existing prose and supplies token boundaries. */
export function referenceEdit(
  text: string,
  selection: Selection,
  token: CompletionToken | null,
  insert: string,
): { start: number; end: number; text: string } {
  const range = token ?? selection;
  if (!validSelection(text, selection) || !validSelection(text, range))
    throw new RangeError('Invalid UTF-16 completion range.');
  const { start } = range;
  let { end } = range;
  if (!insert) return { start, end, text: '' };
  const before = start > 0 && !whitespace(text[start - 1]) ? ' ' : '';
  let after = ' ';
  if (end < text.length && whitespace(text[end])) {
    // Reuse the existing separator so the native caret lands after it rather
    // than letting the next character join the completed reference.
    after = text[end++];
    if (after === '\r' && text[end] === '\n') after += text[end++];
  }
  return { start, end, text: before + insert + after };
}

const pathDecoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

export function decodeFilePath(path: WorkspacePath): string | null {
  try {
    return pathDecoder.decode(Uint8Array.from(atob(path.bytesBase64), (ch) => ch.charCodeAt(0)));
  } catch {
    // Opaque bytes stay authoritative; display labels are never decoded back into paths.
    return null;
  }
}

/** File references remain text; quoting preserves spaces and literal path characters. */
export function fileInvocation(path: string): string {
  return '@' + (!path || /[\s"'\\\u0000-\u001f\u007f]/.test(path) ? JSON.stringify(path) : path);
}

/** A personal note reference retains its title and stable note:// URI in the message text. */
function encodeNoteUriPath(raw: string): string {
  return raw
    .replace(/\(/g, '%28')
    .replace(/\)/g, '%29')
    .replace(/\s/g, (ch) => encodeURIComponent(ch));
}

export function noteInvocation(note: { id: string; title: string; uri?: string }): string {
  const label = (note.title || note.id)
    .replace(/[\p{Cc}\p{Zl}\p{Zp}]/gu, ' ')
    .replace(/[\\\]]/g, '\\$&');
  const rawUri =
    note.uri && note.uri.startsWith('note://')
      ? `note://${encodeNoteUriPath(note.uri.slice('note://'.length))}`
      : `note://${encodeNoteUriPath(
          note.id.replace(/%/g, '%25').replace(/#/g, '%23').replace(/\?/g, '%3F'),
        )}`;
  return `[@${label}](${rawUri})`;
}

/** A session reference retains its title and stable ID in the message text. */
export function sessionInvocation(
  session: Pick<AgentSession, 'id' | 'title' | 'kind'> & {
    readonly rootId?: string;
    readonly rootName?: string;
    readonly isBaka?: boolean;
  },
): string {
  const baseTitle = session.title || (session.isBaka ? 'Baka' : session.id);
  const displayTitle =
    session.rootId && session.rootName ? `${baseTitle} (${session.rootName})` : baseTitle;
  const label = displayTitle.replace(/[\p{Cc}\p{Zl}\p{Zp}]/gu, ' ').replace(/[\\\]/]/g, '\\$&');
  const marker = session.kind === 'room' ? '#' : '@';
  const target = session.rootId
    ? `maka://root/${session.rootId}/session/${session.id}`
    : `maka://session/${session.id}`;
  return `[${marker}${label}](${target})`;
}

export function matchesBakaMentionQuery(rawQuery: string, computerName?: string): boolean {
  const query = rawQuery.trim().toLowerCase();
  if (!query) return true;
  const compactQuery = query.replace(/\s+/g, '');
  const targets = computerName
    ? [
        'baka',
        'maka baka',
        computerName.toLowerCase(),
        `baka ${computerName}`.toLowerCase(),
        `maka baka ${computerName}`.toLowerCase(),
      ]
    : ['baka', 'maka baka'];
  return targets.some(
    (target) => target.includes(query) || target.replace(/\s+/g, '').includes(compactQuery),
  );
}

export const PEER_MENTION_LIMIT = 12;

export function peerSessionMentions(
  sessions: readonly AgentSession[],
  root: { rootId: string; name: string },
  query: string,
  bakaId?: string,
  mounted: Iterable<AgentSession> = [],
) {
  const nameQuery = query.trim().toLowerCase();
  const matchesComputer = nameQuery !== '' && root.name.toLowerCase().includes(nameQuery);
  const matches = (session: AgentSession) =>
    session.id !== bakaId && (matchesComputer || session.title.includes(query));
  const found = sessions.filter(matches).slice(0, PEER_MENTION_LIMIT);
  if (found.length < PEER_MENTION_LIMIT) {
    const seen = new Set(sessions.map((session) => session.id));
    for (const session of mounted) {
      if (seen.has(session.id) || !matches(session)) continue;
      seen.add(session.id);
      found.push(session);
      if (found.length === PEER_MENTION_LIMIT) break;
    }
  }
  return found.map((session) => ({ ...session, rootId: root.rootId, rootName: root.name }));
}

export function sessionMentionGroups<T extends { rootId?: string; isBaka?: boolean; kind: string }>(
  sessions: readonly T[],
) {
  const current = sessions.filter((session) => !session.rootId);
  const peers = new Map<string, T[]>();
  for (const session of sessions) {
    if (!session.rootId) continue;
    const group = peers.get(session.rootId);
    if (group) group.push(session);
    else peers.set(session.rootId, [session]);
  }
  return [
    current.filter((session) => session.isBaka),
    current.filter((session) => session.kind === 'room').slice(0, 8),
    current.filter((session) => !session.isBaka && session.kind === 'agent').slice(0, 12),
    ...peers.values(),
  ].filter((items) => items.length > 0);
}

export function interleavePeerGroups<T>(groups: readonly (readonly T[])[], limit: number): T[] {
  const out: T[] = [];
  const cursors = groups.map(() => 0);
  while (out.length < limit) {
    let advanced = false;
    for (let i = 0; i < groups.length && out.length < limit; i += 1) {
      const group = groups[i]!;
      const index = cursors[i]!;
      if (index < group.length) {
        out.push(group[index]!);
        cursors[i] = index + 1;
        advanced = true;
      }
    }
    if (!advanced) break;
  }
  return out;
}

/**
 * Takes every reference to one session out of a draft, whatever title it shows, with the
 * spaces around it: one space stays only where two words met.
 */
export function stripSessionReference(draft: string, sessionId: string): string {
  const id = sessionId.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const reference = new RegExp(
    `[ \\t]*\\[[@#](?:\\\\[^\\r\\n]|[^\\]\\\\\\r\\n])+\\]\\(maka://session/${id}\\)[ \\t]*`,
    'g',
  );
  return draft.replace(reference, (found, at: number) => {
    const before = draft[at - 1];
    const after = draft[at + found.length];
    return before !== undefined &&
      after !== undefined &&
      !/\s/.test(before) &&
      !/[\s.,;:!?)\]}]/.test(after)
      ? ' '
      : '';
  });
}
