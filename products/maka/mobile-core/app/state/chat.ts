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

import { draftOwner, localChat, recoverDraft, saveText, type LocalRef } from './offline';
import { historyTurnKey } from './historyTurns';
import { approvalOutcome, approvalRejectionError } from '../approval';
import {
  assertHistoryAdvance,
  earlierPages,
  compareHistoryRows,
  historyAddressKey,
  sameHistoryField,
  chunkEnd,
  isCompleteHistoryRow,
  joinHistory,
} from './earlierPages';
import { escapePathText, formatFilePath } from './filePath';
import { consumeSentQuotes, mergePendingQuotes, saveQuoteComment } from './draftQuotes';
import {
  canSubmitInteraction,
  type InteractionQueue,
  matchingOutcome,
  reconnectInteractions,
} from '../approvalDeck';
import { copySteerIfCurrent, indexSteers } from './steerQueue';
import { fileQuote, prepareQuote } from '../draftQuotes';
import {
  queueOrder,
  visibleQueuedEntries,
  type QueueMove,
} from '../../../workbench/app/queueOrder';
import { trimHostWhitespace } from '../hostText';
import { announce, batch, cleanup, computed, effect, lifecycle, signal, untracked } from 'nsh';
import {
  hasAgentEndpoint,
  hostMutate,
  hostQuery,
  MutationNotSubmitted,
  MutationRejected,
  onRecoveredSend,
  onWatchAvailability,
  type AgentBackendPreference,
  type AgentDeliveryPage,
  type AgentFork,
  type AgentForkResult,
  type AgentGitWorkspaceDiff,
  type AgentHistoryChunk,
  type AgentHistoryPage,
  type AgentInteractionRecord,
  type AgentInteractionResult,
  type AgentMetadataResult,
  type AgentQueueAction,
  type AgentQueueEntry,
  type AgentQueueMessageResult,
  type AgentQueueMutationResult,
  type AgentRun,
  type AgentObservation,
  type AgentExecution,
  type ServiceMethods,
  type AgentQueue,
  type AgentRoomMessage,
  type AgentSession,
  type AgentSendResult,
  type HistoryOrder,
  type HistoryPosition,
  type HistoryRowAddress,
  type HistoryView,
  type QuoteRef,
} from '../bridge';
import { LivePreviewAccumulator, type LivePreviewSnapshot } from '../streaming';
import { currentObservation, templateDelivery, type TemplateSource } from './chatObservation';
import { watchConversation } from './notifications';
import { activeHostInfo, hostById, showToast } from './hostPool';
import { createGoalController } from './goal';
import {
  dismissInboxRequest,
  inboxRequestKey,
  isInboxItemBusy,
  refreshHostInbox,
  withInboxResponse,
} from './inbox';
import { hapticImpact, hapticNotification, hapticSelection } from './preferences';
import {
  isHostBakaSession,
  rememberHostBakaSession,
  listHostModels,
  manageRoom,
  readRoom,
  refreshHostSessions,
  type RoomAction,
  type RoomState,
} from './sessions';
import { type BoundaryPosition, locateRoomVisit, type RoomPlacement } from './roomVisit';
import {
  historyRoomParticipants,
  mergeRoomParticipants,
  refreshRoomWindow,
  roomAddress,
  roomReply,
  roomStoppingDeliveries,
  type RoomReply,
} from './roomDraft';
import {
  loadModelCatalog,
  labelModelChoices,
  modelBackend,
  modelConnectionLabels,
  readDefaultModel,
} from './settings/models';
import { settingsRpc } from './settings/rpc';
import { tr, type MessageKey } from '../locale';

type AgentOutput<M extends keyof ServiceMethods['agent']> = ServiceMethods['agent'][M]['output'];
export type RunTarget = {
  rootId: string;
  generation: number;
  sessionId: string;
  runId: AgentRun['runId'];
};

const continuationRejected: Record<
  Extract<AgentOutput<'continueRun'>, { kind: 'rejected' }>['reason'],
  MessageKey
> = {
  closed: 'Maka is shutting down. Try again after it restarts.',
  archived: 'Restore this conversation to continue it.',
  busy: 'Wait for the current reply and queue to finish.',
  source_missing: 'There is no stopped reply to continue.',
  source_changed: 'The conversation changed. Send a new message instead.',
  source_not_terminal: 'Wait for this reply to finish before continuing.',
  already_continued: 'This reply has already been continued.',
  workspace_changed: 'The workspace changed. Send a new message instead.',
  safety_check_failed: 'This reply can’t be continued safely. Send a new message instead.',
};

const isStoppedExecution = ({ state }: AgentExecution) =>
  state.kind === 'failed' || state.kind === 'cancelled';
import {
  consumeAttachments,
  conversationKey,
  draftAttachments,
  mergeAttachments,
  takeAttachmentSnapshot,
  type ReadyAttachment,
} from './attachments';

import { isActiveBakaOutboxHead } from '../screens/chats/chatWorkspaceChrome';
import type { ModelChoice } from './modelMenu';
import { pendingModelSelection, type ModelSelectionResult } from './modelSelection';

export { compareHistoryRows, conversationKey, historyAddressKey, isCompleteHistoryRow };

export const backendKey = (backend: AgentBackendPreference) =>
  JSON.stringify(
    backend.kind === 'model'
      ? [
          'model',
          backend.hostRootId ?? null,
          backend.connectionId,
          backend.modelId,
          backend.serviceTier ?? null,
          backend.thinkingLevel ?? null,
        ]
      : [
          'executor',
          backend.selection.hostRootId ?? null,
          backend.selection.executor,
          backend.selection.settings?.runtime ?? null,
          backend.selection.settings?.model ?? null,
          backend.selection.settings?.thinkingLevel ?? null,
        ],
  );

export interface HistoryRow {
  key: string;
  first: AgentHistoryChunk;
  last: AgentHistoryChunk;
  text: string;
}

const historyOrderKey = (chunk: AgentHistoryChunk) =>
  chunk.order.path.join('/') + ':' + String(chunk.order.itemIndex);

export function assembleHistoryRows(chunks: readonly AgentHistoryChunk[]): HistoryRow[] {
  return coalesceHistoryRows(
    chunks.map((chunk) => ({
      key: historyOrderKey(chunk),
      first: chunk,
      last: chunk,
      text: chunk.text,
    })),
  );
}

export function coalesceHistoryRows(rows: HistoryRow[]): HistoryRow[] {
  const compare = (a: HistoryRow, b: HistoryRow) =>
    compareHistoryRows(a.first, b.first) || a.first.offset - b.first.offset;
  if (rows.some((row, i) => i > 0 && compare(rows[i - 1], row) > 0)) rows.sort(compare);
  const merged: HistoryRow[] = [];
  for (const row of rows) {
    const previous = merged.at(-1);
    if (!previous || !sameHistoryField(previous.first, row.first)) {
      merged.push(row);
      continue;
    }
    const end = chunkEnd(previous.last);
    const overlap = end - row.first.offset;
    if (overlap < 0) {
      merged.push({ ...row, key: historyOrderKey(row.first) + ':' + row.first.offset });
    } else if (chunkEnd(row.last) > end) {
      merged[merged.length - 1] = {
        ...previous,
        last: row.last,
        text:
          previous.text +
          (overlap ? Buffer.from(row.text, 'utf8').subarray(overlap).toString('utf8') : row.text),
      };
    }
  }
  return merged;
}

export function historyQuote(row: HistoryRow, text: string, assistant: string): QuoteRef {
  const { messageId, turnId, role } = row.first;
  return {
    text: trimHostWhitespace(text),
    label: role === 'user' ? tr('You') : assistant,
    sourceMessageId: messageId ?? undefined,
    sourceTurnId: turnId ?? undefined,
  };
}

type AgentPage = Extract<AgentHistoryPage, { kind: 'ready' }>;
export type HistoryFence = { generation: number; through: number | null };

// A fresh tail may have moved beyond our entire window. Chronology alone
// cannot distinguish adjacent rows from rows with missing history between them.
function overlappingTail(existing: AgentHistoryChunk[], tail: AgentHistoryChunk[]) {
  const first = tail[0];
  if (!first) return false;
  for (let i = existing.length - 1; i >= 0; i--) {
    const old = existing[i];
    if (compareHistoryRows(old, first) < 0) break;
    if (first.offset > 0) {
      if (
        sameHistoryField(old, first) &&
        old.offset <= first.offset &&
        chunkEnd(old) >= first.offset
      )
        return true;
    } else if (
      tail.some(
        (row) =>
          sameHistoryField(old, row) && old.offset <= chunkEnd(row) && row.offset <= chunkEnd(old),
      )
    ) {
      return true;
    }
  }
  return false;
}

const projectionKey = (row: AgentHistoryChunk) =>
  row.position.kind === 'live' && row.runId ? row.runId : historyTurnKey(row);

function boundaryProjectionChanged(existing: AgentHistoryChunk[], tail: AgentHistoryChunk[]) {
  const first = tail[0];
  if (!first) return false;
  const key = projectionKey(first);
  if (key === null) return false;
  let folded = tail.some((row) => row.foldedWork && projectionKey(row) === key);
  let final = tail.some((row) => row.finalOutput && projectionKey(row) === key);
  for (let i = existing.length - 1; (folded || final) && i >= 0; i--) {
    const row = existing[i];
    if (projectionKey(row) !== key) continue;
    if (row.foldedWork) folded = false;
    if (row.finalOutput) final = false;
  }
  return folded || final;
}

type EarlierHistory =
  | { kind: 'agent'; cursor: NonNullable<AgentPage['before']>; through: number | null }
  | { kind: 'room'; cursor: string };

// A page may be mostly tool rows or a single fragment of a long message.
// Walk backwards across pages once, looking for a prompt and reply in a Turn
// older than the one already at the head of the transcript.
function earlierTurnBoundary(head: AgentHistoryChunk | undefined) {
  const headTurn = head ? historyTurnKey(head) : null;
  let turn: string | null = null;
  let reply = false;
  let prompt = false;
  return (page: readonly AgentHistoryChunk[]) => {
    for (let i = page.length - 1; i >= 0; i--) {
      const row = page[i];
      const key = historyTurnKey(row);
      if (key !== turn) {
        if (prompt && reply) return true;
        turn = key;
        reply = false;
        prompt = false;
      }
      if (key === null || key === headTurn) continue;
      if (
        row.role === 'assistant' &&
        row.field === 'body' &&
        !row.sourceCitation &&
        row.text &&
        row.offset + Buffer.byteLength(row.text, 'utf8') === row.totalBytes
      ) {
        reply = true;
      }
      if (reply && row.role === 'user' && !row.work && row.offset === 0) prompt = true;
    }
    return false;
  };
}

export const quoteLimit = 16;

export interface SideAnchor {
  position: HistoryRowAddress;
  order: HistoryOrder;
}

export interface DraftQuote {
  id: number;
  sourceKey: string;
  reference: QuoteRef;
  anchor?: SideAnchor;
}

export interface DraftLink {
  id: string;
  title: string;
}

interface Draft {
  // Text and quotes can be edited independently while a snapshot is being sent.
  readonly input: { readonly text: string };
  readonly quotes: readonly DraftQuote[];
  readonly links: readonly DraftLink[];
  readonly reply?: RoomReply;
  readonly sending: boolean;
}

const emptyDraft: Draft = { input: { text: '' }, quotes: [], links: [], sending: false };
const draftMap = signal<Record<string, Draft>>({});
// A popped route cannot forget a dismissal or submit a second original for the same turn.
const predictionTurns = new Map<string, { turnId: string; kind: 'dismissed' | 'original' }>();
let nextQuoteId = 0;

type DraftBinding = LocalRef & { title?: string; baka: boolean };
const tracked = new Map<string, DraftBinding>();
const draftOperations = new WeakMap<Draft['input'], string>();
const durableInputs = new Map<string, Draft['input']>();
export function pruneOfflineDrafts(owners: Set<string>) {
  const removed = (key: string) => key.startsWith('[') && !owners.has(JSON.parse(key)[0]);
  for (const key of tracked.keys()) if (removed(key)) tracked.delete(key);
  for (const key of durableInputs.keys()) if (removed(key)) durableInputs.delete(key);
  const stale = Object.keys(sendsByChat()).filter(removed);
  if (stale.length) {
    const next = { ...sendsByChat() };
    for (const k of stale) delete next[k];
    sendsByChat.set(next);
  }
  const keys = Object.keys(draftMap()).filter(removed);
  if (keys.length) {
    const next = { ...draftMap() };
    for (const k of keys) delete next[k];
    draftMap.set(next);
  }
}
function draftKey(rootId: string, sessionId: string, partition?: string) {
  const owner = draftOwner(hostById(rootId), partition);
  return owner ? JSON.stringify([owner, sessionId]) : conversationKey(rootId, sessionId);
}
export function getDraft(rootId: string, sessionId: string): Draft {
  return draftMap()[draftKey(rootId, sessionId)] ?? emptyDraft;
}
function trackText(key: string, ref: DraftBinding) {
  const prior = tracked.get(key);
  tracked.set(key, ref);
  if (prior) return;
  const input = durableInputs.get(key);
  if (input) {
    saveText(ref, input.text, true, draftOperations.get(input));
    return;
  }
  const cached = localChat(ref);
  const restored = cached?.draft;
  if (!restored) return;
  const current = draftMap()[key] ?? emptyDraft;
  const value = { text: restored };
  if (cached.operationId) draftOperations.set(value, cached.operationId);
  durableInputs.set(key, value);
  draftMap.update((all) => ({ ...all, [key]: { ...current, input: value } }));
}
function confirmDraft(key: string, input: Draft['input']) {
  if (durableInputs.get(key) !== input) return;
  durableInputs.set(key, emptyDraft.input);
  const ref = tracked.get(key);
  if (ref) saveText(ref, '', true);
}
function changeDraft(key: string, update: (draft: Draft) => Draft) {
  draftMap.update((prev) => {
    const current = prev[key] ?? emptyDraft;
    const next = update(current);
    if (next === current) return prev;
    if (key.startsWith('[') && next.input !== current.input && next.input !== emptyDraft.input) {
      durableInputs.set(key, next.input);
      const ref = tracked.get(key);
      if (ref) saveText(ref, next.input.text);
    }
    const drafts = { ...prev };
    if (next.input.text || next.quotes.length || next.links.length || next.reply || next.sending)
      drafts[key] = next;
    else delete drafts[key];
    return drafts;
  });
}
function updateDraft(rootId: string, sessionId: string, update: (draft: Draft) => Draft) {
  changeDraft(
    untracked(() => draftKey(rootId, sessionId)),
    update,
  );
}

