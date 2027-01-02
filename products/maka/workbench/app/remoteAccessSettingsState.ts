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

import { Clipboard, computed, openUrl, platform, signal } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type { ServerUpdateRequest, ServerUpdateStatus } from './ServerUpdates';
import type { HostUpdateRequest, HostUpdateStatus } from './HostUpdates';
import { tr } from './locale';
import { pairingQr } from './pairingQr';
import {
  buildUnifiedDevices,
  computeAccessSummary,
  isRemoteTurnOffUncertain,
  parseJoinInviteRole,
  resolveJoinRole,
  resolveQrChannels,
  resolveRemoteAccessAnchorSubpage,
  type ConnectComputerTab,
  type QrChannel,
  type RemoteAccessSubpage,
  type UnifiedDeviceRevokeAction,
} from './remoteAccessCore';
import { createSettingsDiscard } from './settingsDiscard';

type RelayConfig = {
  endpoint: { url: string; quicPort: number | null; certSha256: string | null };
  caDerPath: string | null;
  hasAuthToken: boolean;
};
type Config = { enabled: boolean; relayOnly: boolean; relays: RelayConfig[] };
type ExternalServerStatus = {
  serverUrl: string;
  mirrorEnabled: boolean;
  configSyncEnabled: boolean;
  certSha256?: string | null;
};
type PathSource = 'serverDefault' | 'manualPublic' | 'localDirect';
type Status = {
  paths: {
    source: PathSource;
    status: 'disabled' | 'starting' | 'connected' | 'error';
    registeredRelays: RelayConfig['endpoint'][];
    error: string | null;
  }[];
  pairingPaths: PathSource[];
  roomPaths: PathSource[];
  cliOverrides: { relays: boolean; relayOnly: boolean };
  builtinStatus: BuiltinServerStatus;
  fleet: FleetServerStatus | null;
  config: Config;
  localComputerName: string;
  peerId: string;
  serverDevices: {
    rosterId: string;
    error: string | null;
    devices: {
      peerId: string;
      name: string;
      canSetAdmin: boolean;
      hostAdmin: boolean;
      allowedOnHost: boolean;
      grantApplied: boolean;
    }[];
  } | null;
  sas: { peerId: string; sas: string; at: number } | null;
  inviteState: 'pending' | 'expired' | 'consumed' | null;
} & (
  | { directoryRole: 'joined'; externalServer: ExternalServerStatus }
  | { directoryRole: 'none' | 'builtin' | 'invalidMembership'; externalServer?: never }
);
type Device = { peerId: string; label: string; createdAt: string; lastActiveAt: string | null };
type Invite = { uri: string; inviteId: string; expiresAtMs: number };
type ActiveInvite = Invite & { qr: ReturnType<typeof pairingQr>; requestedAt: number };
type Pairing =
  | { kind: 'idle' }
  | { kind: 'active'; invite: ActiveInvite }
  | { kind: 'expired'; qr: ReturnType<typeof pairingQr> | null };
type RelayDraft = {
  id: number;
  url: string;
  quicPort: string;
  certSha256: string;
  caDerPath: string;
  auth: 'keep' | 'clear' | 'replace';
  token: string;
};
type Draft = { enabled: boolean; relayOnly: boolean; relays: RelayDraft[] };
type BuiltinServerBindMode = 'localOnly' | 'network' | 'custom';
type BuiltinServerTlsMode = 'auto' | 'custom' | 'http';
type BuiltinServerConfig = {
  enabled: boolean;
  apiPort: number;
  relayPort: number;
  bindMode: BuiltinServerBindMode;
  bindIp: string | null;
  advertiseHost: string | null;
  extraHosts: string[];
  allowInsecureHttp: boolean;
  quicPort: number | null;
  tlsCertPath: string | null;
  tlsKeyPath: string | null;
  tlsSans: string[];
  webEnabled: boolean;
  webOrigins: string[];
  notifyWebhook: string | null;
  stateDir: string | null;
  mirrorEnabled: boolean;
};

type BuiltinServerStatus = {
  instanceId?: string;
  config: BuiltinServerConfig;
  hasRelayAuthToken: boolean;
  state: 'stopped' | 'running' | 'error';
  webUrl: string | null;
  localWebUrl?: string | null;
  serverUrl: string | null;
  reachableAddresses?: { host: string }[];
  certSha256: string | null;
  adminToken: string | null;
  error: string | null;
};
type BuiltinServerDraft = {
  apiPort: string;
  relayPort: string;
  bindMode: BuiltinServerBindMode;
  bindIp: string;
  extraHosts: string;
  tlsMode: BuiltinServerTlsMode;
  quicPort: string;
  tlsCertPath: string;
  tlsKeyPath: string;
  webEnabled: boolean;
  webOrigins: string;
  relayAuthAction: 'keep' | 'replace' | 'clear';
  relayAuthToken: string;
  notifyWebhook: string;
  stateDir: string;
  mirrorEnabled: boolean;
};
type ActiveBuiltinInvite = {
  instanceId: string;
  localWebUrl?: string | null;
  token: string;
  role: 'host' | 'device';
  expiresAtMs: number;
  inviteUri: string;
  cliCommand: string | null;
  qr: ReturnType<typeof pairingQr>;
};
export type ServerScope = 'builtin' | 'external';
type FleetServerStatus = {
  serverUrl?: string | null;
  builtinAttached: boolean;
  builtinInstanceId?: string | null;
  devicePeerId: string;
};
type ServerHostEntry = {
  rootId: string;
  peerId: string;
  displayName: string;
  online: boolean;
  relayUrls?: readonly unknown[];
  version: string | null;
  contractMismatch: boolean;
  updateSupported: boolean;
};
type UpdateSelection = { scope: ServerScope; instanceId: string; computer: ServerHostEntry };
type ServerDeviceEntry = {
  peerId: string;
  displayName: string;
  role: 'device' | 'control';
  hostRootId?: string | null;
};
type ServerDirectorySnapshot = {
  instanceId: string;
  hosts: ServerHostEntry[];
  devices: ServerDeviceEntry[];
};
export type DeviceRevokeTarget = {
  displayName: string;
  kind: 'phone' | 'computer';
  actions: UnifiedDeviceRevokeAction[];
};

