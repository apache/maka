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

import { base64ToBytes, bytesToBase64, contentDigest } from './contentDigest.ts';
import {
  HostMutationRejectedError,
  HostOfflineError,
  MutationUnsettledError,
  type MutationOperationReply,
  jsonEqual,
  randomUuid,
} from './webRpc.ts';
import type { PickedBrowserFile } from '../webBridge.ts';

export type DraftAttachmentLike =
  | string
  | {
      id: string;
      name?: string;
      mimeType?: string;
      bytes?: number;
    };

export type SessionDraftState = {
  revision: number;
  text: string;
  attachments: DraftAttachmentLike[];
  quotes: unknown[];
  mentions?: string[];
  replyTo?: string | null;
  replyAutoMention?: string | null;
  consumed?: boolean;
};

export type SendOperationStatus =
  | 'reserved'
  | 'dispatched'
  | 'unsettled'
  | 'queued'
  | 'settled'
  | 'failed'
  | 'abandoned';

export type TrackedSendOperation = {
  id: string;
  authEpoch: number;
  rootId: string;
  sessionId: string;
  draft: SessionDraftState;
  selection: Record<string, unknown>;
  status: SendOperationStatus;
  reference?: unknown;
  receipt: MutationOperationReply['receipt'] | null;
  abandoned: boolean;
  createdAt: number;
};

export type TrackedUploadOperation = {
  id: string;
  authEpoch: number;
  rootId: string;
  sessionId: string;
  upload: { name: string; bytes: number };
  reference?: unknown;
  receipt: MutationOperationReply['receipt'] | null;
  abandoned: boolean;
};

export type UploadStatusCallback = (status: {
  kind: 'reading' | 'uploading' | 'failed' | 'complete';
  operationId: string;
  name: string;
  error?: string;
}) => void;

export type ByteUploadFile = {
  name: string;
  mime?: string;
  bytes: Uint8Array;
};

type DeferredByteUploadFile = {
  name: string;
  mime?: string;
  readBytes(): Uint8Array;
};

export interface WebStagedFile {
  readonly id: string;
  metadata(): { name: string; bytes: number };
  imageUri(): string | null;
  dispose(): void;
  /** Snapshot payload for beginStagedUpload (read synchronously before dispose). */
  snapshot(): ByteUploadFile | null;
}

export type WebIntakeInput =
  | { kind: 'clipboard' }
  | {
      kind: 'paste';
      uris: string[];
      files: { name: string; mime: string; data: Uint8Array }[];
      fallbackText?: string | null;
      tooLarge?: { name: string }[];
    }
  | { kind: 'files'; paths: string[] };

const MAX_STAGED_PREVIEW_BYTES = 20 * 1024 * 1024;

export function stageWebIntake(
  input: WebIntakeInput | null | undefined,
): { kind: 'text'; text: string } | { kind: 'files'; files: WebStagedFile[] } {
  if (!input || input.kind !== 'paste') {
    return { kind: 'text', text: '' };
  }
  if (input.files.length > 0) {
    const files: WebStagedFile[] = input.files.map((entry) => {
      const id = randomUuid();
      const name = entry.name || 'attachment';
      const mime = entry.mime || 'application/octet-stream';
      let bytes: Uint8Array | null =
        entry.data instanceof Uint8Array ? new Uint8Array(entry.data) : new Uint8Array(entry.data);
      const size = bytes.byteLength;
      let cachedPreview: string | null | undefined;
      return {
        id,
        metadata: () => ({ name, bytes: size }),
        imageUri: () => {
          if (cachedPreview !== undefined) return cachedPreview;
          if (!bytes || !mime.startsWith('image/') || bytes.byteLength > MAX_STAGED_PREVIEW_BYTES) {
            cachedPreview = null;
            return null;
          }
          cachedPreview = `data:${mime};base64,${bytesToBase64(bytes)}`;
          return cachedPreview;
        },
        snapshot: () => (bytes ? { name, mime, bytes } : null),
        dispose: () => {
          bytes = null;
          cachedPreview = null;
        },
      };
    });
    return { kind: 'files', files };
  }
  if (input.uris.length > 0) {
    return { kind: 'text', text: input.uris.join('\n') };
  }
  return { kind: 'text', text: '' };
}

export type UploadIntakeStream = {
  next(): Promise<unknown>;
  close(): void;
};

function createAsyncQueueStream(): {
  stream: UploadIntakeStream;
  push(value: unknown): void;
  finish(): void;
  closed(): boolean;
} {
  const queue: unknown[] = [];
  let done = false;
  let waiter: ((value: unknown) => void) | null = null;
  const deliver = (value: unknown) => {
    if (waiter) {
      const resolve = waiter;
      waiter = null;
      resolve(value);
    } else {
      queue.push(value);
    }
  };
  return {
    stream: {
      next() {
        if (queue.length > 0) return Promise.resolve(queue.shift()!);
        if (done) return Promise.resolve(null);
        return new Promise((resolve) => {
          waiter = resolve;
        });
      },
      close() {
        if (done) return;
        done = true;
        if (waiter) {
          const resolve = waiter;
          waiter = null;
          resolve(null);
        }
      },
    },
    push(value: unknown) {
      if (!done) deliver(value);
    },
    finish() {
      if (done) return;
      done = true;
      deliver(null);
    },
    closed: () => done,
  };
}

export type SessionRpcAdapter = {
  query?<T = unknown>(endpoint: string, method: string, input: unknown): Promise<T>;
  mutateWithReceipt(
    endpoint: string,
    method: string,
    input: unknown,
    options?: {
      utf8Attachments?: Record<string, string>;
      binaryAttachments?: Record<string, Uint8Array>;
      requestId?: string;
      onPrepared?: (reference: unknown) => void | Promise<void>;
    },
  ): Promise<MutationOperationReply>;
  readReceipt(reference: unknown): Promise<MutationOperationReply | null>;
};

export type OperationStorage = {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  remove(key: string): Promise<void>;
};

