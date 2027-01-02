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

import { formatExpiryDate } from './memorySettingsCore.ts';
import { shortMemoryId } from './memoryToolCardCore.ts';

export interface RecallFactItem {
  readonly id: string;
  readonly content: string;
  readonly pinned: boolean;
  readonly source: 'user' | 'baka';
  readonly expiresAt?: number;
}

export interface RecallSectionSpec {
  readonly label: string;
  readonly text: string;
  readonly tone?: 'warning';
}

export interface RecallLabels {
  readonly searchQuery: string;
  readonly filters: string;
  readonly conversation: string;
  readonly timeRange: string;
  readonly memoryCursor: string;
  readonly toolHistoryCursor: string;
  readonly outputOffset: string;
  readonly limit: string;
  readonly anchorMessage: string;
  readonly contextWindow: string;
  readonly attachment: string;
  readonly lineRange: string;
  readonly searchConversationHistory: string;
  readonly noMatchingPassages: string;
  readonly noMatchingMemoriesOrPassages: string;
  readonly conversationPassage: string;
  readonly recallUserMessage: string;
  readonly agentMessage: string;
  readonly tool: string;
  readonly pinned: string;
  readonly someConversationsSkipped: string;
  readonly moreMemoriesAvailable: string;
  readonly moreToolHistoryAvailable: string;
  matchedMemories(count: number): string;
  expiresDate(date: string): string;
  expiredDate(date: string): string;
  formatTime?(ms: number): string | null;
  sessionTitle?(id: string): string | undefined;
}

interface ParsedRecallMessage {
  readonly role: 'user' | 'assistant' | 'tool' | 'other';
  readonly text: string;
  readonly isAnchor: boolean;
}

interface ParsedRecallPassage {
  readonly sessionTitle: string;
  readonly messages: readonly ParsedRecallMessage[];
}

interface NormalizedRecallResult {
  readonly hasFactsField: boolean;
  readonly facts: readonly RecallFactItem[];
  readonly passages: readonly ParsedRecallPassage[];
  readonly nextFactsAfter?: number;
  readonly nextToolBefore?: number;
  readonly nextOutputOffset?: number;
  readonly searchedEverySession: boolean;
  readonly gaps: readonly string[];
}

const asRecord = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;

const nonNegInt = (value: unknown): number | undefined =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;

const parseUnsigned = (raw: string): number | undefined => {
  if (!/^\d+$/.test(raw)) return undefined;
  const num = Number(raw);
  return Number.isSafeInteger(num) && num >= 0 ? num : undefined;
};

export function parseRecallFact(raw: unknown): RecallFactItem | null {
  const obj = asRecord(raw);
  if (!obj || typeof obj.id !== 'string' || typeof obj.content !== 'string') return null;
  return {
    id: shortMemoryId(obj.id),
    content: obj.content.trim(),
    pinned: obj.pinned === true,
    source: obj.source === 'user' ? 'user' : 'baka',
    expiresAt: typeof obj.expiresAt === 'number' ? obj.expiresAt : undefined,
  };
}

function parsePassageRole(raw: string): ParsedRecallMessage['role'] {
  switch (raw.toLowerCase()) {
    case 'user':
      return 'user';
    case 'assistant':
    case 'compaction':
      return 'assistant';
    case 'tool':
    case 'toolcall':
    case 'tool_call':
    case 'toolresult':
    case 'tool_result':
      return 'tool';
    default:
      return 'other';
  }
}

function parseSessionHeading(rest: string): string {
  const trimmed = rest.trim();
  const idx = trimmed.lastIndexOf(' (');
  if (idx > 0 && trimmed.endsWith(')')) {
    return trimmed.slice(0, idx).trim();
  }
  return trimmed;
}

const CONTINUE_OUTPUT_PREFIX = 'Continue with the same tool arguments and output_offset=';
const FACTS_AFTER_PREFIX = 'Continue facts with facts_after=';
const TOOL_BEFORE_PREFIX = 'Continue older tool messages with tool_before=';
const MEMORY_FACT_PREFIX = 'Memory fact: ';
const MESSAGE_HEADER_RE =
  /^(User|Assistant|ToolCall|ToolResult|Tool|Compaction|Failure|System|Context)\s+\S+?( \[anchor\])?:$/;

