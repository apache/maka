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

import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentRoomReaction,
  HistoryOrder,
  HistoryRowAddress,
} from '../../../../packages/plugin-sdk/src/index.js';
import { effect, host, lifecycle, network, signal, untracked } from 'nsh';
import { tr } from './locale';

export type HostPlatform = 'macOS' | 'Windows' | 'Linux';

export interface SavedHostItem {
  pairingId?: string;
  paired: boolean;
  serverBinding?: string | null;
  rootId: string;
  hostName: string;
  platform?: HostPlatform | null;
  peerId: string;
  endpoints: string[];
  ephemeral?: boolean;
  mirrored?: boolean;
  relays?: { url: string; quicPort: number | null }[];
}

export type DictationBasis =
  ServiceMethods['settings']['dictationConnections']['output'][number]['basis'];

export interface ActiveHostInfo {
  dictation?: DictationBasis | null;
  rootId: string;
  hostName: string;
  epoch: string;
  session: string;
  generation: number;
  endpoints: string[];
  pathSummary: PathSummary | null;
  transport: 'quic' | 'websocket';
}

export interface PathSummary {
  kind: 'direct' | 'relay';
  rttMs: number;
}

export function pathLabel(
  path: PathSummary | null | undefined,
  transport?: ActiveHostInfo['transport'],
): string {
  if (transport === 'websocket') return tr('WebSocket');
  if (!path) return tr('QUIC');
  return tr(path.kind === 'direct' ? 'Direct QUIC · {latency} ms' : 'Relay · {latency} ms', {
    latency: path.rttMs,
  });
}

export type HostConnectionState =
  | { status: 'offline'; autoReconnect?: boolean }
  | { status: 'connecting' }
  | { status: 'connected'; connection: ActiveHostInfo }
  | {
      status: 'error';
      error: string;
      autoReconnect?: boolean;
      serverConnectFailure?: string | null;
    };

export interface HostStateSnapshot {
  revision: number;
  devicePeerId: string;
  server: {
    origin: string;
    generation: number;
    sync: 'loading' | 'ready' | 'unavailable' | 'accessDenied';
  } | null;
  hosts: SavedHostItem[];
  connections: Record<string, HostConnectionState>;
}

export interface InvalidName {
  kind: 'invalidName';
  field: 'hostName' | 'deviceLabel';
  reason: 'empty' | 'tooLong' | 'controlCharacter';
}

type NameEditOutcome = { kind: 'saved'; snapshot: HostStateSnapshot } | InvalidName;

export interface BootstrapSnapshot extends HostStateSnapshot {
  diagnosticEpoch?: number;
  liveActivityAvailable?: boolean;
  pendingUri?: string;
}

export interface ParsedTicketInfo {
  pairingId: number;
  rootId: string;
  hostName: string;
  platform?: HostPlatform | null;
  peerId: string;
  sasCode: string;
  devicePeerId: string;
  pathSummary: PathSummary | null;
}

interface SubscriptionHandle {
  rootId: string;
  subscriptionId: string;
  generation: number;
}

type SubscriptionSetup = SubscriptionHandle | { interrupted: string };

interface SubscriptionItemPayload {
  rootId: string;
  subscriptionId: string;
  generation: number;
  item: unknown;
}

interface SubscriptionEndedPayload {
  rootId: string;
  subscriptionId: string;
  generation: number;
  interrupted: boolean;
  error: string | null;
}

