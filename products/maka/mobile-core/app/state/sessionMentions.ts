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

import type { TextViewInline } from 'nsh/base';

const mention =
  /\[([@#](?:\\[^\r\n]|[^\]\\\r\n])+)\]\((maka:\/\/(?:root\/[a-f0-9]{64}\/)?session\/[A-Za-z0-9_-]+)\)/g;

export function sessionMentions(source: string) {
  const links = [];
  let text = '';
  let at = 0;
  if (source.includes('maka://')) {
    for (const match of source.matchAll(mention)) {
      text += source.slice(at, match.index);
      const start = text.length;
      const label = match[1]!.replace(/\\([\[\]\\/])/g, '$1');
      text += label;
      links.push({ start, end: text.length, label, url: match[2]!, raw: match[0] });
      at = match.index + match[0].length;
    }
  }
  return { text: text + source.slice(at), links };
}

type Display = ReturnType<typeof sessionMentions>;
type Range = { start: number; end: number };

export function draftCompletion<T extends Range>(
  { text, links }: Display,
  selection: Range,
  match: (text: string, selection: Range) => T | null,
) {
  const token = match(text, selection);
  if (!token) return null;
  const link = links.find(({ start, end }) => start < token.end && token.start < end);
  if (!link) return token;
  // A file token can scan past the caret into the next @label, but a linked label is never a query.
  return link.start < selection.start ? null : { ...token, end: link.start };
}

export function mentionContent({ text, links }: Display): TextViewInline[] {
  const content: TextViewInline[] = [];
  let at = 0;
  for (const { start, end, label, url } of links) {
    if (start > at) content.push({ type: 'text', text: text.slice(at, start) });
    content.push({ type: 'link', url, content: [{ type: 'text', text: label }] });
    at = end;
  }
  if (at < text.length) content.push({ type: 'text', text: text.slice(at) });
  return content;
}

export function replaceMentionText({ text, links }: Display, range: Range, insert: string) {
  let before = text.slice(0, range.start);
  let after = text.slice(range.end);
  for (let i = links.length - 1; i >= 0; i--) {
    const { start, end, raw } = links[i]!;
    if (end <= range.start) before = before.slice(0, start) + raw + before.slice(end);
    else if (start >= range.end)
      after = after.slice(0, start - range.end) + raw + after.slice(end - range.end);
  }
  return before + insert + after;
}

export function insertMentionText(
  display: Display,
  range: Range,
  text: string,
  commit: (source: string) => void,
) {
  const insert = text.replace(/\r\n?/g, '\n');
  const source = replaceMentionText(display, range, insert);
  const value = sessionMentions(source).text;
  // Native inputs suppress onChange when only the link destination changes.
  if (value === display.text) {
    commit(source);
    return;
  }
  return { source, value, insert: sessionMentions(insert).text };
}

export function editMentionText(display: Display, next: string, selection: Range) {
  if (!display.links.length) return next;
  const { text } = display;
  let start = 0;
  while (start < selection.start && start < text.length && text[start] === next[start]) start++;
  let end = text.length;
  let tail = next.length;
  while (end > start && tail > start && text[end - 1] === next[tail - 1]) {
    end--;
    tail--;
  }
  while (start < end && start < tail && text[start] === next[start]) start++;
  return replaceMentionText(display, { start, end }, next.slice(start, tail));
}