export function setDraft(rootId: string, sessionId: string, text: string) {
  updateDraft(rootId, sessionId, (draft) =>
    text === draft.input.text ? draft : { ...draft, input: { text } },
  );
}

export function seedSideDraft(
  rootId: string,
  sessionId: string,
  text: string,
  quotes: readonly DraftQuote[],
) {
  updateDraft(rootId, sessionId, (draft) => ({ ...draft, input: { text }, quotes }));
}

export function appendSideLink(rootId: string, mainId: string, side: DraftLink) {
  updateDraft(rootId, mainId, (draft) =>
    draft.links.some(({ id }) => id === side.id)
      ? draft
      : { ...draft, links: [...draft.links, { id: side.id, title: side.title }] },
  );
}

export function removeDraftLink(rootId: string, sessionId: string, id: string) {
  updateDraft(rootId, sessionId, (draft) => ({
    ...draft,
    links: draft.links.filter((link) => link.id !== id),
  }));
}

function sessionInvocation({ id, title }: DraftLink): string {
  // Same inline session reference as Desktop's sessionInvocation.
  const label = (title || id).replace(/[\p{Cc}\p{Zl}\p{Zp}]/gu, ' ').replace(/[\\\]/]/g, '\\$&');
  return `[@${label}](maka://session/${id})`;
}

export function draftQuote(
  sourceKey: string,
  reference: QuoteRef,
  anchor?: SideAnchor,
): DraftQuote {
  return { id: ++nextQuoteId, sourceKey, reference, anchor };
}

export function appendDraftQuote(
  rootId: string,
  sessionId: string,
  sourceKey: string,
  reference: QuoteRef,
  anchor?: SideAnchor,
): boolean {
  return appendDraftQuotes(rootId, sessionId, [{ sourceKey, reference, anchor }]);
}

export function appendDraftQuotes(
  rootId: string,
  sessionId: string,
  additions: readonly Omit<DraftQuote, 'id'>[],
): boolean {
  const { quotes } = getDraft(rootId, sessionId);
  const next = [...quotes];
  for (const { sourceKey, reference, anchor } of additions) {
    const prepared = prepareQuote(reference);
    if (!prepared) return false;
    if (
      next.some((quote) => quote.sourceKey === sourceKey && quote.reference.text === reference.text)
    )
      continue;
    if (next.length >= quoteLimit) {
      showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
      return false;
    }
    next.push(draftQuote(sourceKey, prepared, anchor));
  }
  if (next.length === quotes.length) {
    showToast(tr('Already quoted'));
    return false;
  }
  updateDraft(rootId, sessionId, (draft) => ({ ...draft, quotes: next }));
  return true;
}

export function appendCommentedQuote(
  rootId: string,
  sessionId: string,
  quote: Omit<DraftQuote, 'id'>,
  note: string,
): boolean {
  const prepared = prepareQuote(quote.reference);
  if (!prepared) return false;
  const next = saveQuoteComment(
    getDraft(rootId, sessionId).quotes,
    draftQuote(quote.sourceKey, prepared, quote.anchor),
    note,
    quoteLimit,
  );
  if (!next) {
    showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
    return false;
  }
  updateDraft(rootId, sessionId, (draft) => ({ ...draft, quotes: next }));
  return true;
}

export function removeDraftQuote(rootId: string, sessionId: string, id: number) {
  updateDraft(rootId, sessionId, (draft) => ({
    ...draft,
    quotes: draft.quotes.filter((quote) => quote.id !== id),
  }));
}

export function clearDraftQuotes(rootId: string, sessionId: string) {
  updateDraft(rootId, sessionId, (draft) => ({ ...draft, quotes: [] }));
}

export function appendFileQuote(
  rootId: string,
  sessionId: string,
  path: string,
  line: number | string,
  snippet?: { side: 'old' | 'new'; text: string },
): boolean {
  return appendDraftQuotes(rootId, sessionId, [fileQuote(path, line, snippet)]);
}

export interface ParsedDiffFile {
  path: string;
  oldPath?: string;
  status: 'added' | 'modified' | 'deleted' | 'renamed';
  added: number;
  deleted: number;
  patch: string;
}

const gitEscapes: Record<string, string> = {
  a: '\x07',
  b: '\b',
  f: '\f',
  n: '\n',
  r: '\r',
  t: '\t',
  v: '\v',
};

function quotedGitPath(text: string) {
  const match = /^"((?:[^"\\]|\\.)*)"/.exec(text);
  if (!match) return;
  const body = match[1];
  const rest = text.slice(match[0].length);
  if (!body.includes('\\')) return { name: body, rest };
  // Git escapes bytes, not Unicode code points. Decode after joining the octets.
  const bytes = Array.from(body.matchAll(/([^\\]+)|\\([0-3][0-7]{2}|.)/g), ([, plain, escape]) =>
    plain !== undefined
      ? Buffer.from(plain)
      : escape.length === 3
        ? Buffer.from([Number.parseInt(escape, 8)])
        : Buffer.from(gitEscapes[escape] ?? escape),
  );
  return { name: formatFilePath(Buffer.concat(bytes)), rest };
}

function gitPath(text: string) {
  return text.startsWith('"') ? quotedGitPath(text)?.name : escapePathText(text) || undefined;
}