import type {
  AgentModelChoice,
  AgentSessionPage,
  AgentGoalChange,
  AgentGoalRead,
  AgentGoalResult,
  AgentGoalView,
  AgentBackendPreference,
  AgentSendResult,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
export type { AgentModelChoice, AgentBackendPreference, AgentSendResult };

export type {
  AgentProject,
  AgentGoalApproval,
  AgentGoalChange,
  AgentGoalDetail,
  AgentGoalView,
  GoalControl,
  GoalStatus,
  AgentFork,
  AgentForkResult,
  AgentInteractionResult,
  AgentMetadataResult,
  AgentQueueAction,
  AgentQueueEntry,
  AgentQueueMessageResult,
  AgentQueueMutationResult,
  AgentRun,
  HistoryOrder,
  HistoryPosition,
  HistoryRowAddress,
  HistoryView,
  QuoteRef,
  AgentWorkspaceSelection,
  AgentSession,
  AgentSessionPage,
  AgentObservation,
  AgentHistoryChunk,
  AgentHistoryPage,
  AgentRoomMessage,
  AgentDeliveryPage,
  AgentExecution,
  AgentSessionMetrics,
  ThinkingLevel,
  AgentQueue,
  AgentPreviewPage,
  AgentInteractionSummary,
  InteractionQuestion as AgentQuestionItem,
  InteractionRequest as AgentInteractionRequest,
  InteractionRecord as AgentInteractionRecord,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
export type {
  AgentBakaWorkItemsOutput_AgentWorkBucket as AgentWorkBucket,
  AgentBakaWorkItemsOutput_AgentWorkItem as AgentWorkItem,
  AgentBakaWorkItemsOutput_AgentWorkMember as AgentWorkMember,
  AgentBakaWorkItemsOutput_AgentWorkMode as AgentWorkMode,
  AgentGitWorkspaceDiffOutput_GitWorkspaceDiff as AgentGitWorkspaceDiff,
  ServiceMethods,
} from '../../../../packages/plugin-sdk/src/generated/methods';

/* ---- Low-level nsh/host transport ---- */

export function registerNotificationActions(view: string, remind: string) {
  return host.call('ios.notificationActions', [view, remind]);
}

export function takeSessionHead() {
  return host.call('ios.takeSessionHead', {}) as Promise<
    {
      rootId: string;
      peerId: string;
      generation: number | null;
      page: AgentSessionPage;
    }[]
  >;
}

export type IslandTask = { title: string; computer: string; waiting: boolean };

export type LiveActivityInput =
  | {
      kind: 'update';
      running: number;
      waiting: number;
      observedAt: number;
      partial: boolean;
      offlineWaiting: boolean;
      avatarSource?: 'device' | 'automatic';
      avatarPreset?: number;
      avatarPng?: number[];
      tasks?: IslandTask[];
      hostGroup?: { count: number; waiting: number; presets: number[] };
    }
  | { kind: 'reconcile' | 'clear' | 'hidePortrait' | 'allowDetails' | 'hideDetails' };

export function liveActivity(input: LiveActivityInput): Promise<void> {
  return host.call('ios.liveActivity', input) as Promise<void>;
}

const liveActivityCapability = signal(false);
export const liveActivityAvailable = () => liveActivityCapability();

export async function bootstrap(): Promise<BootstrapSnapshot> {
  const snapshot = (await host.call('ios.bootstrap', {})) as BootstrapSnapshot;
  liveActivityCapability.set(snapshot.liveActivityAvailable === true);
  return snapshot;
}

export function beginPairing(
  uri: string,
  relayUrl?: string,
  relayToken?: string,
): Promise<ParsedTicketInfo> {
  return host.call('ios.beginPairing', { uri, relayUrl, relayToken }) as Promise<ParsedTicketInfo>;
}

export function confirmPairing(
  pairingId: number,
  sas: string,
  deviceLabel: string,
  hostName?: string,
): Promise<NameEditOutcome> {
  return host.call('ios.confirmPairing', {
    pairingId,
    sas,
    deviceLabel,
    hostName,
  }) as Promise<NameEditOutcome>;
}

export function cancelPairing(rootId?: string): Promise<unknown> {
  return host.call('ios.cancelPairing', rootId === undefined ? {} : { rootId });
}

export function connectWebSocket(
  endpoint: string,
  rootId: string,
  bearer: string,
  clientInstance?: string,
): Promise<HostStateSnapshot> {
  return host.call('ios.connectWebSocket', {
    endpoint,
    rootId,
    bearer,
    clientInstance,
  }) as Promise<HostStateSnapshot>;
}

export function connectHost(
  rootId: string,
  relayUrl?: string,
  relayToken?: string,
  automatic?: boolean,
): Promise<HostStateSnapshot> {
  return host.call('ios.connectHost', {
    automatic,
    rootId,
    relayUrl,
    relayToken,
  }) as Promise<HostStateSnapshot>;
}

export function disconnectHost(rootId: string): Promise<HostStateSnapshot> {
  return host.call('ios.disconnectHost', { rootId }) as Promise<HostStateSnapshot>;
}

export function removeHost(rootId: string): Promise<HostStateSnapshot> {
  return host.call('ios.removeHost', { rootId }) as Promise<HostStateSnapshot>;
}

export function networkChange(): Promise<unknown> {
  return host.call('ios.networkChange', {});
}

export function setDictation(rootId: string, generation: number, basis: DictationBasis | null) {
  return host.call(
    'ios.setDictation',
    { rootId, generation, basis },
    { timeout: 0 },
  ) as Promise<HostStateSnapshot>;
}

export function renameHost(rootId: string, hostName: string): Promise<NameEditOutcome> {
  return host.call('ios.renameHost', { rootId, hostName }) as Promise<NameEditOutcome>;
}

export const hostSnapshot = signal<HostStateSnapshot | null>(null);

function connection(rootId: string): ActiveHostInfo | undefined {
  const entry = untracked(hostSnapshot)?.connections[rootId];
  return entry?.status === 'connected' ? entry.connection : undefined;
}

export async function hostQuery<T = unknown>(
  endpoint: string,
  method: string,
  input: Record<string, unknown>,
  rootId: string,
  generation = connection(rootId)?.generation,
): Promise<T> {
  const target = connection(rootId);
  if (!target || target.generation !== generation) throw new Error(tr('Computer is offline'));
  const res = (await host.call('ios.hostQuery', {
    rootId,
    generation,
    endpoint,
    method,
    input,
  })) as {
    value: T;
  };
  return res.value;
}

type AttachmentRange = ServiceMethods['agent']['readFileRange'];

export async function attachmentRange(
  rootId: string,
  generation: number,
  input: AttachmentRange['input'],
) {
  const page = await hostQuery<AttachmentRange['output']>(
    'agent',
    'readFileRange',
    input,
    rootId,
    generation,
  );
  if (
    page.kind !== 'ready' ||
    page.offset !== input.offset ||
    !Number.isSafeInteger(page.bytesRead) ||
    page.bytesRead < 0 ||
    (page.bytesRead === 0 && page.totalBytes !== 0) ||
    page.bytesRead > input.limit ||
    !Number.isSafeInteger(page.totalBytes) ||
    page.offset + page.bytesRead > page.totalBytes ||
    page.eof !== (page.offset + page.bytesRead === page.totalBytes) ||
    page.dataBase64.length !== Math.ceil(page.bytesRead / 3) * 4 ||
    (input.expectedVersion && page.version !== input.expectedVersion)
  ) {
    throw new Error('Invalid attachment range');
  }
  return page;
}

export interface MutationProgress {
  rootId: string;
  generation: number;
  progressId: string;
  value: unknown;
}

type ProgressListener = (progress: MutationProgress) => void;
const progressListeners = new Map<string, ProgressListener>();
let nextProgressId = 0;

function progressKey(rootId: string, generation: number, progressId: string) {
  return JSON.stringify([rootId, generation, progressId]);
}

host.on('ios.mutationProgress', (data) => {
  const progress = data as unknown as MutationProgress & {
    deliveryId: number;
    sequence: number;
    requiresObserver?: boolean;
  };
  let observed = false;
  try {
    const listener =
      connection(progress.rootId)?.generation === progress.generation
        ? progressListeners.get(
            progressKey(progress.rootId, progress.generation, progress.progressId),
          )
        : undefined;
    if (listener) {
      listener(progress);
      observed = true;
    }
  } finally {
    // Regular progress returns credit even for ended calls. Prepared posts
    // must not confirm if the UI timed out and dropped the identity listener.
    if (!progress.requiresObserver || observed) {
      host.post('ios.ackMutationProgress', {
        deliveryId: progress.deliveryId,
        sequence: progress.sequence,
      });
    }
  }
});

export class MutationNotSubmitted extends Error {}
export class MutationRejected extends MutationNotSubmitted {}

export async function hostMutate<T = unknown>(
  endpoint: string,
  method: string,
  input: Record<string, unknown>,
  {
    rootId,
    generation,
    secret,
    progressId,
    prepareMessage,
    operationId = crypto.randomUUID(),
    onProgress,
  }: {
    rootId: string;
    generation?: number;
    secret?: string;
    progressId?: string;
    prepareMessage?: 'agent' | 'room';
    operationId?: string;
    onProgress?: ProgressListener;
  },
): Promise<T> {
  const target = connection(rootId);
  if (!target || (generation !== undefined && target.generation !== generation))
    throw new MutationNotSubmitted(tr('Computer is offline'));
  let key: string | undefined;
  if (onProgress) {
    progressId ??= 'mutation:' + String(++nextProgressId);
    key = progressKey(target.rootId, target.generation, progressId);
    if (progressListeners.has(key))
      throw new MutationNotSubmitted('mutation progress ID is already in use');
    progressListeners.set(key, onProgress);
  }
  // Let Rust report which phase failed instead of timing out above it.
  const chatMutation =
    endpoint === 'agent' &&
    (method === 'send' ||
      method === 'continueRun' ||
      method === 'stop' ||
      method === 'predictNextMessage');
  try {
    const res = (await host.call(
      'ios.hostMutate',
      {
        rootId,
        generation: target.generation,
        operationId,
        endpoint,
        method,
        input,
        secret,
        progressId: onProgress ? progressId : undefined,
        prepareMessage,
      },
      onProgress || chatMutation ? { timeout: 0 } : undefined,
    )) as { value: T } | { notSubmitted: string } | { rejected: string };
    if ('notSubmitted' in res) throw new MutationNotSubmitted(res.notSubmitted);
    if ('rejected' in res) throw new MutationRejected(res.rejected);
    return res.value;
  } finally {
    if (key !== undefined) progressListeners.delete(key);
  }
}

function subscribe(
  subscriptionId: string,
  endpoint: string,
  method: string,
  input: Record<string, unknown>,
  rootId: string,
  connectionGeneration: number,
): Promise<SubscriptionSetup> {
  // The native handshake has its own deadline. Keep the reply alive so a
  // stopped watch can still unsubscribe if setup succeeds after it stops.
  return host.call(
    'ios.subscribe',
    {
      subscriptionId,
      rootId,
      generation: connectionGeneration,
      endpoint,
      method,
      input,
    },
    { timeout: 0 },
  ) as Promise<SubscriptionSetup>;
}

function unsubscribe(handle: SubscriptionHandle): Promise<{ cancelled: boolean }> {
  return host.call('ios.unsubscribe', handle) as Promise<{ cancelled: boolean }>;
}

export function onHostState(listener: (state: HostStateSnapshot) => void): () => void {
  return host.on('ios.hostState', (payload) => {
    if (payload && typeof payload === 'object') {
      listener(payload as unknown as HostStateSnapshot);
    }
  });
}

type RecoveredSend = { rootId: string; sessionId: string; operationId: string } & (
  | { value: AgentSendResult }
  | { rejected: string }
);

export function onRecoveredSend(listener: (receipt: RecoveredSend) => void): void {
  host.on('ios.recoveredSend', (data) => listener(data as unknown as RecoveredSend));
}

type SubscriptionEvent = SubscriptionItemPayload | SubscriptionEndedPayload;
const subscriptionRoutes = new Map<string, (event: SubscriptionEvent) => void>();

// Register at module scope: host.on inside an effect is removed on its next run.
const dispatchSubscription = (payload: unknown) => {
  if (!payload || typeof payload !== 'object') return;
  const event = payload as SubscriptionEvent;
  subscriptionRoutes.get(event.subscriptionId)?.(event);
};
host.on('ios.subscriptionItem', dispatchSubscription);
host.on('ios.subscriptionEnded', dispatchSubscription);

export interface HostWatch {
  (): void;
  retry(): void;
  setAvailable(available: boolean): void;
}

export function onWatchAvailability(sync: (available: boolean) => void, active?: () => boolean) {
  effect(() => {
    const available = lifecycle() === 'active' && network().online && (!active || active());
    untracked(() => sync(available));
  });
}

// One ID per owner. Each open has a distinct native generation; its events
// and the promise resolving the handle can reach JS in different turns.
export function watchHost<T>(
  rootId: string,
  connectionGeneration: number,
  subscriptionId: string,
  method: string,
  input: Record<string, unknown>,
  onItem: (item: T) => void,
  onError: (cause: unknown) => void,
  onOpen?: () => void,
  endpoint: 'agent' | 'computer' | 'settings' = 'agent',
  onEnd?: () => void,
): HostWatch {
  let state: 'opening' | 'interrupted' | 'ended' | 'stopped' | SubscriptionHandle = 'opening';
  // A wake and the old stream's EOF can arrive in either order. Spend at
  // most one reopen per wake, even when each new stream immediately ends.
  let recovery: 'armed' | ReturnType<typeof setTimeout> | undefined;
  const disarm = () => {
    if (recovery !== undefined && recovery !== 'armed') clearTimeout(recovery);
    recovery = undefined;
  };
  const early: SubscriptionEvent[] = [];
  const current = () => connection(rootId)?.generation === connectionGeneration;
  const detach = (reason: 'interrupted' | 'ended' | 'stopped') => {
    state = reason;
    if (reason !== 'interrupted') disarm();
    else if (recovery === 'armed') {
      recovery = setTimeout(() => {
        recovery = undefined;
        if (current() && state === 'interrupted') open();
      }, 1000);
    }
    early.length = 0;
    subscriptionRoutes.delete(subscriptionId);
  };
  const receive = (event: SubscriptionEvent) => {
    if (!current() || event.rootId !== rootId || event.subscriptionId !== subscriptionId) return;
    if (state === 'opening') {
      early.push(event);
      return;
    }
    if (typeof state === 'string' || event.generation !== state.generation) return;
    if ('item' in event) onItem(event.item as T);
    else {
      detach(event.interrupted ? 'interrupted' : 'ended');
      if (!event.interrupted && event.error === null && onEnd) onEnd();
      else onError(event.error ?? 'Host subscription ended');
    }
  };
  const cancel = (opened: SubscriptionHandle) =>
    void unsubscribe(opened).catch((cause) => console.warn('Could not stop Host watch', cause));
  const open = () => {
    disarm();
    state = 'opening';
    subscriptionRoutes.set(subscriptionId, receive);
    void subscribe(subscriptionId, endpoint, method, input, rootId, connectionGeneration).then(
      (opened) => {
        if (state === 'stopped' || !current()) {
          detach('stopped');
          if ('generation' in opened) cancel(opened);
          return;
        }
        if ('interrupted' in opened) {
          detach('interrupted');
          onError(opened.interrupted);
          return;
        }
        state = opened;
        onOpen?.();
        for (const event of early.splice(0)) receive(event);
      },
      (cause) => {
        if (state === 'stopped') return;
        detach('ended');
        if (current()) onError(cause);
      },
    );
  };
  const stop = () => {
    const handle = state;
    detach('stopped');
    if (typeof handle !== 'string') cancel(handle);
  };
  open();
  return Object.assign(stop, {
    retry() {
      if ((state === 'ended' || state === 'interrupted') && current()) open();
    },
    setAvailable(available: boolean) {
      disarm();
      if (!available || state === 'stopped' || state === 'ended' || !current()) return;
      if (state === 'interrupted') open();
      else recovery = 'armed';
    },
  });
}

/* ---- Typed Agent Host RPC helpers ---- */

export function hasAgentEndpoint(active: ActiveHostInfo | null): boolean {
  return !!active && active.endpoints.includes('agent');
}

export function onHostPath(
  listener: (event: {
    rootId: string;
    generation: number;
    pathSummary: PathSummary | null;
  }) => void,
) {
  return host.on('ios.hostPath', (event) =>
    listener(event as unknown as Parameters<typeof listener>[0]),
  );
}

let goalWatchSeq = 0;

export const goalHost = {
  read: (rootId: string, generation: number, input: AgentGoalRead) =>
    hostQuery<AgentGoalView>('agent', 'goal', { ...input }, rootId, generation),
  watch: (
    rootId: string,
    generation: number,
    input: AgentGoalRead,
    onItem: (view: AgentGoalView) => void,
    onError: (cause: unknown) => void,
  ) =>
    watchHost(
      rootId,
      generation,
      'goal:' + ++goalWatchSeq,
      'watchGoal',
      { ...input },
      onItem,
      onError,
    ),
  change: (rootId: string, generation: number, input: AgentGoalChange) =>
    hostMutate<AgentGoalResult>('agent', 'changeGoal', input, { rootId, generation }),
};

export const enrollServer = (
  input: import('../../../../plugins/shared/makaServer').ServerEnrollment,
) => host.call('ios.enrollServer', input, { timeout: 0 }) as Promise<HostStateSnapshot>;
export const refreshServer = (generation: number) =>
  host.call('ios.refreshServer', { generation }, { timeout: 0 }) as Promise<HostStateSnapshot>;
export const readMirror = (
  generation: number,
  request: import('../../../../plugins/shared/makaServer').MirrorRequest,
) =>
  host.call('ios.readMirror', { generation, request }, { timeout: 0 }) as Promise<
    import('../../../../plugins/shared/makaServer').MirrorReply
  >;

export const registerSpaceWebAssets = (
  spaceId: string,
  entryPath: string,
  files: Record<string, string>,
) =>
  host.call(
    'ios.registerSpaceWebAssets',
    { spaceId, entryPath, files },
    { timeout: 0 },
  ) as Promise<{ ok: boolean; mountId: string }>;

export const unregisterSpaceWebAssets = (mountId: string) =>
  host.call('ios.unregisterSpaceWebAssets', { mountId }, { timeout: 0 }) as Promise<{
    ok: boolean;
  }>;
