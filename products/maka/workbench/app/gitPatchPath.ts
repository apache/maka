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
import { Buffer } from 'buffer';
import type { WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';

// Display labels replace control characters, but DiffView uses the decoded path.
export function workspacePatchPath(path: WorkspacePath, label: string): string {
  return label.includes('\uFFFD')
    ? Buffer.from(path.bytesBase64, 'base64').toString('utf8')
    : label;
}

function stripPrefix(value: string, prefix: string): string {
  return value.startsWith(prefix) ? value.slice(prefix.length) : value;
}

function readQuotedToken(input: string): { readonly token: string; readonly rest: string } | null {
  if (!input.startsWith('"')) return null;
  for (let i = 1; i < input.length; i += 1) {
    const ch = input[i];
    if (ch === '\\') {
      i += 1;
      continue;
    }
    if (ch === '"') {
      return { token: input.slice(0, i + 1), rest: input.slice(i + 1) };
    }
  }
  return null;
}

/** Decodes a git path token (including quoted octal UTF-8 escapes) without stripping `a/` or `b/`. */
export function unquoteGitName(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === '/dev/null') return '';
  if (trimmed.startsWith('"') && trimmed.endsWith('"')) {
    // Git escapes bytes, not Unicode code points. Decode after joining the octets.
    const bytes = Array.from(
      trimmed.slice(1, -1).matchAll(/([^\\]+)|\\([0-7]{3}|.)/g),
      ([, plain, escape]) =>
        plain !== undefined
          ? Buffer.from(plain)
          : Buffer.from(escape.length === 3 ? [Number.parseInt(escape, 8)] : escape),
    );
    return Buffer.concat(bytes).toString('utf8');
  }
  return trimmed;
}

export function unquoteGitPath(raw: string): string {
  const unquoted = unquoteGitName(raw);
  if (unquoted.startsWith('a/') || unquoted.startsWith('b/')) {
    return unquoted.slice(2);
  }
  return unquoted;
}

/**
 * Parses the old and new paths from a `diff --git <old> <new>` header line,
 * mirroring nsh-base's `git_names` parser so header-only patches (empty files,
 * mode-only changes, binaries) resolve to the same path keys as DiffView.
 */
export function parseGitDiffHeaderPaths(
  line: string,
): { readonly oldPath: string; readonly newPath: string } | null {
  const clean = line.endsWith('\r') ? line.slice(0, -1) : line;
  if (!clean.startsWith('diff --git ')) return null;
  const names = clean.slice('diff --git '.length);
  if (!names) return null;

  if (names.startsWith('"')) {
    const first = readQuotedToken(names);
    if (!first || !first.rest.startsWith(' ')) return null;
    const secondPart = first.rest.slice(1);
    const second = secondPart.startsWith('"') ? readQuotedToken(secondPart)?.token : secondPart;
    if (!second) return null;
    return {
      oldPath: stripPrefix(unquoteGitName(first.token), 'a/'),
      newPath: stripPrefix(unquoteGitName(second), 'b/'),
    };
  }

  const quotedNewAt = names.indexOf(' "b/');
  if (quotedNewAt >= 0) {
    const second = readQuotedToken(names.slice(quotedNewAt + 1))?.token;
    if (!second) return null;
    return {
      oldPath: stripPrefix(names.slice(0, quotedNewAt), 'a/'),
      newPath: stripPrefix(unquoteGitName(second), 'b/'),
    };
  }

  const half = Math.floor(names.length / 2);
  if (names.length % 2 === 1 && names[half] === ' ') {
    const oldStripped = stripPrefix(names.slice(0, half), 'a/');
    const newStripped = stripPrefix(names.slice(half + 1), 'b/');
    if (oldStripped === newStripped) {
      return { oldPath: oldStripped, newPath: newStripped };
    }
  }

  const at = names.indexOf(' b/');
  if (at < 0) return null;
  return {
    oldPath: stripPrefix(names.slice(0, at), 'a/'),
    newPath: names.slice(at + 3),
  };
}

export function* gitFilePatches(patch: string) {
  const chunks = patch.split(/(?=^diff --git )/m);
  for (let i = 0; i < chunks.length; i++) {
    const chunk = chunks[i]!;
    if (!chunk.startsWith('diff --git ')) continue;

    // Git represents a type change as adjacent deletion and creation sections with the same header.
    const afterHeader = chunk.indexOf('\n') + 1;
    const next = chunks[i + 1];
    if (
      chunk.startsWith('deleted file mode ', afterHeader) &&
      next?.startsWith(chunk.slice(0, afterHeader) + 'new file mode ')
    ) {
      yield chunk + next;
      i++;
    } else {
      yield chunk;
    }
  }
}
