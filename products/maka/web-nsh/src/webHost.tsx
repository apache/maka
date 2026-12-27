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

import { batch, signal } from 'nsh';
import type { MirrorReply, MirrorRequest } from '../../../../plugins/shared/makaServer.ts';
import type { HostUpdateRequest } from '../../workbench/app/HostUpdates';
import {
  MakaServerApi,
  type DirectorySnapshot,
  type ServerHostEntry,
  type WhoAmI,
} from './lib/api';
import {
  base64ToBytes,
  bytesToBase64,
  contentDigest,
  decodeWorkspacePathLabel,
  svgToDataUri,
} from './lib/contentDigest';
import { collectCapturedFile } from './lib/fileCapture';
import {
  SessionOperationStore,
  stageWebIntake,
  type WebIntakeInput,
} from './lib/sessionOperations';
import {
  HostMutationRejectedError,
  HostOfflineError,
  MakaWebRpcClient,
  MutationUnsettledError,
  type MutationOperationReply,
  directoryAfterDisconnect,
  requireUpdateHost,
  jsonEqual,
  randomUuid,
} from './lib/webRpc';
import {
  browserStorageGet,
  browserStorageRemove,
  browserStorageSet,
  getBrowserLocale,
  getServerOrigin,
  openBrowserUrl,
  type PickedBrowserFile,
} from './webBridge';
export {
  AttachmentPicker,
  ComposerInput,
  MarkdownFileEditor,
  TerminalGrid,
  TerminalView,
  type ComposerInputProps,
  type ComposerInputRef,
  type ComposerInputState,
} from './webComponents';
export { workbenchLocales } from './webLocales';

export type RootInfo = {
  rootId: string;
  kind: 'local' | 'remote';
  connected: boolean;
  connecting?: boolean;
  state?: 'connected' | 'direct' | 'relay' | 'reconnecting' | 'offline';
  rttMs?: number | null;
  lastError?: string | null;
  admission?: string | null;
  name: string;
  hostFs: boolean;
  mirrored?: boolean;
  endpoints: string[];
};

type RpcStream<T> = {
  next(): Promise<T | null>;
  close(): Promise<void>;
};

const STORAGE_TOKEN_KEY = 'maka.web.token';
const STORAGE_RECENT_MODEL_KEY = 'maka.web.recentModel';
const STORAGE_RECENT_WORKSPACES_KEY = 'maka.web.recentWorkspaces';

const TOOL_IMAGE_PREFIX = 'asset:/tool-image/';
const ATTACHMENT_IMAGE_PREFIX = 'asset:/attachment-image/';
const REMOTE_IMAGE_PREFIX = 'asset:/remote-image/';
const IMAGE_PAGE_BYTES = 32 * 1024;
const ALLOWED_IMAGE_MIMES = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/avif',
]);
const SHA256_DIGEST_RE = /^sha256:[0-9a-f]{64}$/;

export function settingsSecretAttachments(
  endpoint: string,
  method: string,
  input: unknown,
  secret?: string | null,
): Record<string, string> | undefined {
  let required = false;
  let error = 'only Settings credential mutations accept a required secret';
  if (endpoint === 'web' && method === 'saveKey') {
    required = true;
    error = 'web.saveKey requires a secret';
  } else if (endpoint === 'settings' && (method === 'updateNetwork' || method === 'channelSave')) {
    const label = method === 'channelSave' ? 'channel' : 'network';
    const credential =
      input && typeof input === 'object' ? (input as { credential?: unknown }).credential : null;
    if (credential === 'replace') {
      required = true;
    } else if (credential !== 'keep' && credential !== 'delete') {
      throw new Error(`settings ${label} credential action is invalid`);
    }
    error = `settings.${method} accepts a required secret only when replacing its credential`;
  } else if (
    (endpoint === 'settings' &&
      (method === 'saveCredential' || method === 'saveUsageCredential')) ||
    (endpoint === 'agent' && method === 'saveGitHubToken')
  ) {
    required = true;
  }
  const hasSecret = typeof secret === 'string';
  if (required && hasSecret) return { secret };
  if (!required && !hasSecret) return undefined;
  throw new Error(error);
}

export function isHostOperationSettled(
  receipt: MutationOperationReply['receipt'] | null,
  cleanupError: string | null = null,
  wireCleanupConfirmed = false,
): boolean {
  if (cleanupError !== null) return false;
  if (!receipt || receipt.kind !== 'recorded') return false;
  const outcomeKnown =
    receipt.outcome.kind === 'returned' || receipt.outcome.kind === 'not_executed';
  if (!outcomeKnown) return false;
  if (receipt.cleanup) return receipt.cleanup.kind === 'confirmed';
  return wireCleanupConfirmed;
}

function decodeBase64UrlJson(encoded: string): Record<string, unknown> {
  const padded = encoded.replace(/-/g, '+').replace(/_/g, '/');
  const padLen = (4 - (padded.length % 4)) % 4;
  const bytes = base64ToBytes(padded + '='.repeat(padLen));
  const parsed = JSON.parse(new TextDecoder().decode(bytes)) as unknown;
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error('Invalid image asset selector.');
  }
  return parsed as Record<string, unknown>;
}

