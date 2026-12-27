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

/** What the Baka sent with `SendUser`, and what is known about each Turn's replies. */
import type {
  ServiceMethods,
  QuoteRef,
  AgentWorkerProgress,
} from '../../../../packages/plugin-sdk/src/index.js';
import { historyTurnKey, type Row } from './history.ts';
import { isObservationCancelled } from './text-value.ts';

type Query = (
  endpoint: 'agent',
  method: 'bakaOutbox',
  input: { after?: number; before?: number; tail?: boolean; limit?: number; sessionId?: string },
) => Promise<{
  /** The current Baka, whichever Session was asked about. */
  sessionId?: string | null;
  /** Whether the asked Session is, or once was, a Baka Session. */
  isBaka: boolean;
  through: number;
  discoveryLink?: ServiceMethods['agent']['bakaOutbox']['output']['discoveryLink'];
  choiceResolution?: ServiceMethods['agent']['bakaOutbox']['output']['choiceResolution'];
  choiceResolutions?: ServiceMethods['agent']['bakaOutbox']['output']['choiceResolutions'];
  nextAfter?: number | null;
  nextBefore?: number | null;
  messages: BakaTranscriptMessage[];
}>;
type Subscribe = (
  endpoint: 'agent',
  method: 'watchBakaOutbox',
  input: { limit: number },
) => Promise<{ next(): Promise<any | null>; close(): Promise<void> }>;
export type BakaHost = { query: Query; subscribe: Subscribe };
export type BakaTranscriptChoiceResolution = NonNullable<
  NonNullable<
    ServiceMethods['agent']['bakaOutbox']['output']['messages'][number]['choices']
  >['resolution']
>;
export type BakaTranscriptMessage = {
  discovery?: ServiceMethods['agent']['bakaOutbox']['output']['messages'][number]['discovery'];
  sequence: number;
  messageId: string;
  index: number;
  text: string;
  attachments?: ServiceMethods['agent']['bakaOutbox']['output']['messages'][number]['attachments'];
  choices?: ServiceMethods['agent']['bakaOutbox']['output']['messages'][number]['choices'];
  at: number;
  turnId?: string;
  /** Structured worker session id when this message reports a background worker. */
  workerSessionId?: string | null;
  /** Optional user message id in this Baka session that this message explicitly replies to. */
  replyToMessageId?: string | null;
};

export const BAKA_TURN_ROW_PREFIX = 'baka/';

export function bakaTurnRowKey(turnKey: string): string {
  return `${BAKA_TURN_ROW_PREFIX}${turnKey}`;
}

export function parseBakaTurnRowKey(rowKey: string): string | null {
  return rowKey.startsWith(BAKA_TURN_ROW_PREFIX) ? rowKey.slice(BAKA_TURN_ROW_PREFIX.length) : null;
}

export const bakaPartPrefix = (sequence: number) => `${sequence}:`;

export function bakaOutlineSources(messages: readonly BakaTranscriptMessage[]) {
  return messages.map(({ sequence, text }) => ({
    keyPrefix: bakaPartPrefix(sequence),
    text,
    streaming: false,
  }));
}

export function bakaRowOutputSources(
  rowKey: string,
  forTurn: (turnKey: string) => readonly BakaTranscriptMessage[],
) {
  const turnKey = parseBakaTurnRowKey(rowKey);
  if (turnKey === null) return null;
  return bakaOutlineSources(forTurn(turnKey));
}

/** The latest SendUser in transcript order supplies this turn's preview. */
export function bakaTurnReply(messages: readonly BakaTranscriptMessage[]): string | undefined {
  const latest = messages.at(-1);
  if (!latest) return undefined;
  if (latest.text.trim()) return latest.text;
  if (latest.choices?.prompt?.trim()) return latest.choices.prompt;
  const atts = latest.attachments;
  if (!atts || atts.length === 0) return latest.text;
  return atts.length === 1 ? `[${atts[0]!.name}]` : `[${atts[0]!.name} +${atts.length - 1}]`;
}

const REPLY_EXCERPT_MAX_CHARS = 120;
const REPLY_CONTEXT_MAX_CHARS = 400;

export function parseBakaMessageSequence(sourceMessageId?: string | null): number | null {
  if (!sourceMessageId) return null;
  const match = /^baka\/(\d+)$/.exec(sourceMessageId.trim());
  if (!match) return null;
  const sequence = Number(match[1]);
  return Number.isSafeInteger(sequence) && sequence > 0 ? sequence : null;
}

function sliceCompleteUtf16(text: string, maxCodeUnits: number): string {
  if (maxCodeUnits <= 0) return '';
  if (text.length <= maxCodeUnits) return text;
  let end = maxCodeUnits;
  const last = text.charCodeAt(end - 1);
  // Avoid ending on an unpaired high surrogate whose low surrogate sits at `end`.
  if (last >= 0xd800 && last <= 0xdbff) {
    end -= 1;
  }
  return text.slice(0, end);
}

