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

import {
  recordStep,
  startConnectionDiagnostics,
  diagnosticTimers,
  setDiagnosticEpoch,
} from './connectionDiagnostics';
import { parseRoomInviteUri } from './roomInvite';
import { refreshLocal, localHosts, type LocalRef } from './offline';
import { restoreConversation } from './lastConversation';
import { createUsageHosts } from './usageHosts';
import {
  followScanLink,
  isPendingDeepLink,
  sessionLink,
  type SessionLink,
} from './pendingDeepLink';
import {
  batch,
  computed,
  effect,
  lifecycle,
  network,
  openUrl,
  Storage,
  platform,
  signal,
  untracked,
  UrlScheme,
} from 'nsh';
import {
  beginPairing,
  bootstrap,
  cancelPairing,
  confirmPairing,
  connectHost,
  connectWebSocket,
  disconnectHost,
  enrollServer,
  refreshServer,
  hostQuery,
  liveActivity,
  hostSnapshot as snapshot,
  networkChange,
  onHostState,
  onHostPath,
  type PathSummary,
  removeHost,
  renameHost,
  setDictation,
  type DictationBasis,
  type ActiveHostInfo,
  type HostConnectionState,
  type HostStateSnapshot,
  type InvalidName,
  type ParsedTicketInfo,
  type SavedHostItem,
} from '../bridge';
import { tr } from '../locale';
import { parseServerInviteLink, type ServerInvite } from '../../../../../plugins/shared/makaServer';
import type { StatusKind } from '../ui/StatusDot';
import { hapticNotification, hapticSelection } from './preferences';

export const PAIR_URI_PREFIX = 'maka://pair/v1?payload=';

const bookmarkKey = 'maka.ios.lastConversation';
let launchComputer: string | undefined;
export const initialComputer = () => launchComputer;
let savedConversation: string | null = null;
export function rememberConversation(next: string | null) {
  if (savedConversation === next) return;
  savedConversation = next;
  const write = next ? Storage.setItem(bookmarkKey, next) : Storage.removeItem(bookmarkKey);
  void write.catch((cause) => {
    console.warn('Could not save the last conversation', cause);
    if (savedConversation === next) savedConversation = null;
  });
}

const bootstrapped = signal(false);
const bootstrapError = signal<string | null>(null);

const selectedScope = signal<string | null>(null);

// Onboarding / "+ Add Computer" pairing state.
const pairingModalOpen = signal(false);
const advancedSheetOpen = signal(false);
const incomingPairUri = signal<string | null>(null);
const pendingTicket = signal<ParsedTicketInfo | null>(null);
const pendingDeviceLabel = signal<string>('iPhone');
const pairingBusy = signal(false);
const pairingError = signal<string | null>(null);
let pairingGeneration = 0;
let manualWebSocketRoot: string | undefined;

type DeepLink =
  | SessionLink
  | { target: 'restoreMirror'; generation: number; saved: string }
  | { target: 'roomInvite'; uri: string }
  | { target: 'activity' | 'chats' | 'newChat' | 'pending' | 'settings' | 'scan' }
  | { target: 'server'; invitation: ServerInvite };
const deepLinkRequest = signal<DeepLink | null>(null);

export function openNotification(target: { rootId: string; sessionId: string; binding: string }) {
  deepLinkRequest.set({ target: 'session', ...target });
}

export function resumeConversation(saved: string | null, server: HostStateSnapshot['server']) {
  const last = restoreConversation(saved, savedHosts(), server);
  if (last?.target === 'restoreMirror') {
    deepLinkRequest.set(last);
    return;
  }
  deepLinkRequest.set(
    last?.sessionId && !manualHostConnection(last.rootId) ? { target: 'session', ...last } : null,
  );
  return last?.rootId;
}

export const currentDeepLink = () => deepLinkRequest();
export const clearDeepLink = () => deepLinkRequest.set(null);
export function clearPendingDeepLink() {
  if (isPendingDeepLink(currentDeepLink())) clearDeepLink();
}

// Inline notices & transient feedback toast.
const toast = signal<{ message: string; undo?: () => void } | null>(null);
let toastTimer: ReturnType<typeof setTimeout> | undefined;

// Per-host connection check status (for DeviceDetailScreen).
const hostCheckStatus = signal<Record<string, string>>({});