async function resolveHostImageUri(
  rpc: Pick<MakaWebRpcClient, 'query' | 'openSubscription'>,
  uri: string,
): Promise<string> {
  if (uri.startsWith(REMOTE_IMAGE_PREFIX)) {
    const read = decodeBase64UrlJson(uri.slice(REMOTE_IMAGE_PREFIX.length));
    const sub = await rpc.openSubscription('agent', 'readRemoteImage', read);
    try {
      const captured = await collectCapturedFile(sub, {
        createImageUri: async (mimeType, bytes) =>
          `data:${mimeType};base64,${bytesToBase64(bytes)}`,
      });
      const meta = captured.metadata() as { kind?: string; uri?: string } | null;
      if (meta?.kind !== 'image' || typeof meta.uri !== 'string') {
        throw new Error('Remote image preview could not be loaded.');
      }
      return meta.uri;
    } finally {
      sub.close();
    }
  }
  let method: 'toolImage' | 'attachmentImage';
  let read: Record<string, unknown>;
  let expectedKeys: string[];
  if (uri.startsWith(TOOL_IMAGE_PREFIX)) {
    method = 'toolImage';
    read = decodeBase64UrlJson(uri.slice(TOOL_IMAGE_PREFIX.length));
    expectedKeys = ['through', 'position'];
  } else if (uri.startsWith(ATTACHMENT_IMAGE_PREFIX)) {
    method = 'attachmentImage';
    read = decodeBase64UrlJson(uri.slice(ATTACHMENT_IMAGE_PREFIX.length));
    expectedKeys = ['source'];
  } else {
    return uri;
  }

  let totalBytes: number | null = null;
  let mimeType: string | null = null;
  let digest: string | null = null;
  let combined: Uint8Array | null = null;
  let offset = 0;

  for (;;) {
    const page = (await rpc.query('agent', method, { ...read, offset })) as Record<
      string,
      unknown
    > | null;
    if (
      !page ||
      typeof page !== 'object' ||
      page.kind !== 'ready' ||
      page.offset !== offset ||
      typeof page.totalBytes !== 'number' ||
      !Number.isInteger(page.totalBytes) ||
      page.totalBytes <= 0 ||
      offset >= page.totalBytes ||
      typeof page.mimeType !== 'string' ||
      !ALLOWED_IMAGE_MIMES.has(page.mimeType) ||
      typeof page.digest !== 'string' ||
      !SHA256_DIGEST_RE.test(page.digest) ||
      typeof page.data !== 'string' ||
      page.data.length > 43692
    ) {
      throw new Error('The original image could not be verified.');
    }
    for (const key of expectedKeys) {
      if (!jsonEqual(page[key], read[key])) {
        throw new Error('The original image could not be verified.');
      }
    }
    if (totalBytes === null) {
      totalBytes = page.totalBytes;
      mimeType = page.mimeType;
      digest = page.digest;
      combined = new Uint8Array(totalBytes);
    } else if (
      page.totalBytes !== totalBytes ||
      page.mimeType !== mimeType ||
      page.digest !== digest
    ) {
      throw new Error('The original image could not be verified.');
    }
    const chunk = base64ToBytes(page.data);
    const expectedLen = Math.min(IMAGE_PAGE_BYTES, totalBytes - offset);
    if (chunk.byteLength !== expectedLen) {
      throw new Error('The original image page has an invalid length.');
    }
    combined!.set(chunk, offset);
    offset += chunk.byteLength;
    if (offset === totalBytes) {
      if (contentDigest(combined!) !== digest) {
        throw new Error('The original image digest does not match.');
      }
      return `data:${mimeType};base64,${bytesToBase64(combined!)}`;
    }
  }
}

function createIdleSubscription<T>(): RpcStream<T> {
  let closed = false;
  let waiter: ((value: T | null) => void) | null = null;
  return {
    next() {
      if (closed) return Promise.resolve(null);
      return new Promise<T | null>((resolve) => {
        waiter = resolve;
      });
    },
    async close() {
      if (closed) return;
      closed = true;
      if (waiter) {
        const resolve = waiter;
        waiter = null;
        resolve(null);
      }
    },
  };
}

type TrackedHostOperationKind = 'control' | 'setting' | 'mutation';

type TrackedHostOperation = {
  id: string;
  kind: TrackedHostOperationKind;
  authEpoch: number;
  rootId: string;
  endpoint: string;
  method: string;
  correlation: unknown;
  reference?: unknown;
  receipt: MutationOperationReply['receipt'] | null;
  outerCleanupError?: string | null;
  inFlight: boolean;
  abandoned: boolean;
};

type TrackedRootWrite = {
  authEpoch: number;
  rootId: string;
  operationId: string;
  endpoint: string;
  method: string;
  input: unknown;
  reference?: unknown;
  confirmed: boolean;
  settledReply?: { kind: 'returned'; value: unknown } | { kind: 'rejected'; error: string };
};

class WebHostRuntime {
  readonly whoami = signal<WhoAmI | null>(null);
  readonly directory = signal<DirectorySnapshot | null>(null);
  readonly activeRootId = signal<string | null>(null);
  readonly locale = signal('en');
  readonly authRevision = signal(0);

  private authAttemptSeq = 0;
  private authCommitChain: Promise<void> = Promise.resolve();
  private origin = '';
  private token = '';
  private api: MakaServerApi | null = null;
  private readonly rpcPool = new Map<string, Promise<MakaWebRpcClient>>();
  private readonly liveClients = new Map<string, MakaWebRpcClient>();
  private readonly admissionCounter = new Map<string, number>();
  private readonly rootWrites = new Map<string, TrackedRootWrite>();
  private readonly hostOperations = new Map<string, TrackedHostOperation>();
  private readonly sessionOps = new SessionOperationStore({
    get: (key) => browserStorageGet(key, true),
    set: (key, value) => browserStorageSet(key, value, true),
    remove: (key) => browserStorageRemove(key, true),
  });
  private authScope = 'anon';
  private serverConsoleOpener: ((section?: 'fleet' | 'config' | 'storage') => void) | null = null;
  private readonly rootSelectionListeners = new Set<(rootId: string) => void>();