const STORAGE_PREFIX = 'maka.web.sessionOps.v1:';
const NIL_UUID_RE = /^0+(?:-0+)*$/;

function successSendValue(
  receipt: MutationOperationReply['receipt'] | null,
): Record<string, unknown> | null {
  if (
    receipt?.kind !== 'recorded' ||
    receipt.outcome.kind !== 'returned' ||
    receipt.outcome.result.kind !== 'success'
  ) {
    return null;
  }
  const value = receipt.outcome.result.value;
  return value && typeof value === 'object' ? (value as Record<string, unknown>) : null;
}

function isAcceptedSend(
  receipt: MutationOperationReply['receipt'] | null,
  sessionId: string,
): boolean {
  const value = successSendValue(receipt);
  if (!value) return false;
  if (value.sessionId !== sessionId) return false;
  if (typeof value.messageId !== 'string' || value.messageId.length === 0) return false;
  if (value.kind === 'posted') return true;
  if (value.kind === 'started') {
    return (
      typeof value.runId === 'string' && value.runId.length > 0 && !NIL_UUID_RE.test(value.runId)
    );
  }
  if (value.kind === 'queued') {
    return (
      typeof value.revision === 'number' &&
      Number.isInteger(value.revision) &&
      value.revision >= 0 &&
      value.revision <= Number.MAX_SAFE_INTEGER
    );
  }
  return false;
}

function isDispatchedTerminalSend(
  receipt: MutationOperationReply['receipt'] | null,
  sessionId: string,
): boolean {
  if (!isAcceptedSend(receipt, sessionId)) return false;
  const kind = successSendValue(receipt)?.kind;
  return kind === 'started' || kind === 'posted';
}

function queuedSendInfo(
  record: TrackedSendOperation,
): { messageId: string; revision: number } | null {
  if (!isAcceptedSend(record.receipt, record.sessionId)) return null;
  const value = successSendValue(record.receipt);
  if (!value || value.kind !== 'queued') return null;
  return {
    messageId: value.messageId as string,
    revision: value.revision as number,
  };
}

function isTerminalConfirmedFailure(receipt: MutationOperationReply['receipt'] | null): boolean {
  if (!receipt || receipt.kind !== 'recorded') return false;
  if (receipt.outcome.kind === 'not_executed') return true;
  return receipt.outcome.kind === 'returned' && receipt.outcome.result.kind === 'failure';
}

function isBusinessRejectedSend(receipt: MutationOperationReply['receipt'] | null): boolean {
  return successSendValue(receipt)?.kind === 'rejected';
}

function isRetryableSend(record: TrackedSendOperation): boolean {
  if (record.abandoned) return true;
  if (record.receipt?.kind === 'recorded' && record.receipt.outcome.kind === 'not_executed') {
    return true;
  }
  return isBusinessRejectedSend(record.receipt);
}

function attachmentKey(item: DraftAttachmentLike): string {
  return typeof item === 'string' ? item : item.id;
}

function classifySendReceipt(
  receipt: MutationOperationReply['receipt'] | null,
  sessionId: string,
): SendOperationStatus {
  if (isDispatchedTerminalSend(receipt, sessionId)) return 'settled';
  if (isAcceptedSend(receipt, sessionId) && successSendValue(receipt)?.kind === 'queued') {
    return 'queued';
  }
  if (isBusinessRejectedSend(receipt) || isTerminalConfirmedFailure(receipt)) {
    return 'failed';
  }
  return 'unsettled';
}

function isKnownSendOutcome(
  receipt: MutationOperationReply['receipt'] | null,
  sessionId: string,
): boolean {
  const status = classifySendReceipt(receipt, sessionId);
  return status === 'settled' || status === 'queued' || status === 'failed';
}

export function extractAttachmentIds(attachments: readonly DraftAttachmentLike[]): string[] {
  const ids: string[] = [];
  for (const item of attachments) {
    if (typeof item === 'string' && item.length > 0) {
      ids.push(item);
    } else if (
      item &&
      typeof item === 'object' &&
      typeof item.id === 'string' &&
      item.id.length > 0
    ) {
      ids.push(item.id);
    }
  }
  return ids;
}

type StoreLifetime = {
  disposed: boolean;
  drafts: Map<string, SessionDraftState>;
  sends: Map<string, TrackedSendOperation>;
  uploads: Map<string, Map<string, TrackedUploadOperation>>;
  uploadListeners: Map<string, Set<(operations: TrackedUploadOperation[]) => void>>;
  uploadClosers: Set<() => void>;
  hydratedKeys: Set<string>;
  hydrating: Map<string, Promise<void>>;
  commitChains: Map<string, Promise<void>>;
};

function createStoreLifetime(): StoreLifetime {
  return {
    disposed: false,
    drafts: new Map(),
    sends: new Map(),
    uploads: new Map(),
    uploadListeners: new Map(),
    uploadClosers: new Set(),
    hydratedKeys: new Set(),
    hydrating: new Map(),
    commitChains: new Map(),
  };
}

/**
 * Auth-lifetime- and root-scoped owner for per-session drafts, send reservations,
 * unsettled send reconciliation, and browser attachment uploads.
 * Each auth transition swaps to a fresh isolated StoreLifetime so stale scopes
 * physically cannot touch the new lifetime's in-memory state.
 */
export class SessionOperationStore {
  private state: StoreLifetime = createStoreLifetime();
  private readonly storageKeyIo = new Map<string, Promise<void>>();
  private readonly storage?: OperationStorage;

  constructor(storage?: OperationStorage) {
    this.storage = storage;
  }

  private scopeKey(authScope: string, rootId: string, sessionId: string): string {
    return `${authScope}:${rootId}:${sessionId}`;
  }

  private storageKey(authScope: string, rootId: string, sessionId: string): string {
    return `${STORAGE_PREFIX}${this.scopeKey(authScope, rootId, sessionId)}`;
  }

  clearAll() {
    const previous = this.state;
    previous.disposed = true;
    for (const close of [...previous.uploadClosers]) close();
    previous.uploadClosers.clear();
    previous.uploadListeners.clear();
    this.state = createStoreLifetime();
  }