function gitHeaderPaths(text: string): [string | undefined, string | undefined] {
  if (text.startsWith('"')) {
    const first = quotedGitPath(text);
    return [
      first?.name.replace(/^a\//, ''),
      gitPath(first?.rest.slice(1) ?? '')?.replace(/^b\//, ''),
    ];
  }
  // Except for renames (which have explicit headers), both names are equal
  // after stripping their prefixes, even with " b/" inside the filename.
  const middle = Math.floor(text.length / 2);
  const sameName =
    text[middle] === ' ' &&
    text.startsWith('b/', middle + 1) &&
    text.slice(2, middle) === text.slice(middle + 3);
  const quoted = text.indexOf(' "b/');
  const separator = quoted >= 0 ? quoted : sameName ? middle : text.indexOf(' b/');
  return separator < 0
    ? [undefined, undefined]
    : [
        escapePathText(text.slice(0, separator)).replace(/^a\//, ''),
        gitPath(text.slice(separator + 1))?.replace(/^b\//, ''),
      ];
}

function patchPath(text: string, prefix: RegExp) {
  const name = gitPath(text.split('\t', 1)[0]!);
  return name === '/dev/null' ? null : name?.replace(prefix, '');
}

export function parseUnifiedDiffFiles(fullPatch: string): ParsedDiffFile[] {
  const files: ParsedDiffFile[] = [];
  for (const patch of fullPatch.split(/(?=^diff --git )/m)) {
    const lines = patch.split(/\r?\n/);
    const header = lines[0] ?? '';
    const [oldHeader, newHeader] = header.startsWith('diff --git ')
      ? gitHeaderPaths(header.slice('diff --git '.length))
      : [];
    let oldName: string | null | undefined = oldHeader;
    let newName: string | null | undefined = newHeader;
    let status: ParsedDiffFile['status'] | undefined;
    let inHunk = false;
    let added = 0;
    let deleted = 0;
    for (const line of lines) {
      if (line.startsWith('@@ ')) inHunk = true;
      if (inHunk) {
        if (line.startsWith('+')) added += 1;
        if (line.startsWith('-')) deleted += 1;
      } else if (line.startsWith('new file mode ')) {
        status = 'added';
      } else if (line.startsWith('deleted file mode ')) {
        status = 'deleted';
      } else if (line.startsWith('rename from ')) {
        oldName = gitPath(line.slice('rename from '.length)) ?? oldName;
        status = 'renamed';
      } else if (line.startsWith('rename to ')) {
        newName = gitPath(line.slice('rename to '.length)) ?? newName;
        status = 'renamed';
      } else if (line.startsWith('--- ')) {
        const path = patchPath(line.slice(4), /^a\//);
        if (path !== undefined) oldName = path;
      } else if (line.startsWith('+++ ')) {
        const path = patchPath(line.slice(4), /^b\//);
        if (path !== undefined) newName = path;
      }
    }
    const oldPath = oldName && newName && oldName !== newName ? oldName : undefined;
    const path = newName ?? oldName;
    if (!path && !inHunk) continue; // A truncated header can have no complete path.
    status ??=
      oldName === null ? 'added' : newName === null ? 'deleted' : oldPath ? 'renamed' : 'modified';
    files.push({ path: path ?? 'changes.diff', oldPath, status, added, deleted, patch });
  }
  return files;
}

export async function fetchGitWorkspaceDiff(
  rootId: string,
  sessionId: string,
): Promise<AgentGitWorkspaceDiff | null> {
  return hostQuery<AgentGitWorkspaceDiff | null>(
    'agent',
    'gitWorkspaceDiff',
    { sessionId, area: null, worktreePath: null },
    rootId,
  );
}

export type SendDelivery = 'steer' | 'queue';

type DraftContent = Pick<Draft, 'input' | 'quotes' | 'links' | 'reply'> & {
  readonly attachments: readonly ReadyAttachment[];
};

function captureDraft(rootId: string, sessionId: string, slot: string): DraftContent | null {
  const attachments = takeAttachmentSnapshot(conversationKey(rootId, sessionId));
  return attachments && { ...(draftMap()[slot] ?? emptyDraft), attachments };
}
type SendTarget = {
  backend: AgentBackendPreference | null;
  expectedRunId: AgentRun['runId'] | null;
};

function sendText(snapshot: DraftContent) {
  return [trimHostWhitespace(snapshot.input.text), ...snapshot.links.map(sessionInvocation)]
    .filter(Boolean)
    .join(' ');
}

function hasContent(draft: DraftContent) {
  return Boolean(sendText(draft) || draft.quotes.length || draft.attachments.length);
}

function recordSend(slot: string, input: Draft['input'], operationId: string) {
  if (!input.text || durableInputs.get(slot) !== input) return;
  draftOperations.set(input, operationId);
  const ref = tracked.get(slot);
  if (ref) return saveText(ref, input.text, true, operationId);
}
function consumeDraft(rootId: string, sessionId: string, snapshot: DraftContent, slot: string) {
  consumeAttachments(conversationKey(rootId, sessionId), snapshot.attachments);
  changeDraft(slot, (draft) => ({
    ...draft,
    reply: draft.reply === snapshot.reply ? undefined : draft.reply,
    input: draft.input === snapshot.input ? emptyDraft.input : draft.input,
    quotes: consumeSentQuotes(draft.quotes, snapshot.quotes),
    links: draft.links.filter((link) => !snapshot.links.includes(link)),
  }));
}

class ModelSelectionRequired extends Error {}

function sendPreparationError(cause: unknown) {
  return cause instanceof ModelSelectionRequired
    ? cause.message
    : tr('Could not send the message.');
}

async function sendBackend(
  rootId: string,
  connection: NonNullable<ReturnType<typeof activeHostInfo>>,
  backend: AgentBackendPreference | null,
) {
  let selected = backend;
  if (!selected && connection.endpoints.includes('settings')) {
    const choice = await readDefaultModel(settingsRpc(rootId));
    selected = choice ? modelBackend(choice) : null;
  }
  if (!selected) throw new ModelSelectionRequired(tr('Select model'));
  return selected;
}

function deliverDraft(
  rootId: string,
  sessionId: string,
  generation: number,
  room: boolean,
  draft: DraftContent,
  target: SendTarget,
  delivery: SendDelivery,
  operationId: string,
  onPrepared?: (messageId: string) => void,
  address?: ReturnType<typeof roomAddress>,
) {
  return hostMutate<AgentSendResult>(
    'agent',
    'send',
    {
      ...(room ? address! : { mentions: [], replyTo: null }),
      onComplete: null,
      ...(!room && { quotes: draft.quotes.map((quote) => quote.reference), ...target }),
      delivery,
      attachments: draft.attachments.map(({ id }) => id),
      sessionId,
      message: sendText(draft),
    },
    {
      rootId,
      generation,
      operationId,
      ...(onPrepared && {
        prepareMessage: room ? 'room' : 'agent',
        onProgress: ({ value }) => {
          const event = value as { kind: string; messageId?: string } | null;
          if (event?.kind === 'message_prepared' && typeof event.messageId === 'string')
            onPrepared(event.messageId);
        },
      }),
    },
  );
}

function sendRejection(
  result: Extract<AgentSendResult, { kind: 'rejected' }>,
  isBaka: () => boolean,
) {
  switch (result.reason) {
    case 'turn_stopped':
      return stoppedSend();
    case 'workspace_unavailable':
      return tr(
        isBaka()
          ? 'Baka workspace is unavailable. Check your home folder or restart Baka, then retry.'
          : 'Not sent. Choose a workspace, then retry.',
      );
    case 'model_unavailable':
      return tr('The selected model is unavailable. Try again or choose another model.');
    case 'mcp_trust_required':
      return tr('Approve workspace connections, then retry this message.');
    case 'original_operation_unsettled':
      return tr(
        'Message was not sent because the previous run is unsettled. Your message is kept.',
      );
    case 'skills_unavailable':
      return tr('The requested skill is unavailable. Edit the message or try again.');
  }
}

const stoppedSend = () => tr('Stopped before delivery. Your message is kept.');

const unconfirmedSend = () => tr('Delivery not confirmed.');

// The fork receipt owns the first side-question send before its chat is mounted.
export async function sendDraft(
  rootId: string,
  sessionId: string,
  backend: AgentBackendPreference | null,
  active: () => boolean,
): Promise<boolean> {
  const slot = draftKey(rootId, sessionId);
  const snapshot = captureDraft(rootId, sessionId, slot);
  if (!snapshot || getDraft(rootId, sessionId).sending || !hasContent(snapshot)) return false;
  changeDraft(slot, (draft) => ({ ...draft, sending: true }));
  const fail = (message: string, kind: 'error' | 'warning' = 'error') => {
    if (active()) hapticNotification(kind);
    showToast(message);
    return false;
  };
  try {
    const connection = activeHostInfo(rootId);
    if (!connection) return fail(tr('Computer is offline'));
    if (!hasAgentEndpoint(connection)) return fail(tr('Unavailable'));
    const selected = await sendBackend(rootId, connection, backend);
    if (activeHostInfo(rootId)?.generation !== connection.generation)
      return fail(tr('Computer is offline'));
    let result: AgentSendResult;
    try {
      const operationId = crypto.randomUUID();
      await recordSend(slot, snapshot.input, operationId);
      result = await deliverDraft(
        rootId,
        sessionId,
        connection.generation,
        false,
        snapshot,
        { backend: selected, expectedRunId: null },
        'steer',
        operationId,
      );
    } catch (cause) {
      console.warn('Could not confirm send result', cause);
      return cause instanceof MutationNotSubmitted
        ? fail(tr('Could not send the message.'))
        : fail(unconfirmedSend(), 'warning');
    }
    if (result.kind === 'rejected') return fail(tr('Could not send the message.'));
    consumeDraft(rootId, sessionId, snapshot, slot);
    confirmDraft(slot, snapshot.input);
    if (active()) hapticImpact();
    void refreshHostSessions(rootId, hostById(rootId)?.hostName ?? rootId);
    return true;
  } catch (cause) {
    console.warn('Could not send message', cause);
    return fail(sendPreparationError(cause));
  } finally {
    changeDraft(slot, (draft) => ({ ...draft, sending: false }));
  }
}

type ComposerSubmission = {
  id: number;
  generation: number;
  historyThrough: number;
  draft: DraftContent;
  delivery: SendDelivery;
};

type SendAttempt = {
  operationId: string;
  startsRun: boolean;
  target: SendTarget;
  address?: ReturnType<typeof roomAddress>;
};

export type ComposerSend = ComposerSubmission &
  (
    | { state: 'sending'; attempt: SendAttempt; messageId?: string }
    | { state: 'queued'; startsRun: boolean; messageId: string; revision: number }
    | { state: 'started'; messageId: string }
    | { state: 'failed'; detail: string; messageId?: string }
    | { state: 'unknown'; detail: string; messageId?: string; attempt: SendAttempt }
  );

type QueueSnapshot = { generation: number; value: AgentQueue };
type SteeringObservation = { entry: AgentQueueEntry; historyThrough: number; withheldBy?: number };
type DeliveryCheck = { generation: number } & (
  | { kind: 'pending' | 'checked'; revision: number }
  | { kind: 'interrupted'; snapshot: QueueSnapshot }
  | { kind: 'delivered'; historyThrough: number }
);

export const canRetryPendingSend = (send: ComposerSend) =>
  send.state === 'failed' || (send.state === 'unknown' && !!send.messageId);

const sentMessageId = (send: ComposerSend) => ('messageId' in send ? send.messageId : undefined);

const emptySends: readonly ComposerSend[] = [];
// Like drafts, undelivered messages survive leaving and reopening this chat.
const sendsByChat = signal<Record<string, readonly ComposerSend[]>>({});
let nextSendId = 0;

function settledSend(
  { id, generation, historyThrough, draft, delivery }: ComposerSubmission,
  startsRun: boolean,
  result: AgentSendResult | undefined,
  isBaka: () => boolean,
): ComposerSend {
  const send = { id, generation, historyThrough, draft, delivery };
  if (!result) return { ...send, state: 'failed', detail: tr('Could not send the message.') };
  if (result.kind === 'rejected')
    return { ...send, state: 'failed', detail: sendRejection(result, isBaka) };
  const { messageId } = result;
  return result.kind === 'queued'
    ? { ...send, state: 'queued', messageId, startsRun, revision: result.revision }
    : { ...send, state: 'started', messageId };
}

onRecoveredSend((receipt) => {
  const key = draftKey(receipt.rootId, receipt.sessionId);
  if ('value' in receipt && receipt.value.kind !== 'rejected') {
    const clear = (slot: string) => {
      const input = durableInputs.get(slot);
      if (
        !input ||
        draftMap()[slot]?.input !== input ||
        draftOperations.get(input) !== receipt.operationId
      )
        return;
      durableInputs.delete(slot);
      changeDraft(slot, (d) => ({ ...d, input: emptyDraft.input }));
    };
    clear(key);
    recoverDraft(receipt.rootId, receipt.sessionId, receipt.operationId, (owner) =>
      clear(JSON.stringify([owner, receipt.sessionId])),
    );
  }
  sendsByChat.update((all) => {
    const sends = all[key];
    if (!sends) return all;
    const index = sends.findIndex(
      (send) => 'attempt' in send && send.attempt.operationId === receipt.operationId,
    );
    if (index < 0) return all;
    const pending = sends[index]!;
    if (!('attempt' in pending)) return all;
    const settled = settledSend(
      pending,
      pending.attempt.startsRun,
      'value' in receipt ? receipt.value : undefined,
      () => isHostBakaSession(receipt.rootId, receipt.sessionId),
    );
    if (settled.state !== 'failed') confirmDraft(key, pending.draft.input);
    return { ...all, [key]: sends.with(index, settled) };
  });
});

export function createConversationController(
  rootId: string,
  initialSession: AgentSession,
  active: () => boolean,
  enabled = true,
  partition?: string,
) {
  const sessionId = initialSession.id;
  const slot = untracked(() => draftKey(rootId, sessionId, partition));
  const ownsPartition = (id: string) =>
    slot.startsWith('[') && slot === draftKey(rootId, sessionId, id);
  const observed = signal<{ generation: number; value: AgentObservation } | null>(null);
  const watchObserveTip = signal<{ generation: number; through: number }>();
  const observation = () => currentObservation(observed(), activeHostInfo(rootId)?.generation);
  const settledObservation = () =>
    currentObservation(observed(), activeHostInfo(rootId)?.generation, watchObserveTip());
  const selectedBackend = () => {
    const current = observation();
    return current?.session.backend ?? current?.rememberedBackend ?? null;
  };
  const lastObservation = () => observed()?.value ?? null;
  const chunks = signal<AgentHistoryChunk[] | null>(null);
  const roomMessages = signal<AgentRoomMessage[] | null>(null);
  const isRoom = signal(initialSession.kind === 'room');
  const earlierHistory = signal<EarlierHistory | null>(null);
  const loading = signal(true);
  const earlierState = signal<{ kind: 'loading' | 'failed'; generation: number } | null>(null);
  const currentEarlierState = () => {
    const state = earlierState();
    return state?.generation === activeHostInfo(rootId)?.generation ? state : null;
  };
  const loadingEarlier = () => currentEarlierState()?.kind === 'loading';
  const earlierFailed = () => currentEarlierState()?.kind === 'failed';
  const modelSelection = signal<ReturnType<typeof pendingModelSelection> | null>(null);
  const selectingModel = () => {
    const pending = modelSelection();
    return pending?.generation === activeHostInfo(rootId)?.generation ? pending : null;
  };
  const error = signal<string | null>(null);
  const pageEpoch = signal(0);
  const queueSnapshot = signal<QueueSnapshot | null>(null);
  const queue = () => {
    const snapshot = queueSnapshot();
    return snapshot && snapshot.generation === activeHostInfo(rootId)?.generation
      ? snapshot.value
      : undefined;
  };
  const order = computed(() => queueOrder(queue()));
  const queuedMessages = computed(() => visibleQueuedEntries(queue()));
  const queuedSteers = computed(() =>
    indexSteers(queue(), activeHostInfo(rootId)?.generation, rootId, sessionId, pageEpoch()),
  );
  const editableMessage = (id: string) =>
    queuedSteers().has(id) || queuedMessages().some((row) => row.messageId === id);
  const key = conversationKey(rootId, sessionId);
  const observedSteering = signal<ReadonlyMap<string, SteeringObservation>>(new Map());
  const deliveryChecks = new Map<string, DeliveryCheck>();
  const composerSends = computed(() => sendsByChat()[slot] ?? emptySends);
  const updateSends = (update: (sends: readonly ComposerSend[]) => readonly ComposerSend[]) => {
    sendsByChat.update((all) => {
      const current = all[slot] ?? emptySends;
      const next = update(current);
      if (next === current) return all;
      const updated = { ...all };
      if (next.length) updated[slot] = next;
      else delete updated[slot];
      return updated;
    });
  };

  const transcriptMessageIds = computed(
    () =>
      new Set<string>(
        isRoom()
          ? (roomMessages() ?? []).map((row) => row.id)
          : (chunks() ?? []).flatMap((chunk) =>
              chunk.role === 'user' && chunk.messageId != null ? [chunk.messageId] : [],
            ),
      ),
  );
  // Until the RPC supplies a message ID, hold back newly projected rows,
  // not rows with matching text: repeated prompts are different messages.
  const unacknowledgedIdle = computed(() =>
    composerSends().find(
      (send) =>
        send.state === 'sending' &&
        send.attempt.startsRun &&
        !send.messageId &&
        send.generation === activeHostInfo(rootId)?.generation,
    ),
  );
  const visibleChunks = computed(() => {
    const rows = chunks() ?? [];
    const send = unacknowledgedIdle();
    return send
      ? rows.filter(
          ({ position }) => position?.kind !== 'live' || position.sequence <= send.historyThrough,
        )
      : rows;
  });
  // Never hide a Room post. The bridge supplies our exact ID before confirming
  // the mutation; handoff can then use identity even before the final receipt.
  type RoomPage = Extract<AgentHistoryPage, { kind: 'room' }>['page'];
  let roomTailLength = 0;
  const roomWindow = signal<{ anchor: string; page: RoomPage; position?: BoundaryPosition } | null>(
    null,
  );
  const roomParticipants = signal<NonNullable<RoomPage['participants']>>([]);
  const visibleRoomMessages = computed(() => roomWindow()?.page.items ?? roomMessages() ?? []);
  const visibleEarlier = computed<EarlierHistory | null>(() => {
    const window = roomWindow();
    if (!window) return earlierHistory();
    const cursor = window.page.before;
    return cursor == null ? null : { kind: 'room', cursor };
  });
  const roomState = signal<RoomState | null>(null);
  const roomBusy = signal(false);
  const roomError = signal<string | null>(null);
  const replyTo = (message?: AgentRoomMessage) =>
    changeDraft(slot, (draft) => ({
      ...draft,
      reply: message ? roomReply(message) : undefined,
    }));
  const unacknowledgedSteer = computed(() =>
    composerSends().find(
      (send) =>
        send.state === 'sending' &&
        !send.messageId &&
        send.delivery === 'steer' &&
        !send.attempt.startsRun,
    ),
  );
  const handedOff = computed(() => {
    const sends = composerSends();
    if (!sends.some(sentMessageId)) return emptySends;
    const revision = queue()?.revision ?? -1;
    const generation = activeHostInfo(rootId)?.generation;
    const queuedIds = new Set(queuedMessages().map((entry) => entry.messageId));
    const delivered = transcriptMessageIds();
    return sends.filter((send) => {
      const id = sentMessageId(send);
      return (
        id !== undefined &&
        (delivered.has(id) ||
          ((send.state === 'unknown' || send.state === 'sending') && queuedIds.has(id)) ||
          (send.state === 'queued' &&
            queuedIds.has(id) &&
            (send.generation !== generation || revision >= send.revision)))
      );
    });
  });
  effect(() => {
    const settled = handedOff();
    if (!settled.length) return;
    for (const send of settled) confirmDraft(slot, send.draft.input);
    const ids = new Set(settled.map((send) => send.id));
    updateSends((sends) => sends.filter((send) => !ids.has(send.id)));
  });

  const pendingSends = computed(() => {
    const hidden = new Set(handedOff());
    return composerSends().filter((send) => !hidden.has(send));
  });
  const isWithheld = (steering: SteeringObservation) =>
    steering.withheldBy !== undefined && steering.withheldBy === unacknowledgedSteer()?.id;
  const steeringMessages = computed(() => {
    const steering = observedSteering();
    if (!steering.size) return [];
    const delivered = transcriptMessageIds();
    const localIds = new Set(composerSends().map(sentMessageId));
    return [...steering.values()]
      .filter(
        (item) =>
          !isWithheld(item) &&
          !localIds.has(item.entry.messageId) &&
          !delivered.has(item.entry.messageId),
      )
      .map(({ entry }) => entry);
  });
  const forgetSteering = (ids: ReadonlySet<string>) =>
    observedSteering.update((previous) => {
      if (![...ids].some((id) => previous.has(id))) return previous;
      const next = new Map(previous);
      for (const id of ids) next.delete(id);
      return next;
    });
  const retireDelivered = (ids: ReadonlySet<string>) => {
    if (!ids.size) return;
    batch(() => {
      forgetSteering(ids);
      updateSends((sends) =>
        sends.filter((send) => {
          const id = sentMessageId(send);
          if (id === undefined || !ids.has(id)) return true;
          confirmDraft(slot, send.draft.input);
          return false;
        }),
      );
    });
  };
  const interactions = signal<InteractionQueue<AgentInteractionRecord>>({
    rows: [],
    sync: 'loading',
    responding: null,
  });
  const pendingInteractions = computed(() => interactions().rows);
  const models = signal<ModelChoice[]>([]);
  const responding = () =>
    interactions().responding ??
    interactions().rows.find((record) =>
      isInboxItemBusy(inboxRequestKey(rootId, sessionId, record.requestId)),
    ) ??
    null;
  const interactionSync = () => interactions().sync;
  const interactionError = () => {
    const state = interactionSync();
    return typeof state === 'object' ? state.error : null;
  };
  let interactionsAvailable = false;
  let interactionRead = 0;

  const accumulator = new LivePreviewAccumulator();
  const livePreview = signal<LivePreviewSnapshot>(accumulator.publish());

  let disposed = false;
  let lastThrough: number | null = null;
  const knownTip = signal<{ generation: number; through: number }>();
  const advanceTip = (generation: number, through: number) => {
    const tip = untracked(knownTip);
    if (tip?.generation !== generation || through > tip.through) {
      knownTip.set({ generation, through });
    }
  };
  const historyFence = signal<HistoryFence>();
  effect(() => {
    if (active()) return;
    pageEpoch.update((epoch) => epoch + 1);
    if (untracked(loadingEarlier)) earlierState.set(null);
  });
  let stopSubscription: ReturnType<typeof watchConversation> | undefined;
  let activeGeneration = -1;

  const stopWatch = () => {
    stopSubscription?.();
    stopSubscription = undefined;
  };

  const archived = () => lastObservation()?.session.archived ?? initialSession.archived;
  const loadInteractions = async (head?: AgentOutput<'pendingInteractions'>) => {
    const generation = activeGeneration;
    if (!interactionsAvailable || !isCurrent(generation)) return;
    const read = ++interactionRead;
    if (archived()) {
      interactions.set({ rows: [], sync: 'ready', responding: null });
      return;
    }
    const current = () => read === interactionRead && isCurrent(generation);
    try {
      const { entries } =
        head ??
        (await hostQuery<AgentOutput<'pendingInteractions'>>(
          'agent',
          'pendingInteractions',
          { sessionId },
          rootId,
          generation,
        ));
      if (!current()) return;
      const ids = new Set(entries.map(({ requestId }) => requestId));
      interactions.update((queue) => ({
        ...queue,
        rows: queue.rows.filter((row) => ids.has(row.requestId)),
      }));
      const records: AgentInteractionRecord[] = [];
      for (const { requestId } of entries) {
        const rec = await hostQuery<AgentInteractionRecord | null>(
          'agent',
          'interaction',
          { sessionId, requestId },
          rootId,
          generation,
        );
        if (!current()) return;
        if (rec && (rec.requestId !== requestId || rec.execution.sessionId !== sessionId))
          throw new Error(tr('Request is unavailable'));
        if (rec && rec.outcome === null) records.push(rec);
      }
      interactions.update((queue) => ({ ...queue, rows: records, sync: 'ready' }));
    } catch (cause) {
      if (current())
        interactions.update((queue) => ({
          ...queue,
          sync: { error: cause instanceof Error ? cause.message : String(cause) },
        }));
    }
  };

  const queryHistory = (
    position: HistoryPosition,
    through: number | null,
    view: HistoryView = 'chat',
  ) =>
    hostQuery<AgentHistoryPage>(
      'agent',
      'history',
      { sessionId, through, position, includeThinking: true, view },
      rootId,
    );
  const agentPage = (page: AgentHistoryPage): AgentPage => {
    if (page.kind !== 'ready') throw new Error('Expected agent history', { cause: page.kind });
    return page;
  };
  const readBefore = async (
    head: AgentHistoryChunk | undefined,
    before: NonNullable<AgentPage['before']>,
    through: number | null,
    current: () => boolean,
    enough: (chunks: AgentHistoryChunk[]) => boolean,
  ) => {
    const pages = earlierPages(head, before, enough);
    let step = pages.next();
    while (!step.done) {
      const page = agentPage(await queryHistory({ kind: 'before', cursor: step.value }, through));
      if (!current()) return;
      step = pages.next(page);
    }
    return step.value;
  };

  const readHistoryDetail = async (
    anchor: AgentHistoryChunk,
    view: 'steps' | 'turn',
    fence: HistoryFence,
    wanted: () => boolean,
  ) => {
    const epoch = pageEpoch();
    const current = () =>
      !disposed &&
      active() &&
      pageEpoch() === epoch &&
      activeHostInfo(rootId)?.generation === fence.generation &&
      wanted();
    let position: HistoryPosition = { kind: 'row', position: anchor.position, field: anchor.field };
    const rows: AgentHistoryChunk[] = [];
    try {
      while (current()) {
        const page = agentPage(await queryHistory(position, fence.through, view));
        if (!current()) return;
        rows.push(...page.chunks);
        if (page.after == null) return rows;
        assertHistoryAdvance(
          position.kind === 'after' ? position.cursor : null,
          page.after,
          page.chunks.length,
        );
        position = { kind: 'after', cursor: page.after };
      }
    } catch (cause) {
      if (current()) throw cause;
    }
  };

  const readRoomPage = async (position: BoundaryPosition, through: number | null) => {
    const result = await queryHistory(position, through);
    if (
      result.kind !== 'room' ||
      (position.kind === 'around_message' &&
        !result.page.items.some((item) => item.id === position.messageId))
    )
      throw new Error(tr('Could not load conversation history.'));
    return result.page;
  };
  const around = (messageId: string) => readRoomPage({ kind: 'around_message', messageId }, null);

  const jumping = signal(false);
  let jumpId = 0;
  const cancelRoomJump = () => {
    jumpId++;
    jumping.set(false);
  };
  const setRoomWindow = (window: ReturnType<typeof roomWindow>) => {
    earlierState.set(null);
    roomWindow.set(window);
  };
  const leaveRoomWindow = () => {
    cancelRoomJump();
    setRoomWindow(null);
  };
  const openRoomWindow = async (anchor: string) => {
    if (jumping()) return false;
    const generation = activeHostInfo(rootId)?.generation;
    if (generation == null) {
      showToast(tr('Computer is offline'));
      return false;
    }
    const request = ++jumpId;
    jumping.set(true);
    const current = () => active() && request === jumpId && isCurrent(generation);
    try {
      const page = await around(anchor);
      if (!current()) return false;
      setRoomWindow({ anchor, page });
      return true;
    } catch (cause) {
      if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
      return false;
    } finally {
      if (request === jumpId) jumping.set(false);
    }
  };

  const refreshRoom = async (generation: number) => {
    const window = roomWindow();
    try {
      const state = await readRoom(rootId, sessionId);
      if (!isCurrent(generation)) return;
      roomState.set(state);
      roomError.set(null);
      if (window && roomWindow() === window) {
        const page = window.position
          ? await readRoomPage(window.position, null)
          : await around(window.anchor);
        if (isCurrent(generation) && roomWindow() === window)
          roomWindow.set({ ...window, page: refreshRoomWindow(window.page, page) });
      }
    } catch (cause) {
      if (!isCurrent(generation)) return;
      console.warn('Could not refresh room', cause);
      roomError.set(tr('Could not update the conversation.'));
    }
  };

  const applyStoppedRoomMessage = (stopped: AgentRoomMessage) => {
    if (!roomWindow()) {
      roomMessages.update(
        (messages) =>
          messages?.map((message) => (message.id === stopped.id ? stopped : message)) ?? null,
      );
    } else {
      const window = roomWindow();
      if (window?.page.items.some((item) => item.id === stopped.id))
        roomWindow.set({
          ...window,
          page: {
            ...window.page,
            items: window.page.items.map((item) => (item.id === stopped.id ? stopped : item)),
          },
        });
    }
  };

  const refreshOffTailStoppingMessages = async (generation: number, tailFirstSequence: number) => {
    const offTailIds = (roomMessages() ?? [])
      .filter(
        (item) =>
          item.sequence < tailFirstSequence &&
          roomStoppingDeliveries(item.deliveryStates).length > 0,
      )
      .map((item) => item.id);
    if (!offTailIds.length) return;
    const fetched = await Promise.all(
      offTailIds.map(async (id) => {
        try {
          const page = await around(id);
          return page.items.find((item) => item.id === id) ?? null;
        } catch {
          return null;
        }
      }),
    );
    if (!isCurrent(generation)) return;
    const updates = new Map(
      fetched
        .filter((item): item is AgentRoomMessage => item !== null)
        .map((item) => [item.id, item]),
    );
    if (!updates.size) return;
    roomMessages.update(
      (messages) => messages?.map((message) => updates.get(message.id) ?? message) ?? null,
    );
  };

  const changeRoom = async (action: RoomAction) => {
    const generation = activeHostInfo(rootId)?.generation;
    if (generation === undefined || roomBusy() || disposed) return false;
    roomError.set(null);
    roomBusy.set(true);
    try {
      const result = await manageRoom(rootId, generation, sessionId, action);
      if (!isCurrent(generation)) return false;
      if (result.kind === 'message_stopped') applyStoppedRoomMessage(result.message);
      await loadHistory();
      if (result.kind === 'reaction_updated' && isCurrent(generation) && !roomWindow()) {
        const target = roomMessages()?.find((message) => message.id === result.messageId);
        const present = target?.reactions?.some(
          (r) => r.emoji === result.emoji && r.actors.some((a) => a.kind === 'human'),
        );
        if (target && !!present !== result.present) {
          const page = await around(result.messageId);
          if (isCurrent(generation))
            roomMessages.update(
              (messages) =>
                messages?.map((message) =>
                  message === target ? page.items.find((item) => item.id === target.id)! : message,
                ) ?? null,
            );
        }
      }
      return result;
    } catch (cause) {
      if (isCurrent(generation)) {
        console.warn('Could not update room', cause);
        roomError.set(tr('Could not update the conversation.'));
      }
      return false;
    } finally {
      roomBusy.set(false);
    }
  };

  let pagedHistory = false;
  const refreshTail = async () => {
    const generation = activeHostInfo(rootId)?.generation;
    const current = () => !disposed && activeHostInfo(rootId)?.generation === generation;
    // Only a read dispatched after delivery was confirmed can use a
    // truncated window as evidence that the message is now outside it.
    const confirmedPosts = new Set<string>();
    const confirmedSteers = new Map<string, number>();
    if (isRoom()) {
      for (const send of composerSends())
        if (send.state === 'started') confirmedPosts.add(send.messageId);
    } else {
      for (const [id, check] of deliveryChecks)
        if (check.kind === 'delivered' && check.generation === generation)
          confirmedSteers.set(id, check.historyThrough);
    }
    try {
      const page = await queryHistory({ kind: 'tail' }, null);
      if (!current()) return;
      const preserveHistory = pagedHistory || loadingEarlier();
      if (page.kind === 'room') {
        batch(() => {
          isRoom.set(true);
          const { items: tail, before, through, participants } = page.page;
          const pageMembers = historyRoomParticipants(tail, participants ?? []);
          roomTailLength = tail.length;
          const existing = roomMessages() ?? [];
          // Room sequences need not be consecutive. A shared message proves overlap.
          const overlaps = tail.length > 0 && existing.some((item) => item.id === tail[0].id);
          if (preserveHistory && overlaps) {
            roomParticipants.update((existing) => mergeRoomParticipants(existing, pageMembers));
            roomMessages.set([
              ...existing.filter((item) => item.sequence < tail[0].sequence),
              ...tail,
            ]);
          } else {
            if (loadingEarlier()) earlierState.set(null);
            pagedHistory = false;
            roomParticipants.set(pageMembers);
            roomMessages.set(tail);
            earlierHistory.set(before == null ? null : { kind: 'room', cursor: before });
          }
          if (generation !== undefined) historyFence.set({ generation, through });
          lastThrough = Math.max(lastThrough ?? 0, through);
          if (before != null) retireDelivered(confirmedPosts);
        });
        if (generation !== undefined && page.page.items.length > 0 && !roomWindow())
          await refreshOffTailStoppingMessages(generation, page.page.items[0].sequence);
      } else {
        const existing = chunks() ?? [];
        let { chunks: tail, before, through } = page;
        let preserve = preserveHistory && overlappingTail(existing, tail);
        let rebased = false;
        let rebaseFailure: { cause: unknown } | undefined;
        if (preserve && boundaryProjectionChanged(existing, tail)) {
          // A tail starting inside a newly folded Run cannot tell us which
          // earlier rows survived projection. Re-read that boundary at its
          // new fence; only splice untouched history beyond the Run.
          const boundaryRun = projectionKey(tail[0]);
          const epoch = pageEpoch();
          const reading = () => current() && active() && epoch === pageEpoch();
          preserve = false;
          if (generation !== undefined && before != null && reading()) {
            const flight = { kind: 'loading', generation } as const;
            earlierState.set(flight);
            try {
              const rebuilt = await readBefore(tail[0], before, through, reading, (rows) =>
                rows.some((row) => projectionKey(row) !== boundaryRun),
              );
              if (!current()) return;
              if (rebuilt) {
                rebased = rebuilt.chunks.length > 0;
                tail = joinHistory(rebuilt.chunks, tail);
                before = rebuilt.before;
                preserve =
                  projectionKey(tail[0]) !== boundaryRun && overlappingTail(existing, tail);
              }
            } catch (cause) {
              if (reading()) rebaseFailure = { cause };
            } finally {
              if (!disposed && earlierState() === flight) earlierState.set(null);
            }
          }
        }
        if (!current()) return;
        batch(() => {
          isRoom.set(false);
          const merged = preserve ? joinHistory(existing, tail) : undefined;
          const sameHead =
            existing[0] &&
            tail[0] &&
            sameHistoryField(existing[0], tail[0]) &&
            existing[0].offset === tail[0].offset;
          if (merged && (merged[0] !== tail[0] || sameHead)) {
            pagedHistory ||= rebased;
            chunks.set(merged);
          } else {
            if (loadingEarlier()) earlierState.set(null);
            pagedHistory = rebased;
            chunks.set(tail);
            earlierHistory.set(before == null ? null : { kind: 'agent', cursor: before, through });
          }
          if (generation !== undefined) {
            historyFence.set({ generation, through });
            if (rebaseFailure) {
              earlierState.set({ kind: 'failed', generation });
              const { cause } = rebaseFailure;
              showToast(cause instanceof Error ? cause.message : String(cause));
            }
          }
          livePreview.set(accumulator.history(page.chunks, through));
          if (through !== null) lastThrough = Math.max(lastThrough ?? 0, through);
          const head = chunks()?.[0]?.position;
          if (before != null && head?.kind === 'live') {
            const pagedOut = new Set<string>();
            for (const [id, fence] of confirmedSteers) if (head.sequence > fence) pagedOut.add(id);
            retireDelivered(pagedOut);
          }
        });
      }
    } catch (cause) {
      if (!current()) return;
      console.warn('Could not load conversation history', cause);
      error.set(tr('Could not load conversation history.'));
    }
  };

  let historyDirty = false;
  let historyFlight: Promise<void> | undefined;
  const loadHistory = () => {
    if (disposed) return Promise.resolve();
    historyDirty = true;
    historyFlight ??= (async () => {
      try {
        while (historyDirty && !disposed) {
          historyDirty = false;
          const generation = activeHostInfo(rootId)?.generation;
          await Promise.all([
            refreshTail(),
            isRoom() && generation != null && refreshRoom(generation),
          ]);
        }
      } finally {
        historyFlight = undefined;
      }
    })();
    return historyFlight;
  };

  let modelRead = 0;
  const loadModels = async () => {
    const connection = activeHostInfo(rootId);
    if (!connection || isRoom()) return;
    const read = ++modelRead;
    const current = () => read === modelRead && isCurrent(connection.generation);
    const metadata = connection.endpoints.includes('settings')
      ? loadModelCatalog(settingsRpc(rootId))
      : null;
    try {
      const choices = await listHostModels(rootId, current);
      if (!current()) return;
      models.set(choices);
      void metadata?.then((catalog) => {
        if (catalog && current() && models() === choices) {
          models.set(labelModelChoices(choices, modelConnectionLabels(catalog)));
        }
      });
    } catch (cause) {
      if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
    }
  };

  let observeFlight:
    | { generation: number; dirty: boolean; promise: Promise<AgentObservation | null> }
    | undefined;
  const loadObserve = (fresh = true) => {
    const generation = activeHostInfo(rootId)?.generation;
    if (generation === undefined || disposed) return Promise.resolve(null);
    if (observeFlight?.generation === generation) {
      if (fresh) observeFlight.dirty = true;
      return observeFlight.promise;
    }
    const flight = {
      generation,
      dirty: true,
      promise: Promise.resolve<AgentObservation | null>(null),
    };
    flight.promise = (async () => {
      try {
        while (flight.dirty && isCurrent(generation)) {
          flight.dirty = false;
          let obs: AgentObservation;
          try {
            obs = await hostQuery<AgentObservation>('agent', 'observe', { sessionId }, rootId);
            if (obs.session.id !== sessionId)
              throw new Error('Host observed a different conversation');
          } catch (cause) {
            if (!isCurrent(generation)) return null;
            console.warn('Could not observe conversation', cause);
            error.set(tr('Could not update the conversation.'));
            // Only an already queued read can follow this failure.
            if (flight.dirty) continue;
            return null;
          }
          if (!isCurrent(generation)) return null;
          const current = observation();
          if (
            current &&
            (obs.session.revision < current.session.revision || obs.through < current.through)
          ) {
            // A committed backend may have advanced the summary while this read
            // was in flight. Watch events queued behind it still need a read.
            if (flight.dirty) continue;
            return null;
          }
          const archiveChanged = archived() !== obs.session.archived;
          batch(() => {
            observed.set({ generation, value: obs });
            livePreview.set(accumulator.observe(obs));
            const request = pendingContinuation();
            const observedRunId = obs.run?.runId ?? obs.latestRunId;
            if (
              request?.ownsComposer &&
              observedRunId != null &&
              observedRunId !== request.source.runId
            ) {
              continuationRequest.set({ ...request, ownsComposer: false });
            }
            if (obs.session.kind === 'room') isRoom.set(true);
            if (typeof obs.through === 'number') {
              lastThrough = Math.max(lastThrough ?? 0, obs.through);
              advanceTip(generation, obs.through);
            }
          });
          if (archiveChanged) void loadInteractions();
        }
        return isCurrent(generation) ? observation() : null;
      } finally {
        if (observeFlight === flight) observeFlight = undefined;
      }
    })();
    observeFlight = flight;
    return flight.promise;
  };

  const beginRoomVisit = async (generation: number, placement: RoomPlacement) => {
    const snapshot = await loadObserve(false);
    if (!snapshot || !isCurrent(generation)) return;
    await historyFlight;
    const fence = historyFence();
    if (!isCurrent(generation) || fence?.generation !== generation || fence.through == null) return;
    const { session } = snapshot;
    // Only inspect the current page, even if the user paged back during observation.
    const window = roomWindow();
    const messages = roomMessages();
    if (!messages) return;
    const rows = window?.page.items ?? messages.slice(messages.length - roomTailLength);
    const startLoaded = window
      ? window.page.before == null
      : earlierHistory() === null && messages.length === roomTailLength;
    return locateRoomVisit(session, rows, startLoaded, fence.through, placement, readRoomPage);
  };

  const syncIdleTail = (snapshot: AgentObservation) => {
    const fence = historyFence();
    if (
      snapshot === observation() &&
      !snapshot.run &&
      !isRoom() &&
      fence?.generation === activeHostInfo(rootId)?.generation &&
      fence?.through != null &&
      fence.through < snapshot.through
    ) {
      void loadHistory();
    }
  };

  const refreshDetails = async () => {
    const snapshot = await loadObserve(false);
    if (snapshot && !disposed) syncIdleTail(snapshot);
  };

  const startWatch = (gen: number) => {
    stopWatch();
    const fence = historyFence();
    const historyThrough = fence?.generation === gen ? (fence.through ?? 0) : 0;
    const input = {
      sessionId,
      after: isRoom() ? historyThrough : accumulator.replayAfter(historyThrough, observation()),
    };
    let deliveredPending: AgentOutput<'pendingInteractions'> | undefined;
    stopSubscription = watchConversation(
      rootId,
      gen,
      input,
      fence?.generation === gen && fence.through != null
        ? Math.max(fence.through, observation()?.through ?? 0)
        : undefined,
      observation()?.run?.runId,
      (page) => {
        if (page.kind === 'interactions') {
          if (!isCurrent(gen)) return;
          const { revision, entries } = page.pending;
          // A terminal run can leave the pending set without advancing the interaction head.
          const matches = (rows: { requestId: string }[]) =>
            rows.length === entries.length &&
            entries.every(({ requestId }, i) => rows[i].requestId === requestId);
          const replay =
            deliveredPending?.revision === revision && matches(deliveredPending.entries);
          deliveredPending = page.pending;
          if (!replay) refreshHostInbox(rootId);
          if (!replay || !matches(pendingInteractions()) || interactionSync() !== 'ready')
            void loadInteractions(page.pending);
          return;
        }
        applyWatchItem(page, gen, historyThrough);
      },
      observation()?.session,
      observation()?.through,
    );
  };

  const isCurrent = (generation: number) =>
    !disposed && activeHostInfo(rootId)?.generation === generation;

  onWatchAvailability((available) => {
    stopSubscription?.setAvailable(available);
    if (interactionsAvailable === available) return;
    interactionsAvailable = available;
    if (!available) {
      interactionRead++;
      interactions.update((queue) => ({ ...queue, sync: 'loading' }));
    } else if (activeGeneration !== -1) void loadInteractions();
  }, active);

  const applyQueue = (value: AgentQueue, generation: number) => {
    if (isRoom() || !isCurrent(generation) || !(value.revision >= (queue()?.revision ?? -1)))
      return;
    batch(() => {
      queueSnapshot.set({ generation, value });
      // A watched steer is authoritative even if Confirm's reply never arrives.
      // Retain its local draft until delivery or cancellation is known.
      const steering = queuedSteers();
      if (steering.size)
        updateSends((sends) =>
          sends.map((send) => {
            if (
              (send.state !== 'unknown' && send.state !== 'sending') ||
              !send.messageId ||
              !steering.has(send.messageId)
            )
              return send;
            confirmDraft(slot, send.draft.input);
            const { id, historyThrough, draft, delivery, messageId } = send;
            return {
              id,
              historyThrough,
              draft,
              delivery,
              messageId,
              generation,
              state: 'queued',
              startsRun: false,
              revision: value.revision,
            };
          }),
        );
      observedSteering.update((previous) => {
        const delivered = previous.size ? transcriptMessageIds() : null;
        const next = new Map(previous);
        if (delivered) for (const id of next.keys()) if (delivered.has(id)) next.delete(id);
        for (const entry of value.entries) {
          if (entry.kind === 'steering' && entry.origin == null) {
            if (!transcriptMessageIds().has(entry.messageId)) {
              // Keep the existing remote pills; only new contenders wait for
              // a local receipt to tell us which one belongs to our send.
              const existing = next.get(entry.messageId);
              next.set(entry.messageId, {
                entry,
                historyThrough: existing?.historyThrough ?? historyFence()?.through ?? 0,
                withheldBy: existing ? existing.withheldBy : unacknowledgedSteer()?.id,
              });
            }
          } else if (entry.kind !== 'in_flight') {
            next.delete(entry.messageId);
          }
        }
        return next;
      });
    });
  };

  const queryQueue = () => hostQuery<AgentQueue>('agent', 'queue', { sessionId }, rootId);
  const loadQueue = async (generation: number) => applyQueue(await queryQueue(), generation);
  const refreshQueue = async (generation = activeHostInfo(rootId)?.generation) => {
    if (isRoom() || generation === undefined || !isCurrent(generation)) return;
    try {
      await loadQueue(generation);
    } catch (cause) {
      console.warn('Could not read the message queue', cause);
      if (isCurrent(generation)) showToast(tr('Could not load the message queue.'));
    }
  };

  const queueMessage = (messageId: string, expectedRevision: number) =>
    hostQuery<AgentQueueMessageResult>(
      'agent',
      'queueMessage',
      { sessionId, messageId, expectedRevision },
      rootId,
    );

  const cancelDelivery = (messageId: string) => {
    const send = composerSends().find((item) => sentMessageId(item) === messageId);
    if (!send) {
      forgetSteering(new Set([messageId]));
      return;
    }
    if (send.state === 'sending' || send.state === 'failed') return;
    const { id, generation, historyThrough, draft, delivery } = send;
    const problem: ComposerSend = {
      id,
      generation,
      historyThrough,
      draft,
      delivery,
      messageId,
      state: 'failed',
      detail: stoppedSend(),
    };
    batch(() => {
      forgetSteering(new Set([messageId]));
      updateSends((sends) => sends.map((item) => (item === send ? problem : item)));
    });
  };

  const checkFinished = signal(0);
  effect(() => {
    const snapshot = queueSnapshot();
    if (!snapshot || !isCurrent(snapshot.generation) || isRoom()) return;
    const { generation, value } = snapshot;
    const local = pendingSends();
    const steering = observedSteering();
    checkFinished();
    if (!local.length && !steering.size && !deliveryChecks.size) return;

    const delivered = transcriptMessageIds();
    const present = new Set(value.entries.map((entry) => entry.messageId));
    const missing = new Set<string>();
    const landedSteering = new Set<string>();
    for (const [id, entry] of steering) {
      if (delivered.has(id)) landedSteering.add(id);
      else if (!present.has(id) && !isWithheld(entry)) missing.add(id);
    }
    if (landedSteering.size) forgetSteering(landedSteering);
    for (const send of local) {
      const id = sentMessageId(send);
      if (
        id === undefined ||
        send.state === 'sending' ||
        send.state === 'failed' ||
        present.has(id)
      )
        continue;
      if (
        send.state === 'queued' &&
        send.generation === generation &&
        value.revision < send.revision
      )
        continue;
      missing.add(id);
    }
    for (const [id, check] of deliveryChecks) {
      if (!missing.has(id) && check.kind !== 'pending') deliveryChecks.delete(id);
    }
    for (const id of missing) {
      const previous = deliveryChecks.get(id);
      if (
        previous?.generation === generation &&
        (previous.kind === 'pending' ||
          previous.kind === 'delivered' ||
          (previous.kind === 'checked' && previous.revision === value.revision) ||
          (previous.kind === 'interrupted' && previous.snapshot === snapshot))
      )
        continue;

      const check: DeliveryCheck = { generation, kind: 'pending', revision: value.revision };
      deliveryChecks.set(id, check);
      const interruptCheck = () => {
        if (!isCurrent(generation)) return;
        // A new snapshot can retry even at this revision; don't spin on this one.
        if (queueSnapshot() !== snapshot) {
          deliveryChecks.delete(id);
          return;
        }
        deliveryChecks.set(id, { generation, kind: 'interrupted', snapshot });
      };
      void (async () => {
        try {
          const result = await queueMessage(id, check.revision);
          if (!isCurrent(generation)) return;
          if (result.kind === 'revision_conflict') {
            if ((queue()?.revision ?? -1) < result.actual) {
              const refreshed = await queryQueue();
              // A refresh that did not reach the reported revision must not
              // publish another copy of the very snapshot that conflicted.
              if (refreshed.revision >= result.actual) applyQueue(refreshed, generation);
            }
            interruptCheck();
            return;
          }
          if (result.kind !== 'missing') return;
          if (result.reason === 'delivered') {
            const send = composerSends().find((item) => sentMessageId(item) === id);
            deliveryChecks.set(id, {
              generation,
              kind: 'delivered',
              historyThrough: send?.historyThrough ?? steering.get(id)?.historyThrough ?? 0,
            });
            if (send) confirmDraft(slot, send.draft.input);
            if (send?.state === 'unknown') {
              const { id: sendId, generation, historyThrough, draft, delivery } = send;
              updateSends((sends) =>
                sends.map((item) =>
                  item === send
                    ? {
                        id: sendId,
                        generation,
                        historyThrough,
                        draft,
                        delivery,
                        state: 'started',
                        messageId: id,
                      }
                    : item,
                ),
              );
            }
            void loadHistory();
          } else if (result.reason === 'cancelled') {
            cancelDelivery(id);
          }
        } catch (cause) {
          if (!isCurrent(generation)) return;
          console.warn('Could not verify message delivery', cause);
          interruptCheck();
        } finally {
          if (deliveryChecks.get(id) === check)
            deliveryChecks.set(id, { generation, kind: 'checked', revision: value.revision });
          if (isCurrent(generation)) checkFinished.update((n) => n + 1);
        }
      })();
    }
  });

  // A Baka is also an agent. The host-wide outbox may still be cold and only
  // names the current Baka; a session-scoped head also identifies former Bakas.
  const nonBakaGeneration = signal<number>();
  const bakaGeneration = signal<number>();
  const nonBakaSession = () => {
    const snapshot = observed();
    if (snapshot && snapshot.generation === nonBakaGeneration() && isCurrent(snapshot.generation))
      return snapshot.value.session;
  };
  const isBaka = () => {
    const generation = bakaGeneration();
    return generation !== undefined && isCurrent(generation);
  };
  const checkBakaIdentity = async () => {
    const generation = activeHostInfo(rootId)?.generation;
    if (
      generation === undefined ||
      !enabled ||
      initialSession.kind !== 'agent' ||
      initialSession.branch?.side
    )
      return;
    try {
      const head = await hostQuery<AgentOutput<'bakaOutbox'>>(
        'agent',
        'bakaOutbox',
        { sessionId, limit: 0 },
        rootId,
        generation,
      );
      if (!isCurrent(generation)) return;
      if (head.isBaka === true) rememberHostBakaSession(rootId, sessionId);
      if (isActiveBakaOutboxHead(head, sessionId)) bakaGeneration.set(generation);
      else if (bakaGeneration() === generation) bakaGeneration.set(undefined);
      if (head.isBaka === false) nonBakaGeneration.set(generation);
    } catch (cause) {
      if (isCurrent(generation)) console.warn('Could not check Baka identity', cause);
    }
  };

  const refreshAll = async () => {
    error.set(null);
    loading.set(true);
    const stop = stoppingTarget();
    try {
      const transcript = Promise.all([loadObserve(), loadHistory()]);
      void checkBakaIdentity();
      void refreshQueue();
      void loadInteractions();
      void loadModels();
      const [snapshot] = await transcript;
      if (snapshot && stop?.phase === 'unknown' && stopRequest() === stop) stopRequest.set(null);
      return snapshot;
    } finally {
      if (!disposed) loading.set(false);
    }
  };

  const loadEarlier = async (
    retry = false,
    options?: {
      seek?: { reached: (row: AgentHistoryChunk) => boolean; current: () => boolean };
      signal?: AbortSignal;
    },
  ) => {
    const { seek, signal } = options ?? {};
    const window = roomWindow();
    const edge = visibleEarlier();
    const generation = activeHostInfo(rootId)?.generation;
    if (
      !active() ||
      signal?.aborted ||
      !edge ||
      generation == null ||
      loading() ||
      loadingEarlier() ||
      retry !== earlierFailed()
    )
      return;
    const flight = { kind: 'loading', generation } as const;
    earlierState.set(flight);
    const release = () => {
      if (!disposed && earlierState() === flight) earlierState.set(null);
    };
    signal?.addEventListener('abort', release);
    const epoch = pageEpoch();
    const current = () =>
      !disposed &&
      active() &&
      pageEpoch() === epoch &&
      earlierState() === flight &&
      (!seek || seek.current()) &&
      visibleEarlier() === edge &&
      generation === activeHostInfo(rootId)?.generation;
    try {
      if (edge.kind === 'room') {
        const page = await queryHistory(
          { kind: 'before_message', messageId: edge.cursor },
          window ? window.page.through : lastThrough,
        );
        if (!current()) return;
        if (page.kind !== 'room') throw new Error('Expected Room history', { cause: page.kind });
        const { items, before } = page.page;
        assertHistoryAdvance(edge.cursor, before, items.length);
        const participants = historyRoomParticipants(items, page.page.participants ?? []);
        const prepend = (existing: AgentRoomMessage[] | null) => {
          if (!existing?.length) return items;
          const first = existing[0];
          return [...items.filter((item) => item.sequence < first.sequence), ...existing];
        };
        if (window) {
          roomWindow.set({
            ...window,
            page: {
              ...window.page,
              before,
              items: prepend(window.page.items),
              participants: mergeRoomParticipants(participants, window.page.participants ?? []),
            },
          });
          return true;
        }
        pagedHistory = true;
        batch(() => {
          roomParticipants.update((existing) => mergeRoomParticipants(existing, participants));
          roomMessages.update(prepend);
          earlierHistory.set(before == null ? null : { kind: 'room', cursor: before });
        });
      } else {
        const head = chunks()?.[0];
        const result = await readBefore(
          head,
          edge.cursor,
          edge.through,
          current,
          seek ? (page) => page.some(seek.reached) : earlierTurnBoundary(head),
        );
        if (!result || !current()) return;
        pagedHistory = true;
        batch(() => {
          chunks.update((existing) => joinHistory(result.chunks, existing ?? []));
          earlierHistory.set(result.before == null ? null : { ...edge, cursor: result.before });
        });
      }
      return true;
    } catch (cause) {
      if (current()) {
        earlierState.set({ kind: 'failed', generation });
        showToast(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      signal?.removeEventListener('abort', release);
      release();
    }
  };

  const draft = () => draftMap()[slot] ?? emptyDraft;
  const sending = () => draft().sending;
  const hasDraftReferences = () => !isRoom() && !!(draft().quotes.length || draft().links.length);
  const hasDraftEdits = () =>
    draft().input.text.length > 0 ||
    draftAttachments(key).length > 0 ||
    !!draft().reply ||
    hasDraftReferences();
  const hasDraftContent = () =>
    !!trimHostWhitespace(draft().input.text) ||
    draftAttachments(key).length > 0 ||
    hasDraftReferences();

  const canDeliver = () =>
    hasDraftContent() &&
    !sending() &&
    hasAgentEndpoint(activeHostInfo(rootId)) &&
    draftAttachments(key).every((attachment) => attachment.kind === 'ready');

  const submit = async (snapshot: DraftContent, delivery: SendDelivery, retryId?: number) => {
    if (runControlBusy() || slot !== draftKey(rootId, sessionId)) return false;
    const room = isRoom();
    const content = room ? { ...snapshot, quotes: [], links: [] } : snapshot;
    if (sending() || !hasContent(content)) return false;
    error.set(null);
    const connection = activeHostInfo(rootId);
    const foreground = () =>
      !disposed && active() && activeHostInfo(rootId)?.generation === connection?.generation;
    const notifyFailure = (message: string, tone: 'error' | 'warning' = 'error') => {
      if (!foreground()) return;
      hapticNotification(tone);
      if (lifecycle() === 'active') announce(message);
    };
    const failPreflight = (message: string) => {
      notifyFailure(message);
      if (!disposed && retryId === undefined) error.set(message);
      showToast(message);
      return false;
    };

    if (!connection) return failPreflight(tr('Computer is offline'));
    if (!hasAgentEndpoint(connection)) return failPreflight(tr('Unavailable'));
    const { generation } = connection;
    changeDraft(slot, (draft) => ({ ...draft, sending: true }));
    try {
      const original = retryId === undefined ? undefined : failedSend(retryId);
      const pending = original?.state === 'unknown' ? original : undefined;
      const pendingTarget = pending?.attempt.target;
      if (!room && !pendingTarget && (retryId !== undefined || !observation())) {
        await loadObserve(retryId !== undefined);
        if (!isCurrent(generation)) return failPreflight(tr('Computer is offline'));
        if (error() || !observation()) return failPreflight(error() ?? tr('Select model'));
      }
      const run = observation()?.run;
      const expectedRunId = pendingTarget ? pendingTarget.expectedRunId : (run?.runId ?? null);
      const startsRun = pending?.attempt.startsRun ?? run == null;
      const send = {
        id: retryId ?? ++nextSendId,
        generation,
        draft: content,
        delivery,
        historyThrough:
          pending?.historyThrough ?? historyFence()?.through ?? observation()?.through ?? 0,
      };
      const keep = (attempt: ComposerSend) => {
        if (retryId !== undefined && failedSend(retryId) !== original) return false;
        batch(() => {
          if (retryId === undefined) {
            updateSends((sends) => [...sends, attempt]);
            consumeDraft(rootId, sessionId, content, slot);
          } else
            updateSends((sends) => sends.map((item) => (item.id === send.id ? attempt : item)));
        });
        return true;
      };
      const runChanged = () => !pendingTarget && !room && run?.runId !== observation()?.run?.runId;
      const rejectChangedRun = () => {
        const detail = observation()?.run
          ? tr('The active turn changed. Your message is kept.')
          : stoppedSend();
        if (keep({ ...send, state: 'failed', detail })) {
          const ref = tracked.get(slot);
          if (ref && durableInputs.get(slot) === content.input)
            saveText(ref, content.input.text, true, draftOperations.get(content.input));
          notifyFailure(detail);
        }
        return false;
      };

      let backend: AgentBackendPreference | null = pendingTarget?.backend ?? null;
      if (!pendingTarget && !room && !(delivery === 'steer' && run?.backend === 'model')) {
        const pending = selectingModel();
        const selected = !pending || (await pending.done);
        if (!isCurrent(generation)) return failPreflight(tr('Computer is offline'));
        if (runChanged()) return rejectChangedRun();
        if (!selected) return false;
        try {
          backend = await sendBackend(rootId, connection, selectedBackend());
        } catch (cause) {
          if (isCurrent(generation) && runChanged()) return rejectChangedRun();
          throw cause;
        }
      }
      if (!isCurrent(generation)) return failPreflight(tr('Computer is offline'));
      if (runChanged()) return rejectChangedRun();
      let address = pending?.attempt.address;
      if (room && !address) {
        const members = content.reply?.sender ? (await readRoom(rootId, sessionId)).members : [];
        if (!isCurrent(generation)) return failPreflight(tr('Computer is offline'));
        address = roomAddress(sessionId, content.input.text, content.reply, members);
      }
      const attempt: SendAttempt = {
        operationId: pending?.attempt.operationId ?? crypto.randomUUID(),
        startsRun,
        target: { backend, expectedRunId },
        ...(room && { address }),
      };
      let preparedMessageId = pending?.messageId;
      if (!keep({ ...send, state: 'sending', attempt, messageId: preparedMessageId })) return false;
      const settle = (next: ComposerSend) => {
        let updated = false;
        updateSends((sends) => {
          const index = sends.findIndex(
            (item) => item.id === send.id && item.state === 'sending' && item.attempt === attempt,
          );
          if (index < 0) return sends;
          updated = true;
          return sends.with(index, next);
        });
        return updated;
      };
      let result: AgentSendResult;
      try {
        await recordSend(slot, content.input, attempt.operationId);
        result = await deliverDraft(
          rootId,
          sessionId,
          generation,
          room,
          content,
          attempt.target,
          delivery,
          attempt.operationId,
          (messageId) => {
            preparedMessageId = messageId;
            settle({ ...send, state: 'sending', attempt, messageId });
          },
          attempt.address,
        );
      } catch (cause) {
        console.warn('Could not confirm send result', cause);
        if (
          cause instanceof MutationRejected ||
          (!pending && cause instanceof MutationNotSubmitted)
        ) {
          const detail = tr('Could not send the message.');
          if (settle({ ...send, state: 'failed', detail })) notifyFailure(detail);
        } else {
          if (
            settle({
              ...send,
              state: 'unknown',
              detail: unconfirmedSend(),
              messageId: preparedMessageId,
              attempt,
            })
          ) {
            notifyFailure(unconfirmedSend(), 'warning');
            if (isCurrent(generation)) {
              void loadHistory();
              void refreshQueue(generation);
            }
          }
        }
        return false;
      }
      const terminal = settledSend(
        send,
        startsRun,
        result,
        () => isBaka() || isHostBakaSession(rootId, sessionId),
      );
      if (terminal.state === 'failed') {
        if (settle(terminal)) notifyFailure(terminal.detail);
        return false;
      }
      // The watch may have settled the optimistic row before the send receipt.
      confirmDraft(slot, content.input);
      settle(terminal);
      if (foreground()) hapticImpact();
      if (isCurrent(generation)) {
        void loadObserve();
        void loadHistory();
        if (result.kind === 'queued') void refreshQueue(generation);
        void refreshHostSessions(rootId, hostById(rootId)?.hostName ?? rootId);
      }
      return true;
    } catch (cause) {
      console.warn('Could not prepare message', cause);
      return failPreflight(sendPreparationError(cause));
    } finally {
      changeDraft(slot, (draft) => ({ ...draft, sending: false }));
    }
  };

  const sendMessage = async (delivery: SendDelivery = 'steer', target?: RunTarget) => {
    if (!active() || (target && !sameRun(target)) || !canDeliver()) return false;
    const snapshot = captureDraft(rootId, sessionId, slot);
    return snapshot ? submit(snapshot, delivery) : false;
  };
  const canSendTemplate = () =>
    active() &&
    hasAgentEndpoint(activeHostInfo(rootId)) &&
    !isRoom() &&
    !sending() &&
    !runControlBusy();
  const sendTemplate = async (source: TemplateSource, text: string) => {
    if (!canSendTemplate()) return false;
    const delivery = templateDelivery(source, settledObservation());
    if (!delivery) return false;
    return submit({ input: { text }, quotes: [], links: [], attachments: [] }, delivery);
  };
  const failedSend = (id: number) =>
    composerSends().find(
      (send) => send.id === id && (send.state === 'failed' || send.state === 'unknown'),
    );
  const dismissPendingSend = (id: number) => {
    const send = failedSend(id);
    if (!send) return;
    confirmDraft(slot, send.draft.input);
    batch(() => {
      const messageId = sentMessageId(send);
      if (messageId !== undefined) forgetSteering(new Set([messageId]));
      updateSends((sends) => sends.filter((send) => send.id !== id));
    });
  };
  const editPendingSend = (id: number) => {
    const send = failedSend(id);
    if (!send || sending()) return false;
    const current = draft();
    const quotes = mergePendingQuotes(current.quotes, send.draft.quotes);
    if (
      !quotes ||
      (current.reply && send.draft.reply && current.reply.id !== send.draft.reply.id)
    ) {
      showToast(tr('Could not copy the edit.'));
      return false;
    }
    if (quotes.length > quoteLimit) {
      showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
      return false;
    }
    const links = [
      ...current.links,
      ...send.draft.links.filter((link) => !current.links.some((item) => item.id === link.id)),
    ];
    const text =
      current.input.text === send.draft.input.text
        ? current.input.text
        : [current.input.text, send.draft.input.text].filter(Boolean).join('\n\n');
    return batch(() => {
      mergeAttachments(key, send.draft.attachments);
      changeDraft(slot, (draft) => ({
        ...draft,
        input: { text },
        quotes,
        links,
        reply: draft.reply ?? send.draft.reply,
      }));
      dismissPendingSend(id);
      return true;
    });
  };
  const checkingSend = signal<number | null>(null);
  const checkPendingSend = async (id: number) => {
    const send = failedSend(id);
    const generation = activeHostInfo(rootId)?.generation;
    if (send?.state !== 'unknown' || generation === undefined || checkingSend() !== null) return;
    checkingSend.set(id);
    const messageId = sentMessageId(send);
    if (messageId !== undefined && deliveryChecks.get(messageId)?.kind !== 'pending')
      deliveryChecks.delete(messageId);
    try {
      await Promise.all([refreshQueue(generation), loadHistory()]);
    } finally {
      if (!disposed && checkingSend() === id) checkingSend.set(null);
    }
  };

  const retryPendingSend = (id: number) => {
    const send = failedSend(id);
    if (send && canRetryPendingSend(send)) return submit(send.draft, send.delivery, id);
  };

  const runTarget = computed<RunTarget | null>(() => {
    const generation = activeHostInfo(rootId)?.generation;
    const run = observation()?.run;
    return !isRoom() && run && generation !== undefined
      ? { rootId, generation, sessionId, runId: run.runId }
      : null;
  });
  const sameRun = (target: RunTarget) =>
    target.rootId === rootId &&
    target.sessionId === sessionId &&
    isCurrent(target.generation) &&
    runTarget()?.runId === target.runId;
  const stopRequest = signal<{ target: RunTarget; phase: 'pending' | 'unknown' } | null>(null);
  const stoppingTarget = () => {
    const request = stopRequest();
    return request && sameRun(request.target) ? request : null;
  };
  const stopRun = async (target: RunTarget) => {
    if (!active() || !sameRun(target) || runControlBusy()) return;
    const request = { target, phase: 'pending' } as const;
    stopRequest.set(request);
    try {
      const result = await hostMutate<AgentOutput<'stop'>>(
        'agent',
        'stop',
        { sessionId, runId: target.runId },
        { rootId, generation: target.generation },
      );
      if (!isCurrent(target.generation)) return;
      if (result.requested && active() && sameRun(target)) hapticNotification('warning');
      await loadObserve();
      if (!result.requested && stopRequest() === request) stopRequest.set(null);
    } catch (cause) {
      if (stopRequest() !== request || !sameRun(target)) return;
      if (cause instanceof MutationNotSubmitted) {
        stopRequest.set(null);
        if (active()) showToast(tr('Could not stop the reply. Try again.'));
      } else {
        stopRequest.set({ target, phase: 'unknown' });
        if (active()) showToast(tr('Stop not confirmed. Refresh to check the reply.'));
        void loadObserve();
      }
    }
  };

  const completedEventTurn = signal<string | null>(null);
  const predictionDismissed = (turnId: string) => {
    const turn = predictionTurns.get(key);
    return turn?.turnId === turnId && turn.kind === 'dismissed';
  };
  const dismissPrediction = (turnId: string) => {
    predictionTurns.set(key, { turnId, kind: 'dismissed' });
  };
  const generatePrediction = async ({
    expectedTurnId: turnId,
    trigger,
  }: ServiceMethods['agent']['predictNextMessage']['input']) => {
    if (predictionTurns.get(key)?.turnId === turnId) return null;
    const original = { turnId, kind: 'original' } as const;
    predictionTurns.set(key, original);
    const release = () => {
      if (predictionTurns.get(key) === original) predictionTurns.delete(key);
    };
    try {
      const result = await hostMutate<AgentOutput<'predictNextMessage'>>(
        'agent',
        'predictNextMessage',
        { sessionId, expectedTurnId: turnId, trigger },
        { rootId, generation: activeHostInfo(rootId)?.generation },
      );
      release();
      return result;
    } catch (cause) {
      // An unconfirmed original is not a safe reason to sample this turn again.
      if (cause instanceof MutationNotSubmitted) release();
      throw cause;
    }
  };
  const continuationCandidate = () => {
    const generation = activeHostInfo(rootId)?.generation;
    const obs = observation();
    const fence = historyFence();
    const tip = knownTip();
    const requiredObservation = watchObserveTip();
    const backend = selectedBackend();
    const rawQueue = queue();
    if (
      !enabled ||
      !active() ||
      isRoom() ||
      generation === undefined ||
      !obs ||
      obs.session.archived ||
      obs.run ||
      (requiredObservation?.generation === generation &&
        obs.through < requiredObservation.through) ||
      fence?.generation !== generation ||
      fence.through === null ||
      (tip?.generation === generation && fence.through < tip.through) ||
      !rawQueue ||
      rawQueue.entries.some(({ kind }) => kind !== 'held') ||
      selectingModel() ||
      sending() ||
      backend?.kind !== 'model'
    )
      return null;
    const runId =
      obs.latestRunId ??
      chunks()?.findLast((row) => row.position.kind === 'live' && row.runId != null)?.runId;
    if (!runId) return null;
    return {
      generation,
      runId,
      backend,
      key: JSON.stringify([
        generation,
        runId,
        fence.through,
        obs.through,
        obs.session.workspace,
        backendKey(backend),
      ]),
    };
  };
  const continuationKey = computed(() => continuationCandidate()?.key ?? null);
  type ResumeSource = NonNullable<ReturnType<typeof continuationCandidate>> & { highWater: number };
  const verifiedContinuation = signal<ResumeSource | null>(null);
  const continuationRequest = signal<{ source: ResumeSource; ownsComposer: boolean } | null>(null);
  // An ambiguous receipt must not turn into a retry of the same durable source.
  const settledContinuation = signal<Pick<ResumeSource, 'runId' | 'highWater'> | null>(null);
  const pendingContinuation = () => {
    const request = continuationRequest();
    return request && isCurrent(request.source.generation) ? request : null;
  };
  // Receipt deduplication lasts until settlement; composer ownership does not
  // come back after a successor has been observed.
  const continueRequestBusy = () => pendingContinuation()?.ownsComposer === true;
  const runControlBusy = () => !!stoppingTarget() || continueRequestBusy();
  const availableContinuation = () => {
    const source = verifiedContinuation();
    const settled = settledContinuation();
    return source &&
      source.key === continuationKey() &&
      !(settled?.runId === source.runId && settled.highWater === source.highWater)
      ? source
      : null;
  };
  const continuationReady = () => (pendingContinuation() ? null : availableContinuation());
  const readExecution = (runId: ResumeSource['runId']) =>
    hostQuery<AgentOutput<'execution'>>('agent', 'execution', { sessionId, runId }, rootId);
  const matchesSource = (execution: AgentExecution, runId: ResumeSource['runId']) =>
    execution.sessionId === sessionId && execution.runId === runId && isStoppedExecution(execution);
  const modelSupportsContinuation = async (backend: ResumeSource['backend']) => {
    const model = await hostQuery<AgentOutput<'model'>>('agent', 'model', { backend }, rootId);
    return (
      model.kind === 'ready' &&
      (backend.serviceTier == null ||
        model.choice.serviceTiers?.some(({ id }) => id === backend.serviceTier)) &&
      (backend.thinkingLevel == null || model.choice.thinkingLevels.includes(backend.thinkingLevel))
    );
  };
  const continueRun = async (source: ResumeSource, composerEmpty: () => boolean) => {
    const eligible = () =>
      isCurrent(source.generation) &&
      availableContinuation() === source &&
      !hasDraftEdits() &&
      !sending() &&
      composerEmpty();
    if (!eligible() || pendingContinuation() || stoppingTarget()) return;
    continuationRequest.set({ source, ownsComposer: true });
    const current = () => continueRequestBusy() && eligible();
    let submitted = false;
    try {
      const fresh = await loadObserve();
      if (!fresh) return;
      if (!current()) {
        if (isCurrent(source.generation)) syncIdleTail(fresh);
        return;
      }
      const supported = await modelSupportsContinuation(source.backend);
      if (!current()) return;
      if (!supported) {
        verifiedContinuation.set(null);
        showToast(tr('The selected model is unavailable. Try again or choose another model.'));
        return;
      }
      const result = await readExecution(source.runId);
      if (!current()) return;
      if (
        result.kind !== 'found' ||
        !matchesSource(result.execution, source.runId) ||
        result.execution.highWater !== source.highWater
      ) {
        verifiedContinuation.set(null);
        showToast(tr('The conversation changed. Send a new message instead.'));
        return;
      }
      const { connectionId, modelId, serviceTier, thinkingLevel } = source.backend;
      submitted = true;
      const receipt = await hostMutate<AgentOutput<'continueRun'>>(
        'agent',
        'continueRun',
        {
          sessionId,
          sourceRunId: source.runId,
          sourceHighWater: source.highWater,
          model: { connectionId, modelId, ...(serviceTier != null && { serviceTier }) },
          thinkingLevel: thinkingLevel ?? null,
        },
        { rootId, generation: source.generation },
      );
      if (receipt.kind === 'started') {
        if (receipt.execution.sessionId !== sessionId || receipt.execution.runId === source.runId)
          throw new Error('Host returned an unexpected continuation');
        if (!disposed) settledContinuation.set(source);
      }
      if (!isCurrent(source.generation)) return;
      if (receipt.kind === 'rejected') {
        if (verifiedContinuation()?.runId === source.runId) verifiedContinuation.set(null);
        showToast(tr(continuationRejected[receipt.reason]));
        if (active()) hapticNotification('error');
      } else if (active()) hapticSelection();
      void loadHistory();
      void refreshQueue(source.generation);
      await loadObserve();
    } catch (cause) {
      const unknown = submitted && !(cause instanceof MutationNotSubmitted);
      if (unknown && !disposed) settledContinuation.set(source);
      if (isCurrent(source.generation)) {
        console.warn('Could not confirm continuation', cause);
        showToast(
          unknown
            ? tr('Continue not confirmed. Refresh to check the reply.')
            : tr('Could not continue the reply. Try again.'),
        );
        if (unknown) {
          if (active()) hapticNotification('warning');
          void loadHistory();
          void refreshQueue(source.generation);
          await loadObserve();
        } else if (active()) hapticNotification('error');
      }
    } finally {
      if (continuationRequest()?.source === source) continuationRequest.set(null);
    }
  };

  const selectModel = async (backend: AgentBackendPreference): Promise<ModelSelectionResult> => {
    const generation = activeHostInfo(rootId)?.generation;
    if (
      disposed ||
      isRoom() ||
      generation === undefined ||
      selectingModel() ||
      sending() ||
      continueRequestBusy()
    )
      return 'failed';
    const alreadySelected = () => {
      const chosen = selectedBackend();
      return chosen !== null && backendKey(chosen) === backendKey(backend);
    };
    if (alreadySelected()) return 'unchanged';
    const done = (async (): Promise<ModelSelectionResult> => {
      try {
        if (!observation()) await loadObserve(false);
        if (!isCurrent(generation)) return 'failed';
        if (!observation()) throw new Error(error() ?? tr('Select model'));
        if (alreadySelected()) return 'unchanged';
        const result = await hostMutate<AgentMetadataResult>(
          'agent',
          'selectBackend',
          { sessionId, backend },
          { rootId, generation },
        );
        if (!isCurrent(generation)) return 'failed';
        if (result.kind !== 'committed')
          throw new Error(tr('Could not change the model.'), { cause: result.kind });
        const current = observation()!;
        if (result.session.revision >= current.session.revision) {
          observed.set({
            generation,
            value: { ...current, session: result.session, metrics: null },
          });
          void loadObserve();
        }
        return 'changed';
      } catch (cause) {
        if (isCurrent(generation))
          showToast(cause instanceof Error ? cause.message : String(cause));
        return 'failed';
      }
    })();
    const pending = pendingModelSelection(generation, done);
    modelSelection.set(pending);
    try {
      return await done;
    } finally {
      if (modelSelection() === pending) modelSelection.set(null);
    }
  };

  const queueOperation = signal<{ generation: number; through?: number } | null>(null);
  const queueNotice = signal<{ generation: number; detail: string } | null>(null);
  const queueError = () => {
    const notice = queueNotice();
    return notice && isCurrent(notice.generation) ? notice.detail : null;
  };
  const clearQueueError = () => queueNotice.set(null);
  const queueBusy = () => {
    const pending = queueOperation();
    return (
      !!pending &&
      isCurrent(pending.generation) &&
      (pending.through === undefined || (queue()?.revision ?? -1) < pending.through)
    );
  };
  const queueChanged = () =>
    tr('The queue changed. Review the current message before trying again.');
  const queueMissing = () => tr('This message is no longer queued.');
  const reportQueueError = (generation: number, detail: string) => {
    if (isCurrent(generation)) queueNotice.set({ generation, detail });
  };
  const changeQueue = async (edit: AgentQueueAction, expectedRevision = queue()?.revision) => {
    const generation = activeHostInfo(rootId)?.generation;
    if (disposed || generation === undefined || expectedRevision === undefined || queueBusy())
      return false;
    const operation = { generation };
    queueOperation.set(operation);
    clearQueueError();
    let committed: number | undefined;
    try {
      if (expectedRevision !== queue()?.revision) {
        reportQueueError(generation, queueChanged());
        return false;
      }
      const result = await hostMutate<AgentQueueMutationResult>(
        'agent',
        'editQueue',
        { sessionId, expectedRevision, edit },
        { rootId, generation },
      );
      if (!isCurrent(generation)) return false;
      if (result.kind === 'committed') {
        committed = result.revision;
        if (edit.kind === 'retract') {
          batch(() => {
            forgetSteering(new Set([edit.messageId]));
            updateSends((sends) => sends.filter((send) => send.messageId !== edit.messageId));
          });
        } else if (edit.kind === 'update') {
          updateSends((sends) =>
            sends.map((send) =>
              send.messageId === edit.messageId && sendText(send.draft) !== edit.message
                ? {
                    ...send,
                    draft: { ...send.draft, input: { text: edit.message }, links: [] },
                  }
                : send,
            ),
          );
        }
        if (active() && committed !== expectedRevision) hapticSelection();
        return true;
      }
      reportQueueError(
        generation,
        result.kind === 'revision_conflict'
          ? queueChanged()
          : result.reason === 'execution_changed'
            ? tr('This turn cannot accept this message right now. It remains queued.')
            : result.reason === 'not_running'
              ? tr('No turn is running. This message remains queued.')
              : result.reason === 'missing' || result.reason === 'in_flight'
                ? queueMissing()
                : tr('Could not update the message queue.'),
      );
    } catch (cause) {
      console.warn('Could not update the message queue', cause);
      reportQueueError(generation, tr('Could not update the message queue.'));
    } finally {
      if (queueOperation() === operation) {
        if (committed !== undefined) {
          // The receipt fences controls, but only a watch or query can replace the queue.
          queueOperation.set({ generation, through: committed });
          if (queueBusy()) void refreshQueue(generation);
        } else {
          await refreshQueue(generation);
          if (queueOperation() === operation) queueOperation.set(null);
        }
      }
    }
    return false;
  };

  const readQueuedMessage = async (messageId: string) => {
    const generation = activeHostInfo(rootId)?.generation;
    const expectedRevision = queue()?.revision;
    if (disposed || generation === undefined || expectedRevision === undefined || queueBusy())
      return null;
    const operation = { generation };
    queueOperation.set(operation);
    clearQueueError();
    try {
      const result = await queueMessage(messageId, expectedRevision);
      if (!isCurrent(generation)) return null;
      if (
        result.kind === 'ready' &&
        result.revision === queue()?.revision &&
        editableMessage(messageId)
      )
        return { ...result, generation };
      reportQueueError(generation, result.kind === 'missing' ? queueMissing() : queueChanged());
      await refreshQueue(generation);
    } catch (cause) {
      console.warn('Could not read queued message', cause);
      reportQueueError(generation, tr('Could not read the queued message.'));
    } finally {
      if (queueOperation() === operation) queueOperation.set(null);
    }
    return null;
  };

  const respondInteraction = async (
    record: AgentInteractionRecord,
    answer: Record<string, unknown>,
  ) => {
    const generation = activeGeneration;
    if (
      !active() ||
      !isCurrent(generation) ||
      responding() ||
      !canSubmitInteraction(interactions(), record)
    )
      return null;
    const { requestId } = record;
    const key = inboxRequestKey(rootId, sessionId, requestId);
    interactions.update((queue) => ({ ...queue, responding: record }));
    const remove = () => {
      interactions.update((queue) => ({
        ...queue,
        rows: queue.rows.filter((row) => row.requestId !== requestId),
      }));
      dismissInboxRequest(rootId, sessionId, requestId);
    };
    try {
      const receipt = await withInboxResponse(key, async () => {
        try {
          const result = await hostMutate<AgentInteractionResult>(
            'agent',
            'respond',
            { sessionId, requestId, answer },
            { rootId, generation },
          );
          if (!isCurrent(generation)) return null;
          if (result.kind === 'rejected') {
            if (result.reason === 'closed') remove();
            throw approvalRejectionError(result.reason);
          }
          const outcome = matchingOutcome(record, result.record);
          if (!outcome) throw new Error(tr('Request is unavailable'));
          remove();
          refreshHostInbox(rootId);
          void loadInteractions();
          void loadObserve();
          void refreshHostSessions(rootId, hostById(rootId)?.hostName ?? rootId);
          return result.record;
        } catch (cause) {
          if (isCurrent(generation)) {
            const message = cause instanceof Error ? cause.message : String(cause);
            interactions.update((queue) => ({ ...queue, sync: 'loading' }));
            if (active()) {
              hapticNotification('error');
              showToast(message);
            }
            void loadInteractions();
          }
          return null;
        }
      });
      if (!receipt || !active()) return null;
      const accepted = approvalOutcome(receipt.outcome);
      hapticNotification(accepted === false ? 'warning' : 'success');
      return accepted;
    } finally {
      if (!disposed && interactions().responding === record)
        interactions.update((queue) => ({ ...queue, responding: null }));
    }
  };

  const applyWatchItem = (page: AgentDeliveryPage, generation: number, historyThrough: number) => {
    if (page.kind === 'preview') {
      livePreview.set(accumulator.applyPreviewPage(page.page));
      if (page.page.kind === 'empty') void loadHistory();
      return;
    }
    if (page.kind === 'queue') {
      applyQueue(page.queue, generation);
      return;
    }
    if (page.kind === 'room') {
      if (typeof page.through === 'number') lastThrough = Math.max(lastThrough ?? 0, page.through);
      void loadHistory();
      return;
    }
    if (page.kind === 'events') {
      if (typeof page.through === 'number') {
        lastThrough = Math.max(lastThrough ?? 0, page.through);
        advanceTip(generation, page.through);
      }
      let needsHistory = false;
      let needsObserve = false;
      let needsCatalog = false;
      const obs = observation();
      const observedThrough = obs?.through ?? 0;
      for (const ev of page.events) {
        accumulator.event(ev, obs);
        const { fact, sequence } = ev;
        if (
          sequence > historyThrough &&
          [
            'part_committed',
            'transcript_changed',
            'tool_settled',
            'executor_tool_result',
            'step_ended',
            'executor_text_changed',
            'executor_tool_start',
            'tool_dispatched',
            'ended',
          ].includes(fact.kind)
        ) {
          needsHistory = true;
          if (!obs?.run && sequence > observedThrough) needsObserve = true;
        }
        if (sequence <= observedThrough) continue;
        if (
          fact.kind === 'step_ended' ||
          fact.kind === 'transport_fallback' ||
          fact.kind === 'stop_requested'
        )
          needsObserve = true;
        if (fact.kind === 'opened' || fact.kind === 'executor_started' || fact.kind === 'ended') {
          if (fact.kind === 'ended') completedEventTurn.set(fact.failed ? null : ev.turnId);
          needsObserve = true;
          needsCatalog = true;
        }
      }
      livePreview.set(accumulator.publish());
      if (needsHistory) void loadHistory();
      if (needsObserve) {
        watchObserveTip.set({ generation, through: page.through });
        void loadObserve();
      }
      if (needsCatalog) {
        const hostName = hostById(rootId)?.hostName ?? rootId;
        void refreshHostSessions(rootId, hostName);
      }
    }
  };

  effect(() => {
    if (!enabled) return;
    const conn = activeHostInfo(rootId);
    const gen = conn?.generation ?? -1;
    if (gen === activeGeneration) return;
    stopWatch();
    activeGeneration = gen;
    interactionRead++;
    interactions.update(reconnectInteractions);
    if (!conn) return;
    accumulator.reconnect();
    void refreshAll().then(() => {
      if (!disposed && activeHostInfo(rootId)?.generation === gen) {
        startWatch(gen);
      }
    });
  });

  effect(() => {
    const key = continuationKey();
    const refreshing = loading();
    untracked(() => {
      verifiedContinuation.set(null);
      const candidate = continuationCandidate();
      if (!key || refreshing || !candidate) return;
      let live = true;
      cleanup(() => {
        live = false;
      });
      const current = () => live && isCurrent(candidate.generation) && continuationKey() === key;
      void (async () => {
        try {
          const result = await readExecution(candidate.runId);
          if (
            !current() ||
            result.kind !== 'found' ||
            !matchesSource(result.execution, candidate.runId)
          )
            return;
          const availability = await hostQuery<AgentOutput<'continuationAvailability'>>(
            'agent',
            'continuationAvailability',
            { sessionId, runId: candidate.runId },
            rootId,
          );
          if (
            !current() ||
            availability.kind !== 'ready' ||
            !matchesSource(availability.source, candidate.runId) ||
            availability.source.highWater !== result.execution.highWater
          )
            return;
          const supported = await modelSupportsContinuation(candidate.backend);
          if (current() && supported)
            verifiedContinuation.set({ ...candidate, highWater: result.execution.highWater });
        } catch (cause) {
          if (current()) console.warn('Could not check whether the reply can continue', cause);
        }
      })();
    });
  });

  cleanup(() => {
    disposed = true;
    stopSubscription?.leave();
    stopSubscription = undefined;
  });

  const forking = signal(false);
  const fork = async (position: AgentFork['position'], open: (session: AgentSession) => void) => {
    const generation = activeHostInfo(rootId)?.generation;
    const source = nonBakaSession();
    if (
      !enabled ||
      !active() ||
      generation === undefined ||
      !isCurrent(generation) ||
      source?.kind !== 'agent' ||
      source.branch?.side ||
      selectingModel() ||
      forking()
    )
      return;
    const name = source.title || tr('New Chat');
    const input: AgentFork = {
      sessionId,
      expectedRevision: source.revision,
      position,
      title: name.startsWith(tr('Fork · {title}', { title: '' }))
        ? name
        : tr('Fork · {title}', { title: name }),
      labels: source.labels,
    };
    forking.set(true);
    let result: AgentForkResult;
    try {
      result = await hostMutate<AgentForkResult>(
        'agent',
        'fork',
        { ...input },
        { rootId, generation },
      );
    } catch (cause) {
      if (isCurrent(generation) && active())
        showToast(
          cause instanceof MutationNotSubmitted
            ? tr('Could not fork the conversation.')
            : tr('Could not confirm the fork. Check Chats before trying again.'),
        );
      return;
    } finally {
      if (!disposed) forking.set(false);
    }
    if (!isCurrent(generation)) return;
    if (result.kind === 'forked') {
      void refreshHostSessions(rootId, hostById(rootId)?.hostName ?? rootId, 'mutation');
      if (active()) open(result.session);
    } else if (active()) {
      if (result.kind === 'revision_conflict') {
        void loadObserve();
        showToast(tr('Chat settings changed. Review them and try again.'));
      } else if (result.reason === 'history_unavailable') {
        showToast(
          tr(
            'The Host cannot copy this history yet. Fork a completed turn, or wait for the current turn to finish.',
          ),
        );
      } else {
        showToast(tr('Could not fork the conversation.'));
      }
    }
  };

  const goal = createGoalController({
    rootId,
    sessionId,
    active: () => enabled && !isRoom() && active(),
    writable: () => !(observation()?.session.archived ?? initialSession.archived),
    approval: async (connection) => {
      const selection = selectingModel();
      if (selection && !(await selection.done)) return null;
      if (!observation()) await loadObserve(false);
      const observed = observation();
      if (!isCurrent(connection.generation) || !observed || observed.session.kind === 'room')
        return null;
      const { id, workspace, permissions, boundaryRevision, binding } = observed.session;
      if (id !== sessionId || !workspace || !permissions || boundaryRevision == null || !binding)
        return null;
      const selectionAtApproval = selectedBackend();
      const backend = await sendBackend(rootId, connection, selectionAtApproval);
      const selected = selectedBackend();
      if (
        !isCurrent(connection.generation) ||
        observation()?.session.revision !== observed.session.revision ||
        JSON.stringify(selected) !== JSON.stringify(selectionAtApproval)
      )
        return null;
      return {
        target: { sessionId, workspace, permissions, boundaryRevision, binding },
        backend,
      };
    },
  });

  return {
    goal,
    fork,
    forking,
    observation,
    lastObservation,
    settledObservation,
    completedEventTurn,
    predictionDismissed,
    dismissPrediction,
    generatePrediction,
    refreshDetails,
    selectedBackend,
    selectingModel,
    chunks: visibleChunks,
    roomMessages: visibleRoomMessages,
    roomParticipants: () => roomWindow()?.page.participants ?? roomParticipants(),
    roomState,
    roomBusy,
    roomError,
    changeRoom,
    replyTo,
    roomWindow: () => roomWindow(),
    setRoomWindow,
    cancelRoomJump,
    jumping,
    beginRoomVisit,
    openRoomWindow,
    leaveRoomWindow,
    historyLoaded: () => chunks() !== null || roomMessages() !== null,
    isBaka,
    nonBakaSession,
    isRoom,
    hasMoreBefore: () => visibleEarlier() !== null,
    loading,
    loadingEarlier,
    earlierFailed,
    sending,
    draft,
    ownsPartition,
    bindDraft: (ref: DraftBinding) => trackText(slot, ref),
    editText: (text: string) =>
      changeDraft(slot, (d) => (d.input.text === text ? d : { ...d, input: { text } })),
    retryText: () => {
      const ref = tracked.get(slot),
        input = durableInputs.get(slot);
      if (ref && input) saveText(ref, input.text, true, draftOperations.get(input));
    },
    hasDraftContent,
    canDeliver,
    hasDraftEdits,
    error,
    queue,
    queuedMessages,
    queuedSteers,
    editableMessage,
    steeringMessages,
    pendingSends,
    editPendingSend,
    retryPendingSend,
    checkPendingSend,
    checkingSend,
    dismissPendingSend,
    queueBusy,
    queueError,
    clearQueueError,
    pendingInteractions,
    models,
    responding,
    interactionError,
    interactionsReady: () => interactionSync() === 'ready',
    loadInteractions,
    livePreview,
    refreshAll: () => {
      stopSubscription?.retry();
      return refreshAll();
    },
    loadEarlier,
    historyFence,
    readHistoryDetail,
    sendMessage,
    canSendTemplate,
    sendTemplate,
    runTarget,
    stoppingTarget,
    stopRun,
    continuationReady,
    continueRequestBusy,
    runControlBusy,
    continueRun,
    selectModel,
    readQueuedMessage,
    copyQueuedSteer: (messageId: string, key: string, copy: (message: string) => void) =>
      copySteerIfCurrent(
        key,
        () => (!disposed && active() ? queuedSteers().get(messageId)?.menuKey : undefined),
        () => readQueuedMessage(messageId),
        copy,
      ),
    canMoveQueuedMessage: (id: string, direction: -1 | 1) => order().canMove(id, direction),
    moveQueuedMessage: (request: QueueMove) => {
      if (disposed || queueBusy()) return;
      const edit = order().move(request);
      if (edit) void changeQueue(edit, request.revision);
      else {
        const generation = activeHostInfo(rootId)?.generation;
        if (generation !== undefined) reportQueueError(generation, queueChanged());
      }
    },
    promoteQueuedMessage: (messageId: string) => changeQueue({ kind: 'promote', messageId }),
    updateQueuedMessage: (messageId: string, revision: number, message: string) =>
      changeQueue({ kind: 'update', messageId, message }, revision),
    cancelQueuedMessage: (messageId: string) => changeQueue({ kind: 'retract', messageId }),
    respondInteraction,
  };
}