  selectComputer(rootId: string) {
    this.activeRootId.set(rootId);
    for (const listener of this.rootSelectionListeners) listener(rootId);
  }

  onSelectComputer(listener: (rootId: string) => void): () => void {
    this.rootSelectionListeners.add(listener);
    return () => this.rootSelectionListeners.delete(listener);
  }
  private readonly uiModuleLoaders = new Map<string, () => Promise<unknown>>();
  private uiCatalogProvider: (() => unknown) | null = null;
  private readonly recentModelByRoot = new Map<string, unknown>();
  private readonly recentWorkspacesByRoot = new Map<string, { path: string }[]>();

  private async readRecentModel(rootId: string): Promise<unknown> {
    if (this.recentModelByRoot.has(rootId)) return this.recentModelByRoot.get(rootId) ?? null;
    try {
      const savedModel = await browserStorageGet(`${STORAGE_RECENT_MODEL_KEY}:${rootId}`);
      const parsed = savedModel ? JSON.parse(savedModel) : null;
      this.recentModelByRoot.set(rootId, parsed);
      return parsed;
    } catch {
      this.recentModelByRoot.set(rootId, null);
      return null;
    }
  }

  private async writeRecentModel(rootId: string, value: unknown): Promise<unknown> {
    this.recentModelByRoot.set(rootId, value);
    await browserStorageSet(`${STORAGE_RECENT_MODEL_KEY}:${rootId}`, JSON.stringify(value));
    return value;
  }

  private async readRecentWorkspaces(rootId: string): Promise<{ path: string }[]> {
    const cached = this.recentWorkspacesByRoot.get(rootId);
    if (cached) return cached;
    try {
      const savedWs = await browserStorageGet(`${STORAGE_RECENT_WORKSPACES_KEY}:${rootId}`);
      const parsed = savedWs ? JSON.parse(savedWs) : [];
      const list = Array.isArray(parsed)
        ? parsed
            .map((item) =>
              typeof item === 'string'
                ? { path: item }
                : item &&
                    typeof item === 'object' &&
                    typeof (item as { path?: unknown }).path === 'string'
                  ? { path: (item as { path: string }).path }
                  : null,
            )
            .filter((item): item is { path: string } => item !== null)
        : [];
      this.recentWorkspacesByRoot.set(rootId, list);
      return list;
    } catch {
      this.recentWorkspacesByRoot.set(rootId, []);
      return [];
    }
  }

  private async writeRecentWorkspace(rootId: string, path: string): Promise<{ path: string }[]> {
    const existing = await this.readRecentWorkspaces(rootId);
    const next = [{ path }, ...existing.filter((item) => item.path !== path)].slice(0, 12);
    this.recentWorkspacesByRoot.set(rootId, next);
    await browserStorageSet(`${STORAGE_RECENT_WORKSPACES_KEY}:${rootId}`, JSON.stringify(next));
    return next;
  }

  registerUiModule(packageId: string, loader: () => Promise<unknown>) {
    this.uiModuleLoaders.set(packageId, loader);
  }

  setUiCatalogProvider(provider: () => unknown) {
    this.uiCatalogProvider = provider;
  }

  async initialize(origin: string) {
    this.origin = origin.replace(/\/+$/, '');
    this.locale.set(await getBrowserLocale());
    // Restore persisted credential without rewriting or downgrading its storage location.
    let savedToken: string | null = null;
    try {
      const sessionToken = await browserStorageGet(STORAGE_TOKEN_KEY, true);
      const persistedToken = await browserStorageGet(STORAGE_TOKEN_KEY, false);
      savedToken = sessionToken ?? persistedToken;
    } catch {
      savedToken = null;
    }
    if (savedToken) {
      try {
        await this.activateToken(savedToken);
      } catch {
        // Leave signed out if stored credential was revoked or expired.
      }
    }
  }