function parseRecallTextProjection(raw: string): NormalizedRecallResult | null {
  const text = raw.replace(/\r\n/g, '\n');
  if (!text.startsWith('Search complete: ')) return null;

  let body = text;
  let nextOutputOffset: number | undefined;
  const continueMarker = `\n${CONTINUE_OUTPUT_PREFIX}`;
  const continueIdx = body.lastIndexOf(continueMarker);
  if (continueIdx >= 0) {
    const candidate = parseUnsigned(body.slice(continueIdx + continueMarker.length).trim());
    if (candidate !== undefined) {
      nextOutputOffset = candidate;
      body = body.slice(0, continueIdx);
    }
  }

  const lines = body.split('\n');
  const firstLine = lines[0] ?? '';
  const completeFlag = firstLine.slice('Search complete: '.length).trim();
  if (completeFlag !== 'true' && completeFlag !== 'false') return null;
  const searchedEverySession = completeFlag === 'true';

  const facts: RecallFactItem[] = [];
  const gaps: string[] = [];
  const passages: ParsedRecallPassage[] = [];
  let nextFactsAfter: number | undefined;
  let nextToolBefore: number | undefined;

  let i = 1;
  // Parse header lines before optional Ranked anchors or Session passage blocks.
  while (i < lines.length) {
    const line = lines[i]!;
    if (line.startsWith('Ranked anchors (') || line.startsWith('Session: ')) break;
    const trimmed = line.trim();
    if (!trimmed) {
      i++;
      continue;
    }
    if (trimmed.startsWith(MEMORY_FACT_PREFIX)) {
      try {
        const parsed = parseRecallFact(JSON.parse(trimmed.slice(MEMORY_FACT_PREFIX.length)));
        if (parsed && parsed.content.length > 0) facts.push(parsed);
      } catch {
        // Ignore truncated trailing fact JSON on mid-page output splits.
      }
    } else if (trimmed.startsWith(FACTS_AFTER_PREFIX)) {
      nextFactsAfter = parseUnsigned(trimmed.slice(FACTS_AFTER_PREFIX.length).trim());
    } else if (trimmed.startsWith(TOOL_BEFORE_PREFIX)) {
      nextToolBefore = parseUnsigned(trimmed.slice(TOOL_BEFORE_PREFIX.length).trim());
    } else if (trimmed.startsWith(CONTINUE_OUTPUT_PREFIX)) {
      nextOutputOffset = parseUnsigned(trimmed.slice(CONTINUE_OUTPUT_PREFIX.length).trim());
    } else {
      gaps.push(trimmed);
    }
    i++;
  }

  // Skip optional Ranked anchors index (passages follow right after).
  if (i < lines.length && lines[i]!.startsWith('Ranked anchors (')) {
    i++;
    while (i < lines.length && !lines[i]!.startsWith('Session: ')) {
      i++;
    }
  }

  // Parse Session passage blocks.
  while (i < lines.length) {
    const line = lines[i]!;
    if (!line.startsWith('Session: ')) {
      i++;
      continue;
    }
    const sessionTitle = parseSessionHeading(line.slice('Session: '.length));
    i++;
    while (
      i < lines.length &&
      (lines[i]!.startsWith('Anchor: ') ||
        lines[i]!.startsWith('Original: ') ||
        lines[i]!.startsWith('More before: '))
    ) {
      i++;
    }

    const messages: ParsedRecallMessage[] = [];
    while (i < lines.length && !lines[i]!.startsWith('Session: ')) {
      if (!lines[i]!.trim()) {
        i++;
        continue;
      }
      const match = MESSAGE_HEADER_RE.exec(lines[i]!);
      if (!match) {
        i++;
        continue;
      }
      const role = parsePassageRole(match[1]!);
      const isAnchor = Boolean(match[2]);
      i++;
      const bodyLines: string[] = [];
      while (i < lines.length && !lines[i]!.startsWith('Session: ')) {
        if (MESSAGE_HEADER_RE.test(lines[i]!)) break;
        if (lines[i]!.startsWith('Attachment: ') && lines[i]!.includes('; artifact_id: ')) {
          i++;
          continue;
        }
        bodyLines.push(lines[i]!);
        i++;
      }
      while (bodyLines.length > 0 && bodyLines[bodyLines.length - 1] === '') {
        bodyLines.pop();
      }
      messages.push({
        role,
        isAnchor,
        text: bodyLines.join('\n'),
      });
    }
    passages.push({ sessionTitle, messages });
  }

  return {
    hasFactsField: true,
    facts,
    passages,
    nextFactsAfter,
    nextToolBefore,
    nextOutputOffset,
    searchedEverySession,
    gaps,
  };
}

