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

export type SpecMarkdownSegment =
  | {
      readonly kind: 'markdown';
      readonly key: string;
      readonly start: number;
      readonly text: string;
    }
  | {
      readonly kind: 'spec';
      readonly key: string;
      readonly slot: number;
      readonly source: string;
      readonly end: number;
      readonly closed: boolean;
    };

function stripFenceIndent(body: string, indentLen: number): string {
  if (indentLen <= 0 || !body) return body;
  const re = new RegExp(`^ {1,${indentLen}}`, 'gm');
  return body.replace(re, '');
}

/**
 * Splits top-level ```spec / ~~~spec fenced code blocks out of a Markdown
 * stream into stable keyed segments so streaming chunks update SpecView in
 * place without remounting native inputs/signals or colliding sibling blocks.
 */
export function splitSpecMarkdown(markdown: string): readonly SpecMarkdownSegment[] {
  if (!/[`~]{3,}[ \t]*spec(?:[ \t\r\n]|$)/i.test(markdown)) {
    return [{ kind: 'markdown', key: 'm:0', start: 0, text: markdown }];
  }

  const segments: SpecMarkdownSegment[] = [];
  let mdStart = 0;
  let specSlot = 0;

  type ScanState =
    | { kind: 'normal' }
    | { kind: 'otherFence'; char: '`' | '~'; len: number }
    | {
        kind: 'specFence';
        char: '`' | '~';
        len: number;
        indentLen: number;
        bodyStart: number;
      };

  let state: ScanState = { kind: 'normal' };
  let pos = 0;

  while (pos < markdown.length) {
    const nl = markdown.indexOf('\n', pos);
    const hasNewline = nl !== -1;
    const lineEnd = hasNewline ? nl : markdown.length;
    const rawLine = markdown.slice(pos, lineEnd);
    const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine;
    const nextPos = hasNewline ? nl + 1 : markdown.length;

    if (state.kind === 'normal') {
      const open = /^( {0,3})(`{3,}|~{3,})([ \t]*)(.*)$/.exec(line);
      if (open && hasNewline) {
        const indentLen = open[1]!.length;
        const fence = open[2]!;
        const markerChar = fence[0] as '`' | '~';
        const markerLen = fence.length;
        const info = open[4]!;
        if (!(markerChar === '`' && info.includes('`'))) {
          const lang = (info.trim().split(/[ \t]+/, 1)[0] ?? '').toLowerCase();
          if (lang === 'spec') {
            const before = markdown.slice(mdStart, pos);
            if (before.trim().length > 0) {
              segments.push({
                kind: 'markdown',
                key: `m:${specSlot}`,
                start: mdStart,
                text: before,
              });
            }
            state = {
              kind: 'specFence',
              char: markerChar,
              len: markerLen,
              indentLen,
              bodyStart: nextPos,
            };
          } else {
            state = { kind: 'otherFence', char: markerChar, len: markerLen };
          }
        }
      }
    } else if (state.kind === 'otherFence') {
      const close = /^ {0,3}(`{3,}|~{3,})[ \t]*$/.exec(line);
      if (close && close[1]![0] === state.char && close[1]!.length >= state.len) {
        state = { kind: 'normal' };
      }
    } else {
      const close = /^ {0,3}(`{3,}|~{3,})[ \t]*$/.exec(line);
      if (close && close[1]![0] === state.char && close[1]!.length >= state.len) {
        let rawBody = markdown.slice(state.bodyStart, pos);
        if (rawBody.endsWith('\r\n')) {
          rawBody = rawBody.slice(0, -2);
        } else if (rawBody.endsWith('\n')) {
          rawBody = rawBody.slice(0, -1);
        }
        rawBody = stripFenceIndent(rawBody, state.indentLen);
        const slot = specSlot++;
        segments.push({
          kind: 'spec',
          key: `s:${slot}`,
          slot,
          source: rawBody,
          end: nextPos,
          closed: true,
        });
        mdStart = nextPos;
        state = { kind: 'normal' };
      }
    }

    pos = nextPos;
  }

  if (state.kind === 'specFence') {
    const rawBody = stripFenceIndent(markdown.slice(state.bodyStart), state.indentLen);
    const slot = specSlot++;
    segments.push({
      kind: 'spec',
      key: `s:${slot}`,
      slot,
      source: rawBody,
      end: markdown.length,
      closed: false,
    });
    mdStart = markdown.length;
  }

  if (specSlot === 0) {
    return [{ kind: 'markdown', key: 'm:0', start: 0, text: markdown }];
  }

  if (mdStart < markdown.length) {
    const tail = markdown.slice(mdStart);
    if (tail.trim().length > 0) {
      segments.push({
        kind: 'markdown',
        key: `m:${specSlot}`,
        start: mdStart,
        text: tail,
      });
    }
  }

  return segments;
}