function parseCsvList(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

export const DEFAULT_RELAY_QUIC_PORT = '7842';

export function isPlainHttpUrl(url: string): boolean {
  return url.trim().toLowerCase().startsWith('http://');
}

function isLoopbackIp(ip: string): boolean {
  const trimmed = ip.trim();
  return trimmed === '::1' || trimmed === '127.0.0.1' || /^127\.\d+\.\d+\.\d+$/.test(trimmed);
}

export function builtinDraftUsesHttps(draft: BuiltinServerDraft): boolean {
  if (draft.bindMode === 'localOnly') {
    return false;
  }
  if (draft.bindMode === 'custom' && isLoopbackIp(draft.bindIp)) {
    return draft.tlsMode === 'custom';
  }
  return draft.tlsMode !== 'http';
}

export function createRemoteAccessSettings(host: ApplicationHost) {
  const status = signal<Status | null>(null);
  const devices = signal<Device[]>([]);
  const draft = signal<Draft | null>(null);
  const builtinStatus = () => status()?.builtinStatus;
  const fleetServer = () => status()?.fleet;
  const relayBusy = signal(false);
  const relayError = signal('');
  const devicesLoading = signal(false);
  const deviceError = signal('');
  const builtinDraft = signal<BuiltinServerDraft | null>(null);
  const builtinDirty = signal(false);
  const builtinBusy = signal(false);
  const builtinError = signal('');

  const subpage = signal<RemoteAccessSubpage>('root');
  const connectTab = signal<ConnectComputerTab>('join');
  const qrOpen = signal(false);
  const qrPreferredChannel = signal<QrChannel | null>(null);
  const confirmingTurnOff = signal(false);
  const turnOffBusy = signal(false);

  const builtinInvite = signal<ActiveBuiltinInvite | null>(null);
  const builtinInviteExpired = signal(false);
  const builtinInviteBusy = signal(false);
  const builtinInviteError = signal('');
  const builtinInviteControl = signal(false);

  const computerInvite = signal<ActiveBuiltinInvite | null>(null);
  const computerInviteBusy = signal(false);
  const computerInviteError = signal('');

  const joinInviteLink = signal('');
  const shareComputer = signal(true);
  const inviteRole = computed(() => parseJoinInviteRole(joinInviteLink()));
  const joinDisplayName = signal<string | null>(null);
  const joinNoMirror = signal(false);
  const joinNoConfigSync = signal(false);
  const joinAllowInsecureHttp = signal(false);
  const joinBusy = signal(false);
  const joinRole = computed(() =>
    resolveJoinRole({
      directoryRole: status()?.directoryRole,
      fleet: fleetServer(),
      inviteRole: inviteRole(),
      shareComputer: shareComputer(),
      busy: joinBusy(),
    }),
  );
  const joinError = signal('');
  const joinUrl = signal('');
  const joinPin = signal('');
  const usingCode = () =>
    !!joinInviteLink().trim() && !joinInviteLink().trim().startsWith('maka://');
  const confirmingLeave = signal<'host' | 'fleet' | null>(null);
  const builtinDirectory = signal<ServerDirectorySnapshot | null>(null);
  const builtinDirectoryLoaded = signal(false);
  const builtinDirectoryError = signal('');
  const externalDirectory = signal<ServerDirectorySnapshot | null>(null);
  const externalDirectoryLoaded = signal(false);
  const externalDirectoryError = signal('');
  const revokeTarget = signal<DeviceRevokeTarget | null>(null);
  const updateSelection = signal<UpdateSelection | null>(null);
  const revokeBusy = signal(false);
  const revokeError = signal('');
  const serverDeviceAccessBusy = signal(false);

  const manualRootId = signal('');
  const manualEndpoint = signal('');
  const manualBearer = signal('');
  const manualName = signal('');
  const manualBusy = signal(false);
  const manualError = signal('');
  const manualNotice = signal('');

  const pairing = signal<Pairing>({ kind: 'idle' });
  const activeInvite = () => {
    const value = pairing();
    return value.kind === 'active' ? value.invite : null;
  };
  const updateClock = () => {
    const now = Date.now();
    const pInvite = activeInvite();
    if (pInvite && now >= pInvite.expiresAtMs) {
      pairing.set({ kind: 'expired', qr: pInvite.qr });
    }
    const bInvite = builtinInvite();
    if (bInvite && now >= bInvite.expiresAtMs && !builtinInviteExpired()) {
      builtinInviteExpired.set(true);
    }
    const cInvite = computerInvite();
    if (cInvite && now >= cInvite.expiresAtMs) {
      computerInvite.set(null);
    }
    clock.set(now);
  };

  const busy = signal(false);
  const dirty = signal(false);
  const loadError = signal('');
  const actionError = signal('');
  const copied = signal('');
  const clock = signal(Date.now());
  let generation = 0;
  let observation = 0;
  let directoryFetchedAt = 0;
  let active = false;
  let nextId = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let copyRequest = 0;

  const blank = (): RelayDraft => ({
    id: ++nextId,
    url: '',
    quicPort: DEFAULT_RELAY_QUIC_PORT,
    certSha256: '',
    caDerPath: '',
    auth: 'keep',
    token: '',
  });
  const fromConfig = (config: Config): Draft => ({
    enabled: config.enabled,
    relayOnly: config.relayOnly,
    relays: config.relays.length
      ? config.relays.map((relay) => ({
          ...blank(),
          url: relay.endpoint.url,
          quicPort: String(relay.endpoint.quicPort ?? ''),
          certSha256: relay.endpoint.certSha256 ?? '',
          caDerPath: relay.caDerPath ?? '',
        }))
      : [blank()],
  });
  const fromBuiltinConfig = (config: BuiltinServerConfig): BuiltinServerDraft => {
    const hasCustomCert = Boolean(config.tlsCertPath || config.tlsKeyPath);
    const tlsMode: BuiltinServerTlsMode = config.allowInsecureHttp
      ? 'http'
      : hasCustomCert
        ? 'custom'
        : 'auto';
    const combinedExtraHosts = new Set(
      [config.advertiseHost, ...config.extraHosts, ...config.tlsSans]
        .map((host) => host?.trim())
        .filter(Boolean),
    );
    return {
      apiPort: String(config.apiPort),
      relayPort: String(config.relayPort),
      bindMode: config.bindMode,
      bindIp: config.bindIp ?? '',
      extraHosts: [...combinedExtraHosts].join(', '),
      tlsMode,
      quicPort: config.quicPort != null ? String(config.quicPort) : '',
      tlsCertPath: config.tlsCertPath ?? '',
      tlsKeyPath: config.tlsKeyPath ?? '',
      webEnabled: config.webEnabled,
      webOrigins: config.webOrigins.join(', '),
      relayAuthAction: 'keep',
      relayAuthToken: '',
      notifyWebhook: config.notifyWebhook ?? '',
      stateDir: config.stateDir ?? '',
      mirrorEnabled: config.mirrorEnabled,
    };
  };
  const resetBuiltin = (config: BuiltinServerConfig) => {
    builtinDraft.set(fromBuiltinConfig(config));
    builtinDirty.set(false);
  };
  const setBuiltinDraft = (next: BuiltinServerDraft) => {
    builtinDraft.set(next);
    builtinDirty.set(true);
    builtinError.set('');
  };
  const reset = (config: Config) => {
    draft.set(fromConfig(config));
    dirty.set(false);
  };
  const cancelDeviceRevoke = () => {
    revokeTarget.set(null);
    revokeError.set('');
  };
  const anyDirty = () => dirty() || builtinDirty();
  const anyBusy = () =>
    busy() ||
    relayBusy() ||
    builtinBusy() ||
    turnOffBusy() ||
    joinBusy() ||
    revokeBusy() ||
    serverDeviceAccessBusy() ||
    builtinInviteBusy() ||
    computerInviteBusy() ||
    manualBusy();
  const discardAll = () => {
    if (dirty() && status()) reset(status()!.config);
    if (builtinDirty() && builtinStatus()) resetBuiltin(builtinStatus()!.config);
    relayError.set('');
    builtinError.set('');
  };
  const discarding = createSettingsDiscard(anyDirty, discardAll);
  const setDraft = (value: Draft) => {
    draft.set(value);
    dirty.set(true);
    relayError.set('');
  };

  let deviceRequest = 0;
  const loadDevices = async (run: number) => {
    const id = ++deviceRequest;
    devicesLoading.set(true);
    try {
      const peers = (await host.listPairedDevices()) as Device[];
      if (run !== generation || id !== deviceRequest) return;
      devices.set(peers);
      deviceError.set('');
    } catch (error) {
      if (run === generation && id === deviceRequest) deviceError.set(String(error));
    } finally {
      if (run === generation && id === deviceRequest) devicesLoading.set(false);
    }
  };

  const directoryRequest = { builtin: 0, external: 0 };
  const refreshDirectory = async (run: number, scope: ServerScope, connected: boolean) => {
    const id = ++directoryRequest[scope];
    const directory = scope === 'builtin' ? builtinDirectory : externalDirectory;
    const loaded = scope === 'builtin' ? builtinDirectoryLoaded : externalDirectoryLoaded;
    const error = scope === 'builtin' ? builtinDirectoryError : externalDirectoryError;
    const current = () => run === generation && id === directoryRequest[scope];
    if (!connected) {
      if (!current()) return;
      directory.set(null);
      loaded.set(false);
      error.set('');
    } else {
      try {
        const snapshot = (await host.serverDirectory(scope)) as ServerDirectorySnapshot;
        if (!current()) return;
        directory.set(snapshot);
        loaded.set(true);
        error.set('');
      } catch (cause) {
        if (!current()) return;
        // Keep the last known directory entries visible instead of pretending there are zero devices.
        error.set(String(cause));
      }
    }
    const pending = revokeTarget();
    const activeInstanceId = directory()?.instanceId;
    if (
      pending &&
      pending.actions.some(
        (action) =>
          action.kind !== 'paired' &&
          action.scope === scope &&
          action.instanceId !== activeInstanceId,
      )
    ) {
      revokeTarget.set(null);
      revokeError.set('');
    }
  };

  const load = async (run: number, forceDirectory = false) => {
    if (!active || run !== generation) return;
    clearTimeout(timer);
    const id = ++observation;
    const current = () => run === generation && id === observation;
    const inviteId = activeInvite()?.inviteId;
    try {
      const live = (await host.remoteAccessStatus(inviteId ?? null)) as Status;
      if (!current()) return;
      const previous = status();
      if (!dirty() && JSON.stringify(previous?.config) !== JSON.stringify(live.config))
        reset(live.config);
      const builtin = live.builtinStatus;
      if (
        !builtinDirty() &&
        JSON.stringify(previous?.builtinStatus.config) !== JSON.stringify(builtin.config)
      )
        resetBuiltin(builtin.config);
      if (builtin.state !== 'running' || builtinInvite()?.instanceId !== builtin.instanceId) {
        builtinInvite.set(null);
        builtinInviteExpired.set(false);
      }
      if (builtin.state !== 'running' || computerInvite()?.instanceId !== builtin.instanceId) {
        computerInvite.set(null);
      }
      if (inviteId && activeInvite()?.inviteId === inviteId) {
        if (live.inviteState === 'expired') {
          pairing.set({ kind: 'expired', qr: activeInvite()?.qr ?? null });
        }
        if (live.inviteState === 'consumed') {
          pairing.set({ kind: 'idle' });
          qrOpen.set(false);
          void loadDevices(run);
        }
      }
      status.set(live);
      loadError.set('');
      const builtinChanged = previous?.builtinStatus.instanceId !== builtin.instanceId;
      const externalChanged = previous?.fleet?.serverUrl !== live.fleet?.serverUrl;
      if (
        forceDirectory ||
        builtinChanged ||
        externalChanged ||
        Date.now() - directoryFetchedAt >= 4500
      ) {
        directoryFetchedAt = Date.now();
        if (builtinChanged) {
          builtinDirectory.set(null);
          builtinDirectoryLoaded.set(false);
        }
        if (externalChanged) {
          externalDirectory.set(null);
          externalDirectoryLoaded.set(false);
        }
        void refreshDirectory(run, 'builtin', !!live.fleet && builtin.state === 'running');
        void refreshDirectory(run, 'external', !!live.fleet?.serverUrl);
      }
    } catch (error) {
      if (current()) loadError.set(String(error));
    } finally {
      if (current()) {
        updateClock();
        const ticking =
          Boolean(activeInvite()) ||
          (qrOpen() && Boolean(builtinInvite()) && !builtinInviteExpired());
        timer = setTimeout(() => void load(run), ticking ? 1000 : 5000);
      }
    }
  };
  const refresh = () => {
    if (!active) return;
    void loadDevices(generation);
    void load(generation, true);
  };
  const perform = async (operation: (current: () => boolean) => Promise<void>) => {
    if (busy()) return;
    const run = generation;
    const current = () => run === generation;
    busy.set(true);
    actionError.set('');
    try {
      await operation(current);
    } catch (error) {
      if (current()) actionError.set(String(error));
    } finally {
      if (current()) busy.set(false);
    }
  };
  const portError = (relay: RelayDraft) =>
    relay.quicPort.trim() !== '' &&
    (!/^\d+$/.test(relay.quicPort.trim()) ||
      Number(relay.quicPort) < 1 ||
      Number(relay.quicPort) > 65535);
  const normalizeUrl = (url: string) => host.normalizeRemoteRelayUrl(url.trim());
  const urlError = (relay: RelayDraft) => !normalizeUrl(relay.url);
  const hasSavedToken = (relay: RelayDraft) => {
    const url = normalizeUrl(relay.url);
    return !!status()?.config.relays.some(
      (saved) => saved.endpoint.url === url && saved.hasAuthToken,
    );
  };
  const relayAuth = (relay: RelayDraft) =>
    relay.auth === 'clear' && !hasSavedToken(relay) ? 'keep' : relay.auth;

  const saveBuiltin = async (enabled: boolean): Promise<boolean> => {
    const currentDraft = builtinDraft();
    if (!currentDraft || builtinBusy()) return false;
    const validPort = (raw: string) =>
      /^\d+$/.test(raw.trim()) && Number(raw) >= 1 && Number(raw) <= 65535;
    if (!validPort(currentDraft.apiPort) || !validPort(currentDraft.relayPort)) {
      builtinError.set(tr('Enter a port from 1 to 65535.'));
      return false;
    }
    const apiPort = Number(currentDraft.apiPort);
    const relayPort = Number(currentDraft.relayPort);
    if (apiPort === relayPort) {
      builtinError.set(tr('Web & API port and Relay port must be different.'));
      return false;
    }
    if (currentDraft.bindMode === 'custom' && !currentDraft.bindIp.trim()) {
      builtinError.set(tr('Enter a bind IP address for custom network mode.'));
      return false;
    }
    const https = builtinDraftUsesHttps(currentDraft);
    const quicRaw = https ? currentDraft.quicPort.trim() : '';
    if (quicRaw && !validPort(quicRaw)) {
      builtinError.set(tr('Enter a QUIC UDP port from 1 to 65535.'));
      return false;
    }
    const useCustomCert = https && currentDraft.tlsMode === 'custom';
    const certPath = useCustomCert ? currentDraft.tlsCertPath.trim() || null : null;
    const keyPath = useCustomCert ? currentDraft.tlsKeyPath.trim() || null : null;
    if (useCustomCert && (!certPath || !keyPath)) {
      builtinError.set(tr('Custom TLS requires both certificate and private key paths.'));
      return false;
    }
    let relayAuthToken: string | null = null;
    let relayAuthTokenClear = false;
    if (https) {
      if (currentDraft.relayAuthAction === 'clear') {
        relayAuthTokenClear = true;
      } else if (currentDraft.relayAuthAction === 'replace') {
        const trimmed = currentDraft.relayAuthToken.trim();
        if (!trimmed) {
          builtinError.set(tr('Enter a Bearer token, or choose Keep or Clear.'));
          return false;
        }
        relayAuthToken = trimmed;
      }
    }
    const run = generation;
    builtinBusy.set(true);
    builtinError.set('');
    let ok = false;
    try {
      const updated = (await host.updateBuiltinServer({
        enabled,
        apiPort,
        relayPort,
        bindMode: currentDraft.bindMode,
        bindIp: currentDraft.bindMode === 'custom' ? currentDraft.bindIp.trim() : null,
        advertiseHost: null,
        extraHosts:
          currentDraft.bindMode === 'localOnly' ? [] : parseCsvList(currentDraft.extraHosts),
        allowInsecureHttp: currentDraft.bindMode !== 'localOnly' && currentDraft.tlsMode === 'http',
        quicPort: quicRaw ? Number(quicRaw) : null,
        tlsCertPath: certPath,
        tlsKeyPath: keyPath,
        tlsSans: [],
        webEnabled: currentDraft.webEnabled,
        webOrigins: parseCsvList(currentDraft.webOrigins),
        relayAuthToken,
        relayAuthTokenClear,
        notifyWebhook: currentDraft.notifyWebhook.trim() || null,
        stateDir: currentDraft.stateDir.trim() || null,
        mirrorEnabled: currentDraft.mirrorEnabled,
      })) as BuiltinServerStatus;
      if (run === generation) {
        resetBuiltin(updated.config);
        ok = true;
      }
    } catch (cause) {
      if (run === generation) builtinError.set(String(cause));
    } finally {
      await load(run, true);
      if (run === generation) builtinBusy.set(false);
    }
    return ok;
  };
  const canPair = () => !loadError() && !!status()?.pairingPaths.length;
  const directoryFor = (scope: ServerScope) =>
    scope === 'builtin' ? builtinDirectory() : externalDirectory();
  const directoryErrorFor = (scope: ServerScope) =>
    scope === 'builtin' ? builtinDirectoryError() : externalDirectoryError();

  const canRevokeServerMembers = (scope: ServerScope) => {
    const fleet = fleetServer();
    if (!fleet) return false;
    if (scope === 'builtin') return fleet.builtinAttached;
    const dir = externalDirectory();
    if (!dir) return false;
    return dir.devices.some(
      (device) => device.peerId === fleet.devicePeerId && device.role === 'control',
    );
  };

  const accessSummary = () => {
    const live = status();
    return live ? computeAccessSummary(live) : null;
  };
  const unifiedDevices = () => {
    const live = status();
    if (!live) return [];
    return buildUnifiedDevices({
      pairedDevices: devices(),
      builtinDirectory: builtinDirectory(),
      externalDirectory: externalDirectory(),
      serverDevices: live.serverDevices,
      selfHostPeerId: live.peerId,
      selfDevicePeerId: live.fleet?.devicePeerId ?? '',
      canRevokeBuiltin: canRevokeServerMembers('builtin'),
      canRevokeExternal: canRevokeServerMembers('external'),
    });
  };
  const qrChannels = () =>
    resolveQrChannels({
      canPair: canPair(),
      builtinRunning: builtinStatus()?.state === 'running',
      preferred: qrPreferredChannel(),
    });
  const createBuiltinInvite = async (role: 'host' | 'device') => {
    const isHost = role === 'host';
    const busySig = isHost ? computerInviteBusy : builtinInviteBusy;
    const errorSig = isHost ? computerInviteError : builtinInviteError;
    if (busySig()) return;
    const run = generation;
    busySig.set(true);
    errorSig.set('');
    try {
      const res = (await host.builtinServerInvite({
        role,
        expectedInstanceId: builtinStatus()?.instanceId,
        ttlSecs: 3600,
        maxUses: 1,
        control: isHost ? builtinInviteControl() : false,
      })) as Omit<ActiveBuiltinInvite, 'qr'>;
      if (run !== generation) return;
      copied.set('');
      clock.set(Date.now());
      const built = { ...res, qr: pairingQr(res.inviteUri) };
      if (isHost) {
        computerInvite.set(built);
      } else {
        builtinInviteExpired.set(false);
        builtinInvite.set(built);
      }
      await load(run);
    } catch (error) {
      if (run === generation) errorSig.set(String(error));
    } finally {
      if (run === generation) busySig.set(false);
    }
  };
  const startPair = () =>
    void perform(async (current) => {
      if (!canPair()) return;
      const requestedAt = Date.now();
      const fresh = (await host.prepareDevicePairing(status()!.localComputerName)) as Invite;
      if (!current()) return;
      copied.set('');
      clock.set(Date.now());
      pairing.set({
        kind: 'active',
        invite: { ...fresh, requestedAt, qr: pairingQr(fresh.uri) },
      });
      await load(generation);
    });
  const openMobileQr = (preferred?: QrChannel) => {
    if (preferred) qrPreferredChannel.set(preferred);
    qrOpen.set(true);
    const channel = qrChannels().active;
    if (channel === 'public') {
      if (!activeInvite()) startPair();
    } else if (channel === 'local') {
      if (!builtinInvite() || builtinInviteExpired()) {
        void createBuiltinInvite('device');
      }
    }
  };
  const closeMobileQr = () => {
    qrOpen.set(false);
  };
  const regenerateMobileQr = () => {
    const channel = qrChannels().active;
    if (channel === 'public') {
      startPair();
    } else if (channel === 'local') {
      void createBuiltinInvite('device');
    }
  };
  const turnOffNow = async () => {
    if (turnOffBusy()) return;
    const run = generation;
    turnOffBusy.set(true);
    actionError.set('');
    try {
      if (builtinStatus()?.config.enabled) {
        await saveBuiltin(false);
      }
      const currentDraft = draft();
      if (
        run === generation &&
        status()?.config.enabled &&
        !status()?.cliOverrides.relays &&
        currentDraft
      ) {
        const config = await apply({ ...currentDraft, enabled: false });
        if (run === generation) reset(config);
      }
      if (run === generation) {
        confirmingTurnOff.set(false);
        qrOpen.set(false);
        pairing.set({ kind: 'idle' });
        builtinInvite.set(null);
        builtinInviteExpired.set(false);
        await load(run, true);
      }
    } catch (cause) {
      if (run === generation) actionError.set(String(cause));
    } finally {
      if (run === generation) turnOffBusy.set(false);
    }
  };
  const turnOnRemoteAccess = async () => {
    const run = generation;
    const ok = await saveBuiltin(true);
    if (!ok || run !== generation) return;
    if (builtinStatus()?.state === 'running' || canPair()) {
      openMobileQr();
    }
  };
  const apply = async ({ enabled, relayOnly, relays }: Draft) => {
    if (relays.length === 1 && !relays[0]!.url.trim()) relays = [];
    if ((enabled && !relays.length) || relays.some(urlError))
      throw new Error(tr('Enter an HTTP or HTTPS relay URL.'));
    if (relays.some(portError)) throw new Error(tr('Enter a port from 1 to 65535.'));
    return (await host.updateRemoteAccess(
      {
        enabled,
        relayOnly,
        relays: relays.map((relay) => {
          const plainHttp = isPlainHttpUrl(relay.url);
          return {
            endpoint: {
              url: relay.url.trim(),
              quicPort: relay.quicPort.trim() ? Number(relay.quicPort) : null,
              certSha256: !plainHttp ? relay.certSha256.trim() || null : null,
            },
            caDerPath: !plainHttp ? relay.caDerPath.trim() || null : null,
            auth: { kind: relayAuth(relay) },
          };
        }),
      },
      relays.map((relay) => (relay.auth === 'replace' ? relay.token : null)),
    )) as Config;
  };

  return {
    status,
    devices,
    updateSelection,
    async serverUpdate(instanceId: string, request: ServerUpdateRequest) {
      return (await host.serverUpdate(instanceId, request)) as ServerUpdateStatus;
    },
    async hostUpdate({ scope, instanceId, computer }: UpdateSelection, request: HostUpdateRequest) {
      return (await host.hostUpdate(
        scope,
        instanceId,
        computer.rootId,
        computer.peerId,
        request,
      )) as HostUpdateStatus;
    },
    serverDeviceAccessBusy,
    async setServerDeviceAccess(
      rosterId: string,
      peerId: string,
      permission: 'access' | 'admin',
      allowed: boolean,
    ) {
      if (serverDeviceAccessBusy()) return;
      const run = generation;
      serverDeviceAccessBusy.set(true);
      joinError.set('');
      try {
        if (permission === 'admin') await host.setHostAdmin(rosterId, peerId, allowed);
        else await host.setServerDeviceAccess(rosterId, peerId, allowed);
        if (run === generation) await load(generation);
      } catch (cause) {
        if (run === generation) joinError.set(String(cause));
      } finally {
        if (run === generation) serverDeviceAccessBusy.set(false);
      }
    },
    draft,
    builtinStatus,
    builtinDraft,
    builtinDirty,
    builtinBusy,
    builtinError,
    subpage,
    connectTab,
    setConnectTab: connectTab.set,
    openSubpage(next: RemoteAccessSubpage, tab?: ConnectComputerTab) {
      const go = () => {
        if (next === 'connect-computer' && tab) {
          connectTab.set(tab);
        }
        subpage.set(next);
      };
      if (subpage() !== next && anyDirty()) {
        discarding.leave(go);
        return;
      }
      go();
    },
    returnToRoot() {
      if (subpage() === 'root') return;
      if (anyDirty()) {
        discarding.leave(() => subpage.set('root'));
        return;
      }
      subpage.set('root');
    },
    title: () => {
      switch (subpage()) {
        case 'connect-computer':
          return tr('Connect another computer');
        case 'advanced':
          return tr('Advanced network & server settings');
        default:
          return tr('Remote Access');
      }
    },
    nested: () => subpage() !== 'root',
    revealTarget(id: string) {
      const target = resolveRemoteAccessAnchorSubpage(id);
      if (target.subpage === 'connect-computer' && target.connectTab) {
        connectTab.set(target.connectTab);
      }
      subpage.set(target.subpage);
      return id === 'remote-access' ? null : id;
    },
    accessSummary,
    unifiedDevices,
    qrOpen,
    qrChannels,
    openMobileQr,
    closeMobileQr,
    switchQrChannel(channel: QrChannel) {
      openMobileQr(channel);
    },
    regenerateMobileQr,
    turnOnRemoteAccess,
    confirmingTurnOff,
    turnOffBusy,
    deviceCountUncertain: () => {
      const live = status();
      return isRemoteTurnOffUncertain({
        devicesLoading: devicesLoading(),
        deviceError: deviceError(),
        builtinDirectoryError: builtinDirectoryError(),
        externalDirectoryError: externalDirectoryError(),
        expectBuiltinDirectory: Boolean(live?.fleet && live.builtinStatus.state === 'running'),
        builtinDirectoryLoaded: builtinDirectoryLoaded(),
        expectExternalDirectory: Boolean(live?.fleet?.serverUrl),
        externalDirectoryLoaded: externalDirectoryLoaded(),
      });
    },
    requestTurnOffRemoteAccess() {
      const live = status();
      const uncertain = isRemoteTurnOffUncertain({
        devicesLoading: devicesLoading(),
        deviceError: deviceError(),
        builtinDirectoryError: builtinDirectoryError(),
        externalDirectoryError: externalDirectoryError(),
        expectBuiltinDirectory: Boolean(live?.fleet && live.builtinStatus.state === 'running'),
        builtinDirectoryLoaded: builtinDirectoryLoaded(),
        expectExternalDirectory: Boolean(live?.fleet?.serverUrl),
        externalDirectoryLoaded: externalDirectoryLoaded(),
      });
      if (unifiedDevices().length > 0 || uncertain) {
        confirmingTurnOff.set(true);
      } else {
        void turnOffNow();
      }
    },
    cancelTurnOff() {
      confirmingTurnOff.set(false);
    },
    confirmTurnOffRemoteAccess: turnOffNow,
    builtinInvite,
    builtinInviteExpired,
    builtinInviteBusy,
    builtinInviteError,
    builtinInviteControl,
    setBuiltinInviteControl(next: boolean) {
      builtinInviteControl.set(next);
      // Clear any previously generated computer invite whose permission level no longer matches.
      computerInvite.set(null);
      computerInviteError.set('');
    },
    dismissBuiltinInvite() {
      builtinInvite.set(null);
      builtinInviteExpired.set(false);
      builtinInviteError.set('');
    },
    computerInvite,
    computerInviteBusy,
    computerInviteError,
    dismissComputerInvite() {
      computerInvite.set(null);
      computerInviteError.set('');
    },
    openBuiltinInviteInBrowser() {
      const active = builtinInvite();
      const baseUrl = active?.localWebUrl;
      if (!active || !baseUrl) return;
      const target = baseUrl.replace(/\/+$/, '') + '/#invite=' + encodeURIComponent(active.token);
      void openUrl(target).catch((error) => {
        builtinInviteError.set(String(error));
      });
    },
    createBuiltinInvite,
    builtinSecondsLeft: () =>
      Math.max(0, Math.ceil(((builtinInvite()?.expiresAtMs ?? 0) - clock()) / 1000)),
    fleetServer,
    directoryFor,
    directoryErrorFor,
    canRevokeServerMembers,
    joinInviteLink,
    joinUrl,
    joinPin,
    usingCode,
    setJoinInviteLink(raw: string) {
      joinInviteLink.set(raw);
      joinError.set('');
      const role = inviteRole();
      if (role === 'device' || role === 'host') shareComputer.set(role === 'host');
    },
    joinRole,
    setJoinExposeAsHost: shareComputer.set,
    joinDisplayName: () => joinDisplayName() ?? status()?.localComputerName ?? '',
    setJoinDisplayName: (value: string) => joinDisplayName.set(value),
    joinNoMirror,
    setJoinNoMirror: joinNoMirror.set,
    joinNoConfigSync,
    setJoinNoConfigSync: joinNoConfigSync.set,
    joinAllowInsecureHttp,
    setJoinAllowInsecureHttp: joinAllowInsecureHttp.set,
    joinBusy,
    joinError,
    confirmingLeave,
    requestLeaveServer(role: 'host' | 'fleet') {
      joinError.set('');
      confirmingLeave.set(role);
    },
    cancelLeaveServer: () => confirmingLeave.set(null),
    async joinServer() {
      const { submission } = joinRole();
      if (joinBusy() || submission === null) return;
      const run = generation;
      joinBusy.set(true);
      joinError.set('');
      try {
        await host.joinMakaServer({
          invitation: joinInviteLink().trim(),
          serverUrl: usingCode() ? joinUrl().trim() : null,
          certSha256: usingCode() ? joinPin().trim() || null : null,
          exposeAsHost: submission === 'host',
          displayName: joinDisplayName()?.trim() || status()?.localComputerName,
          noMirror: joinNoMirror(),
          noConfigSync: joinNoConfigSync(),
          allowInsecureHttp: joinAllowInsecureHttp(),
        });
        if (run !== generation) return;
        joinInviteLink.set('');
        joinUrl.set('');
        joinPin.set('');
        joinDisplayName.set(null);
        joinAllowInsecureHttp.set(false);
        if (subpage() === 'connect-computer') subpage.set('root');
      } catch (cause) {
        if (run === generation) joinError.set(String(cause));
      } finally {
        await load(run, true);
        if (run === generation) joinBusy.set(false);
      }
    },
    async leaveServer() {
      const role = confirmingLeave();
      if (!role || joinBusy()) return;
      const run = generation;
      joinBusy.set(true);
      joinError.set('');
      try {
        await host.leaveMakaServer(role);
        if (run === generation) confirmingLeave.set(null);
      } catch (cause) {
        if (run === generation) joinError.set(String(cause));
      } finally {
        await load(run, true);
        if (run === generation) joinBusy.set(false);
      }
    },
    revokeTarget,
    revokeBusy,
    revokeError,
    requestDeviceRevoke(target: DeviceRevokeTarget) {
      revokeError.set('');
      revokeTarget.set(target);
    },
    cancelDeviceRevoke,
    async confirmDeviceRevoke() {
      const target = revokeTarget();
      if (!target || revokeBusy()) return;
      const run = generation;
      revokeBusy.set(true);
      revokeError.set('');
      try {
        for (const action of target.actions) {
          if (action.kind === 'paired') {
            await host.revokePairedDevice(action.peerId);
          } else if (action.kind === 'server-host') {
            await host.revokeServerHost(action.scope, action.instanceId, action.rootId, false);
          } else {
            await host.revokeServerDevice(action.scope, action.instanceId, action.peerId);
          }
          if (run !== generation) return;
        }
        revokeTarget.set(null);
        await Promise.all([loadDevices(run), load(run, true)]);
      } catch (error) {
        if (run === generation) {
          revokeError.set(String(error));
          await Promise.all([loadDevices(run), load(run, true)]);
        }
      } finally {
        if (run === generation) revokeBusy.set(false);
      }
    },
    manualRootId,
    setManualRootId: manualRootId.set,
    manualEndpoint,
    setManualEndpoint: manualEndpoint.set,
    manualBearer,
    setManualBearer: manualBearer.set,
    manualName,
    setManualName: manualName.set,
    manualBusy,
    manualError,
    manualNotice,
    async connectManualComputer() {
      if (manualBusy()) return;
      const rootId = manualRootId().trim();
      const endpoint = manualEndpoint().trim();
      const bearer = manualBearer().trim();
      const name = manualName().trim();
      if (!rootId || !endpoint || !bearer) {
        manualError.set(tr('Enter Root ID, endpoint URL, and Bearer token.'));
        return;
      }
      const run = generation;
      manualBusy.set(true);
      manualError.set('');
      manualNotice.set('');
      try {
        await host.connectRoot({
          rootId,
          endpoint,
          bearer,
          ...(name ? { name } : {}),
        });
        if (run !== generation) return;
        manualRootId.set('');
        manualEndpoint.set('');
        manualBearer.set('');
        manualName.set('');
        manualNotice.set(tr('Connected computer.'));
      } catch (error) {
        if (run === generation) manualError.set(String(error));
      } finally {
        if (run === generation) manualBusy.set(false);
      }
    },
    pairing,
    activeInvite,
    busy,
    dirty,
    relayBusy,
    relayError,
    deviceError,
    anyBusy,
    loadError,
    actionError,
    copied,
    discarding,
    portError,
    urlError,
    hasSavedToken,
    relayAuth,
    canPair,
    secondsLeft: () =>
      Math.max(0, Math.ceil(((activeInvite()?.expiresAtMs ?? 0) - clock()) / 1000)),
    sas: () => {
      const notice = status()?.sas;
      const pairing = activeInvite();
      return notice && pairing && notice.at >= pairing.requestedAt && clock() - notice.at < 120_000
        ? notice
        : null;
    },
    activate() {
      if (active || platform.idiom === 'terminal') return;
      active = true;
      directoryFetchedAt = 0;
      clock.set(Date.now());
      ++generation;
      refresh();
    },
    deactivate() {
      active = false;
      ++generation;
      clearTimeout(timer);
      clearTimeout(copyTimer);

      busy.set(false);
      relayBusy.set(false);
      serverDeviceAccessBusy.set(false);
      relayError.set('');
      devicesLoading.set(false);
      deviceError.set('');
      manualBearer.set('');
      joinInviteLink.set('');
      joinDisplayName.set(null);
      joinAllowInsecureHttp.set(false);
      builtinInviteControl.set(false);
      status.set(null);
      draft.set(null);

      builtinDraft.set(null);
      builtinDirty.set(false);
      builtinBusy.set(false);
      builtinError.set('');

      subpage.set('root');
      connectTab.set('join');
      qrOpen.set(false);
      qrPreferredChannel.set(null);
      confirmingTurnOff.set(false);
      turnOffBusy.set(false);

      builtinInvite.set(null);
      builtinInviteExpired.set(false);
      builtinInviteBusy.set(false);
      builtinInviteError.set('');
      computerInvite.set(null);
      computerInviteBusy.set(false);
      computerInviteError.set('');

      builtinDirectory.set(null);
      builtinDirectoryLoaded.set(false);
      builtinDirectoryError.set('');
      externalDirectory.set(null);
      externalDirectoryLoaded.set(false);
      externalDirectoryError.set('');
      revokeTarget.set(null);
      updateSelection.set(null);
      revokeBusy.set(false);
      revokeError.set('');
      confirmingLeave.set(null);
      joinBusy.set(false);
      joinError.set('');

      manualBusy.set(false);
      manualError.set('');
      manualNotice.set('');
      devices.set([]);
      pairing.set({ kind: 'idle' });
      copied.set('');
      dirty.set(false);
      loadError.set('');
      actionError.set('');
      discarding.clear();
    },
    refresh,
    discardRelay() {
      reset(status()!.config);
      relayError.set('');
    },
    back() {
      if (confirmingTurnOff()) {
        confirmingTurnOff.set(false);
        return false;
      }
      if (confirmingLeave()) {
        confirmingLeave.set(null);
        return false;
      }
      if (revokeTarget()) {
        cancelDeviceRevoke();
        return false;
      }
      if (subpage() !== 'root') {
        if (anyDirty()) {
          discarding.leave(() => subpage.set('root'));
          return false;
        }
        subpage.set('root');
        return false;
      }
      return !discarding.back();
    },
    navigation: () =>
      confirmingTurnOff() || confirmingLeave() || revokeTarget()
        ? 'revoke'
        : subpage() === 'root'
          ? 'remote-access'
          : `remote-access:${subpage()}`,
    anyDirty,
    discardAll,
    async saveAdvancedChanges() {
      const run = generation;
      if (dirty() && !relayBusy()) {
        relayBusy.set(true);
        relayError.set('');
        try {
          const config = await apply(draft()!);
          if (run === generation) {
            reset(config);
            pairing.set({ kind: 'idle' });
          }
        } catch (cause) {
          if (run === generation) relayError.set(String(cause));
        } finally {
          await load(run);
          if (run === generation) relayBusy.set(false);
        }
      }
      if (run === generation && builtinDirty() && builtinStatus()) {
        await saveBuiltin(builtinStatus()!.config.enabled);
      }
    },
    leave: discarding.leave,
    setEnabled(enabled: boolean) {
      setDraft({ ...draft()!, enabled });
    },
    setRelayOnly(relayOnly: boolean) {
      setDraft({ ...draft()!, relayOnly });
    },
    editRelay(id: number, edit: Partial<RelayDraft>) {
      const value = draft()!;
      setDraft({
        ...value,
        enabled:
          edit.url === undefined
            ? value.enabled
            : value.relays.some((r) => (r.id === id ? edit.url! : r.url).trim().length > 0),
        relays: value.relays.map((relay) => {
          if (relay.id !== id) return relay;
          const next = { ...relay, ...edit };
          if (edit.url !== undefined && normalizeUrl(edit.url) !== normalizeUrl(relay.url)) {
            return { ...next, auth: 'keep', token: '' };
          }
          return next;
        }),
      });
    },
    addRelay() {
      const value = draft()!;
      setDraft({ ...value, relays: [...value.relays, blank()] });
    },
    removeRelay(id: number) {
      const value = draft()!;
      const relays = value.relays.filter((relay) => relay.id !== id);
      setDraft({
        ...value,
        enabled: value.enabled && relays.some((relay) => relay.url.trim().length > 0),
        relays,
      });
    },
    async saveRelay() {
      if (!dirty() || relayBusy()) return;
      const run = generation;
      relayBusy.set(true);
      relayError.set('');
      try {
        const config = await apply(draft()!);
        if (run !== generation) return;
        reset(config);
        pairing.set({ kind: 'idle' });
      } catch (cause) {
        if (run === generation) relayError.set(String(cause));
      } finally {
        await load(run);
        if (run === generation) relayBusy.set(false);
      }
    },
    pair: startPair,
    builtinHasSavedRelayToken: () => Boolean(builtinStatus()?.hasRelayAuthToken),
    builtinRelayAuth: () => {
      const current = builtinDraft();
      if (!current) return 'keep' as const;
      return current.relayAuthAction === 'clear' && !builtinStatus()?.hasRelayAuthToken
        ? ('keep' as const)
        : current.relayAuthAction;
    },
    setBuiltinBindMode(bindMode: BuiltinServerBindMode) {
      const current = builtinDraft();
      if (!current) return;
      if (bindMode === 'localOnly') {
        setBuiltinDraft({
          ...current,
          bindMode,
          tlsMode: 'auto',
        });
      } else {
        setBuiltinDraft({ ...current, bindMode });
      }
    },
    editBuiltin(patch: Partial<BuiltinServerDraft>) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, ...patch });
    },
    discardBuiltin() {
      const saved = builtinStatus()?.config;
      if (saved) resetBuiltin(saved);
      builtinError.set('');
    },
    saveBuiltin,
    openBuiltinWebUrl(hash?: string) {
      // Prefer loopback HTTP URL on this machine so local Web Console & Storage open with
      // zero browser self-signed certificate warnings even in LAN HTTPS mode.
      const url = (fleetServer() && builtinStatus()?.localWebUrl) ?? builtinStatus()?.webUrl;
      if (url && (url.startsWith('http://') || url.startsWith('https://'))) {
        const target = hash ? url.replace(/#.*$/, '') + '#' + hash : url;
        void openUrl(target).catch((error) => builtinError.set(String(error)));
      }
    },
    async copy(key: string, value: string) {
      const run = generation;
      const request = ++copyRequest;
      const current = () => run === generation && request === copyRequest;
      try {
        await Clipboard.writeText(value);
        if (!current()) return;
        copied.set(key);
        clearTimeout(copyTimer);
        copyTimer = setTimeout(() => copied.set(''), 2000);
      } catch (error) {
        if (!current()) return;
        if (key === 'invite') {
          actionError.set(String(error));
        } else if (key === 'peer') {
          relayError.set(String(error));
        } else {
          builtinError.set(String(error));
        }
      }
    },
  };
}

export type RemoteAccessSettingsOwner = ReturnType<typeof createRemoteAccessSettings>;
