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

import type {
  AgentBackendPreference,
  AgentSendResult,
  QuoteRef,
  Receipt,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import { sameValue } from '../../../shared/value.ts';
import { messageBytes } from '../../../../products/maka/workbench/app/history.ts';
import { message, type UiText } from '../../../../products/maka/workbench/app/text-value.ts';

export function sendRequiresProjectMcpCheck(
  selection: { backend?: AgentBackendPreference },
  options?: { isBaka?: boolean; readOnly?: boolean },
): boolean {
  if (options?.isBaka || options?.readOnly) return false;
  const backend = selection.backend;
  if (!backend) return true;
  if (backend.kind === 'model') return true;
  return backend.kind === 'executor' && backend.selection.executor === 'external';
}

export function shouldProbeProjectMcpOnAuthorityWait(input: {
  state: { kind: string; authorityUnavailable?: boolean } | null | undefined;
  workspaceUnavailable: boolean;
  isBaka: boolean;
  access: string | null | undefined;
}): boolean {
  return (
    input.state?.kind === 'waiting' &&
    input.state.authorityUnavailable === true &&
    !input.workspaceUnavailable &&
    !input.isBaka &&
    input.access !== 'read_only'
  );
}

/** A failed preflight still owns an undispatched reservation, not an unknown send. */
export async function confirmAfterProjectMcp<T>(
  check: () => Promise<boolean>,
  abandon: () => Promise<void>,
  confirm: () => Promise<T>,
): Promise<{ kind: 'approval_required' } | { kind: 'confirmed'; value: T }> {
  let approved: boolean;
  try {
    approved = await check();
  } catch (reason) {
    await abandon();
    throw reason;
  }
  if (!approved) {
    await abandon();
    return { kind: 'approval_required' };
  }
  return { kind: 'confirmed', value: await confirm() };
}

export function sendReceiptFailure(
  receipt: Receipt | null | undefined,
  options?: { isBaka?: boolean },
): { detail: UiText; retryable: boolean } | null {
  if (receipt?.kind !== 'recorded') return null;
  const outcome = receipt.outcome;
  if (outcome.kind === 'not_executed')
    return { detail: message('Message was not sent.'), retryable: true };
  if (outcome.kind !== 'returned') return null;

  const result = outcome.result;
  // Retrying requires proof of non-delivery.
  if (result.kind === 'failure') {
    if (result.diagnostic === 'agent_mcp_trust_required')
      return {
        detail: message('Approve workspace connections, then retry this message.'),
        retryable: false,
      };
    return {
      detail: message('Send failed: {reason}', { reason: result.diagnostic }),
      retryable: false,
    };
  }

  const value = result.value as AgentSendResult;
  if (value?.kind !== 'rejected') return null;

  switch (value.reason) {
    case 'turn_stopped':
      return { detail: message('Stopped before delivery. Your message is kept.'), retryable: true };
    case 'workspace_unavailable':
      return {
        detail: message(
          options?.isBaka
            ? 'Baka workspace is unavailable. Check your home folder or restart Baka, then retry.'
            : 'Not sent. Choose a workspace, then retry.',
        ),
        retryable: true,
      };
    case 'mcp_trust_required':
      return {
        detail: message('Approve workspace connections, then retry this message.'),
        retryable: true,
      };
    case 'model_unavailable':
      return {
        detail: message('The selected model is unavailable. Try again or choose another model.'),
        retryable: true,
      };
    case 'original_operation_unsettled':
      return {
        detail: message(
          'Message was not sent because the previous run is unsettled. Your message is kept.',
        ),
        retryable: true,
      };
    default:
      return {
        detail: message('Send rejected: {reason}', { reason: value.reason }),
        retryable: true,
      };
  }
}

export function shouldProjectPendingSend(
  accepted: { kind: string } | null | undefined,
  context: { immediate: boolean; activeRunId: string | null; atHistoryTail: boolean },
): boolean {
  if (!accepted || !context.atHistoryTail) return false;
  if (accepted.kind === 'started') return true;
  return accepted.kind === 'queued' && context.immediate && context.activeRunId === null;
}

export function shouldHideAcceptedQueuedStatus(options: {
  failed: boolean;
  detail: UiText | undefined;
  delivery: string | undefined;
  messageId: string;
  followups: ReadonlySet<string>;
  inTranscript: (messageId: string) => boolean;
}): boolean {
  return (
    !options.failed &&
    !options.detail &&
    options.delivery !== 'unknown' &&
    (options.followups.has(options.messageId) || options.inTranscript(options.messageId))
  );
}

export const DRAFT_QUOTE_LIMIT = 16;
export const FORWARD_BYTES = 64 * 1024;

export function draftQuoteLimit(quotes: readonly QuoteRef[]) {
  if (quotes.length > DRAFT_QUOTE_LIMIT) return 'full';
  let items = 0;
  let bytes = 0;
  let retained = 0;
  for (const { transcript, text, label, note } of quotes) {
    if (!transcript) continue;
    items += transcript.items.length;
    if (items > DRAFT_QUOTE_LIMIT) return 'full';
    retained +=
      36 +
      messageBytes(transcript.source.sessionId) +
      messageBytes(transcript.source.sessionName) +
      messageBytes(text) +
      messageBytes(label ?? '') +
      messageBytes(note ?? '');
    for (const item of transcript.items) {
      bytes += messageBytes(item.text);
      retained += messageBytes(item.sourceMessageId ?? '') + messageBytes(item.sourceTurnId ?? '');
      if (item.position.kind !== 'live') retained += item.position.path.length * 36;
    }
    if (bytes > FORWARD_BYTES || bytes + retained > 2 * FORWARD_BYTES) return 'oversize';
  }
  return null;
}

function sameDraftQuote(left: QuoteRef, right: QuoteRef) {
  if (left.transcript || right.transcript) return left.transcript?.id === right.transcript?.id;
  return sameValue(left, right);
}

export function restoredDraftQuotes(current: QuoteRef[], original: readonly QuoteRef[] = []) {
  const quotes: QuoteRef[] = [];
  let hasReply = false;
  for (const existing of current) {
    if (existing.isReply) {
      if (hasReply) continue;
      hasReply = true;
    }
    quotes.push(existing);
  }
  for (const quote of original) {
    if (quote.isReply) {
      if (!hasReply) {
        hasReply = true;
        quotes.unshift(quote);
      }
      continue;
    }
    if (!quotes.some((existing) => sameDraftQuote(existing, quote))) quotes.push(quote);
  }
  return quotes;
}

export function reloadedDraftQuotes(previous: QuoteRef[], current: QuoteRef[], saved: QuoteRef[]) {
  const sanitizedSaved = restoredDraftQuotes(saved);
  if (current === previous) return { quotes: sanitizedSaved, limit: null };
  const incoming = sanitizedSaved.filter(
    (quote) => quote.transcript && !previous.some((old) => sameDraftQuote(old, quote)),
  );
  const next = restoredDraftQuotes(current, incoming);
  const limit = draftQuoteLimit(next);
  return { quotes: limit ? sanitizedSaved : next, limit };
}

/** Whether two quotes identify the same excerpt and source regardless of note. */
export function sameQuoteSource(left: QuoteRef, right: QuoteRef): boolean {
  if (left.transcript || right.transcript) return left.transcript?.id === right.transcript?.id;
  return (
    Boolean(left.isReply) === Boolean(right.isReply) &&
    left.text === right.text &&
    (left.label ?? '') === (right.label ?? '') &&
    (left.sourceMessageId ?? '') === (right.sourceMessageId ?? '') &&
    (left.sourceTurnId ?? '') === (right.sourceTurnId ?? '') &&
    (left.source?.sessionId ?? '') === (right.source?.sessionId ?? '')
  );
}

/**
 * Set or replace the single active reply target without disturbing ordinary quotes,
 * draft text, or attachments. Places the reply at index 0.
 */
export function setDraftReplyQuote(
  current: QuoteRef[],
  reply: QuoteRef,
  restoring: readonly QuoteRef[],
): { quotes: QuoteRef[]; index: number } | null {
  const normalized: QuoteRef = { ...reply, isReply: true };
  const others = current.filter((item) => !item.isReply);
  const next = [normalized, ...others];
  return draftQuoteLimit(restoredDraftQuotes(next, restoring)) === null
    ? { quotes: next, index: 0 }
    : null;
}

/**
 * Append a new quote or reuse an existing match on the same source excerpt.
 * Returns the updated list and the target quote index, or null when over limit.
 */
export function upsertDraftQuote(
  current: QuoteRef[],
  quote: QuoteRef,
  restoring: readonly QuoteRef[],
): { quotes: QuoteRef[]; index: number } | null {
  if (quote.isReply) return setDraftReplyQuote(current, quote, restoring);
  const existing = current.findIndex((item) => sameQuoteSource(item, quote));
  if (existing >= 0) {
    const prev = current[existing];
    const nextNote = quote.note ?? prev.note;
    if (nextNote === prev.note) return { quotes: current, index: existing };
    const updated = current.map((item, i) =>
      i === existing ? { ...item, ...(nextNote ? { note: nextNote } : {}) } : item,
    );
    return !draftQuoteLimit(restoredDraftQuotes(updated, restoring))
      ? { quotes: updated, index: existing }
      : null;
  }
  const next = [...current, quote];
  return !draftQuoteLimit(restoredDraftQuotes(next, restoring))
    ? { quotes: next, index: next.length - 1 }
    : null;
}

/** Update or clear a quote's note while respecting in-flight restore capacity. */
export function updateDraftQuoteNote(
  current: QuoteRef[],
  index: number,
  note: string | null,
  restoring: readonly QuoteRef[],
): QuoteRef[] | null {
  if (index < 0 || index >= current.length) return current;
  const normalized = note && note.trim() ? note : undefined;
  if (current[index].note === normalized) return current;
  const updated = current.map((item, i) => {
    if (i !== index) return item;
    const copy = { ...item };
    if (normalized !== undefined) copy.note = normalized;
    else delete copy.note;
    return copy;
  });
  return draftQuoteLimit(restoredDraftQuotes(updated, restoring)) ? null : updated;
}

/**
 * Append a batch of quotes (such as independent diff/file review notes) without
 * overwriting existing comments on the same source excerpt.
 */
export function appendDistinctDraftQuotes(
  current: QuoteRef[],
  incoming: readonly QuoteRef[],
  restoring: readonly QuoteRef[],
): QuoteRef[] | null {
  const next = restoredDraftQuotes(current);
  for (const quote of incoming) {
    if (!quote.text.trim()) continue;
    if (quote.isReply) {
      const others = next.filter((existing) => !existing.isReply);
      next.length = 0;
      next.push({ ...quote, isReply: true }, ...others);
      continue;
    }
    if (!next.some((existing) => sameDraftQuote(existing, quote))) {
      next.push(quote);
    }
  }
  return draftQuoteLimit(restoredDraftQuotes(next, restoring)) ? null : next;
}

/** Account for quotes in an in-flight journal restore before accepting a new selection. */
export function appendDraftQuote(
  current: QuoteRef[],
  quote: QuoteRef,
  restoring: readonly QuoteRef[],
) {
  return upsertDraftQuote(current, quote, restoring)?.quotes ?? null;
}

/**
 * Combines local edits typed while `restoreSend` was in flight with the
 * original unsent message's content, without re-appending the pre-restore draft
 * already folded into `restoreSend`'s persisted return value.
 */
export function mergeRestoredIntoHeldDraft<File extends { id: string }>(
  typed: { text: string; attachments: File[]; settledUploads: string[]; quotes: QuoteRef[] },
  restoredSource: { text: string; attachments: File[]; quotes?: QuoteRef[] },
) {
  const seen = new Set(typed.attachments.map((file) => file.id));
  const attachments = [
    ...typed.attachments,
    ...restoredSource.attachments.filter((file) => !seen.has(file.id)),
  ];
  const quotes = restoredDraftQuotes(typed.quotes, restoredSource.quotes);
  const text =
    restoredSource.text === ''
      ? typed.text
      : typed.text.trim() === '' || typed.text === restoredSource.text
        ? restoredSource.text
        : `${typed.text}\n\n${restoredSource.text}`;
  return {
    text,
    attachments,
    settledUploads: typed.settledUploads,
    quotes,
  };
}

/**
 * The sends that still stand in the conversation as rows of their own: the one
 * being saved, and those in flight, by their operation, until the message the
 * Host accepted takes their place.
 */
export function unsettledSends<Send>(
  saving: Send | undefined,
  inFlight: ReadonlyMap<string, Send>,
  settled: ReadonlySet<string>,
): Send[] {
  return [
    ...(saving === undefined ? [] : [saving]),
    ...[...inFlight].filter(([operation]) => !settled.has(operation)).map(([, send]) => send),
  ];
}

/**
 * Whether the conversation's working row should stand in place: either a run is
 * admitted/running/quietly waiting, or a local send that starts a run is still
 * in flight or accepted while waiting for the run to open.
 */
export function workingRowActive(state: {
  run: string;
  quietWait: boolean;
  waitingForUser?: boolean;
  pendingCount: number;
  outgoingCount: number;
}): boolean {
  return (
    (!state.waitingForUser &&
      (state.run === 'admitted' ||
        state.run === 'running' ||
        (state.run === 'waiting' && state.quietWait))) ||
    state.pendingCount > 0 ||
    state.outgoingCount > 0
  );
}
