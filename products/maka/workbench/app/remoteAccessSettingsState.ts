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
import { host } from 'maka/host';
import { parseServerInviteLink } from '../../../../plugins/shared/makaServer';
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
export type ExternalServerStatus = {
  serverUrl: string;
  mirrorEnabled: boolean;
  configSyncEnabled: boolean;
  certSha256?: string | null;
};
type Status = {
  config: Config;
  localComputerName: string;
  status: 'disabled' | 'starting' | 'connected' | 'error';
  peerId: string;
  connectedRelays: string[];
  serverDevices: {
    rosterId: string;
    error: string | null;
    devices: { peerId: string; name: string; allowedOnHost: boolean; grantApplied: boolean }[];
  } | null;
  sas: { peerId: string; sas: string; at: number } | null;
  inviteState: 'pending' | 'expired' | 'consumed' | null;
  error: string | null;
  cliOverride: boolean;
  externalServer?: ExternalServerStatus | null;
};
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
export type BuiltinServerAddressKind = 'lan' | 'vpn' | 'public' | 'custom';
export type BuiltinServerAddress = {
  host: string;
  url: string;
  kind: BuiltinServerAddressKind;
};
type BuiltinServerConfig = {
  enabled: boolean;
  apiPort: number;
  relayPort: number;
  bindMode: BuiltinServerBindMode;
  bindIp?: string | null;
  advertiseHost: string | null;
  extraHosts?: string[];
  allowInsecureHttp: boolean;
  quicPort?: number | null;
  tlsCertPath?: string | null;
  tlsKeyPath?: string | null;
  tlsSans?: string[];
  webEnabled?: boolean;
  webOrigins?: string[];
  relayAuthToken?: string | null;
  relayAuthTokenClear?: boolean;
  notifyWebhook?: string | null;
  stateDir?: string | null;
  mirrorEnabled?: boolean;
};
type BuiltinServerBlockedReason = 'externalServer' | 'invalidMembership' | 'cliOverride';
type BuiltinServerStatus = {
  config: BuiltinServerConfig;
  hasRelayAuthToken?: boolean;
  state: 'stopped' | 'running' | 'error';
  webUrl: string | null;
  localWebUrl?: string | null;
  localApiUrl?: string | null;
  serverUrl: string | null;
  reachableAddresses?: BuiltinServerAddress[];
  certSha256: string | null;
  adminToken: string | null;
  error: string | null;
  blockedReason: BuiltinServerBlockedReason | null;
};
type BuiltinServerDraft = {
  enabled: boolean;
  apiPort: string;
  relayPort: string;
  bindMode: BuiltinServerBindMode;
  bindIp: string;
  extraHosts: string;
  tlsMode: BuiltinServerTlsMode;
  allowInsecureHttp: boolean;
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
export type BuiltinServerInviteRole = 'host' | 'device' | 'any';
export type ActiveBuiltinInvite = {
  instanceId?: string;
  serverUrl: string;
  serverUrls?: string[];
  localApiUrl?: string | null;
  localWebUrl?: string | null;
  token: string;
  certSha256: string | null;
  role: BuiltinServerInviteRole;
  control: boolean;
  expiresAtMs: number;
  maxUses: number;
  inviteUri: string;
  cliCommand: string | null;
  qr: ReturnType<typeof pairingQr>;
};
export type ServerScope = 'builtin' | 'external';
export type FleetServerStatus = {
  serverUrl?: string | null;
  builtinAttached: boolean;
  builtinInstanceId?: string | null;
  devicePeerId: string;
};
export type ServerHostEntry = {
  rootId: string;
  peerId: string;
  displayName: string;
  lastHeartbeatAtMs: number | null;
  joinedAtMs: number;
  online: boolean;
  version: string | null;
  contractMismatch: boolean;
  updateSupported: boolean;
};
export type UpdateSelection = { scope: ServerScope; instanceId: string; computer: ServerHostEntry };
export type ServerDeviceEntry = {
  peerId: string;
  displayName: string;
  role: 'device' | 'control';
  joinedAtMs: number;
  hostRootId?: string | null;
};
export type ServerDirectorySnapshot = {
  instanceId: string;
  directoryRevision: number;
  hosts: ServerHostEntry[];
  devices: ServerDeviceEntry[];
};
export type ServerRevokeTarget =
  | { kind: 'host'; scope: ServerScope; instanceId: string; rootId: string; displayName: string }
  | { kind: 'device'; scope: ServerScope; instanceId: string; peerId: string; displayName: string };
export type RemoteAccessMode = 'off' | 'builtin' | 'join';

function parseCsvList(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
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

export function createRemoteAccessSettings() {
  const status = signal<Status | null>(null);
  const devices = signal<Device[]>([]);
  const draft = signal<Draft | null>(null);
  const builtinStatus = signal<BuiltinServerStatus | null>(null);
  const builtinDraft = signal<BuiltinServerDraft | null>(null);
  const builtinDirty = signal(false);
  const builtinBusy = signal(false);
  const builtinError = signal('');

  // Mode switcher ('off' | 'builtin' | 'join')
  const selectedMode = signal<RemoteAccessMode | null>(null);

  // In-place Built-in Server invitations
  const builtinInvite = signal<ActiveBuiltinInvite | null>(null);
  const builtinInviteBusy = signal(false);
  const builtinInviteError = signal('');
  const builtinInviteControl = signal(false);

  // Unified external Maka Server join / leave
  const fleetServer = signal<FleetServerStatus | null>(null);
  const joinInviteLink = signal('');
  const joinExposeAsHost = signal(true);
  const joinDisplayName = signal('');
  const joinNoMirror = signal(false);
  const joinNoConfigSync = signal(false);
  const joinAllowInsecureHttp = signal(false);
  const joinBusy = signal(false);
  const joinError = signal('');
  const joinNotice = signal('');
  const confirmingLeave = signal(false);

  // In-Desktop Server directory & member management (strictly isolated per server scope)
  const builtinDirectory = signal<ServerDirectorySnapshot | null>(null);
  const builtinDirectoryError = signal('');
  const externalDirectory = signal<ServerDirectorySnapshot | null>(null);
  const externalDirectoryError = signal('');
  const serverRevokeTarget = signal<ServerRevokeTarget | null>(null);
  const updateSelection = signal<UpdateSelection | null>(null);
  const serverRevokeBusy = signal(false);
  const serverRevokeError = signal('');

  // Manual WebSocket computer connection (advanced)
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
    const invite = activeInvite();
    if (invite && now >= invite.expiresAtMs) pairing.set({ kind: 'expired' });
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
  let clockTimer: ReturnType<typeof setInterval> | undefined;
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let copyRequest = 0;

  const blank = (): RelayDraft => ({
    id: ++nextId,
    url: '',
    quicPort: '',
    certSha256: '',
    caDerPath: '',
    auth: 'keep',
    token: '',
  });
  const fromConfig = (config: Config): Draft => ({
    enabled: config.enabled,
    relayOnly: config.relayOnly,
    relays: config.relays.map((relay) => ({
      ...blank(),
      url: relay.endpoint.url,
      quicPort: String(relay.endpoint.quicPort ?? ''),
      certSha256: relay.endpoint.certSha256 ?? '',
      caDerPath: relay.caDerPath ?? '',
    })),
  });
  const fromBuiltinConfig = (config: BuiltinServerConfig): BuiltinServerDraft => {
    const hasCustomCert = Boolean(config.tlsCertPath || config.tlsKeyPath);
    const tlsMode: BuiltinServerTlsMode = config.allowInsecureHttp
      ? 'http'
      : hasCustomCert
        ? 'custom'
        : 'auto';
    const combinedExtraHosts: string[] = [];
    for (const raw of [
      config.advertiseHost ?? '',
      ...(config.extraHosts ?? []),
      ...(config.tlsSans ?? []),
    ]) {
      const trimmed = raw.trim();
      if (trimmed && !combinedExtraHosts.includes(trimmed)) {
        combinedExtraHosts.push(trimmed);
      }
    }
    return {
      enabled: config.enabled,
      apiPort: String(config.apiPort),
      relayPort: String(config.relayPort),
      bindMode: config.bindMode,
      bindIp: config.bindIp ?? '',
      extraHosts: combinedExtraHosts.join(', '),
      tlsMode,
      allowInsecureHttp: config.allowInsecureHttp,
      quicPort: config.quicPort != null ? String(config.quicPort) : '',
      tlsCertPath: config.tlsCertPath ?? '',
      tlsKeyPath: config.tlsKeyPath ?? '',
      webEnabled: config.webEnabled ?? true,
      webOrigins: (config.webOrigins ?? []).join(', '),
      relayAuthAction: 'keep',
      relayAuthToken: '',
      notifyWebhook: config.notifyWebhook ?? '',
      stateDir: config.stateDir ?? '',
      mirrorEnabled: config.mirrorEnabled ?? true,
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
  const anyBusy = () => busy() || builtinBusy() || joinBusy() || serverRevokeBusy();
  const discardAll = () => {
    if (dirty() && status()) reset(status()!.config);
    if (builtinDirty() && builtinStatus()) resetBuiltin(builtinStatus()!.config);
    selectedMode.set(null);
    actionError.set('');
    builtinError.set('');
  };
  const discarding = createSettingsDiscard(anyDirty, discardAll);
  const setDraft = (value: Draft) => {
    draft.set(value);
    dirty.set(true);
    actionError.set('');
  };

  const hasExternalConnection = () =>
    Boolean(
      status()?.externalServer ||
        fleetServer()?.serverUrl ||
        builtinStatus()?.blockedReason === 'invalidMembership',
    );
  const cliLaunchOverride = () => builtinStatus()?.blockedReason === 'cliOverride';

  const derivedMode = (): RemoteAccessMode => {
    if (builtinStatus()?.state === 'running' || builtinDraft()?.enabled) return 'builtin';
    if (hasExternalConnection()) return 'join';
    return 'off';
  };
  const mode = (): RemoteAccessMode => selectedMode() ?? derivedMode();

  const refreshScopedDirectory = async (run: number, scope: ServerScope) => {
    if (typeof host.serverDirectory !== 'function') return;
    const targetDir = scope === 'builtin' ? builtinDirectory : externalDirectory;
    const targetErr = scope === 'builtin' ? builtinDirectoryError : externalDirectoryError;
    try {
      const snapshot = (await host.serverDirectory(scope)) as ServerDirectorySnapshot;
      if (run !== generation) return;
      targetDir.set(snapshot);
      targetErr.set('');
      const pending = serverRevokeTarget();
      if (pending && pending.scope === scope && pending.instanceId !== snapshot.instanceId) {
        serverRevokeTarget.set(null);
        serverRevokeError.set('');
      }
      if (
        scope === 'builtin' &&
        !fleetServer()?.builtinAttached &&
        typeof host.fleetServerStatus === 'function'
      ) {
        void host
          .fleetServerStatus()
          .then((nextFleet) => {
            if (run === generation && nextFleet) {
              fleetServer.set(nextFleet as FleetServerStatus);
            }
          })
          .catch(() => {});
      }
    } catch (error) {
      if (run !== generation) return;
      targetDir.set(null);
      targetErr.set(String(error));
      const pending = serverRevokeTarget();
      if (pending && pending.scope === scope) {
        serverRevokeTarget.set(null);
        serverRevokeError.set('');
      }
    }
  };

  const refreshServerDirectory = async (run: number, force = false) => {
    const now = Date.now();
    if (!force && now - directoryFetchedAt < 4500) return;
    if (typeof host.serverDirectory !== 'function') return;
    directoryFetchedAt = now;

    const tasks: Promise<void>[] = [];
    if (builtinStatus()?.state === 'running') {
      tasks.push(refreshScopedDirectory(run, 'builtin'));
    } else {
      builtinDirectory.set(null);
      builtinDirectoryError.set('');
    }
    if (fleetServer()?.serverUrl) {
      tasks.push(refreshScopedDirectory(run, 'external'));
    } else {
      externalDirectory.set(null);
      externalDirectoryError.set('');
    }
    await Promise.all(tasks);
  };

  const load = async (run: number, forceDirectory = false) => {
    if (!active) return;
    const id = ++observation;
    updateClock();
    const inviteId = activeInvite()?.inviteId;
    const current = () => run === generation && id === observation;
    try {
      const [next, peers, builtin, fleet] = await Promise.all([
        host.remoteAccessStatus(inviteId ?? null),
        host.listPairedDevices(),
        typeof host.builtinServerStatus === 'function'
          ? host.builtinServerStatus().catch(() => null)
          : Promise.resolve(null),
        typeof host.fleetServerStatus === 'function'
          ? host.fleetServerStatus().catch(() => null)
          : Promise.resolve(null),
      ]);
      if (!current()) return;
      const live = next as Status;
      const previous = status()?.config;
      if (!dirty() && JSON.stringify(previous) !== JSON.stringify(live.config)) reset(live.config);
      if (builtin) {
        const liveBuiltin = builtin as BuiltinServerStatus;
        const prevBuiltin = builtinStatus()?.config;
        if (!builtinDirty() && JSON.stringify(prevBuiltin) !== JSON.stringify(liveBuiltin.config)) {
          resetBuiltin(liveBuiltin.config);
        }
        builtinStatus.set(liveBuiltin);
        if (liveBuiltin.state !== 'running') {
          builtinInvite.set(null);
        }
      }
      fleetServer.set((fleet as FleetServerStatus | null) ?? null);
      updateClock();
      if (inviteId && activeInvite()?.inviteId === inviteId) {
        if (live.inviteState === 'expired') pairing.set({ kind: 'expired' });
        if (live.inviteState === 'consumed') pairing.set({ kind: 'idle' });
      }
      devices.set(peers as Device[]);
      status.set(live);
      loadError.set('');
      void refreshServerDirectory(run, forceDirectory);
    } catch (error) {
      if (current()) loadError.set(String(error));
    }
  };
  const tick = async (run: number) => {
    if (run !== generation) return;
    if (!busy()) await load(run);
    if (run === generation) timer = setTimeout(() => void tick(run), 1000);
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

  const saveBuiltinInternal = () => {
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
    void host
      .updateBuiltinServer({
        enabled: currentDraft.enabled,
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
      })
      .then((updated) => {
        if (run !== generation) return;
        const nextStatus = updated as BuiltinServerStatus;
        builtinStatus.set(nextStatus);
        resetBuiltin(nextStatus.config);
        selectedMode.set(nextStatus.state === 'running' ? 'builtin' : null);
        void load(generation, true);
      })
      .catch((error) => {
        if (run !== generation) return;
        builtinError.set(String(error));
        void load(generation, true);
      })
      .finally(() => {
        if (run === generation) builtinBusy.set(false);
      });
  };

  const canPair = () =>
    !loadError() && status()?.status === 'connected' && !!status()?.connectedRelays.length;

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
    if ((enabled && !relays.length) || relays.some(urlError))
      throw new Error(tr('Enter an HTTP or HTTPS relay URL.'));
    if (relays.some(portError)) throw new Error(tr('Enter a port from 1 to 65535.'));
    return (await host.updateRemoteAccess(
      {
        enabled,
        relayOnly,
        relays: relays.map((relay) => ({
          endpoint: {
            url: relay.url.trim(),
            quicPort: relay.quicPort.trim() ? Number(relay.quicPort) : null,
            certSha256: relay.certSha256.trim() || null,
          },
          caDerPath: relay.caDerPath.trim() || null,
          auth: { kind: relayAuth(relay) },
        })),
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
    setServerDeviceAccess(rosterId: string, peerId: string, allowed: boolean) {
      return perform(async (current) => {
        await host.setServerDeviceAccess(rosterId, peerId, allowed);
        if (current()) await load(generation);
      });
    },
    draft,
    builtinStatus,
    builtinDraft,
    builtinDirty,
    builtinBusy,
    builtinError,
    cliLaunchOverride,
    hasExternalConnection,
    mode,
    setMode(next: RemoteAccessMode) {
      builtinError.set('');
      joinError.set('');
      const bDraft = builtinDraft();
      const bLive = builtinStatus();
      if (next === 'off' && bLive?.state !== 'running' && hasExternalConnection()) {
        // Never leave the user on an "Off" screen while still joined to an external server;
        // route directly into the explicit Leave Server confirmation flow.
        // When the Built-in Server IS running, clicking Off stops the Built-in Server first
        // without touching any persisted external server.json membership.
        selectedMode.set('join');
        confirmingLeave.set(true);
        return;
      }
      selectedMode.set(next);
      if (next === 'builtin') {
        if (bDraft && !bLive?.blockedReason && !bDraft.enabled) {
          setBuiltinDraft({ ...bDraft, enabled: true });
        }
      } else if (bDraft && !bLive?.blockedReason) {
        if (bLive?.state !== 'running') {
          // Switching away from an unstarted Built-in Server discards its uncommitted draft
          // so clicking Save in another mode can never start the server unexpectedly.
          if (bLive) resetBuiltin(bLive.config);
        } else if (next === 'off' && bDraft.enabled) {
          setBuiltinDraft({ ...bDraft, enabled: false });
        }
      }
    },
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
      if (builtinInviteBusy() || typeof host.builtinServerInvite !== 'function') return;
      const run = generation;
      builtinInviteBusy.set(true);
      builtinInviteError.set('');
      try {
        const res = (await host.builtinServerInvite({
          role,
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
    externalServer: () => status()?.externalServer ?? null,
    fleetServer,
    directoryFor,
    directoryErrorFor,
    canRevokeServerMembers,
    joinInviteLink,
    setJoinInviteLink(raw: string) {
      joinInviteLink.set(raw);
      joinError.set('');
      joinNotice.set('');
      try {
        const parsed = parseServerInviteLink(raw);
        if (parsed.role === 'device') {
          joinExposeAsHost.set(false);
        } else if (parsed.role === 'host') {
          joinExposeAsHost.set(true);
        }
      } catch {
        // Ignore partial input while typing.
      }
    },
    joinExposeAsHost,
    setJoinExposeAsHost: joinExposeAsHost.set,
    joinDisplayName,
    setJoinDisplayName: joinDisplayName.set,
    joinNoMirror,
    setJoinNoMirror: joinNoMirror.set,
    joinNoConfigSync,
    setJoinNoConfigSync: joinNoConfigSync.set,
    joinAllowInsecureHttp,
    setJoinAllowInsecureHttp: joinAllowInsecureHttp.set,
    joinBusy,
    joinError,
    joinNotice,
    async joinServer() {
      if (joinBusy() || typeof host.joinMakaServer !== 'function') return;
      let parsed;
      try {
        parsed = parseServerInviteLink(joinInviteLink());
      } catch (error) {
        joinError.set(error instanceof Error ? error.message : String(error));
        return;
      }
      const run = generation;
      joinBusy.set(true);
      joinError.set('');
      joinNotice.set('');
      try {
        const attachClientOnly = Boolean(status()?.externalServer && !fleetServer()?.serverUrl);
        const exposeAsHost = attachClientOnly ? false : joinExposeAsHost();
        const result = (await host.joinMakaServer({
          serverUrl: parsed.serverUrl,
          serverUrls: parsed.serverUrls ?? [],
          inviteToken: parsed.inviteToken,
          certSha256: parsed.certSha256 ?? null,
          displayName: joinDisplayName().trim() || null,
          exposeAsHost,
          noMirror: joinNoMirror(),
          noConfigSync: joinNoConfigSync(),
          allowInsecureHttp: joinAllowInsecureHttp(),
        })) as { clientAttached?: boolean };
        if (run !== generation) return;
        joinInviteLink.set('');
        selectedMode.set('join');
        if (exposeAsHost && result && result.clientAttached === false) {
          joinNotice.set(
            tr(
              'This computer joined as a Host, but the server is an older version that did not attach this Desktop client automatically.',
            ),
          );
        }
        await load(generation, true);
      } catch (error) {
        if (run === generation) joinError.set(String(error));
      } finally {
        if (run === generation) joinBusy.set(false);
      }
    },
    confirmingLeave,
    requestLeaveServer() {
      joinError.set('');
      confirmingLeave.set(true);
    },
    cancelLeaveServer() {
      confirmingLeave.set(false);
    },
    async leaveServer() {
      if (joinBusy() || typeof host.leaveMakaServer !== 'function') return;
      const run = generation;
      joinBusy.set(true);
      joinError.set('');
      try {
        await host.leaveMakaServer();
        if (run !== generation) return;
        confirmingLeave.set(false);
        selectedMode.set(null);
        externalDirectory.set(null);
        externalDirectoryError.set('');
        await load(generation, true);
      } catch (error) {
        if (run === generation) joinError.set(String(error));
      } finally {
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
      if (manualBusy() || typeof host.connectRoot !== 'function') return;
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
    anyDirty,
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
      clockTimer = setInterval(updateClock, 1000);
      void tick(++generation);
    },
    deactivate() {
      active = false;
      ++generation;
      clearTimeout(timer);
      clearTimeout(copyTimer);
      clearInterval(clockTimer);
      busy.set(false);
      status.set(null);
      draft.set(null);
      builtinStatus.set(null);
      builtinDraft.set(null);
      builtinDirty.set(false);
      builtinBusy.set(false);
      builtinError.set('');
      selectedMode.set(null);
      builtinInvite.set(null);
      builtinInviteBusy.set(false);
      builtinInviteError.set('');
      fleetServer.set(null);
      builtinDirectory.set(null);
      builtinDirectoryError.set('');
      externalDirectory.set(null);
      externalDirectoryError.set('');
      serverRevokeTarget.set(null);
      updateSelection.set(null);
      serverRevokeBusy.set(false);
      serverRevokeError.set('');
      confirmingLeave.set(false);
      joinBusy.set(false);
      joinError.set('');
      joinNotice.set('');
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
    refresh: () => load(generation, true),
    discard: discardAll,
    cancelRevoke,
    confirmRevoke(device: Device) {
      actionError.set('');
      confirming.set(device);
    },
    back() {
      if (confirmingLeave()) {
        confirmingLeave.set(false);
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
      const value = draft()!;
      setDraft({
        ...value,
        enabled,
        relays: enabled && !value.relays.length ? [blank()] : value.relays,
      });
    },
    setRelayOnly(relayOnly: boolean) {
      setDraft({ ...draft()!, relayOnly });
    },
    editRelay(id: number, edit: Partial<RelayDraft>) {
      const value = draft()!;
      setDraft({
        ...value,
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
      setDraft({ ...value, relays: value.relays.filter((relay) => relay.id !== id) });
    },
    save: () => {
      if (dirty() && !status()?.cliOverride) {
        void perform(async (current) => {
          const next = draft()!;
          const config = await apply(
            next.enabled ? next : { ...fromConfig(status()!.config), enabled: false },
          );
          if (!current()) return;
          pairing.set({ kind: 'idle' });
          reset(config);
          await load(generation, true);
        });
      }
      if (builtinDirty() && !builtinStatus()?.blockedReason) {
        saveBuiltinInternal();
      }
    },
    retry: () =>
      void perform(async (current) => {
        await apply(fromConfig(status()!.config));
        if (!current()) return;
        pairing.set({ kind: 'idle' });
        await load(generation, true);
      }),
    pair: () =>
      void perform(async (current) => {
        if (!canPair()) return;
        const requestedAt = Date.now();
        const fresh = (await host.prepareDevicePairing()) as Invite;
        if (!current()) return;
        copied.set('');
        clock.set(Date.now());
        pairing.set({
          kind: 'active',
          invite: { ...fresh, requestedAt, qr: pairingQr(fresh.uri) },
        });
      }),
    revoke: () =>
      void perform(async (current) => {
        const peer = confirming()!;
        await host.revokePairedDevice(peer.peerId);
        if (!current()) return;
        confirming.set(null);
        await load(generation, true);
      }),
    setBuiltinEnabled(enabled: boolean) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, enabled });
    },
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
          allowInsecureHttp: false,
        });
      } else {
        setBuiltinDraft({ ...current, bindMode });
      }
    },
    setBuiltinApiPort(apiPort: string) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, apiPort });
    },
    setBuiltinRelayPort(relayPort: string) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, relayPort });
    },
    setBuiltinExtraHosts(extraHosts: string) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, extraHosts });
    },
    setBuiltinAllowInsecureHttp(allowInsecureHttp: boolean) {
      const current = builtinDraft();
      if (current) {
        setBuiltinDraft({
          ...current,
          allowInsecureHttp,
          tlsMode: allowInsecureHttp
            ? 'http'
            : current.tlsMode === 'http'
              ? 'auto'
              : current.tlsMode,
        });
      }
    },
    setBuiltinTlsMode(tlsMode: BuiltinServerTlsMode) {
      const current = builtinDraft();
      if (current) {
        setBuiltinDraft({
          ...current,
          tlsMode,
          allowInsecureHttp: tlsMode === 'http',
        });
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
    saveBuiltin: () => saveBuiltinInternal(),
    openBuiltinWebUrl(hash?: string) {
      // Prefer loopback HTTP URL on this machine so local Web Console & Storage open with
      // zero browser self-signed certificate warnings even in LAN HTTPS mode.
      const url = builtinStatus()?.localWebUrl ?? builtinStatus()?.webUrl;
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
        if (current()) actionError.set(String(error));
      }
    },
  };
}

export type RemoteAccessSettingsOwner = ReturnType<typeof createRemoteAccessSettings>;