  private runStorageIo<T>(key: string, action: () => Promise<T>): Promise<T> {
    const previous = this.storageKeyIo.get(key) ?? Promise.resolve();
    const result = previous.catch(() => {}).then(action);
    const tail = result.then(
      () => undefined,
      () => undefined,
    );
    this.storageKeyIo.set(key, tail);
    void tail.finally(() => {
      if (this.storageKeyIo.get(key) === tail) {
        this.storageKeyIo.delete(key);
      }
    });
    return result;
  }

  private commitForKey<T>(
    state: StoreLifetime,
    skey: string,
    action: () => Promise<T>,
  ): Promise<T> {
    const previous = state.commitChains.get(skey) ?? Promise.resolve();
    const result = previous.catch(() => {}).then(action);
    const tail = result.then(
      () => undefined,
      () => undefined,
    );
    state.commitChains.set(skey, tail);
    void tail.finally(() => {
      if (state.commitChains.get(skey) === tail) {
        state.commitChains.delete(skey);
      }
    });
    return result;
  }

  private hydrate(
    state: StoreLifetime,
    authScope: string,
    authEpoch: number,
    rootId: string,
    sessionId: string,
  ): Promise<void> {
    if (state.disposed) {
      return Promise.reject(
        new HostOfflineError('disconnected', 'Authentication session changed.'),
      );
    }
    const skey = this.scopeKey(authScope, rootId, sessionId);
    if (state.hydratedKeys.has(skey) || !this.storage) return Promise.resolve();
    const existing = state.hydrating.get(skey);
    if (existing) return existing;
    const key = this.storageKey(authScope, rootId, sessionId);
    const promise = (async () => {
      const raw = await this.runStorageIo(key, () => this.storage!.get(key));
      if (state.disposed) {
        throw new HostOfflineError('disconnected', 'Authentication session changed.');
      }
      if (raw) {
        const parsed = JSON.parse(raw) as {
          draft?: SessionDraftState;
          sends?: TrackedSendOperation[];
        };
        if (parsed.draft && !state.drafts.has(skey)) {
          state.drafts.set(skey, {
            revision: typeof parsed.draft.revision === 'number' ? parsed.draft.revision : 0,
            text: typeof parsed.draft.text === 'string' ? parsed.draft.text : '',
            attachments: Array.isArray(parsed.draft.attachments) ? parsed.draft.attachments : [],
            quotes: Array.isArray(parsed.draft.quotes) ? parsed.draft.quotes : [],
            ...(Array.isArray(parsed.draft.mentions)
              ? {
                  mentions: parsed.draft.mentions.filter(
                    (entry): entry is string => typeof entry === 'string',
                  ),
                }
              : {}),
            ...(typeof parsed.draft.replyTo === 'string' || parsed.draft.replyTo === null
              ? { replyTo: parsed.draft.replyTo }
              : {}),
            ...(typeof parsed.draft.replyAutoMention === 'string' ||
            parsed.draft.replyAutoMention === null
              ? { replyAutoMention: parsed.draft.replyAutoMention }
              : {}),
            ...(parsed.draft.consumed === true ? { consumed: true } : {}),
          });
        }
        if (Array.isArray(parsed.sends)) {
          for (const item of parsed.sends) {
            if (item && typeof item.id === 'string' && !state.sends.has(item.id)) {
              state.sends.set(item.id, { ...item, authEpoch });
            }
          }
        }
      }
      state.hydratedKeys.add(skey);
    })().finally(() => {
      if (state.hydrating.get(skey) === promise) {
        state.hydrating.delete(skey);
      }
    });
    state.hydrating.set(skey, promise);
    return promise;
  }

  private isDraftEmpty(draft: SessionDraftState | undefined): boolean {
    if (!draft) return true;
    return (
      draft.revision === 0 &&
      !draft.consumed &&
      !draft.text &&
      draft.attachments.length === 0 &&
      draft.quotes.length === 0 &&
      (!draft.mentions || draft.mentions.length === 0) &&
      !draft.replyTo &&
      !draft.replyAutoMention
    );
  }

  private async persistSnapshot(
    authScope: string,
    rootId: string,
    sessionId: string,
    draft: SessionDraftState | undefined,
    sends: TrackedSendOperation[],
  ): Promise<void> {
    if (!this.storage) return;
    const key = this.storageKey(authScope, rootId, sessionId);
    await this.runStorageIo(key, () =>
      this.isDraftEmpty(draft) && sends.length === 0
        ? this.storage!.remove(key)
        : this.storage!.set(key, JSON.stringify({ draft, sends })),
    );
  }

  private getOrInitDraft(state: StoreLifetime, skey: string): SessionDraftState {
    let draft = state.drafts.get(skey);
    if (!draft) {
      draft = { revision: 0, text: '', attachments: [], quotes: [] };
      state.drafts.set(skey, draft);
    }
    return draft;
  }

  private notifyUploads(state: StoreLifetime, skey: string) {
    if (state.disposed) return;
    const map = state.uploads.get(skey);
    const list = map ? [...map.values()] : [];
    const listeners = state.uploadListeners.get(skey);
    if (!listeners) return;
    for (const listener of listeners) {
      listener(list);
    }
  }

