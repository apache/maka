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

import { Clipboard, openUrl, platform, signal } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type { ServerUpdateRequest, ServerUpdateStatus } from './ServerUpdates';
import type { HostUpdateRequest, HostUpdateStatus } from './HostUpdates';
import { tr } from './locale';
import { pairingQr } from './pairingQr';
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
type Pairing = { kind: 'idle' } | { kind: 'active'; invite: ActiveInvite } | { kind: 'expired' };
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
type ServerRevokeTarget =
  | { kind: 'host'; scope: ServerScope; instanceId: string; rootId: string; displayName: string }
  | { kind: 'device'; scope: ServerScope; instanceId: string; peerId: string; displayName: string };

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
  const deviceError = signal('');
  const builtinDraft = signal<BuiltinServerDraft | null>(null);
  const builtinDirty = signal(false);
  const builtinBusy = signal(false);
  const builtinError = signal('');

  const builtinInvite = signal<ActiveBuiltinInvite | null>(null);
  const builtinInviteBusy = signal(false);
  const builtinInviteError = signal('');
  const builtinInviteControl = signal(false);

  const joinInviteLink = signal('');
  const shareComputer = signal(true);
  const joinExposeAsHost = () =>
    status()?.directoryRole === 'none' &&
    (!fleetServer() || !!fleetServer()?.serverUrl || shareComputer());
  const joinDisplayName = signal<string | null>(null);
  const joinNoMirror = signal(false);
  const joinNoConfigSync = signal(false);
  const joinAllowInsecureHttp = signal(false);
  const joinBusy = signal(false);
  const joinError = signal('');
  const joinUrl = signal('');
  const joinPin = signal('');
  const usingCode = () =>
    !!joinInviteLink().trim() && !joinInviteLink().trim().startsWith('maka://');
  const confirmingLeave = signal<'host' | 'fleet' | null>(null);
  const builtinDirectory = signal<ServerDirectorySnapshot | null>(null);
  const builtinDirectoryError = signal('');
  const externalDirectory = signal<ServerDirectorySnapshot | null>(null);
  const externalDirectoryError = signal('');
  const serverRevokeTarget = signal<ServerRevokeTarget | null>(null);
  const updateSelection = signal<UpdateSelection | null>(null);
  const serverRevokeBusy = signal(false);
  const serverRevokeError = signal('');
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

    const bInvite = builtinInvite();
    if (bInvite && now >= bInvite.expiresAtMs) builtinInvite.set(null);
    clock.set(now);
  };
  const confirming = signal<Device | null>(null);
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
  const cancelRevoke = () => {
    confirming.set(null);
    actionError.set('');
  };
  const anyDirty = () => dirty() || builtinDirty();
  const anyBusy = () =>
    busy() ||
    relayBusy() ||
    builtinBusy() ||
    joinBusy() ||
    serverRevokeBusy() ||
    serverDeviceAccessBusy() ||
    builtinInviteBusy() ||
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
    try {
      const peers = (await host.listPairedDevices()) as Device[];
      if (run !== generation || id !== deviceRequest) return;
      devices.set(peers);
      deviceError.set('');
    } catch (error) {
      if (run === generation && id === deviceRequest) deviceError.set(String(error));
    }
  };

  const directoryRequest = { builtin: 0, external: 0 };
  const refreshDirectory = async (run: number, scope: ServerScope, connected: boolean) => {
    const id = ++directoryRequest[scope];
    const directory = scope === 'builtin' ? builtinDirectory : externalDirectory;
    const error = scope === 'builtin' ? builtinDirectoryError : externalDirectoryError;
    const current = () => run === generation && id === directoryRequest[scope];
    try {
      const snapshot = connected
        ? ((await host.serverDirectory(scope)) as ServerDirectorySnapshot)
        : null;
      if (!current()) return;
      directory.set(snapshot);
      error.set('');
    } catch (cause) {
      if (!current()) return;
      directory.set(null);
      error.set(String(cause));
    }
    const pending = serverRevokeTarget();
    if (pending?.scope === scope && pending.instanceId !== directory()?.instanceId) {
      serverRevokeTarget.set(null);
      serverRevokeError.set('');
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
      if (builtin.state !== 'running' || builtinInvite()?.instanceId !== builtin.instanceId)
        builtinInvite.set(null);
      if (inviteId && activeInvite()?.inviteId === inviteId) {
        if (live.inviteState === 'expired') pairing.set({ kind: 'expired' });
        if (live.inviteState === 'consumed') {
          pairing.set({ kind: 'idle' });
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
        if (builtinChanged) builtinDirectory.set(null);
        if (externalChanged) externalDirectory.set(null);
        void refreshDirectory(run, 'builtin', !!live.fleet && builtin.state === 'running');
        void refreshDirectory(run, 'external', !!live.fleet?.serverUrl);
      }
    } catch (error) {
      if (current()) loadError.set(String(error));
    } finally {
      if (current()) {
        updateClock();
        timer = setTimeout(() => void load(run), activeInvite() ? 1000 : 5000);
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

  const saveBuiltin = async (enabled: boolean) => {
    const currentDraft = builtinDraft();
    if (!currentDraft || builtinBusy()) return;
    const validPort = (raw: string) =>
      /^\d+$/.test(raw.trim()) && Number(raw) >= 1 && Number(raw) <= 65535;
    if (!validPort(currentDraft.apiPort) || !validPort(currentDraft.relayPort)) {
      builtinError.set(tr('Enter a port from 1 to 65535.'));
      return;
    }
    const apiPort = Number(currentDraft.apiPort);
    const relayPort = Number(currentDraft.relayPort);
    if (apiPort === relayPort) {
      builtinError.set(tr('Web & API port and Relay port must be different.'));
      return;
    }
    if (currentDraft.bindMode === 'custom' && !currentDraft.bindIp.trim()) {
      builtinError.set(tr('Enter a bind IP address for custom network mode.'));
      return;
    }
    const https = builtinDraftUsesHttps(currentDraft);
    const quicRaw = https ? currentDraft.quicPort.trim() : '';
    if (quicRaw && !validPort(quicRaw)) {
      builtinError.set(tr('Enter a QUIC UDP port from 1 to 65535.'));
      return;
    }
    const useCustomCert = https && currentDraft.tlsMode === 'custom';
    const certPath = useCustomCert ? currentDraft.tlsCertPath.trim() || null : null;
    const keyPath = useCustomCert ? currentDraft.tlsKeyPath.trim() || null : null;
    if (useCustomCert && (!certPath || !keyPath)) {
      builtinError.set(tr('Custom TLS requires both certificate and private key paths.'));
      return;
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
          return;
        }
        relayAuthToken = trimmed;
      }
    }
    const run = generation;
    builtinBusy.set(true);
    builtinError.set('');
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
      if (run === generation) resetBuiltin(updated.config);
    } catch (cause) {
      if (run === generation) builtinError.set(String(cause));
    } finally {
      await load(run, true);
      if (run === generation) builtinBusy.set(false);
    }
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
    builtinInvite,
    builtinInviteBusy,
    builtinInviteError,
    builtinInviteControl,
    setBuiltinInviteControl: builtinInviteControl.set,
    dismissBuiltinInvite() {
      builtinInvite.set(null);
      builtinInviteError.set('');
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
    async createBuiltinInvite(role: 'host' | 'device') {
      if (builtinInviteBusy()) return;
      const run = generation;
      builtinInviteBusy.set(true);
      builtinInviteError.set('');
      try {
        const res = (await host.builtinServerInvite({
          role,
          expectedInstanceId: builtinStatus()?.instanceId,
          ttlSecs: 3600,
          maxUses: 1,
          control: builtinInviteControl(),
        })) as Omit<ActiveBuiltinInvite, 'qr'>;
        if (run !== generation) return;
        copied.set('');
        builtinInvite.set({ ...res, qr: pairingQr(res.inviteUri) });
      } catch (error) {
        if (run === generation) builtinInviteError.set(String(error));
      } finally {
        if (run === generation) builtinInviteBusy.set(false);
      }
    },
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
      const role = new URLSearchParams(raw.trim().split('?')[1] ?? '').get('role');
      if (role === 'device' || role === 'host') shareComputer.set(role === 'host');
    },
    joinExposeAsHost,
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
      if (joinBusy()) return;
      const run = generation;
      joinBusy.set(true);
      joinError.set('');
      try {
        await host.joinMakaServer({
          invitation: joinInviteLink().trim(),
          serverUrl: usingCode() ? joinUrl().trim() : null,
          certSha256: usingCode() ? joinPin().trim() || null : null,
          exposeAsHost: joinExposeAsHost(),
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
    serverRevokeTarget,
    serverRevokeBusy,
    serverRevokeError,
    requestServerRevoke(target: ServerRevokeTarget) {
      serverRevokeError.set('');
      serverRevokeTarget.set(target);
    },
    cancelServerRevoke() {
      serverRevokeTarget.set(null);
      serverRevokeError.set('');
    },
    async confirmServerRevoke() {
      const target = serverRevokeTarget();
      if (!target || serverRevokeBusy()) return;
      const run = generation;
      serverRevokeBusy.set(true);
      serverRevokeError.set('');
      try {
        if (target.kind === 'host') {
          await host.revokeServerHost(target.scope, target.instanceId, target.rootId, false);
        } else {
          await host.revokeServerDevice(target.scope, target.instanceId, target.peerId);
        }
        if (run !== generation) return;
        serverRevokeTarget.set(null);
        await load(generation, true);
      } catch (error) {
        if (run === generation) serverRevokeError.set(String(error));
      } finally {
        if (run === generation) serverRevokeBusy.set(false);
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
    confirming,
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

      builtinInvite.set(null);
      builtinInviteBusy.set(false);
      builtinInviteError.set('');

      builtinDirectory.set(null);
      builtinDirectoryError.set('');
      externalDirectory.set(null);
      externalDirectoryError.set('');
      serverRevokeTarget.set(null);
      updateSelection.set(null);
      serverRevokeBusy.set(false);
      serverRevokeError.set('');
      confirmingLeave.set(null);
      joinBusy.set(false);
      joinError.set('');

      manualBusy.set(false);
      manualError.set('');
      manualNotice.set('');
      devices.set([]);
      confirming.set(null);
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
    cancelRevoke,
    confirmRevoke(device: Device) {
      actionError.set('');
      confirming.set(device);
    },
    back() {
      if (confirmingLeave()) {
        confirmingLeave.set(null);
        return false;
      }
      if (serverRevokeTarget()) {
        serverRevokeTarget.set(null);
        serverRevokeError.set('');
        return false;
      }
      if (confirming()) {
        cancelRevoke();
        return false;
      }
      return !discarding.back();
    },
    navigation: () =>
      confirmingLeave() || serverRevokeTarget() || confirming() ? 'revoke' : 'remote-access',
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
    pair: () =>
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
      }),
    revoke: () =>
      void perform(async (current) => {
        const peer = confirming()!;
        await host.revokePairedDevice(peer.peerId);
        if (!current()) return;
        confirming.set(null);
        await loadDevices(generation);
      }),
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