export const isBootstrapped = () => bootstrapped();
export const hostBootstrapError = () => bootstrapError();
export const savedHosts = computed<SavedHostItem[]>(() => snapshot()?.hosts ?? []);
export const devicePeerId = computed<string>(() => snapshot()?.devicePeerId ?? '');
export const joinedServer = () => snapshot()?.server;
export const serverConfigured = () => joinedServer() != null;
export function directoryFeedback() {
  const sync = joinedServer()?.sync;
  if (sync === 'accessDenied')
    return { status: tr('Maka Server denied access'), canAddComputer: true };
  if (sync === 'unavailable' || (sync && !network().online))
    return { status: tr('Can’t reach Maka Server'), canAddComputer: true };
  if (sync === 'loading') return { status: tr('Syncing computers…'), canAddComputer: false };
  return { status: undefined, canAddComputer: true };
}
export const directoryStatus = () => directoryFeedback().status;
export const hasPairedHosts = computed<boolean>(
  () => savedHosts().length > 0 || serverConfigured(),
);

export const selectedScopeRootId = () => selectedScope();
export const scopedHosts = computed(() => {
  const rootId = selectedScope();
  return rootId === null ? savedHosts() : savedHosts().filter((host) => host.rootId === rootId);
});
export const isPairingModalOpen = () => pairingModalOpen();
export const isAdvancedSheetOpen = () => advancedSheetOpen();
export const currentIncomingPairUri = () => incomingPairUri();
export const currentPendingTicket = () => pendingTicket();
export const currentDeviceLabel = () => pendingDeviceLabel();
export const isPairingBusy = () => pairingBusy();
export const currentPairingError = () => pairingError();
export const currentToastMessage = () => toast()?.message;
export const toastUndo = () => toast()?.undo;

export function hostConnectionState(rootId: string): HostConnectionState {
  const connections = snapshot()?.connections;
  return connections && Object.hasOwn(connections, rootId)
    ? connections[rootId]
    : { status: 'offline' };
}

export const usageHosts = createUsageHosts(hostQuery);

export function activeHostInfo(rootId: string): ActiveHostInfo | null {
  const state = hostConnectionState(rootId);
  return state.status === 'connected' ? state.connection : null;
}

export function manualHostConnection(rootId: string) {
  const state = hostConnectionState(rootId);
  return (state.status === 'offline' || state.status === 'error') && state.autoReconnect === false
    ? state
    : null;
}

export function hasOfflineMirror(host: SavedHostItem | undefined) {
  if (!host?.mirrored) return false;
  const { status } = hostConnectionState(host.rootId);
  return status === 'offline' || status === 'error';
}

export function hostListStatus(hosts: SavedHostItem[]) {
  if (!hosts.length) return 'empty';
  if (hosts.some(({ rootId }) => isHostConnected(rootId))) return 'connected';
  if (hosts.some(({ rootId }) => manualHostConnection(rootId))) return 'needsConnect';
  for (const { rootId, mirrored } of hosts) {
    const retry = reconnects().get(rootId);
    const state = hostConnectionState(rootId);
    if ((mirrored || retry?.kind === 'manual') && state.status === 'connecting')
      return 'connecting';
    if (mirrored || state.status === 'error') continue;
    if (retry?.kind === 'scheduled' && reconnectAvailable()) return 'connecting';
    if (retry?.kind === 'dialing' && retry.error === undefined) return 'connecting';
  }
  return 'offline';
}

const paths = signal<Record<string, { generation: number; pathSummary: PathSummary | null }>>({});
export function hostPath(rootId: string) {
  const connection = activeHostInfo(rootId);
  const current = paths()[rootId];
  return current?.generation === connection?.generation && current
    ? current.pathSummary
    : connection?.pathSummary;
}

export function isHostConnected(rootId: string): boolean {
  return hostConnectionState(rootId).status === 'connected';
}

export function hostReconnectNotice(
  rootId: string,
): { error?: string; phase?: 'directory' | 'host' } | null {
  const host = hostConnectionState(rootId);
  const retry = reconnects().get(rootId);
  if (host.status === 'connected') return null;
  if (retry?.kind === 'manual' && retry.operation === 'connect') {
    return {
      phase: host.status === 'connecting' || !hostById(rootId)?.mirrored ? 'host' : 'directory',
      error: host.status === 'error' ? host.error : undefined,
    };
  }
  if ('autoReconnect' in host && host.autoReconnect === false) return null;
  if (retry?.kind !== 'dialing' && !(retry?.kind === 'scheduled' && reconnectAvailable()))
    return null;
  return {
    error:
      host.status === 'error' ? host.error : retry.kind === 'dialing' ? retry.error : undefined,
  };
}

export type HostConnectionProgress = 'connecting' | 'reconnecting';