function parseRecallObject(value: unknown): NormalizedRecallResult | null {
  const result = asRecord(value);
  if (!result) return null;
  const hasPassages = Array.isArray(result.passages);
  const hasFacts = Array.isArray(result.facts);
  if (!hasPassages && !hasFacts) return null;

  const facts = hasFacts
    ? (result.facts as unknown[])
        .map(parseRecallFact)
        .filter((item): item is RecallFactItem => item !== null && item.content.length > 0)
    : [];

  const passages: ParsedRecallPassage[] = [];
  if (hasPassages) {
    for (const item of result.passages as unknown[]) {
      const passage = asRecord(item);
      if (!Array.isArray(passage?.messages)) continue;
      const messages: ParsedRecallMessage[] = [];
      for (const rawMsg of passage.messages) {
        const msg = asRecord(rawMsg);
        if (!msg) continue;
        messages.push({
          role: typeof msg.role === 'string' ? parsePassageRole(msg.role) : 'other',
          text: typeof msg.text === 'string' ? msg.text : '',
          isAnchor: msg.is_anchor === true,
        });
      }
      passages.push({
        sessionTitle: typeof passage.session_title === 'string' ? passage.session_title.trim() : '',
        messages,
      });
    }
  }

  const gaps = Array.isArray(result.gaps)
    ? result.gaps.filter((gap): gap is string => typeof gap === 'string' && gap.trim().length > 0)
    : [];

  return {
    hasFactsField: hasFacts,
    facts,
    passages,
    nextFactsAfter: nonNegInt(result.next_facts_after),
    nextToolBefore: nonNegInt(result.next_tool_before),
    searchedEverySession: result.searched_every_session !== false,
    gaps,
  };
}

export function buildRecallArguments(
  value: unknown,
  labels: RecallLabels,
): RecallSectionSpec[] | null {
  const input = asRecord(value);
  if (!input) return null;
  const rows: RecallSectionSpec[] = [];
  if (Array.isArray(input.terms)) {
    const query = input.terms
      .filter((term): term is string => typeof term === 'string' && term.trim().length > 0)
      .join(', ');
    if (query) rows.push({ label: labels.searchQuery, text: query });
  }
  const filterParts: string[] = [];
  if (typeof input.session_id === 'string' && input.session_id.trim()) {
    const id = input.session_id.trim();
    const title = labels.sessionTitle?.(id);
    filterParts.push(`${labels.conversation}: ${title || id}`);
  }
  const since = typeof input.since === 'number' ? labels.formatTime?.(input.since) : null;
  const until = typeof input.until === 'number' ? labels.formatTime?.(input.until) : null;
  if (since || until) {
    filterParts.push(`${labels.timeRange}: ${since ?? '…'} → ${until ?? '…'}`);
  }
  const limit = nonNegInt(input.limit);
  if (limit !== undefined) {
    filterParts.push(`${labels.limit}: ${limit}`);
  }
  const factsAfter = nonNegInt(input.facts_after);
  if (factsAfter !== undefined) {
    filterParts.push(`${labels.memoryCursor}: #${factsAfter}`);
  }
  const toolBefore = nonNegInt(input.tool_before);
  if (toolBefore !== undefined) {
    filterParts.push(`${labels.toolHistoryCursor}: #${toolBefore}`);
  }
  const outputOffset = nonNegInt(input.output_offset);
  if (outputOffset !== undefined && outputOffset > 0) {
    filterParts.push(`${labels.outputOffset}: ${outputOffset}`);
  }
  if (filterParts.length > 0) {
    rows.push({ label: labels.filters, text: filterParts.join(' · ') });
  }
  return rows.length > 0 ? rows : null;
}

export function buildRecallMoreArguments(
  value: unknown,
  returned: boolean,
  labels: RecallLabels,
): RecallSectionSpec[] | null {
  if (returned) return [];
  const input = asRecord(value);
  if (!input) return null;
  const parts: string[] = [];
  if (typeof input.session_id === 'string' && input.session_id.trim()) {
    const id = input.session_id.trim();
    const title = labels.sessionTitle?.(id);
    parts.push(`${labels.conversation}: ${title || id}`);
  }
  if (typeof input.anchor_message_id === 'string' && input.anchor_message_id.trim()) {
    parts.push(`${labels.anchorMessage}: ${input.anchor_message_id.trim()}`);
  }
  const before = nonNegInt(input.before);
  const after = nonNegInt(input.after);
  if (before !== undefined || after !== undefined) {
    parts.push(`${labels.contextWindow}: -${before ?? 8} / +${after ?? 8}`);
  }
  return parts.length > 0 ? [{ label: labels.filters, text: parts.join(' · ') }] : null;
}

