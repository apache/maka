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

import { messageBytes } from './history.ts';

const sessionLinkPrefix = 'maka://session/';

// Keep the whitespace boundary identical to the host's skill invocation grammar.
export const COMPOSER_TOKEN_PATTERN = String.raw`(?:^|[\t-\r \u{00a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}])(?<skill>/skill:[A-Za-z0-9._-]+(?::[A-Za-z0-9._-]+)*)|(?<session>\[[@#](?:\\[^\r\n]|[^\]\\\r\n])+\]\((?:${sessionLinkPrefix}|maka://root/[a-f0-9]{64}/session/)[A-Za-z0-9_-]+\))`;

const qualifiedSessionLinkPattern = /^maka:\/\/root\/([a-f0-9]{64})\/session\/([A-Za-z0-9_-]+)$/;

export function sessionIdFromLink(target: string): string | undefined {
  if (!target.startsWith(sessionLinkPrefix)) return;
  const id = target.slice(sessionLinkPrefix.length);
  if (id && !/[^A-Za-z0-9_-]/.test(id)) return id;
}

export function qualifiedSessionFromLink(
  target: string,
): { rootId: string; sessionId: string } | undefined {
  const match = qualifiedSessionLinkPattern.exec(target);
  if (!match) return;
  return { rootId: match[1]!, sessionId: match[2]! };
}

/** Loaded gaps remain separate source regions. */
export function skillTextGroups(fragments: readonly { offset: number; text: string }[]) {
  const groups: { offset: number; text: string }[] = [];
  let next = -1;
  for (const fragment of fragments) {
    if (fragment.offset === next) groups[groups.length - 1].text += fragment.text;
    else groups.push({ ...fragment });
    next = fragment.offset + messageBytes(fragment.text);
  }
  return groups;
}

export type SkillTokenSegment =
  | {
      readonly kind: 'text';
      readonly text: string;
      readonly start: number;
      readonly end: number;
      readonly visibleStart: number;
      readonly visibleEnd: number;
    }
  | {
      readonly kind: 'skill';
      readonly text: string;
      readonly start: number;
      readonly end: number;
      readonly visibleStart: number;
      readonly visibleEnd: number;
    }
  | {
      readonly kind: 'session';
      readonly text: string;
      readonly label: string;
      readonly target: string;
      readonly sessionId?: string;
      readonly rootId?: string;
      readonly start: number;
      readonly end: number;
      readonly visibleStart: number;
      readonly visibleEnd: number;
    };

function parseSessionReferenceToken(
  raw: string,
): { label: string; target: string; sessionId?: string; rootId?: string } | null {
  const split = raw.lastIndexOf('](');
  if (split <= 1 || !raw.startsWith('[') || !raw.endsWith(')')) return null;
  const label = raw.slice(1, split).replace(/\\(.)/g, '$1');
  const target = raw.slice(split + 2, -1);
  const qualified = qualifiedSessionFromLink(target);
  if (qualified) {
    return { label, target, sessionId: qualified.sessionId, rootId: qualified.rootId };
  }
  const sessionId = sessionIdFromLink(target);
  if (sessionId) return { label, target, sessionId };
  return null;
}

/** Splits a loaded text group into plain text and /skill or session reference token segments. */
export function splitSkillTokenSegments(group: {
  text: string;
  offset: number;
}): readonly SkillTokenSegment[] {
  const out: SkillTokenSegment[] = [];
  const pattern = new RegExp(COMPOSER_TOKEN_PATTERN, 'gu');
  let cursor = 0;
  let visibleCursor = 0;
  for (const found of group.text.matchAll(pattern)) {
    const matchIndex = found.index ?? 0;
    const session = found.groups?.session;
    if (session) {
      const parsed = parseSessionReferenceToken(session);
      if (!parsed) continue;
      if (matchIndex > cursor) {
        const plain = group.text.slice(cursor, matchIndex);
        out.push({
          kind: 'text',
          text: plain,
          start: cursor,
          end: matchIndex,
          visibleStart: visibleCursor,
          visibleEnd: visibleCursor + plain.length,
        });
        visibleCursor += plain.length;
      }
      const end = matchIndex + session.length;
      out.push({
        kind: 'session',
        text: session,
        ...parsed,
        start: matchIndex,
        end,
        visibleStart: visibleCursor,
        visibleEnd: visibleCursor + parsed.label.length,
      });
      visibleCursor += parsed.label.length;
      cursor = end;
      continue;
    }
    const skill = found.groups?.skill;
    if (!skill) continue;
    const start = matchIndex + found[0].length - skill.length;
    if (start === 0 && group.offset > 0) continue;
    if (start > cursor) {
      const plain = group.text.slice(cursor, start);
      out.push({
        kind: 'text',
        text: plain,
        start: cursor,
        end: start,
        visibleStart: visibleCursor,
        visibleEnd: visibleCursor + plain.length,
      });
      visibleCursor += plain.length;
    }
    const end = start + skill.length;
    out.push({
      kind: 'skill',
      text: skill,
      start,
      end,
      visibleStart: visibleCursor,
      visibleEnd: visibleCursor + skill.length,
    });
    visibleCursor += skill.length;
    cursor = end;
  }
  if (cursor < group.text.length) {
    const plain = group.text.slice(cursor);
    out.push({
      kind: 'text',
      text: plain,
      start: cursor,
      end: group.text.length,
      visibleStart: visibleCursor,
      visibleEnd: visibleCursor + plain.length,
    });
  }
  return out;
}

/** Returns the rendered visible text of a token group (session chips use their visible label). */
export function skillTokenGroupVisibleText(group: { text: string; offset: number }): string {
  let out = '';
  for (const seg of splitSkillTokenSegments(group)) {
    out += seg.kind === 'session' ? seg.label : seg.text;
  }
  return out;
}

/** Returns the concatenated visible text across all token groups. */
export function skillTokenVisibleText(groups: readonly { text: string; offset: number }[]): string {
  let out = '';
  for (const group of groups) out += skillTokenGroupVisibleText(group);
  return out;
}

/** A loaded suffix cannot establish a leading whitespace boundary for /skill: at offset > 0. */
export function hasComposerToken(group: { text: string; offset: number }): boolean {
  const pattern = new RegExp(COMPOSER_TOKEN_PATTERN, 'gu');
  for (const found of group.text.matchAll(pattern)) {
    if (found.groups!.session) return true;
    const skill = found.groups!.skill!;
    const start = found.index + found[0].length - skill.length;
    if (start > 0 || group.offset === 0) return true;
  }
  return false;
}