export function hostConnectionProgress(rootId: string): HostConnectionProgress | null {
  if (hostReconnectNotice(rootId)) return 'reconnecting';
  return hostConnectionState(rootId).status === 'connecting' ? 'connecting' : null;
}

export function hostStatusKind(rootId: string): StatusKind {
  if (hostReconnectNotice(rootId)) return 'working';
  const state = hostConnectionState(rootId);
  switch (state.status) {
    case 'connected':
      return 'online';
    case 'connecting':
      return 'waiting';
    case 'error':
      return 'error';
    default:
      return 'offline';
  }
}

export function hostConnectionErrorDetail(error: string, failure?: string | null): string {
  switch (failure) {
    case 'localAccessBlocked':
      return tr('This computer has blocked this device.');
    case 'accessDenied':
      return tr('Access denied.');
    case 'serverRevoked':
      return tr('Server revoked access.');
    case 'serverNotAuthorized':
      return tr('This device is not authorized by Server.');
    case 'timedOut':
      return tr('Connection timed out.');
    case 'handshakeFailed':
      return tr('Host session handshake failed.');
    case 'unknown':
      return tr('Could not connect.');
    default:
      return failure != null ? tr('Could not connect.') : error;
  }
}

export function hostStatusText(rootId: string): string {
  const reconnect = hostReconnectNotice(rootId);
  if (reconnect?.phase === 'directory') return tr('Contacting Maka Server…');
  if (reconnect) return tr('Reconnecting…');
  const state = hostConnectionState(rootId);
  switch (state.status) {
    case 'connected':
      return tr('Connected');
    case 'connecting':
      return tr('Connecting…');
    case 'error':
      return state.serverConnectFailure
        ? hostConnectionErrorDetail(state.error, state.serverConnectFailure)
        : tr('Connection error');
    default:
      return tr('Offline');
  }
}

export function hostListConnectionNotice(rootId: string, showOffline: boolean) {
  if (hostConnectionProgress(rootId))
    return { kind: 'progress', title: hostStatusText(rootId) } as const;
  const state = hostConnectionState(rootId);
  if (state.status !== 'offline' && state.status !== 'error') return;
  if (!showOffline && state.autoReconnect !== false) return;
  return {
    kind: 'offline',
    detail:
      state.status === 'error' && state.serverConnectFailure != null
        ? hostConnectionErrorDetail(state.error, state.serverConnectFailure)
        : tr('Check the connection and try again.'),
  } as const;
}

export const connectedHosts = computed<{ host: SavedHostItem; connection: ActiveHostInfo }[]>(
  () => {
    const out: { host: SavedHostItem; connection: ActiveHostInfo }[] = [];
    for (const host of savedHosts()) {
      const connection = activeHostInfo(host.rootId);
      if (connection) out.push({ host, connection });
    }
    return out;
  },
);

export function hostById(rootId: string): SavedHostItem | undefined {
  return savedHosts().find((h) => h.rootId === rootId);
}

export function hostCheckMessage(rootId: string): string | null {
  return hostCheckStatus()[rootId] ?? null;
}

export function showToast(message: string, undo?: () => void) {
  if (toastTimer) clearTimeout(toastTimer);
  toast.set({ message, undo });
  toastTimer = setTimeout(dismissToast, undo ? 6000 : 3200);
}

export function dismissToast() {
  if (toastTimer) clearTimeout(toastTimer);
  toast.set(null);
}

export function selectScope(scope: string | null) {
  hapticSelection(selectedScope(), scope);
  selectedScope.set(scope);
}

export function setDeviceLabel(label: string) {
  pendingDeviceLabel.set(label);
}

export function openAddComputerFlow() {
  pairingError.set(null);
  pendingTicket.set(null);
  incomingPairUri.set(null);
  pairingModalOpen.set(true);
}

export function closeAddComputerFlow() {
  void cancelActivePairing();
  pairingModalOpen.set(false);
  advancedSheetOpen.set(false);
}

export function openAdvancedConnectSheet(prefillUri?: string) {
  pairingError.set(null);
  if (prefillUri !== undefined) {
    incomingPairUri.set(prefillUri);
  }
  advancedSheetOpen.set(true);
}

export function closeAdvancedConnectSheet() {
  if (manualWebSocketRoot !== undefined) void cancelActivePairing();
  advancedSheetOpen.set(false);
}