  createSessionScope(params: {
    authScope: string;
    authEpoch: number;
    rootId: string;
    sessionId: string;
    getRpc: () => Promise<SessionRpcAdapter>;
  }) {
    const { authScope, authEpoch, rootId, sessionId, getRpc } = params;
    const state = this.state;
    const skey = this.scopeKey(authScope, rootId, sessionId);

    const assertLiveScope = () => {
      if (state.disposed) {
        throw new HostOfflineError('disconnected', 'Authentication session changed.');
      }
    };

    const uploadByteFiles = async (
      files: DeferredByteUploadFile[],
      onStatus?: UploadStatusCallback,
    ): Promise<MutationOperationReply[]> => {
      assertLiveScope();
      let map = state.uploads.get(skey);
      if (!map) {
        map = new Map();
        state.uploads.set(skey, map);
      }
      const results: MutationOperationReply[] = [];
      let firstError: unknown = null;
      for (const file of files) {
        assertLiveScope();
        const opId = randomUuid();
        let bytes: Uint8Array;
        try {
          bytes = file.readBytes();
        } catch (cause) {
          const msg = cause instanceof Error ? cause.message : String(cause);
          onStatus?.({ kind: 'failed', operationId: opId, name: file.name, error: msg });
          if (firstError === null) firstError = cause;
          continue;
        }
        const digest = contentDigest(bytes);
        const op: TrackedUploadOperation = {
          id: opId,
          authEpoch,
          rootId,
          sessionId,
          upload: { name: file.name, bytes: bytes.byteLength },
          receipt: null,
          abandoned: false,
        };
        map.set(opId, op);
        this.notifyUploads(state, skey);
        onStatus?.({ kind: 'reading', operationId: opId, name: file.name });
        onStatus?.({ kind: 'uploading', operationId: opId, name: file.name });
        try {
          const rpc = await getLiveRpc();
          assertLiveScope();
          const reply = await rpc.mutateWithReceipt(
            'agent',
            'uploadAttachment',
            { sessionId, name: file.name, bytes: bytes.byteLength, digest },
            {
              requestId: opId,
              binaryAttachments: { file: bytes },
              onPrepared: (reference) => {
                assertLiveScope();
                op.reference = reference;
              },
            },
          );
          assertLiveScope();
          op.reference = reply.reference ?? op.reference;
          op.receipt = reply.receipt;
          this.notifyUploads(state, skey);
          onStatus?.({ kind: 'complete', operationId: opId, name: file.name });
          results.push(reply);
        } catch (cause) {
          if (state.disposed) throw cause;
          const msg = cause instanceof Error ? cause.message : String(cause);
          // executeMutation sends `confirm` only after onPrepared sets op.reference. Any failure
          // while op.reference is still undefined (connect failure, upload ticket host_offline,
          // call socket error, or pre-prepare abort) means the upload never executed on Host, so
          // mark it abandoned (removable 'failed') rather than wedging send in 'unknown'.
          // Failures after op.reference is recorded stay unsettled for recoverUpload/readReceipt.
          if (op.reference === undefined) {
            op.abandoned = true;
          }
          this.notifyUploads(state, skey);
          onStatus?.({ kind: 'failed', operationId: opId, name: file.name, error: msg });
          if (firstError === null) firstError = cause;
        }
      }
      if (firstError !== null) throw firstError;
      return results;
    };

    const hydrateScope = async () => {
      assertLiveScope();
      await this.hydrate(state, authScope, authEpoch, rootId, sessionId);
      assertLiveScope();
    };

    const persistAndPublish = async (
      draft: SessionDraftState | undefined,
      sends: TrackedSendOperation[],
      publish: () => void,
    ) => {
      assertLiveScope();
      await this.persistSnapshot(authScope, rootId, sessionId, draft, sends);
      assertLiveScope();
      publish();
    };

    const getLiveRpc = async () => {
      assertLiveScope();
      const rpc = await getRpc();
      assertLiveScope();
      return rpc;
    };

    const commitScope = async <T>(action: () => Promise<T>): Promise<T> => {
      assertLiveScope();
      return this.commitForKey(state, skey, async () => {
        await hydrateScope();
        return action();
      });
    };

    const pendingList = (): TrackedSendOperation[] =>
      [...state.sends.values()].filter(
        (item) =>
          item.authEpoch === authEpoch &&
          item.rootId === rootId &&
          item.sessionId === sessionId &&
          item.status !== 'settled',
      );

    const cloneDraft = (draft: SessionDraftState): SessionDraftState => ({
      revision: draft.revision,
      text: draft.text,
      attachments: [...draft.attachments],
      quotes: [...draft.quotes],
      ...(draft.mentions !== undefined ? { mentions: [...draft.mentions] } : {}),
      ...(draft.replyTo !== undefined ? { replyTo: draft.replyTo } : {}),
      ...(draft.replyAutoMention !== undefined ? { replyAutoMention: draft.replyAutoMention } : {}),
    });

    const toClientSendOperation = (item: TrackedSendOperation) => ({
      id: item.id,
      host: { stateDomain: 'web', deployment: item.rootId, revision: 0 },
      endpoint: 'agent',
      method: 'send',
      sessionId: item.sessionId,
      draft: {
        key: {
          stateDomain: 'web',
          deployment: item.rootId,
          namespace: 'web',
          export: 'agent',
          sessionId: item.sessionId,
          editorId: 'composer',
        },
        revision: item.draft.revision,
      },
      correlation: {
        draft: cloneDraft(item.draft),
        selection: { ...item.selection },
      },
      abandoned: item.abandoned,
      reference: item.reference ?? null,
      receipt: item.receipt,
    });

    const commitSendUpdate = (
      opId: string,
      updater: (record: TrackedSendOperation) => {
        next: TrackedSendOperation | null;
      },
    ): Promise<void> =>
      commitScope(async () => {
        const current = state.sends.get(opId);
        if (
          !current ||
          current.authEpoch !== authEpoch ||
          current.rootId !== rootId ||
          current.sessionId !== sessionId
        ) {
          return;
        }
        const { next } = updater(current);
        const nextSends = pendingList()
          .map((item) => (item.id === opId ? next : item))
          .filter(
            (item): item is TrackedSendOperation => item !== null && item.status !== 'settled',
          );
        await persistAndPublish(state.drafts.get(skey), nextSends, () => {
          if (!next || next.status === 'settled') {
            state.sends.delete(opId);
          } else {
            state.sends.set(opId, next);
          }
        });
      });

    const observeQueuedDelivery = async (
      opId: string,
      queued: { messageId: string; revision: number },
    ): Promise<'accepted' | 'delivered' | 'cancelled' | 'unknown'> => {
      const rpc = await getLiveRpc();
      if (typeof rpc.query !== 'function') return 'unknown';
      let revision = queued.revision;
      for (;;) {
        const reply = (await rpc.query('agent', 'queueMessage', {
          sessionId,
          messageId: queued.messageId,
          expectedRevision: revision,
        })) as Record<string, unknown> | null;
        assertLiveScope();
        if (!reply || typeof reply !== 'object') {
          throw new Error('Invalid message delivery result.');
        }
        if (reply.kind === 'ready') return 'accepted';
        if (reply.kind === 'revision_conflict') {
          if (typeof reply.actual !== 'number' || !Number.isInteger(reply.actual)) {
            throw new Error('Invalid queue revision.');
          }
          revision = reply.actual;
          continue;
        }
        if (reply.kind === 'missing') {
          if (reply.reason === 'delivered') {
            await commitSendUpdate(opId, () => ({ next: null }));
            return 'delivered';
          }
          if (reply.reason === 'cancelled') return 'cancelled';
          if (reply.reason === 'unknown') return 'unknown';
          throw new Error('Invalid message delivery reason.');
        }
        throw new Error('Invalid message delivery result.');
      }
    };

    const reconcileSend = async (
      record: TrackedSendOperation,
    ): Promise<MutationOperationReply | null> => {
      if (record.reference === undefined) return null;
      const rpc = await getLiveRpc();
      const observed = await rpc.readReceipt(record.reference);
      assertLiveScope();
      if (!observed) return null;
      if (observed.receipt.kind !== 'not_recorded') {
        const nextStatus = classifySendReceipt(observed.receipt, sessionId);
        await commitSendUpdate(record.id, (current) => ({
          next:
            nextStatus === 'settled'
              ? null
              : {
                  ...current,
                  reference: observed.reference ?? current.reference,
                  receipt: observed.receipt,
                  status: nextStatus,
                },
        }));
      }
      return observed;
    };

    return {
      sessionId,
      loadDraft: async () => {
        await hydrateScope();
        assertLiveScope();
        const existing = state.drafts.get(skey);
        return existing
          ? cloneDraft(existing)
          : { revision: 0, text: '', attachments: [], quotes: [] };
      },
      saveDraft: (expectedRevision: number, edit: Record<string, unknown>) =>
        commitScope(async () => {
          const cur = this.getOrInitDraft(state, skey);
          if (expectedRevision !== cur.revision) {
            throw new Error(
              `Draft revision conflict: expected ${expectedRevision}, actual ${cur.revision}`,
            );
          }
          const mentions =
            'mentions' in (edit ?? {})
              ? Array.isArray(edit?.mentions)
                ? edit.mentions.filter((entry): entry is string => typeof entry === 'string')
                : undefined
              : cur.mentions;
          const replyTo =
            'replyTo' in (edit ?? {})
              ? typeof edit?.replyTo === 'string' || edit?.replyTo === null
                ? edit.replyTo
                : undefined
              : cur.replyTo;
          const replyChanged = 'replyTo' in (edit ?? {}) && replyTo !== cur.replyTo;
          const rawReplyAutoMention =
            'replyAutoMention' in (edit ?? {})
              ? typeof edit?.replyAutoMention === 'string' || edit?.replyAutoMention === null
                ? edit.replyAutoMention
                : undefined
              : replyChanged
                ? null
                : cur.replyAutoMention;
          const replyAutoMention =
            replyTo && rawReplyAutoMention && !(mentions ?? []).includes(rawReplyAutoMention)
              ? rawReplyAutoMention
              : replyTo === null || rawReplyAutoMention !== undefined
                ? null
                : undefined;
          const settledUploads = Array.isArray(edit?.settledUploads)
            ? edit.settledUploads.filter(
                (entry): entry is string => typeof entry === 'string' && entry.length > 0,
              )
            : [];
          const next: SessionDraftState = {
            revision: cur.revision + 1,
            text: typeof edit?.text === 'string' ? edit.text : cur.text,
            attachments: Array.isArray(edit?.attachments)
              ? (edit.attachments as DraftAttachmentLike[])
              : cur.attachments,
            quotes: Array.isArray(edit?.quotes) ? edit.quotes : cur.quotes,
            ...(mentions !== undefined ? { mentions: [...mentions] } : {}),
            ...(replyTo !== undefined ? { replyTo } : {}),
            ...(replyAutoMention !== undefined ? { replyAutoMention } : {}),
            consumed: false,
          };
          await persistAndPublish(next, pendingList(), () => {
            state.drafts.set(skey, next);
            if (settledUploads.length > 0) {
              const uploadMap = state.uploads.get(skey);
              if (uploadMap) {
                let removed = false;
                for (const uploadId of settledUploads) {
                  if (uploadMap.delete(uploadId)) removed = true;
                }
                if (removed) this.notifyUploads(state, skey);
              }
            }
          });
          return cloneDraft(next);
        }),
      reserveSend: (expectedRevision: number, selection: Record<string, unknown>) =>
        commitScope(async () => {
          const cur = this.getOrInitDraft(state, skey);
          if (expectedRevision !== cur.revision) {
            throw new Error(
              `Draft revision conflict: expected ${expectedRevision}, actual ${cur.revision}`,
            );
          }
          // Idempotent by exact draft revision if an unresolved reservation already owns it.
          const existing = pendingList().find(
            (item) => item.draft.revision === expectedRevision && !item.abandoned,
          );
          if (existing) return existing.id;
          if (cur.consumed) {
            throw new Error('saved draft revision changed before sending');
          }

          const opId = randomUuid();
          const frozen = cloneDraft(cur);
          const record: TrackedSendOperation = {
            id: opId,
            authEpoch,
            rootId,
            sessionId,
            draft: frozen,
            selection: selection && typeof selection === 'object' ? { ...selection } : {},
            status: 'reserved',
            receipt: null,
            abandoned: false,
            createdAt: Date.now(),
          };
          // Match native journal/write.rs: consuming a draft clears its content and marks it
          // consumed WITHOUT advancing revision, so held edits save against the same revision.
          const clearedDraft: SessionDraftState = {
            revision: cur.revision,
            text: '',
            attachments: [],
            quotes: [],
            ...(cur.mentions !== undefined ? { mentions: [] } : {}),
            ...(cur.replyTo !== undefined ? { replyTo: null } : {}),
            ...(cur.replyAutoMention !== undefined ? { replyAutoMention: null } : {}),
            consumed: true,
          };
          await persistAndPublish(clearedDraft, [...pendingList(), record], () => {
            state.sends.set(opId, record);
            state.drafts.set(skey, clearedDraft);
          });
          return opId;
        }),
      confirmSend: async (opId: string) => {
        await hydrateScope();
        const record = state.sends.get(opId);
        if (
          !record ||
          record.authEpoch !== authEpoch ||
          record.rootId !== rootId ||
          record.sessionId !== sessionId
        ) {
          throw new Error(`Unknown send operation: ${opId}`);
        }
        if (record.abandoned) {
          throw new Error('This send operation was abandoned.');
        }
        if (record.receipt && isKnownSendOutcome(record.receipt, sessionId)) {
          return {
            operationId: opId,
            reply: { reference: record.reference ?? opId, receipt: record.receipt },
          };
        }
        // If already prepared/dispatched, only observe the original receipt — never re-dispatch.
        if (record.status === 'dispatched' || record.status === 'unsettled') {
          const observed = await reconcileSend(record);
          if (observed && observed.receipt.kind !== 'not_recorded') {
            return { operationId: opId, reply: observed };
          }
          return {
            operationId: opId,
            reply: {
              reference: record.reference ?? opId,
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'unknown',
                  diagnostic: 'Send outcome is still unresolved on Host.',
                },
              },
            },
          };
        }

        const payload: Record<string, unknown> = {
          sessionId,
          message: record.draft.text,
          ...record.selection,
        };
        const attachmentIds = extractAttachmentIds(record.draft.attachments);
        if (attachmentIds.length > 0) {
          payload.attachments = attachmentIds;
        }
        if (record.draft.quotes.length > 0) {
          payload.quotes = record.draft.quotes;
        }
        const sendMentions = [...(record.draft.mentions ?? [])];
        if (
          typeof record.draft.replyTo === 'string' &&
          record.draft.replyTo.length > 0 &&
          typeof record.draft.replyAutoMention === 'string' &&
          record.draft.replyAutoMention.length > 0 &&
          !sendMentions.includes(record.draft.replyAutoMention)
        ) {
          sendMentions.push(record.draft.replyAutoMention);
        }
        if (sendMentions.length > 0) {
          payload.mentions = sendMentions;
        }
        if (typeof record.draft.replyTo === 'string' && record.draft.replyTo.length > 0) {
          payload.replyTo = record.draft.replyTo;
        }

        const rpc = await getLiveRpc();
        let wasPrepared = false;
        try {
          const reply = await rpc.mutateWithReceipt('agent', 'send', payload, {
            requestId: opId,
            onPrepared: async (reference) => {
              // Persist prepared reference BEFORE allowing confirm on the wire.
              await commitSendUpdate(opId, (current) => ({
                next: { ...current, reference, status: 'dispatched' },
              }));
              wasPrepared = true;
            },
          });
          const nextStatus = classifySendReceipt(reply.receipt, sessionId);
          await commitSendUpdate(opId, (current) => ({
            next:
              nextStatus === 'settled'
                ? null
                : {
                    ...current,
                    reference: reply.reference ?? current.reference,
                    receipt: reply.receipt,
                    status: nextStatus,
                  },
          }));
          return { operationId: opId, reply };
        } catch (cause) {
          if (cause instanceof HostMutationRejectedError) {
            if (!wasPrepared) {
              // Rejected during preparation before confirm: never dispatched on Host.
              // Mark abandoned locally without fabricating a Host execution receipt.
              await commitSendUpdate(opId, (current) => ({
                next: { ...current, abandoned: true, status: 'abandoned' },
              }));
            } else {
              await commitSendUpdate(opId, (current) => ({
                next: { ...current, status: 'unsettled' },
              }));
            }
            throw cause;
          }
          if (cause instanceof MutationUnsettledError) {
            await commitSendUpdate(opId, (current) => ({
              next: {
                ...current,
                ...(cause.reference !== undefined ? { reference: cause.reference } : {}),
                status: 'unsettled',
              },
            }));
            throw cause;
          }
          if (wasPrepared) {
            await commitSendUpdate(opId, (current) => ({
              next: { ...current, status: 'unsettled' },
            }));
          }
          throw cause;
        }
      },
      pending: async () => {
        await hydrateScope();
        assertLiveScope();
        return pendingList().map(toClientSendOperation);
      },
      retrySend: async (opId: string, selection: Record<string, unknown>) => {
        await hydrateScope();
        const initial = state.sends.get(opId);
        if (
          !initial ||
          initial.authEpoch !== authEpoch ||
          initial.rootId !== rootId ||
          initial.sessionId !== sessionId
        ) {
          throw new Error(`Unknown send operation: ${opId}`);
        }
        let cancelledProof = false;
        if (!isRetryableSend(initial)) {
          const queued = queuedSendInfo(initial);
          if (!queued) {
            throw new MutationUnsettledError(
              'Original send must be confirmed unsent before retrying.',
              initial.reference,
            );
          }
          // Check Host queue ledger OUTSIDE the storage commit chain so RPCs are never serialized.
          const delivery = await observeQueuedDelivery(opId, queued);
          if (delivery === 'cancelled') {
            cancelledProof = true;
          } else {
            throw new MutationUnsettledError(
              'Original send must be confirmed unsent before retrying.',
              initial.reference,
            );
          }
        }
        return commitScope(async () => {
          const prev = state.sends.get(opId);
          if (
            !prev ||
            prev.authEpoch !== authEpoch ||
            prev.rootId !== rootId ||
            prev.sessionId !== sessionId
          ) {
            throw new Error(`Unknown send operation: ${opId}`);
          }
          if (!isRetryableSend(prev) && !(cancelledProof && queuedSendInfo(prev) !== null)) {
            throw new MutationUnsettledError(
              'Original send must be confirmed unsent before retrying.',
              prev.reference,
            );
          }
          const newId = randomUuid();
          const nextRecord: TrackedSendOperation = {
            id: newId,
            authEpoch,
            rootId,
            sessionId,
            draft: cloneDraft(prev.draft),
            selection:
              selection && typeof selection === 'object' ? { ...selection } : prev.selection,
            status: 'reserved',
            receipt: null,
            abandoned: false,
            createdAt: Date.now(),
          };
          const nextSends = [...pendingList().filter((item) => item.id !== opId), nextRecord];
          await persistAndPublish(state.drafts.get(skey), nextSends, () => {
            state.sends.delete(opId);
            state.sends.set(newId, nextRecord);
          });
          return newId;
        });
      },
      restoreSend: (opId: string, expectedRevision: number) =>
        commitScope(async () => {
          const record = state.sends.get(opId);
          if (
            !record ||
            record.authEpoch !== authEpoch ||
            record.rootId !== rootId ||
            record.sessionId !== sessionId
          ) {
            throw new Error(`Unknown send operation: ${opId}`);
          }
          const cur = this.getOrInitDraft(state, skey);
          if (expectedRevision !== cur.revision) {
            throw new Error(
              `Draft revision conflict: expected ${expectedRevision}, actual ${cur.revision}`,
            );
          }
          // Match native journal/write.rs: merge the unsent draft with any unconsumed current
          // draft instead of overwriting newly typed text or attachments.
          const existingText = cur.consumed ? '' : cur.text;
          const nextAttachments: DraftAttachmentLike[] = cur.consumed ? [] : [...cur.attachments];
          const existingMentions = cur.consumed ? undefined : cur.mentions;
          const existingReplyTo = cur.consumed ? null : (cur.replyTo ?? null);
          const existingReplyAutoMention = cur.consumed ? null : (cur.replyAutoMention ?? null);
          const nextQuotes: unknown[] = cur.consumed ? [] : [...cur.quotes];

          const restoredText = record.draft.text;
          const nextText = !restoredText
            ? existingText
            : !existingText.trim() || existingText === restoredText
              ? restoredText
              : `${existingText}\n\n${restoredText}`;

          for (const attachment of record.draft.attachments) {
            const key = attachmentKey(attachment);
            if (!nextAttachments.some((existing) => attachmentKey(existing) === key)) {
              nextAttachments.push(attachment);
            }
          }

          let nextMentions: string[] | undefined;
          if (existingMentions !== undefined || record.draft.mentions !== undefined) {
            nextMentions = [...(existingMentions ?? [])];
            for (const mention of record.draft.mentions ?? []) {
              if (!nextMentions.includes(mention)) nextMentions.push(mention);
            }
          }

          for (const quote of record.draft.quotes) {
            if (!nextQuotes.some((existing) => jsonEqual(existing, quote))) {
              nextQuotes.push(quote);
            }
          }
          if (nextQuotes.length > 16) {
            throw new Error('restored draft exceeds the quote limit');
          }

          const hasReplyField = cur.replyTo !== undefined || record.draft.replyTo !== undefined;
          const nextReplyTo = existingReplyTo ?? record.draft.replyTo ?? null;
          const hasReplyAutoMentionField =
            cur.replyAutoMention !== undefined || record.draft.replyAutoMention !== undefined;
          const candidateReplyAutoMention = existingReplyTo
            ? existingReplyAutoMention
            : (record.draft.replyAutoMention ?? null);
          const nextReplyAutoMention =
            nextReplyTo &&
            candidateReplyAutoMention &&
            !(nextMentions ?? []).includes(candidateReplyAutoMention)
              ? candidateReplyAutoMention
              : null;

          const restored: SessionDraftState = {
            revision: cur.revision + 1,
            text: nextText,
            attachments: nextAttachments,
            quotes: nextQuotes,
            ...(nextMentions !== undefined ? { mentions: nextMentions } : {}),
            ...(hasReplyField ? { replyTo: nextReplyTo } : {}),
            ...(hasReplyAutoMentionField ? { replyAutoMention: nextReplyAutoMention } : {}),
            consumed: false,
          };
          const nextSends = pendingList().filter((item) => item.id !== opId);
          await persistAndPublish(restored, nextSends, () => {
            state.drafts.set(skey, restored);
            state.sends.delete(opId);
          });
          return cloneDraft(restored);
        }),
      dismissSend: (opId: string) =>
        commitScope(async () => {
          const record = state.sends.get(opId);
          if (
            record &&
            record.authEpoch === authEpoch &&
            record.rootId === rootId &&
            record.sessionId === sessionId
          ) {
            const nextSends = pendingList().filter((item) => item.id !== opId);
            await persistAndPublish(state.drafts.get(skey), nextSends, () => {
              state.sends.delete(opId);
            });
          }
        }),
      sendDelivery: async (opId: string) => {
        await hydrateScope();
        const record = state.sends.get(opId);
        if (!record) return 'unknown';
        const queued = queuedSendInfo(record);
        if (!queued) {
          if (isDispatchedTerminalSend(record.receipt, sessionId)) return 'delivered';
          return 'unknown';
        }
        return observeQueuedDelivery(opId, queued);
      },
      recover: async (opId: string) => {
        await hydrateScope();
        const record = state.sends.get(opId);
        if (
          !record ||
          record.authEpoch !== authEpoch ||
          record.rootId !== rootId ||
          record.sessionId !== sessionId
        ) {
          throw new Error(`Unknown send operation: ${opId}`);
        }
        const observed = await reconcileSend(record);
        if (observed) return observed;
        return {
          reference: record.reference ?? opId,
          receipt: record.receipt ?? { kind: 'not_recorded' },
        };
      },
      abandonUnprepared: (opId: string) =>
        commitScope(async () => {
          const record = state.sends.get(opId);
          if (
            !record ||
            record.authEpoch !== authEpoch ||
            record.rootId !== rootId ||
            record.sessionId !== sessionId
          ) {
            throw new Error(`Unknown send operation: ${opId}`);
          }
          if (record.status !== 'reserved') {
            throw new MutationUnsettledError(
              'Cannot abandon a send operation after dispatch.',
              record.reference,
            );
          }
          const updated: TrackedSendOperation = {
            ...record,
            abandoned: true,
            status: 'abandoned',
          };
          const nextSends = pendingList().map((item) => (item.id === opId ? updated : item));
          await persistAndPublish(state.drafts.get(skey), nextSends, () => {
            state.sends.set(opId, updated);
          });
          return toClientSendOperation(updated);
        }),
      findUpload: async (opId: string) => {
        assertLiveScope();
        const op = state.uploads.get(skey)?.get(opId);
        return op ? { ...op } : null;
      },
      recoverUpload: async (opId: string) => {
        assertLiveScope();
        const op = state.uploads.get(skey)?.get(opId);
        if (!op) throw new Error(`Unknown upload operation: ${opId}`);
        if (op.reference !== undefined && !op.receipt) {
          const rpc = await getLiveRpc();
          const observed = await rpc.readReceipt(op.reference);
          assertLiveScope();
          if (observed && observed.receipt.kind !== 'not_recorded') {
            op.receipt = observed.receipt;
            this.notifyUploads(state, skey);
          }
        }
        return op;
      },
      abandonUpload: async (opId: string) => {
        assertLiveScope();
        const op = state.uploads.get(skey)?.get(opId);
        if (!op) throw new Error(`Unknown upload operation: ${opId}`);
        op.abandoned = true;
        this.notifyUploads(state, skey);
        return op;
      },
      watchUploads: () => {
        if (state.disposed) {
          return {
            next: () => Promise.resolve(null),
            close() {},
          };
        }
        const queue: TrackedUploadOperation[][] = [];
        let closed = false;
        let waiter: ((value: TrackedUploadOperation[] | null) => void) | null = null;

        const push = (items: TrackedUploadOperation[]) => {
          if (closed) return;
          const snapshot = items.map((item) => ({ ...item }));
          if (waiter) {
            const resolve = waiter;
            waiter = null;
            resolve(snapshot);
          } else {
            queue.push(snapshot);
          }
        };

        let listeners = state.uploadListeners.get(skey);
        if (!listeners) {
          listeners = new Set();
          state.uploadListeners.set(skey, listeners);
        }
        const closeWatcher = () => {
          if (closed) return;
          closed = true;
          listeners?.delete(push);
          state.uploadClosers.delete(closeWatcher);
          if (waiter) {
            const resolve = waiter;
            waiter = null;
            resolve(null);
          }
        };
        listeners.add(push);
        state.uploadClosers.add(closeWatcher);
        // Emit initial snapshot so attachmentDraft exits its restoring state.
        const current = state.uploads.get(skey);
        push(current ? [...current.values()] : []);

        return {
          next() {
            if (queue.length > 0) return Promise.resolve(queue.shift()!);
            if (closed) return Promise.resolve(null);
            return new Promise<TrackedUploadOperation[] | null>((resolve) => {
              waiter = resolve;
            });
          },
          close: closeWatcher,
        };
      },
      uploadBrowserFiles: async (files: PickedBrowserFile[], onStatus?: UploadStatusCallback) => {
        const deferred: DeferredByteUploadFile[] = files.map((file) => ({
          name: file.name,
          mime: file.mimeType,
          readBytes: () => base64ToBytes(file.dataBase64),
        }));
        return uploadByteFiles(deferred, onStatus);
      },
      beginIntake: (input: WebIntakeInput): UploadIntakeStream => {
        const q = createAsyncQueueStream();
        if (input.kind === 'paste') {
          const unreadNames = (input.tooLarge ?? []).map((entry) => entry.name || 'attachment');
          const pushUnreadNotice = () => {
            if (unreadNames.length > 0) {
              q.push({
                kind: 'notice',
                error: `${unreadNames.join(', ')} (exceeds the browser size limit)`,
              });
            }
          };
          if (input.files.length > 0) {
            const deferred: DeferredByteUploadFile[] = input.files.map((file) => ({
              name: file.name || 'attachment',
              mime: file.mime || 'application/octet-stream',
              readBytes: () =>
                file.data instanceof Uint8Array ? file.data : new Uint8Array(file.data),
            }));
            // Emit any unread/tooLarge notice AFTER uploadByteFiles emits `reading` so
            // attachmentDraft.status('reading') does not clear the notice.
            void uploadByteFiles(deferred, (status) => q.push(status))
              .catch(() => {})
              .finally(() => {
                pushUnreadNotice();
                q.finish();
              });
          } else if (input.uris.length > 0) {
            q.push({ kind: 'text', text: input.uris.join('\n') });
            pushUnreadNotice();
            q.finish();
          } else {
            pushUnreadNotice();
            q.finish();
          }
        } else {
          q.finish();
        }
        return q.stream;
      },
      beginStagedUpload: (file: WebStagedFile): UploadIntakeStream => {
        const q = createAsyncQueueStream();
        // Capture bytes synchronously before the caller's finally block disposes the staged file.
        const captured = typeof file?.snapshot === 'function' ? file.snapshot() : null;
        if (captured) {
          void uploadByteFiles(
            [{ name: captured.name, mime: captured.mime, readBytes: () => captured.bytes }],
            (status) => q.push(status),
          )
            .catch(() => {})
            .finally(() => q.finish());
        } else {
          q.push({ kind: 'notice', error: 'The staged attachment is no longer available.' });
          q.finish();
        }
        return q.stream;
      },
      terminal: () => ({
        list: async () => [],
        pending: async () => [],
        recover: async () => null,
        abandon: async () => {},
        open: async () => {
          throw new Error('Integrated terminal requires the Maka Desktop app.');
        },
        resize: async () => {},
        write: async () => {},
        close: async () => {},
        watch: () => ({ next: async () => null, close: () => {} }),
      }),
    };
  }
}
