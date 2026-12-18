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
const link = /\[((?:\\[^\r\n]|[^[\]\\\r\n])+)\]\([^\r\n)]+\)/y;
const wideCharacter =
  /[\p{Ideographic}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Extended_Pictographic}\uFF01-\uFF60]/u;

export function userMessagePreview(text: string, compact = false): string | null {
  const columnBudget = compact ? 160 : 400;
  const body = text.trimEnd();
  if (
    body.length * 2 <= columnBudget &&
    body.split(/\r\n|\r|\n/, userMessagePreviewLines + 1).length <= userMessagePreviewLines
  ) {
    return null;
  }
  let preview = '';
  let lines = 1;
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
        if (++lines > userMessagePreviewLines) break;
        preview += '\n';
        continue;
      }
      visible = String.fromCodePoint(body.codePointAt(at)!);
      at += visible.length;
    }
    for (const char of visible) {
      columns += wideCharacter.test(char) ? 2 : 1;
      if (columns > columnBudget) return excerpt(preview);
      preview += char;
    }
  }
  return lines > userMessagePreviewLines ? excerpt(preview) : null;
}

function excerpt(text: string): string {
  return (
    text
      .slice(0, previewLength)
      .replace(/[\uD800-\uDBFF]$/, '')
      .trimEnd() + '…'
  );
}