function applySnapshot(next: HostStateSnapshot) {
  const prev = snapshot();
  if (prev && next.revision <= prev.revision) return;
  batch(() => {
    usageHosts.prune(next.connections);
    snapshot.set(next);
    void refreshLocal(next);
    paths.update((previous) =>
      Object.fromEntries(
        Object.entries(previous).filter(
          ([rootId, path]) => activeHostInfo(rootId)?.generation === path.generation,
        ),
      ),
    );

    const roots = new Set(next.hosts.map(({ rootId }) => rootId));
    const scope = selectedScope();
    if (scope !== null && !roots.has(scope)) selectedScope.set(null);
    syncReconnect(prev === null);
  });
}

export function isValidPairUri(raw: string): boolean {
  const trimmed = raw.trim();
  return trimmed.startsWith(PAIR_URI_PREFIX) && trimmed.length > PAIR_URI_PREFIX.length;
}

export function openChatLink(
  url: string,
  ...workspace: [] | [rootId: string, preview: (path: string) => void]
) {
  if (url.startsWith('maka://room-invite/')) return handleIncomingUrl(url);
  if (!workspace.length) {
    if (!/^maka:/i.test(url)) void openUrl(url);
    return;
  }
  const [rootId, preview] = workspace;
  const link = sessionLink(url, rootId);
  if (link) return deepLinkRequest.set(link);
  const target = chatLinkTarget(url);
  if (target === 'invalid') return showToast(tr('Invalid file'));
  if (target === 'external') return void openUrl(url);
  if (target !== 'ignored') preview(target.path);
}