/** Produce a compact single-line summary for reply excerpts (avoids re-rendering full code blocks). */
export function summarizeTextExcerpt(raw: string, maxChars = REPLY_EXCERPT_MAX_CHARS): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  const lines = trimmed.split(/\r\n|\r|\n/);
  const firstNonEmptyIdx = lines.findIndex((line) => line.trim().length > 0);
  if (firstNonEmptyIdx < 0) return '';
  const firstLine = lines[firstNonEmptyIdx]!.trim();
  const fenceMatch = /^(`{3,}|~{3,})\s*([^\s`~]*)/.exec(firstLine);
  if (fenceMatch) {
    const lang = fenceMatch[2]?.trim() || 'code';
    const nextCodeLine =
      lines
        .slice(firstNonEmptyIdx + 1)
        .find((line) => line.trim().length > 0 && !/^(`{3,}|~{3,})\s*$/.test(line.trim()))
        ?.trim() ?? '';
    const summary = nextCodeLine ? `${lang}: ${nextCodeLine}` : `[${lang}]`;
    return summary.length > maxChars
      ? `${sliceCompleteUtf16(summary, maxChars - 1).trimEnd()}…`
      : summary;
  }
  const cleaned = firstLine
    .replace(/^#{1,6}\s+/, '')
    .replace(/^>\s?/, '')
    .replace(/^[-*+]\s+/, '')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\s+/g, ' ')
    .trim();
  const candidate = cleaned || firstLine.replace(/\s+/g, ' ').trim();
  return candidate.length > maxChars
    ? `${sliceCompleteUtf16(candidate, maxChars - 1).trimEnd()}…`
    : candidate;
}

export function summarizeBakaReplyExcerpt(message: BakaTranscriptMessage): string {
  const textSummary = summarizeTextExcerpt(message.text);
  if (textSummary) return textSummary;
  if (message.choices?.prompt?.trim()) {
    return summarizeTextExcerpt(message.choices.prompt);
  }
  const atts = message.attachments;
  if (atts && atts.length > 0) {
    return atts.length === 1 ? `[${atts[0]!.name}]` : `[${atts[0]!.name} +${atts.length - 1}]`;
  }
  return '';
}

export function quoteBakaMessage(
  message: BakaTranscriptMessage,
  sessionId: string,
  name: string,
  text: string,
  at: number,
): QuoteRef {
  return {
    text,
    label: name,
    sourceMessageId: `baka/${message.sequence}`,
    sourceTurnId: message.turnId,
    source: { sessionId, sessionName: name, capturedAt: at, truncated: false },
  };
}

export function replyToBakaMessage(
  message: BakaTranscriptMessage,
  sessionId: string,
  name: string,
  at: number,
  workerTitle?: string,
): QuoteRef | null {
  const excerpt = summarizeBakaReplyExcerpt(message);
  if (!excerpt) return null;
  const fullText = message.text.trim() || excerpt;
  const truncated = fullText.length > REPLY_CONTEXT_MAX_CHARS;
  const text = truncated
    ? `${sliceCompleteUtf16(fullText, REPLY_CONTEXT_MAX_CHARS - 1).trimEnd()}…`
    : fullText;
  const label = workerTitle?.trim() ? `${name} · ${workerTitle.trim()}` : name;
  return {
    text,
    label,
    sourceMessageId: `baka/${message.sequence}`,
    sourceTurnId: message.turnId,
    isReply: true,
    source: {
      sessionId,
      sessionName: name,
      capturedAt: at,
      truncated,
    },
  };
}

/**
 * What the Baka deliberately told its user, grouped by the Turn that sent it. Only the
 * Baka Session subscribes; other Sessions make one head lookup and stop. Chat shows
 * nothing but these messages from the Baka, so a Turn with none simply shows none.
 */
/** Whether this Session is the Baka is `unknown` until the Host has said so. */
export type BakaIdentity = 'unknown' | 'baka' | 'ordinary';
export type BakaOutboxStatus = 'loading' | 'ready' | 'failed';
const RETRY_MS = [500, 1500, 4000, 10000];

function isTailPagingUnsupportedError(reason: unknown): boolean {
  const message = reason instanceof Error ? reason.message : String(reason);
  return (
    /\bagent_input_invalid\b/.test(message) ||
    /Additional properties are not allowed.*\b(?:tail|before)\b/i.test(message) ||
    /unknown field [`'"](?:tail|before)[`'"]/i.test(message)
  );
}

export function createBakaTranscriptCore(
  host: BakaHost,
  sessionId: string,
  changed: () => void,
  wait: (ms: number) => Promise<void> = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  /** The Baka Session the application already knows: a string, `null` for none, `undefined` if unknown. */
  known: () => string | null | undefined = () => undefined,
) {
  // Only "this is the current Baka" is settled without asking: any other Session may be a
  // Baka that was replaced, which only the Host's records can say.
  const fromKnown = (): BakaIdentity => (known() === sessionId ? 'baka' : 'unknown');
  let identity: BakaIdentity = fromKnown();
  /** Whether this Session is the Baka now; a replaced Baka is read once and not watched. */
  let current = identity === 'baka';
  let byTurn: ReadonlyMap<string, BakaTranscriptMessage[]> = new Map();
  let workerIds: ReadonlySet<string> = new Set();
  let alive = true;
  let stream: { close(): Promise<void> } | null = null;
  let cursor = 0;
  let nextBefore: number | null = null;
  let earliestAt: number | null = null;
  let tailPagingSupported = true;
  let olderTask: Promise<boolean> | null = null;
  let linkRevision = 0;
  let choiceResolutionRevision = 0;
  let latest: BakaTranscriptMessage | null = null;
  let outboxStatus: BakaOutboxStatus = 'loading';
  let initialSynced = false;
  let resolveInitialSynced: () => void = () => {};
  const whenInitialSynced = new Promise<void>((resolve) => {
    resolveInitialSynced = resolve;
  });
  const markInitialSynced = () => {
    if (!initialSynced) {
      initialSynced = true;
      resolveInitialSynced();
    }
  };
  // Monotonic cache of terminal choice resolutions (keyed by `sequence:choiceId`) so an
  // in-flight `catchUp` page returning an older snapshot can never regress a settled card back to null.
  const knownResolutions = new Map<string, BakaTranscriptChoiceResolution>();
  const resolutionKey = (sequence: number, choiceId: string) => `${sequence}:${choiceId}`;

  const preserveKnownResolution = (message: BakaTranscriptMessage): BakaTranscriptMessage => {
    if (!message.choices) return message;
    const key = resolutionKey(message.sequence, message.choices.id);
    if (message.choices.resolution) {
      knownResolutions.set(key, message.choices.resolution);
      return message;
    }
    const known = knownResolutions.get(key);
    return known ? { ...message, choices: { ...message.choices, resolution: known } } : message;
  };

  const patchChoiceResolution = (
    sequence: number,
    choiceId: string,
    resolution: BakaTranscriptChoiceResolution,
    turnId?: string | null,
  ): boolean => {
    knownResolutions.set(resolutionKey(sequence, choiceId), resolution);
    const updateMessage = (m: BakaTranscriptMessage): BakaTranscriptMessage => {
      if (m.sequence !== sequence || !m.choices || m.choices.id !== choiceId) return m;
      return { ...m, choices: { ...m.choices, resolution } };
    };
    let updated = false;
    const targetTurnIds = turnId && byTurn.has(turnId) ? [turnId] : [...byTurn.keys()];
    for (const id of targetTurnIds) {
      const list = byTurn.get(id);
      if (!list) continue;
      let turnChanged = false;
      const mapped = list.map((m) => {
        const next = updateMessage(m);
        if (next !== m) turnChanged = true;
        return next;
      });
      if (turnChanged) {
        byTurn = new Map(byTurn).set(id, mapped);
        updated = true;
        break;
      }
    }
    if (latest) {
      const nextLatest = updateMessage(latest);
      if (nextLatest !== latest) {
        latest = nextLatest;
        updated = true;
      }
    }
    if (updated) changed();
    return updated;
  };

  const recordWorkerIds = (messages: readonly BakaTranscriptMessage[]) => {
    let next: Set<string> | null = null;
    for (const message of messages) {
      if (!message.turnId) continue;
      const id = message.workerSessionId?.trim();
      if (!id || workerIds.has(id)) continue;
      if (next === null) next = new Set(workerIds);
      next.add(id);
    }
    if (next !== null) workerIds = next;
  };

  const rebuildWorkerIds = (turns: ReadonlyMap<string, BakaTranscriptMessage[]>) => {
    const next = new Set<string>();
    for (const list of turns.values()) {
      for (const message of list) {
        const id = message.workerSessionId?.trim();
        if (id) next.add(id);
      }
    }
    if (next.size !== workerIds.size || [...next].some((id) => !workerIds.has(id))) {
      workerIds = next;
    }
  };

  const mergeMessages = (
    baseTurns: ReadonlyMap<string, BakaTranscriptMessage[]>,
    baseLatest: BakaTranscriptMessage | null,
    messages: readonly BakaTranscriptMessage[],
  ) => {
    const next = new Map<string, BakaTranscriptMessage[]>(baseTurns);
    let last = baseLatest;
    let maxSequence = 0;
    let minAt: number | null = null;
    for (const rawMessage of messages) {
      const message = preserveKnownResolution(rawMessage);
      if (message.sequence > maxSequence) maxSequence = message.sequence;
      if (minAt === null || message.at < minAt) minAt = message.at;
      if (!message.turnId) continue;
      if (!last || message.sequence >= last.sequence) last = message;
      const existing = next.get(message.turnId) ?? [];
      const existingIndex = existing.findIndex((item) => item.sequence === message.sequence);
      if (existingIndex >= 0) {
        const replaced = [...existing];
        replaced[existingIndex] = message;
        next.set(message.turnId, replaced);
      } else if (existing.length === 0 || existing.at(-1)!.sequence < message.sequence) {
        next.set(message.turnId, [...existing, message]);
      } else if (existing[0]!.sequence > message.sequence) {
        next.set(message.turnId, [message, ...existing]);
      } else {
        const merged = [...existing, message].sort((a, b) => a.sequence - b.sequence);
        next.set(message.turnId, merged);
      }
    }
    return { turns: next, latest: last, maxSequence, minAt };
  };

  const applyKnownResolutions = (turns: Map<string, BakaTranscriptMessage[]>) => {
    if (knownResolutions.size === 0) return;
    for (const [turnId, list] of turns) {
      let patched = false;
      const updated = list.map((item) => {
        const preserved = preserveKnownResolution(item);
        if (preserved !== item) patched = true;
        return preserved;
      });
      if (patched) turns.set(turnId, updated);
    }
  };

  const catchUp = async (through: number, rebuild = false) => {
    const rebuildStart = rebuild && nextBefore !== null ? Math.max(0, nextBefore - 1) : 0;
    let after = rebuild ? rebuildStart : cursor;
    let turns = rebuild ? new Map<string, BakaTranscriptMessage[]>() : byTurn;
    let last = rebuild ? null : latest;
    let rebuildMinAt: number | null = null;
    while (alive && after < through) {
      const page = await host.query('agent', 'bakaOutbox', { after, sessionId });
      if (!alive || !page.isBaka || page.messages.length === 0) return false;
      // Start from the latest `byTurn` on incremental catchUp so patches applied while awaiting
      // the page fetch are never overwritten by a stale local `turns` reference, without
      // rebuilding untouched historical turn arrays on every page.
      const merged = mergeMessages(
        rebuild ? turns : byTurn,
        rebuild ? last : latest,
        page.messages,
      );
      after = merged.maxSequence;
      last = merged.latest;
      if (rebuild && merged.minAt !== null) {
        rebuildMinAt = rebuildMinAt === null ? merged.minAt : Math.min(rebuildMinAt, merged.minAt);
      }
      if (rebuild && (after >= through || page.nextAfter == null)) {
        // Preserve any older pages loaded concurrently below `rebuildStart`.
        if (rebuildStart > 0) {
          for (const [turnId, list] of byTurn) {
            const older = list.filter((item) => item.sequence <= rebuildStart);
            if (older.length > 0) {
              const combined = mergeMessages(merged.turns, last, older);
              merged.turns.set(turnId, combined.turns.get(turnId)!);
              if (combined.minAt !== null) {
                rebuildMinAt =
                  rebuildMinAt === null ? combined.minAt : Math.min(rebuildMinAt, combined.minAt);
              }
            }
          }
        }
        applyKnownResolutions(merged.turns);
      }
      turns = merged.turns;
      if (!rebuild || after >= through || page.nextAfter == null) {
        cursor = after;
        byTurn = turns;
        if (rebuild) rebuildWorkerIds(turns);
        else recordWorkerIds(page.messages);
        latest = last ? preserveKnownResolution(last) : null;
        if (rebuild) {
          if (rebuildMinAt !== null) {
            earliestAt = earliestAt === null ? rebuildMinAt : Math.min(earliestAt, rebuildMinAt);
          }
        } else if (merged.minAt !== null) {
          earliestAt = earliestAt === null ? merged.minAt : Math.min(earliestAt, merged.minAt);
        }
        changed();
      }
      if (page.nextAfter == null) break;
    }
    return true;
  };

  const latestChoiceRevisionFrom = (head: Awaited<ReturnType<Query>>) => {
    const ring =
      head.choiceResolutions && head.choiceResolutions.length > 0
        ? head.choiceResolutions
        : head.choiceResolution
          ? [head.choiceResolution]
          : [];
    const latestChoice = ring.at(-1) ?? head.choiceResolution ?? null;
    return { ring, latestChoice, latestChoiceRev: latestChoice?.revision ?? 0 };
  };

  // Only the watch loop reads, one page run at a time, so the cursor never races.
  const sync = async (): Promise<void> => {
    if (cursor === 0 && tailPagingSupported) {
      try {
        const page = await host.query('agent', 'bakaOutbox', { tail: true, sessionId });
        if (!alive || !page.isBaka) return;
        const link = page.discoveryLink;
        const { latestChoiceRev } = latestChoiceRevisionFrom(page);
        nextBefore = page.nextBefore ?? null;
        if (page.messages.length > 0) {
          const merged = mergeMessages(byTurn, latest, page.messages);
          byTurn = merged.turns;
          recordWorkerIds(page.messages);
          latest = merged.latest ? preserveKnownResolution(merged.latest) : null;
          cursor = merged.maxSequence;
          if (merged.minAt !== null) {
            earliestAt = earliestAt === null ? merged.minAt : Math.min(earliestAt, merged.minAt);
          }
          changed();
        }
        if (link) linkRevision = link.revision;
        if (latestChoiceRev > choiceResolutionRevision) choiceResolutionRevision = latestChoiceRev;
        if (
          page.nextAfter != null &&
          page.nextBefore == null &&
          cursor > 0 &&
          cursor < page.through
        ) {
          await catchUp(page.through);
        }
        return;
      } catch (reason) {
        if (!isTailPagingUnsupportedError(reason)) throw reason;
        tailPagingSupported = false;
      }
    }

    const head = await host.query('agent', 'bakaOutbox', { limit: 0, sessionId });
    if (!alive || !head.isBaka) return;
    const link = head.discoveryLink;
    const { ring, latestChoice, latestChoiceRev } = latestChoiceRevisionFrom(head);

    const missedLink = Boolean(
      link && link.revision !== linkRevision && cursor && link.revision !== linkRevision + 1,
    );

    let pendingChoices: typeof ring = [];
    let missedChoice = false;
    if (latestChoice && latestChoiceRev > choiceResolutionRevision && cursor) {
      pendingChoices = ring
        .filter((entry) => entry.revision > choiceResolutionRevision)
        .sort((a, b) => a.revision - b.revision);
      let contiguous =
        pendingChoices.length > 0 && pendingChoices[0]!.revision === choiceResolutionRevision + 1;
      if (contiguous) {
        for (let i = 1; i < pendingChoices.length; i += 1) {
          if (pendingChoices[i]!.revision !== pendingChoices[i - 1]!.revision + 1) {
            contiguous = false;
            break;
          }
        }
        if (pendingChoices.at(-1)!.revision !== latestChoiceRev) {
          contiguous = false;
        }
      }
      if (!contiguous) {
        missedChoice = true;
      }
    }

    if (missedLink || missedChoice) {
      // After missed edits beyond the head ring buffer, keep the old transcript visible until
      // all replacement pages arrive.
      if (await catchUp(head.through, true)) {
        if (link) linkRevision = link.revision;
        if (latestChoiceRev > choiceResolutionRevision) choiceResolutionRevision = latestChoiceRev;
      }
      return;
    }
    if (link && link.revision !== linkRevision) {
      const turn = link.turnId && byTurn.get(link.turnId);
      if (link.turnId && turn) {
        const update = (m: BakaTranscriptMessage) =>
          m.messageId === link.messageId ? { ...m, discovery: link.discovery } : m;
        byTurn = new Map(byTurn).set(link.turnId, turn.map(update));
        if (latest) latest = update(latest);
        changed();
      }
      linkRevision = link.revision;
    }
    if (pendingChoices.length > 0) {
      for (const entry of pendingChoices) {
        patchChoiceResolution(entry.sequence, entry.choiceId, entry.resolution, entry.turnId);
      }
      choiceResolutionRevision = latestChoiceRev;
    }
    if (await catchUp(head.through)) {
      if (latestChoiceRev > choiceResolutionRevision) choiceResolutionRevision = latestChoiceRev;
    }
  };

  const rangeCoveredBefore = (timestamp: number | null): boolean =>
    nextBefore === null || (timestamp !== null && earliestAt !== null && earliestAt < timestamp);

  const loadOlderPage = async (): Promise<boolean> => {
    await whenInitialSynced;
    if (!alive || !tailPagingSupported || nextBefore === null) return false;
    if (olderTask) return olderTask;
    const beforeCursor = nextBefore;
    const task = (async () => {
      try {
        const page = await host.query('agent', 'bakaOutbox', { before: beforeCursor, sessionId });
        if (!alive || !page.isBaka) return false;
        const nextOlder = page.nextBefore ?? null;
        const updatedBefore = nextOlder !== null && nextOlder < beforeCursor ? nextOlder : null;
        const cursorCleared = nextBefore !== null && updatedBefore === null;
        nextBefore = updatedBefore;
        if (page.messages.length === 0) {
          if (cursorCleared) changed();
          return false;
        }
        const merged = mergeMessages(byTurn, latest, page.messages);
        byTurn = merged.turns;
        recordWorkerIds(page.messages);
        latest = merged.latest ? preserveKnownResolution(merged.latest) : null;
        if (merged.minAt !== null) {
          earliestAt = earliestAt === null ? merged.minAt : Math.min(earliestAt, merged.minAt);
        }
        changed();
        return true;
      } catch (reason) {
        if (isTailPagingUnsupportedError(reason)) {
          const hadBefore = nextBefore !== null;
          tailPagingSupported = false;
          nextBefore = null;
          if (hadBefore) changed();
        }
        return false;
      }
    })().finally(() => {
      if (olderTask === task) olderTask = null;
    });
    olderTask = task;
    return task;
  };

  const ensureTurnLoaded = async (
    turnId: string,
    options?: { isActive?: () => boolean; stopBefore?: number },
  ): Promise<boolean> => {
    if (byTurn.has(turnId)) return true;
    const active = () => alive && (options?.isActive ? options.isActive() : true);
    if (!active()) return false;
    await whenInitialSynced;
    while (active() && nextBefore !== null && !byTurn.has(turnId)) {
      if (
        options?.stopBefore !== undefined &&
        earliestAt !== null &&
        earliestAt < options.stopBefore
      ) {
        break;
      }
      const loaded = await loadOlderPage();
      if (!loaded) break;
    }
    return byTurn.has(turnId);
  };

  const ensureCoveredBefore = async (
    timestamp: number,
    options?: { isActive?: () => boolean },
  ): Promise<void> => {
    const active = () => alive && (options?.isActive ? options.isActive() : true);
    if (!active()) return;
    if (initialSynced && rangeCoveredBefore(timestamp)) {
      return;
    }
    await whenInitialSynced;
    while (active() && !rangeCoveredBefore(timestamp)) {
      const loaded = await loadOlderPage();
      if (!loaded) break;
    }
  };

  // The Host only emits changed heads, so a failed read may never get another wake-up.
  const syncWithRetry = async (): Promise<boolean> => {
    for (let attempt = 0; alive; attempt++) {
      try {
        await sync();
        return true;
      } catch (reason) {
        if (isObservationCancelled(reason)) throw reason;
        const delay = RETRY_MS[attempt];
        if (!alive || delay === undefined) return false;
        await wait(delay);
      }
    }
    return false;
  };

  let ready: () => void = () => {};
  const started = new Promise<void>((resolve) => {
    ready = resolve;
  });
  let resolveIdentified: () => void = () => {};
  const whenIdentified = new Promise<void>((resolve) => {
    resolveIdentified = resolve;
  });
  /** Ask who the Baka is, retrying a failed lookup; a failure never decides "ordinary". */
  const identify = async (): Promise<boolean> => {
    try {
      for (let attempt = 0; alive; attempt++) {
        const prior = fromKnown();
        if (prior !== 'unknown') {
          identity = prior;
          current = true;
          changed();
          return identity === 'baka';
        }
        try {
          const head = await host.query('agent', 'bakaOutbox', { limit: 0, sessionId });
          if (!alive) return false;
          // A replaced Baka still reads as a Baka, so its replies stay what the user saw.
          identity = head.isBaka ? 'baka' : 'ordinary';
          current = head.sessionId === sessionId;
          changed();
          return identity === 'baka';
        } catch {
          const delay = RETRY_MS[attempt];
          if (delay === undefined) return false;
          await wait(delay);
        }
      }
      return false;
    } finally {
      resolveIdentified();
    }
  };
  // The watch starts once the Session is known to be the Baka. If every lookup failed
  // it ends unstarted, and a later answer from the application starts it (`resume`).
  let running = false;
  let identified = false;
  const run = async () => {
    running = true;
    try {
      if (!(await identify())) {
        if (identity === 'ordinary') {
          outboxStatus = 'ready';
          if (alive) changed();
        }
        return;
      }
      identified = true;
      if (!current) {
        if (await syncWithRetry()) outboxStatus = 'ready';
        else if (outboxStatus === 'loading') outboxStatus = 'failed';
        markInitialSynced();
        if (alive) changed();
        return;
      }
      for (let reconnects = 0; alive; ) {
        let opened: Awaited<ReturnType<Subscribe>> | null = null;
        let delay = 0;
        try {
          opened = await host.subscribe('agent', 'watchBakaOutbox', { limit: 0 });
          if (!alive) {
            await opened.close();
            return;
          }
          stream = opened;
          ready();
          if (await syncWithRetry()) outboxStatus = 'ready';
          else if (outboxStatus === 'loading') outboxStatus = 'failed';
          markInitialSynced();
          if (alive) changed();
          while (alive) {
            const latest = await opened.next();
            if (!alive) return;
            if (latest === null) {
              if (reconnects >= 5) return;
              reconnects += 1;
              if (reconnects > 1) delay = 250 * reconnects;
              break;
            }
            if (latest.sessionId === sessionId) await syncWithRetry();
            reconnects = 0;
            if (alive) changed();
          }
        } catch (reason) {
          if (!alive) return;
          if (isObservationCancelled(reason)) {
            if (reconnects >= 5) throw reason;
            reconnects += 1;
            if (reconnects > 1) delay = 250 * reconnects;
          } else {
            const backoff = RETRY_MS[reconnects];
            if (backoff === undefined) throw reason;
            reconnects += 1;
            delay = backoff;
          }
        } finally {
          if (opened && stream === opened) {
            stream = null;
            await opened.close().catch(() => {});
          }
        }
        if (alive && delay > 0) await wait(delay);
      }
    } catch {
      // The watch ended; what was read stays.
    } finally {
      running = false;
      if (outboxStatus === 'loading') {
        outboxStatus = 'failed';
        if (alive) changed();
      }
      markInitialSynced();
      ready();
    }
  };
  const resume = () => {
    if (alive && !running && !identified && fromKnown() === 'baka') void run();
  };
  void run();

  return {
    started,
    whenIdentified,
    identity: (): BakaIdentity => {
      if (identity !== 'unknown') return identity;
      resume();
      return fromKnown();
    },
    isBaka: () => {
      if (identity === 'baka') return true;
      if (identity !== 'unknown') return false;
      resume();
      return fromKnown() === 'baka';
    },
    outboxStatus: (): BakaOutboxStatus => outboxStatus,
    forTurn: (turnId: string): BakaTranscriptMessage[] => byTurn.get(turnId) ?? [],
    turns: () => byTurn,
    workerSessionIds: (): ReadonlySet<string> => workerIds,
    latest: () => latest,
    hasMoreBefore: () => nextBefore !== null,
    coversBefore: (timestamp: number | null): boolean =>
      outboxStatus === 'ready' && rangeCoveredBefore(timestamp),
    loadOlder: loadOlderPage,
    ensureTurnLoaded,
    ensureCoveredBefore,
    // Optimistic UI patch only; `watch`/`sync` remains the single source of truth for
    // `choiceResolutionRevision` so out-of-order AlreadyResolved replies can never skip peer updates.
    applyChoiceResolution: (
      sequence: number,
      choiceId: string,
      resolution: BakaTranscriptChoiceResolution,
      turnId?: string | null,
    ) => patchChoiceResolution(sequence, choiceId, resolution, turnId),
    close() {
      alive = false;
      resolveIdentified();
      markInitialSynced();
      const previous = stream;
      stream = null;
      if (previous) void previous.close().catch(() => {});
    },
  };
}

/**
 * How a finished Baka Turn ended, from what the user can see of it. Silence is a valid
 * outcome and needs no marker: `quiet` is a Turn that chose to sleep without sending.
 * `unanswered` is a Turn that ended with neither a `SendUser` message nor a `sleep`,
 * so the user cannot tell it from a deliberate silence unless Chat says so.
 */
/**
 * Baka Chat shows only what the user said and what the Baka published via `SendUser`.
 * Model replies and host-authored user turns (worker completions, scheduled runs) stay
 * in Trajectory.
 */
export function bakaChatHidesRow(row: { role: string; origin?: { kind: string } | null }): boolean {
  return (
    row.role === 'assistant' ||
    (row.role === 'user' && row.origin != null && row.origin.kind !== 'session')
  );
}

export type BakaReplyAckInput = {
  readonly latest: Pick<BakaTranscriptMessage, 'at' | 'turnId'>;
  readonly displayKeys: readonly string[];
  readonly visibleRows: ReadonlySet<string>;
  readonly reading: 'chat' | 'trajectory';
  readonly ready: boolean;
  readonly atHistoryTail: boolean;
  readonly historyFollowPaused: boolean;
  readonly innerReaderOpen: boolean;
  readonly historyBelow: boolean;
  readonly navigating: boolean;
  readonly running: boolean;
  readonly outboxReady: boolean;
  readonly hasTurnInHistory: boolean;
  readonly hasOlderHistory: boolean;
  readonly earliestRowTimestamp?: number;
};

/**
 * Determines whether the user has read up to or past the latest Baka outbox reply.
 * Returns true once `baka/<turnId>` (or any display entry below it) is visible, or
 * when the user is at the bottom of the history tail and the reply sits above the
 * loaded history window (e.g. pushed up by subsequent quiet or Room turns).
 */
export function shouldAcknowledgeBakaReply(input: BakaReplyAckInput): boolean {
  if (input.reading !== 'chat') return false;
  const targetKey = input.latest.turnId ? `baka/${input.latest.turnId}` : null;
  if (targetKey !== null) {
    const targetIndex = input.displayKeys.indexOf(targetKey);
    if (targetIndex >= 0) {
      if (input.visibleRows.has(targetKey)) return true;
      for (let index = targetIndex + 1; index < input.displayKeys.length; index += 1) {
        if (input.visibleRows.has(input.displayKeys[index]!)) return true;
      }
      return false;
    }
  }
  if (
    !input.ready ||
    !input.atHistoryTail ||
    input.historyFollowPaused ||
    input.innerReaderOpen ||
    input.historyBelow ||
    input.navigating ||
    input.running ||
    !input.outboxReady
  ) {
    return false;
  }
  const lastKey = input.displayKeys.at(-1);
  if (lastKey !== undefined && !input.visibleRows.has(lastKey)) return false;
  if (targetKey === null || input.hasTurnInHistory) return true;
  return (
    input.hasOlderHistory &&
    input.earliestRowTimestamp !== undefined &&
    input.latest.at <= input.earliestRowTimestamp
  );
}

export type BakaReadAnchorEntry = {
  readonly key: string;
  readonly turnKey?: string | null;
  readonly turnKeys?: readonly string[];
  readonly group?: { readonly turnKey?: string | null };
};

/**
 * Resolves the visible display-entry key that anchors read acknowledgement when Baka Chat
 * hides `tail` (e.g. a partial assistant reply produced before a turn failed). Prefers the
 * last visible entry of the same turn (such as the failure row or turn summary), falling
 * back to the last visible display entry overall.
 */
export function resolveBakaHiddenTailAnchorKey(
  tail: {
    readonly role: string;
    readonly origin?: { readonly kind: string } | null;
    readonly turnId?: string;
  },
  entries: readonly BakaReadAnchorEntry[],
): string | null {
  if (!bakaChatHidesRow(tail)) return null;
  if (tail.turnId) {
    for (let i = entries.length - 1; i >= 0; i -= 1) {
      const entry = entries[i]!;
      if (
        entry.turnKey === tail.turnId ||
        entry.group?.turnKey === tail.turnId ||
        entry.turnKeys?.includes(tail.turnId)
      ) {
        return entry.key;
      }
    }
  }
  return entries.length > 0 ? entries[entries.length - 1]!.key : null;
}

type BakaActivity = 'awake' | 'slept';

export function rowStartTimestamp(row: Pick<Row, 'timestamp' | 'timing'>): number | null {
  const ts = typeof row.timestamp === 'number' ? row.timestamp : null;
  const started = typeof row.timing?.startedAt === 'number' ? row.timing.startedAt : null;
  if (ts !== null && started !== null) return Math.min(ts, started);
  return ts ?? started;
}

export function bakaTurnStartTimestamps(
  rows: Iterable<Pick<Row, 'position' | 'turnId' | 'importedTurn' | 'timestamp' | 'timing'>>,
): Map<string, number> {
  const starts = new Map<string, number>();
  for (const row of rows) {
    const key = historyTurnKey(row);
    if (key === undefined) continue;
    const start = rowStartTimestamp(row);
    if (start === null) continue;
    const previous = starts.get(key);
    if (previous === undefined || start < previous) starts.set(key, start);
  }
  return starts;
}

export function bakaTurnActivity(
  rows: Iterable<Pick<Row, 'position' | 'turnId' | 'role' | 'tool' | 'work' | 'foldedWork'>>,
) {
  const activity = new Map<string, BakaActivity>();
  for (const row of rows) {
    if (row.role === 'compaction') continue;
    const key = historyTurnKey(row);
    if (key === undefined || activity.get(key) === 'slept') continue;
    const slept = row.tool?.call?.name === 'sleep' || row.work?.slept || row.foldedWork?.slept;
    activity.set(key, slept ? 'slept' : 'awake');
  }
  return activity;
}

export type BakaTurnEnding = 'running' | 'replied' | 'quiet' | 'unanswered' | 'other';
export function bakaTurnEnding(turn: {
  /** The Turn has finished and is not the one running now. */
  finished: boolean;
  /** `completed`, `failed`, `aborted`, ... or null while unknown. */
  outcome: string | null;
  sent: boolean;
  activity: BakaActivity | undefined;
}): BakaTurnEnding {
  if (!turn.finished) return 'running';
  if (turn.sent) return 'replied';
  // A failure or a stop has its own row; only a completed Turn can be mistaken for silence.
  if (turn.outcome !== 'completed' || !turn.activity) return 'other';
  return turn.activity === 'slept' ? 'quiet' : 'unanswered';
}

/**
 * The worker a Baka Turn reports, when the Baka started that Turn because the worker
 * finished a run: the Host marks the Turn's opening message with the worker as its origin.
 */
export function reportedWorker(
  rows: Iterable<{
    turnId?: string;
    origin?: { kind: string; sessionId?: string | null } | null;
    work?: { reportedWorker?: string | null } | null;
    foldedWork?: { reportedWorker?: string | null } | null;
  }>,
  turnId: string,
): string | undefined {
  for (const row of rows) {
    if (row.turnId !== turnId) continue;
    if (
      row.origin?.kind === 'baka_worker' ||
      row.origin?.kind === 'discovery_report' ||
      row.origin?.kind === 'session_completion'
    )
      return row.origin.sessionId ?? undefined;
    if (row.work?.reportedWorker) return row.work.reportedWorker;
    if (row.foldedWork?.reportedWorker) return row.foldedWork.reportedWorker;
  }
  return undefined;
}

export type BakaReplyMessageGroup = {
  /** Stable key anchored to the first message sequence in this group. */
  readonly key: string;
  /** Explicit structured worker session id for this group, or undefined for ordinary Baka / discovery. */
  readonly workerSessionId: string | undefined;
  readonly messages: readonly BakaTranscriptMessage[];
};

/**
 * Splits one Baka Turn's `SendUser` messages into visual attribution groups.
 *
 * Explicit per-message `workerSessionId` is the single source of truth (so grouping
 * stays deterministic across pagination and never infers attribution from lossy folded
 * turn-level worker summaries):
 * - Adjacent messages sharing the same `workerSessionId` (or both ordinary) share one header.
 * - Independent worker reports within the same `turnId` split into separate groups.
 * - Discovery messages stay unattributed to a worker header (they keep their own action button).
 */
export function groupBakaReplyMessages(
  messages: readonly BakaTranscriptMessage[],
): BakaReplyMessageGroup[] {
  if (messages.length === 0) return [];
  const groups: {
    key: string;
    workerSessionId: string | undefined;
    isDiscovery: boolean;
    messages: BakaTranscriptMessage[];
  }[] = [];

  for (const message of messages) {
    const isDiscovery = Boolean(message.discovery);
    const workerSessionId = isDiscovery ? undefined : message.workerSessionId?.trim() || undefined;
    const prev = groups[groups.length - 1];
    if (prev && prev.workerSessionId === workerSessionId && prev.isDiscovery === isDiscovery) {
      prev.messages.push(message);
    } else {
      groups.push({
        key: `${message.sequence}:${workerSessionId ?? (isDiscovery ? 'discovery' : 'baka')}`,
        workerSessionId,
        isDiscovery,
        messages: [message],
      });
    }
  }

  return groups.map(({ key, workerSessionId, messages: groupMessages }) => ({
    key,
    workerSessionId,
    messages: groupMessages,
  }));
}

export type BakaReplyMessageLayout = {
  /** Zero-based index of the attribution group containing this message. */
  readonly groupIndex: number;
  /** Explicit structured worker session id for this message's group, or undefined. */
  readonly workerSessionId: string | undefined;
  /** True for the first message of the group. */
  readonly isGroupStart: boolean;
  /** True for the first visible message of the group (where the group header renders). */
  readonly isFirstVisibleInGroup: boolean;
  /** True for the last message of the group. */
  readonly isLastInGroup: boolean;
  /** True when any message in this group is a proactive discovery report. */
  readonly groupHasDiscovery: boolean;
  /** Timestamp of the first visible message in this group, if any. */
  readonly groupFirstVisibleAt: number | undefined;
};

/**
 * Derives flat per-message attribution and spacing metadata keyed by `sequence` so UI lists
 * can stay mounted with a stable per-message `sequence` key across upward pagination.
 */
export function describeBakaReplyMessages(
  messages: readonly BakaTranscriptMessage[],
  isVisible: (message: BakaTranscriptMessage) => boolean,
): Map<number, BakaReplyMessageLayout> {
  const groups = groupBakaReplyMessages(messages);
  const layout = new Map<number, BakaReplyMessageLayout>();
  for (let groupIndex = 0; groupIndex < groups.length; groupIndex += 1) {
    const group = groups[groupIndex]!;
    const groupHasDiscovery = group.messages.some((message) => Boolean(message.discovery));
    const firstVisible = group.messages.find(isVisible);
    const lastIndex = group.messages.length - 1;
    for (let index = 0; index < group.messages.length; index += 1) {
      const message = group.messages[index]!;
      layout.set(message.sequence, {
        groupIndex,
        workerSessionId: group.workerSessionId,
        isGroupStart: index === 0,
        isFirstVisibleInGroup: firstVisible?.sequence === message.sequence,
        isLastInGroup: index === lastIndex,
        groupHasDiscovery,
        groupFirstVisibleAt: firstVisible?.at,
      });
    }
  }
  return layout;
}

/** Source attribution comes from the delivered report in the same turn. */
export function reportedImageSession(
  rows: Iterable<
    Pick<import('./history.ts').Row, 'role' | 'field' | 'text' | 'origin' | 'work' | 'foldedWork'>
  >,
  target: string,
): string | undefined {
  const address = /^(?:maka:\/\/runtime\/attachments\/|attachment:)([A-Za-z0-9_-]+)$/.exec(target);
  if (!address) return undefined;
  const wanted = address[1]!;
  let source: string | undefined;
  const claim = (sender: string): boolean => {
    if (source !== undefined && source !== sender) return false;
    source = sender;
    return true;
  };
  for (const row of rows) {
    const foldedEntries = [
      ...(row.work?.reportedAttachments ?? []),
      ...(row.foldedWork?.reportedAttachments ?? []),
    ];
    for (const entry of foldedEntries) {
      if (entry.attachmentId !== wanted) continue;
      if (!claim(entry.sessionId)) return undefined;
    }
    const origin = row.origin;
    if (row.role !== 'user' || row.field !== 'body' || !origin) continue;
    const sender =
      origin.kind === 'session'
        ? origin.execution.sessionId
        : origin.kind === 'session_completion' ||
            origin.kind === 'discovery_report' ||
            origin.kind === 'baka_worker'
          ? origin.sessionId
          : undefined;
    if (!sender) continue;
    const references = row.text.matchAll(
      /(?:maka:\/\/runtime\/attachments\/|attachment:)([A-Za-z0-9_-]+)/g,
    );
    for (const match of references) {
      if (match[1] !== wanted) continue;
      if (!claim(sender)) return undefined;
      break;
    }
  }
  return source;
}

type Session = { id: string };
type Page<S extends Session = Session> = { revision: string; after?: string | null; sessions: S[] };

/**
 * Every session of one catalog window, following its continuation cursor. The catalog
 * pages by recency, so a running or waiting worker may sit behind a full page of idle
 * ones. A page of another revision means the catalog moved; the caller waits for the
 * window that the subscription pushes next.
 */
export async function assembleChildren<S extends Session, P extends Page<S>>(
  first: P,
  next: (page: P) => Promise<P>,
): Promise<S[]> {
  const rows = new Map(first.sessions.map((session) => [session.id, session]));
  const seen = new Set<string>();
  let tail = first;
  while (tail.after && !seen.has(tail.after)) {
    seen.add(tail.after);
    const page = await next(tail);
    if (page.sessions.length === 0 || page.after === tail.after) break;
    let added = 0;
    for (const session of page.sessions) {
      if (!rows.has(session.id)) added += 1;
      rows.set(session.id, session);
    }
    if (added === 0) break;
    tail = page;
  }
  return [...rows.values()];
}

export type WorkerEnding = 'completed' | 'cancelled' | 'failed';
export type ObservedState = WorkerEnding | 'blocked' | 'retrying' | 'awaitingAccess';
export type ActiveWorker = {
  id: string;
  title: string;
  activity: 'working' | 'waiting' | ObservedState;
  progress?: AgentWorkerProgress;
};
/**
 * The conversations the Baka created that are running, or waiting for the user, now. Such a
 * conversation has not ended its run, so the Baka is not woken and says nothing about it.
 */
export function activeWorkers<
  T extends {
    id: string;
    title: string;
    parentSessionId: string | null;
    activity: string;
    archived: boolean;
  },
>(
  sessions: readonly T[],
  baka: string | null | undefined,
  progress?: ReadonlyMap<string, AgentWorkerProgress>,
  receipts?: ReadonlyMap<string, ObservedState>,
): ActiveWorker[] {
  if (!baka) return [];
  const found: ActiveWorker[] = [];
  for (const session of sessions) {
    if (session.parentSessionId !== baka || session.archived) continue;
    const live = progress?.get(session.id);
    const receipt = receipts?.get(session.id);
    if (receipt && !live) {
      const suspended =
        receipt === 'blocked' || receipt === 'retrying' || receipt === 'awaitingAccess';
      if (suspended ? session.activity === 'working' : session.activity === 'idle') {
        found.push({ id: session.id, title: session.title, activity: receipt });
        continue;
      }
    }
    if (session.activity === 'working' || session.activity === 'waiting') {
      const waiting = live && ['approval', 'question', 'permission', 'form'].includes(live.kind);
      found.push({
        id: session.id,
        title: session.title,
        activity: live ? (waiting ? 'waiting' : 'working') : session.activity,
        ...(live ? { progress: live } : {}),
      });
    }
  }
  // What waits for the user comes first.
  const rank = (row: ActiveWorker) =>
    row.activity === 'working'
      ? 1
      : ['completed', 'cancelled', 'failed'].includes(row.activity)
        ? 2
        : 0;
  return found.sort((a, b) => rank(a) - rank(b));
}
