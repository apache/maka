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

import { markdownToPlainText } from './messageExport.ts';

export const MAX_NOTIFICATION_PREVIEW_CHARS = 160;

const URL_WITH_BALANCED_PARENS = '(?:\\([^)\\n]*\\)|[^)\\n])*';
const IMAGE_RE = new RegExp(`!\\[([^\\]]*)\\]\\(${URL_WITH_BALANCED_PARENS}\\)`, 'g');
const LINK_RE = new RegExp(`\\[([^\\]]+)\\]\\(${URL_WITH_BALANCED_PARENS}\\)`, 'g');

function truncatePreview(text: string, maxChars: number): string | null {
  if (maxChars <= 0) return null;
  const collapsed = text.replace(/\s+/g, ' ').trim();
  if (!collapsed) return null;
  const chars = [...collapsed];
  if (chars.length <= maxChars) return collapsed;
  if (maxChars === 1) return '…';
  return `${chars
    .slice(0, maxChars - 1)
    .join('')
    .trimEnd()}…`;
}

/**
 * Collapses whitespace and truncates plain technical strings (commands, tool names,
 * error lines, permission grants) without interpreting Markdown syntax.
 */
export function collapseNotificationPreview(
  raw: string | null | undefined,
  maxChars = MAX_NOTIFICATION_PREVIEW_CHARS,
): string | null {
  if (!raw || maxChars <= 0) return null;
  const limit = Math.max(4096, maxChars * 8);
  const capped = raw.length > limit ? raw.slice(0, limit) : raw;
  return truncatePreview(capped, maxChars);
}

/**
 * Stashes complete inline code spans (supporting multi-backtick delimiters) so
 * link compaction, Markdown conversion, and dangling-delimiter cleanup never
 * alter code tokens like `` `**kwargs` ``, `` `fn[T](x)` ``, or `` `__init__.py` ``.
 */
function stashInlineCodeSpans(input: string, stash: (value: string) => string): string {
  let out = '';
  let i = 0;
  while (i < input.length) {
    if (input[i] === '`') {
      let tickLen = 1;
      while (i + tickLen < input.length && input[i + tickLen] === '`') tickLen += 1;
      let search = i + tickLen;
      let closeIdx = -1;
      while (search < input.length) {
        const nextTick = input.indexOf('`', search);
        if (nextTick === -1) break;
        const newlineIdx = input.indexOf('\n', search);
        if (newlineIdx !== -1 && newlineIdx < nextTick) break;
        let runLen = 1;
        while (nextTick + runLen < input.length && input[nextTick + runLen] === '`') runLen += 1;
        if (runLen === tickLen) {
          closeIdx = nextTick;
          break;
        }
        search = nextTick + runLen;
      }
      if (closeIdx !== -1) {
        let code = input.slice(i + tickLen, closeIdx);
        if (code.length >= 2 && code.startsWith(' ') && code.endsWith(' ') && /[^ ]/.test(code)) {
          code = code.slice(1, -1);
        }
        out += stash(code);
        i = closeIdx + tickLen;
        continue;
      }
      out += input.slice(i, i + tickLen);
      i += tickLen;
      continue;
    }
    out += input[i]!;
    i += 1;
  }
  return out;
}

/**
 * Strips complete and truncated Markdown syntax so OS notification toasts show
 * clean plain text even when the backend already collapsed newlines or truncated
 * the preview mid-formatting (e.g. `**注意：#8533 合入后…`).
 */