  private runAuthCommit<T>(action: () => Promise<T>): Promise<T> {
    const result = this.authCommitChain.catch(() => {}).then(action);
    this.authCommitChain = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  private commitSignedInSync(
    clean: string,
    client: MakaServerApi,
    info: WhoAmI,
    dir: DirectorySnapshot,
  ): WhoAmI {
    batch(() => {
      this.authRevision.update((v) => v + 1);
      this.closeAllRpc();
      this.rootWrites.clear();
      this.hostOperations.clear();
      this.sessionOps.clearAll();
      this.token = clean;
      this.authScope = contentDigest(new TextEncoder().encode(clean)).slice(7, 23);
      this.api = client;
      this.directory.set(dir);
      if (dir.hosts.length > 0) {
        const online = dir.hosts.find((h) => h.online && h.revokedAtMs === null);
        this.activeRootId.set((online ?? dir.hosts[0])!.rootId);
      } else {
        this.activeRootId.set(null);
      }
      this.whoami.set(info);
    });
    return info;
  }

  private async activateToken(token: string): Promise<WhoAmI> {
    const clean = token.trim();
    const attempt = ++this.authAttemptSeq;
    const client = new MakaServerApi(clean);
    const info = await client.whoami();
    if (attempt !== this.authAttemptSeq) {
      throw new HostOfflineError('disconnected', 'Authentication session changed.');
    }
    const dir = await client.directory();
    return this.runAuthCommit(async () => {
      if (attempt !== this.authAttemptSeq) {
        throw new HostOfflineError('disconnected', 'Authentication session changed.');
      }
      return this.commitSignedInSync(clean, client, info, dir);
    });
  }

  async signIn(token: string, persist = true): Promise<WhoAmI> {
    const clean = token.trim();
    const attempt = ++this.authAttemptSeq;
    const client = new MakaServerApi(clean);
    // Validate identity and initial directory BEFORE touching storage or runtime state.
    const info = await client.whoami();
    if (attempt !== this.authAttemptSeq) {
      throw new HostOfflineError('disconnected', 'Authentication session changed.');
    }
    const dir = await client.directory();
    return this.runAuthCommit(async () => {
      if (attempt !== this.authAttemptSeq) {
        throw new HostOfflineError('disconnected', 'Authentication session changed.');
      }
      // Clear the non-selected store first, install the candidate token last, and immediately
      // publish synchronously so persisted credentials and runtime identity never diverge.
      if (persist) {
        await browserStorageRemove(STORAGE_TOKEN_KEY, true);
        await browserStorageSet(STORAGE_TOKEN_KEY, clean, false);
      } else {
        await browserStorageRemove(STORAGE_TOKEN_KEY, false);
        await browserStorageSet(STORAGE_TOKEN_KEY, clean, true);
      }
      return this.commitSignedInSync(clean, client, info, dir);
    });
  }

  setServerConsoleOpener(opener: ((section?: 'fleet' | 'config' | 'storage') => void) | null) {
    this.serverConsoleOpener = opener;
  }

  openServerConsole(section?: 'fleet' | 'config' | 'storage'): boolean {
    if (!this.serverConsoleOpener) return false;
    this.serverConsoleOpener(section);
    return true;
  }

  async signOut(): Promise<void> {
    this.authAttemptSeq += 1;
    await this.runAuthCommit(async () => {
      // Clear persisted credentials from both stores before reporting a completed sign-out;
      // if either store refuses deletion, propagate the error so reload cannot silently resurrect it.
      await Promise.all([
        browserStorageRemove(STORAGE_TOKEN_KEY, true),
        browserStorageRemove(STORAGE_TOKEN_KEY, false),
      ]);
      batch(() => {
        this.authRevision.update((v) => v + 1);
        this.closeAllRpc();
        this.rootWrites.clear();
        this.hostOperations.clear();
        this.sessionOps.clearAll();
        this.authScope = 'anon';
        this.token = '';
        this.api = null;
        this.whoami.set(null);
        this.directory.set(null);
        this.activeRootId.set(null);
      });
    });
  }

  apiClient(): MakaServerApi | null {
    return this.api;
  }

  currentToken(): string {
    return this.token;
  }

  currentOrigin(): string {
    return this.origin;
  }

  private closeAllRpc() {
    for (const client of this.liveClients.values()) client.close();
    this.liveClients.clear();
    this.rpcPool.clear();
  }

  async refreshDirectory(): Promise<DirectorySnapshot | null> {
    const api = this.api;
    const epoch = this.authRevision();
    if (!api) return null;
    const dir = await api.directory();
    if (epoch !== this.authRevision()) return null;
    this.directory.set(dir);
    if (!this.activeRootId() && dir.hosts.length > 0) {
      const online = dir.hosts.find((h) => h.online && h.revokedAtMs === null);
      this.activeRootId.set((online ?? dir.hosts[0])!.rootId);
    }
    return dir;
  }

  async hostUpdate(
    target: { authRevision: number; rootId: string; peerId: string },
    request: HostUpdateRequest,
  ) {
    requireUpdateHost(
      target.authRevision === this.authRevision() ? this.directory() : null,
      target,
    );
    const rpc = await this.getRpc(target.rootId);
    return rpc.hostUpdate(request);
  }

  async getRpc(rootId: string): Promise<MakaWebRpcClient> {
    const epoch = this.authRevision();
    const live = this.liveClients.get(rootId);
    if (live) return live;
    const pending = this.rpcPool.get(rootId);
    if (pending) return pending;
    const api = this.api;
    if (!api) throw new HostOfflineError('disconnected', 'Sign in to connect.');
    const host = this.directory()?.hosts.find((h) => h.rootId === rootId);
    let client: MakaWebRpcClient | null = null;
    let invalidated = false;
    let promise!: Promise<MakaWebRpcClient>;
    const releasePool = () => {
      if (this.rpcPool.get(rootId) === promise) this.rpcPool.delete(rootId);
    };
    const invalidate = () => {
      if (epoch !== this.authRevision()) return;
      if (client === null) {
        invalidated = true;
        releasePool();
        return;
      }
      if (this.liveClients.get(rootId) !== client) return;
      this.liveClients.delete(rootId);
      releasePool();
    };
    promise = MakaWebRpcClient.connect(api, rootId, {
      origin: this.origin,
      onDisconnect: (error) => {
        invalidate();
        if (epoch === this.authRevision()) {
          this.directory.set(directoryAfterDisconnect(this.directory(), host, error));
        }
      },
      onInvalidate: () => invalidate(),
    })
      .then((liveClient) => {
        client = liveClient;
        if (epoch !== this.authRevision()) {
          liveClient.close();
          throw new HostOfflineError('disconnected', 'Signed out while connecting.');
        }
        if (invalidated) {
          liveClient.close();
          throw new HostOfflineError('disconnected', 'Connection to computer closed.');
        }
        this.liveClients.set(rootId, liveClient);
        releasePool();
        this.admissionCounter.set(rootId, (this.admissionCounter.get(rootId) ?? 0) + 1);
        return liveClient;
      })
      .catch((err) => {
        if (epoch === this.authRevision()) releasePool();
        throw err;
      });
    this.rpcPool.set(rootId, promise);
    return promise;
  }

  listRoots(): RootInfo[] {
    const dir = this.directory();
    if (!dir) return [];
    return dir.hosts
      .filter((h) => h.revokedAtMs === null)
      .map((h: ServerHostEntry) => ({
        rootId: h.rootId,
        kind: 'remote' as const,
        connected: h.online,
        connecting: this.rpcPool.has(h.rootId),
        state: h.online ? 'connected' : 'offline',
        rttMs: null,
        lastError: null,
        admission: String(this.admissionCounter.get(h.rootId) ?? (h.online ? 1 : 0)),
        name: h.displayName || h.rootId.slice(0, 12),
        hostFs: false,
        mirrored: true,
        endpoints: h.online
          ? [
              'agent',
              'settings',
              'authentication',
              'setup',
              'skills',
              'terminal',
              'web',
              'receipts',
            ]
          : [],
      }));
  }

  async readMirror(request: MirrorRequest): Promise<MirrorReply> {
    if (!this.api) {
      return { kind: 'unavailable', reason: 'Not signed in.' } as unknown as MirrorReply;
    }
    return this.api.mirrorReader()(request);
  }

  async uploadFileAttachment(rootId: string, sessionId: string, file: PickedBrowserFile) {
    const rpc = await this.getRpc(rootId);
    const bytes = base64ToBytes(file.dataBase64);
    const digest = contentDigest(bytes);
    return rpc.agentMutate(
      'uploadAttachment',
      { sessionId, name: file.name, bytes: bytes.byteLength, digest },
      undefined,
      undefined,
      { file: bytes },
    );
  }

  loadUiModule(moduleId: string, packageId: string): Promise<unknown> {
    const loader = this.uiModuleLoaders.get(packageId) ?? this.uiModuleLoaders.get(moduleId);
    if (!loader) {
      return Promise.reject(new Error('Web UI plugin module not registered: ' + packageId));
    }
    return loader();
  }

  readUiCatalog(): unknown {
    if (this.uiCatalogProvider) return this.uiCatalogProvider();
    return { source: { kind: 'web', revision: '0' }, instances: [] };
  }

  createScopedHost(targetRootId?: string): Record<string, unknown> {
    const resolveRoot = () => {
      const id = targetRootId ?? this.activeRootId();
      if (!id) throw new HostOfflineError('disconnected', 'No active computer selected.');
      return id;
    };

    const query = async (endpoint: string, method: string, input: unknown) => {
      const rpc = await this.getRpc(resolveRoot());
      return rpc.query(endpoint, method, input);
    };

    const mutate = async (
      endpoint: string,
      method: string,
      input: unknown,
      onProgress?: (value: unknown) => void,
    ) => {
      const rpc = await this.getRpc(resolveRoot());
      return rpc.mutate(endpoint, method, input, onProgress);
    };

    const subscribe = async (endpoint: string, method: string, input: unknown) => {
      if (endpoint === 'management' && method === 'watch') {
        return createIdleSubscription();
      }
      const rpc = await this.getRpc(resolveRoot());
      return rpc.openSubscription(endpoint, method, input);
    };

    const toClientHostOperation = (item: TrackedHostOperation) => ({
      id: item.id,
      host: { stateDomain: 'web', deployment: item.rootId, revision: 0 },
      endpoint: item.endpoint,
      method: item.method,
      sessionId: null,
      correlation: item.correlation,
      abandoned: item.abandoned,
      reference: item.reference ?? null,
      receipt: item.receipt,
    });

    const beginTrackedMutation = async (
      kind: TrackedHostOperationKind,
      endpoint: string,
      method: string,
      input: unknown,
      utf8Attachments?: Record<string, string>,
    ) => {
      const rootId = resolveRoot();
      const epoch = this.authRevision();
      const operationId = randomUuid();
      const rpc = await this.getRpc(rootId);
      const tracked: TrackedHostOperation = {
        id: operationId,
        kind,
        authEpoch: epoch,
        rootId,
        endpoint,
        method,
        correlation: input,
        receipt: null,
        inFlight: true,
        abandoned: false,
      };
      const handle = await rpc.openMutation(endpoint, method, input, {
        requestId: operationId,
        utf8Attachments,
        onPrepared: (reference) => {
          if (epoch !== this.authRevision()) return;
          tracked.reference = reference;
          this.hostOperations.set(operationId, tracked);
        },
        onSettled: (reply, cleanupError, wireCleanupConfirmed, wireCleanupError) => {
          tracked.inFlight = false;
          if (epoch !== this.authRevision()) return;
          tracked.reference = reply.reference ?? tracked.reference;
          tracked.receipt = reply.receipt;
          tracked.outerCleanupError = wireCleanupError;
          if (isHostOperationSettled(reply.receipt, cleanupError, wireCleanupConfirmed)) {
            this.hostOperations.delete(operationId);
          } else {
            this.hostOperations.set(operationId, tracked);
          }
        },
      });
      return {
        operationId: handle.operationId,
        async next() {
          try {
            const event = await handle.next();
            if (event === null || event.kind === 'not_dispatched' || event.kind === 'finished') {
              tracked.inFlight = false;
            }
            return event;
          } catch (cause) {
            tracked.inFlight = false;
            throw cause;
          }
        },
        cancel: () => handle.cancel(),
      };
    };

    const pendingFor = (kind: TrackedHostOperationKind) => {
      const rootId = resolveRoot();
      const epoch = this.authRevision();
      const out = [];
      for (const item of this.hostOperations.values()) {
        if (item.authEpoch === epoch && item.rootId === rootId && item.kind === kind) {
          out.push(toClientHostOperation(item));
        }
      }
      return out;
    };

    const recoverFor = async (kind: TrackedHostOperationKind, id: string) => {
      const rootId = resolveRoot();
      const epoch = this.authRevision();
      const item = this.hostOperations.get(id);
      if (!item || item.authEpoch !== epoch || item.rootId !== rootId || item.kind !== kind) {
        throw new Error(`Unknown ${kind} operation: ${id}`);
      }
      if (item.reference === undefined) {
        return {
          reference: id,
          receipt: item.receipt ?? { kind: 'not_recorded' },
        };
      }
      const rpc = await this.getRpc(rootId);
      const observed = await rpc.readReceipt(item.reference);
      if (!observed) {
        throw new Error('Operation receipt recovery is unavailable on this Host.');
      }
      const receiptCleanupError =
        observed.receipt.kind === 'recorded' && observed.receipt.cleanup?.kind === 'failed'
          ? observed.receipt.cleanup.diagnostic
          : null;
      const cleanupError = item.outerCleanupError ?? receiptCleanupError;
      if (observed.receipt.kind !== 'not_recorded') {
        item.receipt = observed.receipt;
        if (!item.inFlight && isHostOperationSettled(observed.receipt, cleanupError)) {
          this.hostOperations.delete(id);
        }
      }
      if (cleanupError !== null) {
        throw new MutationUnsettledError(cleanupError, observed.reference ?? item.reference);
      }
      return observed;
    };

    const dismissFor = (kind: TrackedHostOperationKind, id: string) => {
      const item = this.hostOperations.get(id);
      if (item && item.authEpoch === this.authRevision() && item.kind === kind) {
        this.hostOperations.delete(id);
      }
    };

    const recordedMutation = async (
      kind: TrackedHostOperationKind,
      endpoint: string,
      method: string,
      input: unknown,
      utf8Attachments?: Record<string, string>,
    ) => {
      const rootId = resolveRoot();
      const epoch = this.authRevision();
      const operationId = randomUuid();
      const rpc = await this.getRpc(rootId);
      const tracked: TrackedHostOperation = {
        id: operationId,
        kind,
        authEpoch: epoch,
        rootId,
        endpoint,
        method,
        correlation: input,
        receipt: null,
        inFlight: true,
        abandoned: false,
      };
      try {
        const { reply, cleanupError, wireCleanupError, wireCleanupConfirmed } =
          await rpc.executeMutation(endpoint, method, input, {
            requestId: operationId,
            utf8Attachments,
            onPrepared: (reference) => {
              if (epoch !== this.authRevision()) return;
              tracked.reference = reference;
              this.hostOperations.set(operationId, tracked);
            },
          });
        tracked.inFlight = false;
        tracked.reference = reply.reference ?? tracked.reference;
        tracked.receipt = reply.receipt;
        tracked.outerCleanupError = wireCleanupError;
        if (epoch === this.authRevision()) {
          if (isHostOperationSettled(reply.receipt, cleanupError, wireCleanupConfirmed)) {
            this.hostOperations.delete(operationId);
          } else {
            this.hostOperations.set(operationId, tracked);
          }
        }
        if (cleanupError !== null) {
          throw new MutationUnsettledError(cleanupError, reply.reference ?? operationId);
        }
        return { operationId, reply };
      } catch (cause) {
        tracked.inFlight = false;
        throw cause;
      }
    };

    const getOrCreateSessionScope = (sessionId: string) => {
      const rootId = resolveRoot();
      const scopeEpoch = this.authRevision();
      return this.sessionOps.createSessionScope({
        authScope: this.authScope,
        authEpoch: scopeEpoch,
        rootId,
        sessionId,
        getRpc: async () => {
          if (scopeEpoch !== this.authRevision()) {
            throw new HostOfflineError('disconnected', 'Authentication session changed.');
          }
          return this.getRpc(rootId);
        },
      });
    };

    const runtime = this;
    const scoped: Record<string, unknown> = {
      get rootId() {
        return targetRootId ?? '__web__';
      },
      restored: null,
      localFolderPicker: false,
      uiScaleSupported: false,
      uiScaleFactor: () => 1,
      get systemLocale() {
        return runtime.locale();
      },
      initialSession: null,
      hasService: (name: string) =>
        [
          'agent',
          'settings',
          'authentication',
          'setup',
          'skills',
          'terminal',
          'web',
          'receipts',
        ].includes(name),
      refresh: async () => {},
      query,
      mutate,
      subscribe,
      mutation: (endpoint: string, method: string, input: unknown) =>
        recordedMutation('mutation', endpoint, method, input),
      beginMutation: (endpoint: string, method: string, input: unknown) =>
        beginTrackedMutation('mutation', endpoint, method, input),
      settingsMutation: (
        endpoint: string,
        method: string,
        input: unknown,
        secret?: string | null,
      ) =>
        recordedMutation(
          'setting',
          endpoint,
          method,
          input,
          settingsSecretAttachments(endpoint, method, input, secret),
        ),
      beginSetting: (endpoint: string, method: string, input: unknown, secret?: string | null) =>
        beginTrackedMutation(
          'setting',
          endpoint,
          method,
          input,
          settingsSecretAttachments(endpoint, method, input, secret),
        ),
      recoverSetting: (id: string) => recoverFor('setting', id),
      abandonSetting: async (id: string) => dismissFor('setting', id),
      pendingSettings: async () => pendingFor('setting'),
      control: (method: string, input: unknown, content?: string) =>
        recordedMutation(
          'control',
          'agent',
          method,
          input,
          method === 'saveFile' && typeof content === 'string' ? { content } : undefined,
        ),
      beginControl: (method: string, input: unknown) =>
        beginTrackedMutation('control', 'agent', method, input),
      recoverControl: (id: string) => recoverFor('control', id),
      abandonControl: async (id: string) => dismissFor('control', id),
      dismissControl: async (id: string) => dismissFor('control', id),
      pendingControls: async () => pendingFor('control'),
      readFile: async (input: unknown) => {
        const sub = await subscribe('agent', 'readFile', input);
        const expectedVersion =
          input && typeof input === 'object' && 'expectedVersion' in input
            ? (input as { expectedVersion?: string | null }).expectedVersion
            : null;
        return {
          readFile: () =>
            collectCapturedFile(sub, {
              expectedVersion,
              createImageUri: async (mimeType, bytes) =>
                `data:${mimeType};base64,${bytesToBase64(bytes)}`,
            }),
          close: () => sub.close(),
        };
      },
      saveFile: (input: unknown, content?: string) =>
        recordedMutation(
          'control',
          'agent',
          'saveFile',
          input,
          typeof content === 'string' ? { content } : undefined,
        ),
      assetUri: (uri: string) => uri,
      resolveImageUri: async (uri: string) => {
        const rpc = await this.getRpc(resolveRoot());
        return resolveHostImageUri(rpc, uri);
      },
      openBrowser: (url: string) => openBrowserUrl(url),
      pdfViewerOrigin: () => getServerOrigin(),
      loadDiagramSvg: () => import('../../workbench/app/mermaid'),
      diagramImage: async (svg: string) => svgToDataUri(svg),
      pathLabel: (path: unknown) => decodeWorkspacePathLabel(path),
      recentModel: async () => this.readRecentModel(resolveRoot()),
      setRecentModel: async (value: unknown) => this.writeRecentModel(resolveRoot(), value),
      recentWorkspaces: async () => this.readRecentWorkspaces(resolveRoot()),
      setRecentWorkspace: async (path: string) => this.writeRecentWorkspace(resolveRoot(), path),
      listRoots: async () => this.listRoots(),
      preferredRootId: () => this.activeRootId(),
      onSelectRoot: (listener: (rootId: string) => void) => this.onSelectComputer(listener),
      openServerConsole: (section?: 'fleet' | 'config' | 'storage') =>
        this.openServerConsole(section),
      scopeRoot: async (rootId: string) => this.createScopedHost(rootId),
      rootRecentModel: async (rootId: string) => this.readRecentModel(rootId),
      rootQuery: async (rootId: string, endpoint: string, method: string, input: unknown) => {
        const rpc = await this.getRpc(rootId);
        return rpc.query(endpoint, method, input);
      },
      rootSubscribe: async (rootId: string, endpoint: string, method: string, input: unknown) => {
        const rpc = await this.getRpc(rootId);
        return rpc.openSubscription(endpoint, method, input);
      },
      rootMutate: async (
        rootId: string,
        operationId: string,
        endpoint: string,
        method: string,
        input: unknown,
      ) => {
        const epoch = this.authRevision();
        const key = `${epoch}:${operationId}`;
        const rpc = await this.getRpc(rootId);
        let record = this.rootWrites.get(key);

        // If this operation already settled, return the cached terminal reply without re-dispatch.
        if (record?.settledReply) {
          return record.settledReply;
        }

        // If the Host previously prepared/confirmed this operation, inspect its original receipt
        // before ever considering re-dispatch so we never create duplicate sessions/writes.
        if (record?.reference !== undefined) {
          const observed: MutationOperationReply | null = await rpc.readReceipt(record.reference);
          if (observed && observed.receipt.kind === 'recorded') {
            const cleanup = observed.receipt.cleanup;
            if (cleanup?.kind === 'failed') {
              throw new MutationUnsettledError(cleanup.diagnostic, record.reference);
            }
            if (cleanup?.kind !== 'confirmed') {
              throw new MutationUnsettledError(
                'Host mutation cleanup is unconfirmed.',
                record.reference,
              );
            }
            const outcome = observed.receipt.outcome;
            if (outcome.kind === 'returned') {
              const settled =
                outcome.result.kind === 'success'
                  ? ({ kind: 'returned', value: outcome.result.value } as const)
                  : ({ kind: 'rejected', error: outcome.result.diagnostic } as const);
              record.settledReply = settled;
              this.rootWrites.delete(key);
              return settled;
            }
            if (outcome.kind === 'not_executed') {
              const settled = {
                kind: 'rejected',
                error: 'Action was not executed by Host.',
              } as const;
              record.settledReply = settled;
              this.rootWrites.delete(key);
              return settled;
            }
          }
          if (record.confirmed) {
            throw new MutationUnsettledError(
              'Action outcome is still unresolved on Host.',
              record.reference,
            );
          }
        }

        if (!record) {
          record = {
            authEpoch: epoch,
            rootId,
            operationId,
            endpoint,
            method,
            input,
            confirmed: false,
          };
          this.rootWrites.set(key, record);
        }

        try {
          const value = await rpc.mutate(
            endpoint,
            method,
            input,
            undefined,
            undefined,
            undefined,
            operationId,
            (reference) => {
              record!.reference = reference;
              record!.confirmed = true;
            },
          );
          const settled = { kind: 'returned', value } as const;
          record.settledReply = settled;
          this.rootWrites.delete(key);
          return settled;
        } catch (cause) {
          if (cause instanceof HostMutationRejectedError) {
            const settled = { kind: 'rejected', error: cause.message } as const;
            record.settledReply = settled;
            this.rootWrites.delete(key);
            return settled;
          }
          if (cause instanceof MutationUnsettledError && cause.reference !== undefined) {
            record.reference = cause.reference;
            record.confirmed = true;
          }
          // Rethrow unsettled/transport errors so createRootWrites retains the pending operation.
          throw cause;
        }
      },
      rootPendingWrites: async (rootId: string) => {
        const epoch = this.authRevision();
        const out = [];
        for (const item of this.rootWrites.values()) {
          if (item.authEpoch === epoch && item.rootId === rootId && !item.settledReply) {
            out.push({
              rootId: item.rootId,
              operationId: item.operationId,
              endpoint: item.endpoint,
              method: item.method,
              input: item.input,
            });
          }
        }
        return out;
      },
      refreshDirectory: async () => {
        await this.refreshDirectory();
      },
      notifyNetworkChange: async () => {
        await this.refreshDirectory();
      },
      readMirror: (req: MirrorRequest) => this.readMirror(req),
      serverDirectory: async () => this.refreshDirectory(),
      revokeServerHost: async (rootId: string) => {
        if (!this.api) throw new Error('Not signed in.');
        return this.api.revokeHost(rootId);
      },
      revokeServerDevice: async (peerId: string) => {
        if (!this.api) throw new Error('Not signed in.');
        return this.api.revokeDevice(peerId);
      },
      connectRoot: async () => {
        throw new Error('Manual root connections are managed via Maka Server.');
      },
      enrollServer: async () => {
        throw new Error('Use Sign In to enroll this browser with Maka Server.');
      },
      readUi: async () => this.readUiCatalog(),
      loadUiModule: (moduleId: string, packageId: string) => this.loadUiModule(moduleId, packageId),
      bindUi: async (_source: unknown, instanceId: unknown) => {
        const catalog = this.readUiCatalog() as {
          instances?: Array<{ instance?: unknown; imports?: Record<string, number> }>;
        };
        const key = JSON.stringify(instanceId);
        const match = catalog.instances?.find((item) => JSON.stringify(item.instance) === key);
        const imports: Record<string, string[]> = {};
        for (const [name, count] of Object.entries(match?.imports ?? {})) {
          if (typeof count === 'number' && count > 0) imports[name] = [name];
        }
        return {
          imports,
          application: () => scoped,
          query,
          subscribe,
          mutation: (endpoint: string, method: string, input: unknown) =>
            recordedMutation('mutation', endpoint, method, input),
          beginMutation: (endpoint: string, method: string, input: unknown) =>
            beginTrackedMutation('mutation', endpoint, method, input),
          pending: async () => pendingFor('mutation'),
          recover: (id: string) => recoverFor('mutation', id),
          abandon: async (id: string) => dismissFor('mutation', id),
          close: async () => {},
        };
      },
      beginUiReload: async () => {},
      reloadUi: () => {},
      cancelUiReload: () => {},
      foreground: true,
      watchForeground: (cb?: () => void) => {
        cb?.();
        return () => {};
      },
      on: () => () => {},
      session: (sessionId: string) => getOrCreateSessionScope(sessionId),
      previewUiScale: () => {},
      listAppIcons: async () => [],
      applyAppIcon: async () => {},
      chooseAppIcon: async () => null,
      importAppIcon: async () => null,
      removeAppIcon: async () => {},
      dictationMicrophones: async () => [],
      dictationMicrophoneStatus: async () => ({ authorized: false }),
      authorizeDictationMicrophone: async () => ({ authorized: false }),
      cancelMicrophoneRequest: () => {},
      dictationStoragePrefix: () => 'web-dictation',
      legacyDictationKey: () => 'web-dictation',
      messageDictation: async () => null,
      desktopPermissionSettings: async () => null,
      hostPermissionSettings: async () => null,
      observePermissionSetting: () => () => {},
      performPermissionSetting: async () => {},
      systemPermissionStatus: async () => null,
      systemPermissionAction: async () => {},
      systemPermissionActions: () => [],
      systemPermissionWindow: () => {},
      requestSystemPermission: async () => {},
      openSystemPermissionSetup: () => {},
      revealPermissionApplication: () => {},
      canManageHost: async () => false,
      setHostAdmin: async () => {
        throw new Error('Host administration unavailable on web');
      },
      remoteAccessStatus: async () => null,
      updateRemoteAccess: async () => null,
      listPairedDevices: async () => [],
      prepareDevicePairing: async () => null,
      revokePairedDevice: async () => {},
      setServerDeviceAccess: async () => {
        throw new Error('Changing device access requires the local Host.');
      },
      builtinServerInvite: async () => null,
      joinMakaServer: async () => null,
      leaveMakaServer: async () => null,
      normalizeRemoteRelayUrl: (url: string) => url,
      stageIntake: async (input: WebIntakeInput) => stageWebIntake(input),
      uploadBrowserFiles: async (sessionId: string, files: PickedBrowserFile[]) => {
        const id = resolveRoot();
        const uploaded = [];
        for (const file of files) {
          uploaded.push(await this.uploadFileAttachment(id, sessionId, file));
        }
        return uploaded;
      },
    };
    return scoped;
  }
}

export const webHostRuntime = new WebHostRuntime();
export const host = webHostRuntime.createScopedHost();