export function chatLinkTarget(url: string): 'ignored' | 'invalid' | 'external' | { path: string } {
  if (/^maka:/i.test(url)) return 'ignored';
  if (/^(?:file:|[a-z]:[\\/])/i.test(url)) return 'invalid';
  const raw = url.split(/[?#]/, 1)[0]!;
  if (!raw) return 'ignored';
  // Match Workbench: Cargo.toml:15 and Makefile:9 are files, tel:12345 is a URI.
  const target = raw.replace(/:0*[1-9]\d*(?::0*[1-9]\d*)?$/, '');
  const scheme = /^([a-z][a-z0-9+.-]*):/i.exec(raw)?.[1];
  if (scheme && (target !== scheme || !(scheme.includes('.') || /^[A-Z]/.test(scheme))))
    return 'external';
  let path: string;
  try {
    path = decodeURIComponent(target).replace(/^(?:\.\/)+/, '');
  } catch (cause) {
    if (!(cause instanceof URIError)) throw cause;
    return 'invalid';
  }
  if (
    !path ||
    /[\\\0]/.test(path) ||
    path.split('/').some((part) => !part || part === '..' || part === '.')
  )
    return 'invalid';
  return { path };
}

export function handleIncomingUrl(url: string) {
  if (url === 'maka://activity') {
    deepLinkRequest.set({ target: 'activity' });
    return;
  }
  const link = sessionLink(url);
  if (link) {
    deepLinkRequest.set(link);
    return;
  }
  clearPendingDeepLink();
  const trimmed = url.trim();
  if (trimmed.startsWith('maka://room-invite/')) {
    const uri = parseRoomInviteUri(trimmed);
    if (!uri) return showToast(tr('Enter a valid Room invitation link.'));
    deepLinkRequest.set({ target: 'roomInvite', uri });
    return;
  }
  if (trimmed.startsWith('maka://pair/')) {
    pairingError.set(null);
    incomingPairUri.set(trimmed);
    pendingTicket.set(null);
    if (hasPairedHosts()) {
      pairingModalOpen.set(true);
    }
    advancedSheetOpen.set(true);
    return;
  }
  if (trimmed.startsWith('maka://server/')) {
    try {
      const invitation = parseServerInviteLink(trimmed);
      batch(() => {
        advancedSheetOpen.set(false);
        deepLinkRequest.set({ target: 'server', invitation });
      });
    } catch {
      showToast(tr('This link is not a valid Maka Server invitation.'));
    }
  } else if (trimmed === 'maka://new-chat') {
    deepLinkRequest.set({ target: 'newChat' });
  } else if (trimmed === 'maka://chats') {
    deepLinkRequest.set({ target: 'chats' });
  } else if (trimmed === 'maka://pending') {
    deepLinkRequest.set({ target: 'pending' });
  } else if (trimmed === 'maka://settings') {
    deepLinkRequest.set({ target: 'settings' });
  } else if (trimmed === 'maka://scan') {
    batch(() => {
      advancedSheetOpen.set(false);
      deepLinkRequest.set({ target: 'scan' });
    });
  }
}

export async function startPairingFromUri(
  uri: string,
  relayUrl?: string,
  relayToken?: string,
): Promise<ParsedTicketInfo | null> {
  const trimmed = uri.trim();
  if (!trimmed) {
    pairingError.set(tr('Paste a pairing link from Maka on your computer.'));
    return null;
  }
  const gen = ++pairingGeneration;
  pairingBusy.set(true);
  pairingError.set(null);
  try {
    const ticket = await beginPairing(
      trimmed,
      relayUrl?.trim() || undefined,
      relayToken?.trim() || undefined,
    );
    if (gen !== pairingGeneration) {
      return null;
    }
    pendingTicket.set(ticket);
    advancedSheetOpen.set(false);
    return ticket;
  } catch (cause) {
    if (gen === pairingGeneration) {
      pairingError.set(cause instanceof Error ? cause.message : String(cause));
    }
    return null;
  } finally {
    if (gen === pairingGeneration) {
      pairingBusy.set(false);
    }
  }
}

function invalidNameMessage({ field, reason }: InvalidName): string {
  switch (reason) {
    case 'empty':
      return tr('A name cannot be empty.');
    case 'controlCharacter':
      return tr('A name cannot contain control characters.');
    case 'tooLong':
      return field === 'hostName'
        ? tr('Computer name is too long.')
        : tr('Device name is too long.');
  }
}

export async function confirmPendingPairing(hostName: string | null): Promise<boolean> {
  const ticket = pendingTicket();
  if (!ticket || pairingBusy()) return false;
  const gen = ++pairingGeneration;
  pairingBusy.set(true);
  pairingError.set(null);
  try {
    const result = await confirmPairing(
      ticket.pairingId,
      ticket.sasCode,
      pendingDeviceLabel(),
      hostName ?? undefined,
    );
    if (gen !== pairingGeneration) {
      // Cancelled while confirming: ignore late admission snapshot.
      return false;
    }
    if (result.kind === 'invalidName') {
      hapticNotification('error');
      pairingError.set(invalidNameMessage(result));
      return false;
    }
    applySnapshot(result.snapshot);
    pendingTicket.set(null);
    incomingPairUri.set(null);
    pairingModalOpen.set(false);
    advancedSheetOpen.set(false);
    hapticNotification('success');
    const host = result.snapshot.hosts.find(({ rootId }) => rootId === ticket.rootId)!;
    showToast(tr('Connected to {name}', { name: host.hostName }));
    return true;
  } catch (cause) {
    if (gen === pairingGeneration) {
      pendingTicket.set(null);
      hapticNotification('error');
      const message = cause instanceof Error ? cause.message : String(cause);
      pairingError.set(message);
      showToast(message);
    }
    return false;
  } finally {
    if (gen === pairingGeneration) {
      pairingBusy.set(false);
    }
  }
}

export async function cancelActivePairing() {
  pairingGeneration += 1;
  const rootId = manualWebSocketRoot;
  manualWebSocketRoot = undefined;
  pairingBusy.set(false);
  pendingTicket.set(null);
  pairingError.set(null);
  incomingPairUri.set(null);
  try {
    await cancelPairing(rootId);
  } catch (cause) {
    console.warn('Could not cancel pairing', cause);
  }
}

export async function connectManualWebSocket(
  endpoint: string,
  rootId: string,
  bearer: string,
  clientInstance?: string,
): Promise<boolean> {
  const root = rootId.trim();
  if (!/^[A-Za-z0-9_-]+$/.test(root)) {
    pairingError.set(
      tr('Root ID must contain only ASCII letters, digits, underscores, or hyphens.'),
    );
    return false;
  }
  const gen = ++pairingGeneration;
  manualWebSocketRoot = root;
  pairingBusy.set(true);
  pairingError.set(null);
  try {
    const next = await connectWebSocket(
      endpoint.trim(),
      root,
      bearer.trim(),
      clientInstance?.trim() || undefined,
    );
    if (gen !== pairingGeneration) return false;
    manualWebSocketRoot = undefined;
    applySnapshot(next);
    advancedSheetOpen.set(false);
    pairingModalOpen.set(false);
    hapticNotification('success');
    return true;
  } catch (cause) {
    if (gen === pairingGeneration) {
      hapticNotification('error');
      pairingError.set(cause instanceof Error ? cause.message : String(cause));
    }
    return false;
  } finally {
    if (gen === pairingGeneration) {
      manualWebSocketRoot = undefined;
      pairingBusy.set(false);
    }
  }
}

const FIRST_RETRY_MS = 1000;
const MAX_RETRY_MS = 15_000;
type RetryPlan = { delay: number; immediate: boolean };
type ScheduledRetry = { kind: 'scheduled'; plan: RetryPlan; timer: ReturnType<typeof setTimeout> };
type DialingRetry = { kind: 'dialing'; next: RetryPlan; error?: string };
type ReconnectState =
  | { kind: 'waiting'; plan: RetryPlan }
  | ScheduledRetry
  | DialingRetry
  | { kind: 'manual'; operation: 'connect' | 'manage' };
const reconnects = signal(new Map<string, ReconnectState>());

function setReconnect(rootId: string, state?: ReconnectState) {
  reconnects.update((previous) => {
    const current = previous.get(rootId);
    if (current === state) return previous;
    if (current?.kind === 'scheduled') clearTimeout(current.timer);
    const next = new Map(previous);
    if (state) next.set(rootId, state);
    else next.delete(rootId);
    return next;
  });
}

function reconnectAvailable() {
  return lifecycle() === 'active' && network().online;
}

async function dialSavedHost(rootId: string, scheduled: ScheduledRetry) {
  if (reconnects().get(rootId) !== scheduled) return;
  if (!reconnectAvailable()) {
    setReconnect(rootId, { kind: 'waiting', plan: scheduled.plan });
    return;
  }
  const host = hostConnectionState(rootId);
  const { delay, immediate } = scheduled.plan;
  const attempt: DialingRetry = {
    kind: 'dialing',
    next: { delay: immediate ? delay : Math.min(delay * 2, MAX_RETRY_MS), immediate: false },
    error: host.status === 'error' ? host.error : undefined,
  };
  setReconnect(rootId, attempt);
  try {
    applySnapshot(await connectHost(rootId, undefined, undefined, true));
  } catch (cause) {
    // The native snapshot carries the error. No toast or haptics for automatic dials.
    if (reconnects().get(rootId) === attempt)
      console.warn('Could not reconnect computer', rootId, cause);
  } finally {
    if (reconnects().get(rootId) === attempt) {
      batch(() => {
        setReconnect(rootId, { kind: 'waiting', plan: attempt.next });
        syncHostReconnect(rootId);
      });
    }
  }
}

function syncHostReconnect(rootId: string, immediate = false) {
  const retry = reconnects().get(rootId);
  if (retry?.kind === 'manual') return;
  const saved = hostById(rootId);
  const host = hostConnectionState(rootId);
  if (
    !saved ||
    saved.mirrored ||
    saved.ephemeral ||
    host.status === 'connected' ||
    ('autoReconnect' in host && host.autoReconnect === false)
  ) {
    setReconnect(rootId);
    return;
  }
  if (retry?.kind === 'dialing') {
    // Wakeups during a dial are consumed once, if that dial fails.
    if (immediate) retry.next = { delay: FIRST_RETRY_MS, immediate: true };
    return;
  }
  const ready = reconnectAvailable() && host.status !== 'connecting';
  if (retry?.kind === 'scheduled' && ready && !immediate) return;
  const plan = immediate || !retry ? { delay: FIRST_RETRY_MS, immediate } : retry.plan;
  if (!ready) {
    if (immediate || retry?.kind === 'scheduled') setReconnect(rootId, { kind: 'waiting', plan });
    return;
  }
  const scheduled: ScheduledRetry = {
    kind: 'scheduled',
    plan,
    timer: setTimeout(() => void dialSavedHost(rootId, scheduled), plan.immediate ? 0 : plan.delay),
  };
  setReconnect(rootId, scheduled);
}

let directoryFlight: { generation: number; done: Promise<void> } | undefined;

function discoverServer() {
  const { generation } = joinedServer()!;
  if (directoryFlight?.generation === generation) return directoryFlight.done;
  const done = refreshServer(generation)
    .then(applySnapshot)
    .finally(() => {
      if (directoryFlight?.done === done) directoryFlight = undefined;
    });
  directoryFlight = { generation, done };
  return done;
}

export async function configureServer(input: Parameters<typeof enrollServer>[0]) {
  const joined = await enrollServer(input);
  applySnapshot(joined);
  if (joined.server?.generation === joinedServer()?.generation) refreshDirectory();
}

function syncReconnect(immediate = false) {
  const roots = new Set(savedHosts().map(({ rootId }) => rootId));
  for (const rootId of roots) syncHostReconnect(rootId, immediate);
  for (const [rootId, state] of reconnects()) {
    if (!roots.has(rootId) && state.kind !== 'manual') setReconnect(rootId);
  }
}

export function retrySavedHostNow(rootId: string) {
  syncHostReconnect(rootId, true);
}

function refreshDirectory() {
  if (serverConfigured() && reconnectAvailable())
    void discoverServer().catch((cause) =>
      console.warn('Could not refresh Maka Server directory', cause),
    );
}

export function retryDisconnectedHosts(scopeRootId: string | null = null) {
  const hosts = savedHosts();
  let retrying = false;
  const directory = joinedServer()?.sync;
  let refreshMirrors =
    scopeRootId === null &&
    (directory === 'unavailable' ||
      directory === 'accessDenied' ||
      !hosts.some((host) => host.mirrored));
  for (const { rootId, mirrored, ephemeral } of hosts) {
    if (ephemeral || (scopeRootId !== null && rootId !== scopeRootId)) continue;
    const state = hostConnectionState(rootId);
    if (state.status !== 'offline' && state.status !== 'error') continue;
    if (state.autoReconnect === false) continue;
    retrying = true;
    if (mirrored) refreshMirrors = true;
    else retrySavedHostNow(rootId);
  }
  if (refreshMirrors) refreshDirectory();
  return retrying || refreshMirrors;
}

async function manualHostAction(
  rootId: string,
  action: () => Promise<HostStateSnapshot>,
  feedback: () => boolean,
  operation: 'connect' | 'manage' = 'manage',
): Promise<boolean> {
  const current = reconnects().get(rootId);
  if (current?.kind === 'manual') return false;
  if (operation === 'connect' && !network().online) {
    hapticNotification('error');
    showToast(tr('You’re offline. Connect to a network and try again.'));
    return false;
  }
  setReconnect(rootId, { kind: 'manual', operation });
  try {
    applySnapshot(await action());
    return feedback();
  } catch (cause) {
    hapticNotification('error');
    const reason = cause instanceof Error ? cause.message : String(cause);
    if (operation === 'connect') {
      const name = hostById(rootId)?.hostName ?? rootId;
      const phase = hostReconnectNotice(rootId)?.phase;
      showToast(
        !network().online
          ? tr('You’re offline. Connect to a network and try again.')
          : tr('Could not reconnect to {name}. {reason}', {
              name,
              reason: phase === 'directory' ? `Maka Server: ${reason}` : reason,
            }),
      );
    } else {
      showToast(reason);
    }
    return false;
  } finally {
    setReconnect(rootId);
    syncHostReconnect(rootId);
  }
}

export function connectSavedHost(
  rootId: string,
  relayUrl?: string,
  relayToken?: string,
): Promise<boolean> {
  return manualHostAction(
    rootId,
    () => connectHost(rootId, relayUrl?.trim() || undefined, relayToken?.trim() || undefined),
    () => {
      const name = hostById(rootId)?.hostName ?? rootId;
      const state = hostConnectionState(rootId);
      if (state.status === 'connected') {
        hapticNotification('success');
        showToast(tr('Connected to {name}', { name }));
        return true;
      }
      const reason =
        state.status === 'error'
          ? hostConnectionErrorDetail(state.error, state.serverConnectFailure)
          : state.status === 'offline'
            ? tr('Computer is offline')
            : tr('Could not connect.');
      hapticNotification('error');
      showToast(tr('Could not reconnect to {name}. {reason}', { name, reason }));
      return false;
    },
    'connect',
  );
}

export function disconnectSavedHost(rootId: string): Promise<boolean> {
  return manualHostAction(
    rootId,
    () => disconnectHost(rootId),
    () => {
      hapticSelection();
      return true;
    },
  );
}

export function removeSavedHost(rootId: string): Promise<boolean> {
  return manualHostAction(
    rootId,
    () => removeHost(rootId),
    () => {
      hapticNotification('warning');
      return true;
    },
  );
}

export async function saveDictation(
  rootId: string,
  generation: number,
  basis: DictationBasis | null,
) {
  applySnapshot(await setDictation(rootId, generation, basis));
}

export async function renameSavedHost(rootId: string, hostName: string): Promise<boolean> {
  try {
    const result = await renameHost(rootId, hostName);
    if (result.kind === 'invalidName') {
      showToast(invalidNameMessage(result));
      return false;
    }
    applySnapshot(result.snapshot);
    return true;
  } catch (cause) {
    showToast(cause instanceof Error ? cause.message : String(cause));
    return false;
  }
}

function reportProbe(probe: object, info: ActiveHostInfo, outcome: 'ok' | 'failed') {
  const ms = diagnosticTimers.take(probe);
  if (ms !== undefined)
    recordStep({
      root: info.rootId,
      generation: info.generation,
      source: 'host',
      stage: 'probe',
      outcome,
      ms,
    });
}

export async function checkHostConnection(rootId: string): Promise<boolean> {
  const info = activeHostInfo(rootId);
  if (!info) {
    hostCheckStatus.update((prev) => ({ ...prev, [rootId]: tr('Computer is offline') }));
    return false;
  }
  const probe = diagnosticTimers.startProbe();
  try {
    const endpoint = info.endpoints.includes('agent')
      ? 'agent'
      : info.endpoints.includes('hostLogs')
        ? 'hostLogs'
        : info.endpoints[0];
    if (!endpoint) {
      if (probe) reportProbe(probe, info, 'failed');
      const errMsg = tr('Computer has no available endpoint');
      hostCheckStatus.update((prev) => ({ ...prev, [rootId]: errMsg }));
      return false;
    }
    const method = endpoint === 'agent' ? 'projects' : 'read';
    const input =
      endpoint === 'agent' ? { kind: 'list', cursor: null } : { position: { kind: 'tail' } };
    await hostQuery(endpoint, method, input, rootId);
    if (probe) reportProbe(probe, info, 'ok');
    const okMsg = tr('Computer responded');
    hostCheckStatus.update((prev) => ({ ...prev, [rootId]: okMsg }));
    showToast(okMsg);
    hapticNotification('success');
    return true;
  } catch (cause) {
    if (probe) reportProbe(probe, info, 'failed');
    const errMsg = cause instanceof Error ? cause.message : String(cause);
    hostCheckStatus.update((prev) => ({ ...prev, [rootId]: errMsg }));
    showToast(errMsg);
    hapticNotification('error');
    return false;
  }
}

let started = false;

let restored: LocalRef | undefined;
export const restoredLocal = () => restored;

export function startHostPool() {
  if (started) return;
  started = true;
  startConnectionDiagnostics();

  effect(() =>
    followScanLink(isBootstrapped, currentDeepLink, hasPairedHosts, () =>
      pairingModalOpen.set(true),
    ),
  );

  onHostState((next) => {
    applySnapshot(next);
  });

  onHostPath(({ rootId, generation, pathSummary }) => {
    if (activeHostInfo(rootId)?.generation === generation)
      paths.update((previous) => ({ ...previous, [rootId]: { generation, pathSummary } }));
  });

  UrlScheme.on('open', ({ url }) => {
    if (url) handleIncomingUrl(url);
  });

  let wasActive: boolean | undefined;
  let previousNetwork: ReturnType<typeof network> | undefined;
  effect(() => {
    const active = lifecycle() === 'active';
    const route = network();
    const resumed = wasActive === false && active;
    const firstActive = wasActive === undefined && active;
    const routeChanged = previousNetwork !== undefined && previousNetwork !== route;
    wasActive = active;
    previousNetwork = route;
    untracked(() => {
      if (firstActive || resumed) {
        void liveActivity({ kind: 'reconcile' }).catch((cause) =>
          console.warn('Could not reconcile Live Activity', cause),
        );
      }
      if (active && (resumed || routeChanged) && connectedHosts().length > 0) {
        void networkChange().catch((cause) =>
          console.warn('Could not refresh network paths', cause),
        );
      }
      syncReconnect(active && route.online && (resumed || routeChanged));
      if (active && (resumed || routeChanged)) refreshDirectory();
    });
  });

  setInterval(refreshDirectory, 15_000);
  const bookmark =
    platform.os === 'ios'
      ? Storage.getItem(bookmarkKey).catch((cause) => {
          console.warn('Could not read the last conversation', cause);
          return null;
        })
      : null;
  void Promise.all([bootstrap(), bookmark]).then(
    async ([{ pendingUri, ...initial }, saved]) => {
      setDiagnosticEpoch(initial.diagnosticEpoch ?? 0);
      applySnapshot(initial);
      if (platform.os === 'ios') await refreshLocal(snapshot()!);
      savedConversation = saved;
      if (pendingUri) handleIncomingUrl(pendingUri);
      else if (!currentDeepLink() && !isPairingModalOpen() && !isAdvancedSheetOpen()) {
        const [root, binding, sessionId] = saved?.split(':') ?? [];
        const cached = localHosts().find(
          (h) =>
            h.owner.rootId === root && !!binding && (h.direct === binding || h.server === binding),
        );
        if (cached) {
          launchComputer = root;
          if (sessionId && cached.chats.some((c) => c.sessionId === sessionId))
            restored = { id: cached.id, sessionId };
          else if (sessionId) launchComputer = resumeConversation(saved, initial.server);
        } else launchComputer = resumeConversation(saved, initial.server);
      }
      bootstrapped.set(true);
      refreshDirectory();
    },
    (cause) => {
      bootstrapError.set(cause instanceof Error ? cause.message : String(cause));
      bootstrapped.set(true);
    },
  );
}