export function formatNotificationPreview(
  raw: string | null | undefined,
  maxChars = MAX_NOTIFICATION_PREVIEW_CHARS,
): string | null {
  if (!raw || maxChars <= 0) return null;

  const limit = Math.max(4096, maxChars * 8);
  let text = (raw.length > limit ? raw.slice(0, limit) : raw).replace(/\r\n/g, '\n');

  let open = '\uE000';
  let close = '\uE001';
  while (text.includes(open) || text.includes(close)) {
    open += '\uE000';
    close += '\uE001';
  }
  const stashed: string[] = [];
  const stash = (value: string): string => {
    const idx = stashed.length;
    stashed.push(value);
    return `${open}${idx}${close}`;
  };

  if (text.includes('\n')) {
    // Stash multiline fenced code block bodies so fence content survives verbatim.
    const lines = text.split('\n');
    const kept: string[] = [];
    let fenceChar: '`' | '~' | null = null;
    let fenceLen = 0;
    for (const line of lines) {
      if (fenceChar) {
        const closing = line.match(/^ {0,3}(`{3,}|~{3,})\s*$/);
        if (closing && closing[1]![0] === fenceChar && closing[1]!.length >= fenceLen) {
          fenceChar = null;
          fenceLen = 0;
        } else if (line.trim()) {
          kept.push(stash(line.trim()));
        }
        continue;
      }
      const opening = line.match(/^ {0,3}(`{3,}|~{3,})/);
      if (opening) {
        fenceChar = opening[1]![0] as '`' | '~';
        fenceLen = opening[1]!.length;
        continue;
      }
      kept.push(line);
    }
    text = kept.join('\n');
  } else {
    // Strip fenced code openers/closers that were collapsed onto a single line by
    // backend preview builders (e.g. "```ts const x = 1" or "```c# var x = 1;").
    text = text.replace(/(^|\s)(?:```+|~~~+)[^\s`~]*(?=\s|$)/g, '$1');
  }

  // Protect inline code spans, numeric exponentiation (`2**8`), and dunder/snake
  // identifiers (`mcp__a__b`, `__init__.py`) before Markdown stripping.
  text = stashInlineCodeSpans(text, stash);
  text = text.replace(/\b\d+\*\*\d+\b/g, (match) => stash(match));
  text = text.replace(
    /(?<![A-Za-z0-9_])(?:[A-Za-z0-9]+__[A-Za-z0-9_]+|__[A-Za-z0-9_]+__\.[A-Za-z0-9_]+)(?![A-Za-z0-9_])/g,
    (match) => stash(match),
  );

  // Drop standalone thematic breaks so markup-only rules do not render as "---".
  text = text.replace(/^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$/gm, '');

  // Compact complete & truncated Markdown links/images to their visible label so
  // short OS toast bodies are not crowded out by raw URLs.
  text = text
    .replace(IMAGE_RE, (_m, alt: string) => alt.trim())
    .replace(LINK_RE, (_m, label: string) => label.trim())
    .replace(/!?\[([^\]]*)\]\([^)\n]*$/g, (_m, label: string) => label.trim());

  text = markdownToPlainText(text);

  // Strip dangling/unclosed Markdown markers that survive backend truncation.
  text = text
    // Leading heading or blockquote markers surviving a single-line collapse.
    .replace(/^(?:#{1,6}(?:\s+|$)|>\s*)+/, '')
    // Unclosed bold/strikethrough delimiters (including spaceless CJK like `已修复**注意…`).
    .replace(/\*{2,3}|~~/g, '')
    // Unclosed double-underscore emphasis not attached to alphanumeric runs.
    .replace(/(^|[^\p{L}\p{N}])__(?=\S)/gu, '$1')
    .replace(/(?<=\S)__(?=$|[^\p{L}\p{N}])/gu, '')
    // Unclosed leading single italic asterisk (preserves `a * b` and `char* ptr`).
    .replace(/(^|\s)\*(?=[^\s*])/g, '$1')
    // Unclosed leading single italic underscore only on non-ASCII prose (preserves `_private`).
    .replace(/(^|\s)_(?=[^\s_A-Za-z0-9])/g, '$1')
    // Any remaining unmatched backticks from truncated inline code spans.
    .replace(/`+/g, '');

  if (stashed.length > 0) {
    const restoreRe = new RegExp(`${open}(\\d+)${close}`, 'g');
    text = text.replace(restoreRe, (_m, index: string) => stashed[Number(index)] ?? '');
  }

  return truncatePreview(text, maxChars);
}
