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

const previewLength = 320;
export const userMessagePreviewLines = 5;
export const bakaUserMessagePreviewLines = 7;
const link = /\[((?:\\[^\r\n]|[^[\]\\\r\n])+)\]\([^\r\n)]+\)/y;
const wideCharacter =
  /[\p{Ideographic}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Extended_Pictographic}\uFF01-\uFF60]/u;

export type UserMessagePreviewOptions = {
  /** Maximum visible lines before collapsing. Defaults to `userMessagePreviewLines` (5). */
  maxLines?: number;
  /** Half-width character columns per visual line (measured from bubble width). */
  columnsPerLine?: number;
  /** Maximum characters in the generated preview excerpt. */
  maxChars?: number;
};

export function userMessagePreview(
  text: string,
  compact = false,
  options?: UserMessagePreviewOptions,
): string | null {
  const maxLines = Math.max(1, options?.maxLines ?? userMessagePreviewLines);
  const columnsPerLine =
    options?.columnsPerLine !== undefined
      ? Math.max(16, Math.floor(options.columnsPerLine))
      : undefined;
  const maxChars = options?.maxChars ?? (maxLines > userMessagePreviewLines ? 520 : previewLength);
  const columnBudget =
    columnsPerLine !== undefined ? columnsPerLine * maxLines : compact ? 160 : 400;
  const body = text.trimEnd();
  if (
    columnsPerLine === undefined &&
    body.length * 2 <= columnBudget &&
    body.split(/\r\n|\r|\n/, maxLines + 1).length <= maxLines
  ) {
    return null;
  }
  let preview = '';
  let lines = 1;
  let lineColumns = 0;
  let columns = 0;
  for (let at = 0; at < body.length; ) {
    let visible;
    if (body[at] === '[') {
      link.lastIndex = at;
      const match = link.exec(body);
      if (match) {
        visible = match[1]!.replace(/\\([\[\]\\])/g, '$1');
        at = link.lastIndex;
      }
    }
    if (visible === undefined) {
      if (body[at] === '\r' || body[at] === '\n') {
        at += body.startsWith('\r\n', at) ? 2 : 1;
        if (++lines > maxLines) break;
        lineColumns = 0;
        preview += '\n';
        continue;
      }
      visible = String.fromCodePoint(body.codePointAt(at)!);
      at += visible.length;
    }
    for (const char of visible) {
      const width = wideCharacter.test(char) ? 2 : 1;
      columns += width;
      if (columnsPerLine !== undefined) {
        if (lineColumns + width > columnsPerLine) {
          if (++lines > maxLines) return excerpt(preview, maxChars);
          lineColumns = width;
        } else {
          lineColumns += width;
        }
      } else if (columns > columnBudget) {
        return excerpt(preview, maxChars);
      }
      preview += char;
    }
  }
  return lines > maxLines ? excerpt(preview, maxChars) : null;
}

function excerpt(text: string, limit: number): string {
  return (
    text
      .slice(0, limit)
      .replace(/[\uD800-\uDBFF]$/, '')
      .trimEnd() + '…'
  );
}

/**
 * Replaces Markdown links with their visible labels and trims trailing whitespace so native
 * `onTextLayout` line-count measurement matches the rendered user-message text.
 */
export function normalizeUserMessagePreviewText(text: string): string {
  const body = text.trimEnd();
  let result = '';
  for (let at = 0; at < body.length; ) {
    if (body[at] === '[') {
      link.lastIndex = at;
      const match = link.exec(body);
      if (match) {
        result += match[1]!.replace(/\\([[\]\\])/g, '$1');
        at = link.lastIndex;
        continue;
      }
    }
    const char = String.fromCodePoint(body.codePointAt(at)!);
    result += char;
    at += char.length;
  }
  return result;
}

/** True when explicit newline breaks alone already exceed `maxLines`. */
export function hasHardLineOverflow(text: string, maxLines: number): boolean {
  const limit = Math.max(1, maxLines);
  return text.trimEnd().split(/\r\n|\r|\n/, limit + 1).length > limit;
}

/**
 * Evaluates native `Text.onTextLayout` lines against `maxLines` so proportional fonts, CJK,
 * and wide Latin glyphs fold based on actual shaped layout rather than fixed column heuristics.
 */
export function isTextLayoutOverflowing(
  lines: readonly { text: string }[],
  text: string,
  maxLines: number,
): boolean {
  const limit = Math.max(1, maxLines);
  if (lines.length > limit) return true;
  const shown = lines
    .map((line) => line.text)
    .join('')
    .replace(/\s/g, '');
  const expected = text.replace(/\s/g, '');
  return shown.length < expected.length;
}