export function buildRecallMaterialArguments(
  value: unknown,
  returned: boolean,
  labels: RecallLabels,
): RecallSectionSpec[] | null {
  if (returned) return [];
  const input = asRecord(value);
  if (!input) return null;
  const parts: string[] = [];
  if (typeof input.session_id === 'string' && input.session_id.trim()) {
    const id = input.session_id.trim();
    const title = labels.sessionTitle?.(id);
    parts.push(`${labels.conversation}: ${title || id}`);
  }
  if (typeof input.artifact_id === 'string' && input.artifact_id.trim()) {
    parts.push(`${labels.attachment}: ${input.artifact_id.trim()}`);
  }
  const offset = nonNegInt(input.offset);
  const limit = nonNegInt(input.limit);
  if (offset !== undefined || limit !== undefined) {
    const start = (offset ?? 0) + 1;
    parts.push(
      limit !== undefined
        ? `${labels.lineRange}: ${start}–${start + limit - 1}`
        : `${labels.lineRange}: ${start}+`,
    );
  }
  return parts.length > 0 ? [{ label: labels.attachment, text: parts.join(' · ') }] : null;
}

export function buildRecallResult(
  value: unknown,
  context: boolean,
  labels: RecallLabels,
  nowMs = Date.now(),
): RecallSectionSpec[] | null {
  const parsed =
    typeof value === 'string' ? parseRecallTextProjection(value) : parseRecallObject(value);
  if (!parsed) return null;

  const rows: RecallSectionSpec[] = [];

  if (parsed.facts.length > 0) {
    const lines = parsed.facts.map((fact) => {
      const meta: string[] = [fact.id];
      if (fact.pinned) meta.push(labels.pinned);
      if (fact.expiresAt !== undefined) {
        const formatted = formatExpiryDate(fact.expiresAt);
        if (formatted) {
          meta.push(
            fact.expiresAt <= nowMs ? labels.expiredDate(formatted) : labels.expiresDate(formatted),
          );
        }
      }
      return `[${meta.join(' · ')}] ${fact.content}`;
    });
    rows.push({
      label: labels.matchedMemories(parsed.facts.length),
      text: lines.join('\n'),
    });
  }

  if (parsed.facts.length === 0 && parsed.passages.length === 0) {
    rows.push({
      label: labels.searchConversationHistory,
      text: parsed.hasFactsField ? labels.noMatchingMemoriesOrPassages : labels.noMatchingPassages,
    });
  }

  for (const passage of parsed.passages) {
    const matched = passage.messages.find((message) => message.isAnchor);
    const title = passage.sessionTitle || labels.conversationPassage;
    if (!context) {
      rows.push({ label: title, text: matched?.text ?? '' });
      continue;
    }
    for (const message of passage.messages) {
      const text = message.text.trim();
      if (!text) continue;
      const label = message.isAnchor
        ? title
        : message.role === 'user'
          ? labels.recallUserMessage
          : message.role === 'assistant'
            ? labels.agentMessage
            : labels.tool;
      rows.push({ label, text });
    }
  }

  const continuationNotes: string[] = [];
  if (parsed.nextFactsAfter !== undefined) {
    continuationNotes.push(
      `${labels.moreMemoriesAvailable} (${labels.memoryCursor}: #${parsed.nextFactsAfter})`,
    );
  }
  if (parsed.nextToolBefore !== undefined) {
    continuationNotes.push(
      `${labels.moreToolHistoryAvailable} (${labels.toolHistoryCursor}: #${parsed.nextToolBefore})`,
    );
  }
  if (parsed.nextOutputOffset !== undefined) {
    continuationNotes.push(`${labels.outputOffset}: ${parsed.nextOutputOffset}`);
  }
  if (continuationNotes.length > 0) {
    rows.push({
      label: labels.filters,
      text: continuationNotes.join(' · '),
    });
  }

  // owner/recall.rs sets searched_every_session=false whenever next_tool_before is present;
  // only warn about unsearched conversations when gaps exist or completion failed without pagination.
  if (
    parsed.gaps.length > 0 ||
    (!parsed.searchedEverySession && parsed.nextToolBefore === undefined)
  ) {
    const reason = parsed.gaps.join('\n');
    rows.push({
      label: labels.searchConversationHistory,
      text: [labels.someConversationsSkipped, reason].filter(Boolean).join('\n'),
      tone: 'warning',
    });
  }
  return rows;
}
