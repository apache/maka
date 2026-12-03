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
import { tr } from './locale';
import { pairingQr } from './pairingQr';
import { createSettingsDiscard } from './settingsDiscard';

type RelayConfig = {
  endpoint: { url: string; quicPort: number | null; certSha256: string | null };
  caDerPath: string | null;
  hasAuthToken: boolean;
};
type Config = { enabled: boolean; relayOnly: boolean; relays: RelayConfig[] };
type Status = {
  config: Config;
  status: 'disabled' | 'starting' | 'connected' | 'error';
  peerId: string;
  connectedRelays: string[];
  sas: { peerId: string; sas: string; at: number } | null;
  inviteState: 'pending' | 'expired' | 'consumed' | null;
  error: string | null;
  cliOverride: boolean;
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
type BuiltinServerConfig = {
  enabled: boolean;
  apiPort: number;
  relayPort: number;
  bindMode: BuiltinServerBindMode;
  bindIp?: string | null;
  advertiseHost: string | null;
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
  serverUrl: string | null;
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
  advertiseHost: string;
  tlsMode: BuiltinServerTlsMode;
  allowInsecureHttp: boolean;
  quicPort: string;
  tlsCertPath: string;
  tlsKeyPath: string;
  tlsSans: string;
  webEnabled: boolean;
  webOrigins: string;
  relayAuthAction: 'keep' | 'replace' | 'clear';
  relayAuthToken: string;
  notifyWebhook: string;
  stateDir: string;
  mirrorEnabled: boolean;
};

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
  const pairing = signal<Pairing>({ kind: 'idle' });
  const activeInvite = () => {
    const value = pairing();
    return value.kind === 'active' ? value.invite : null;
  };
  const updateClock = () => {
    const now = Date.now();
    const invite = activeInvite();
    if (invite && now >= invite.expiresAtMs) pairing.set({ kind: 'expired' });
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
    return {
      enabled: config.enabled,
      apiPort: String(config.apiPort),
      relayPort: String(config.relayPort),
      bindMode: config.bindMode,
      bindIp: config.bindIp ?? '',
      advertiseHost: config.advertiseHost ?? '',
      tlsMode,
      allowInsecureHttp: config.allowInsecureHttp,
      quicPort: config.quicPort != null ? String(config.quicPort) : '',
      tlsCertPath: config.tlsCertPath ?? '',
      tlsKeyPath: config.tlsKeyPath ?? '',
      tlsSans: (config.tlsSans ?? []).join(', '),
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
  const anyBusy = () => busy() || builtinBusy();
  const discardAll = () => {
    if (dirty() && status()) reset(status()!.config);
    if (builtinDirty() && builtinStatus()) resetBuiltin(builtinStatus()!.config);
    actionError.set('');
    builtinError.set('');
  };
  const discarding = createSettingsDiscard(anyDirty, discardAll);
  const setDraft = (value: Draft) => {
    draft.set(value);
    dirty.set(true);
    actionError.set('');
  };
  const load = async (run: number) => {
    if (!active) return;
    const id = ++observation;
    updateClock();
    const inviteId = activeInvite()?.inviteId;
    const current = () => run === generation && id === observation;
    try {
      const [next, peers, builtin] = await Promise.all([
        host.remoteAccessStatus(inviteId ?? null),
        host.listPairedDevices(),
        typeof host.builtinServerStatus === 'function'
          ? host.builtinServerStatus().catch(() => null)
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
      }
      updateClock();
      if (inviteId && activeInvite()?.inviteId === inviteId) {
        if (live.inviteState === 'expired') pairing.set({ kind: 'expired' });
        if (live.inviteState === 'consumed') pairing.set({ kind: 'idle' });
      }
      devices.set(peers as Device[]);
      status.set(live);
      loadError.set('');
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
    relay.quicPort.trim() &&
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
        advertiseHost:
          currentDraft.bindMode === 'localOnly' ? null : currentDraft.advertiseHost.trim() || null,
        allowInsecureHttp: currentDraft.bindMode !== 'localOnly' && currentDraft.tlsMode === 'http',
        quicPort: quicRaw ? Number(quicRaw) : null,
        tlsCertPath: certPath,
        tlsKeyPath: keyPath,
        tlsSans: https && currentDraft.tlsMode === 'auto' ? parseCsvList(currentDraft.tlsSans) : [],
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
        void load(generation);
      })
      .catch((error) => {
        if (run !== generation) return;
        builtinError.set(String(error));
        // Always refresh live status on failure so UI reflects real Host state.
        void load(generation);
      })
      .finally(() => {
        if (run === generation) builtinBusy.set(false);
      });
  };
  const canPair = () =>
    !loadError() && status()?.status === 'connected' && !!status()?.connectedRelays.length;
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
    draft,
    builtinStatus,
    builtinDraft,
    builtinDirty,
    builtinBusy,
    builtinError,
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
      devices.set([]);
      confirming.set(null);
      pairing.set({ kind: 'idle' });
      copied.set('');
      dirty.set(false);
      loadError.set('');
      actionError.set('');
      discarding.clear();
    },
    refresh: () => load(generation),
    discard: discardAll,
    cancelRevoke,
    confirmRevoke(device: Device) {
      actionError.set('');
      confirming.set(device);
    },
    back() {
      if (confirming()) {
        cancelRevoke();
        return false;
      }
      return !discarding.back();
    },
    navigation: () => (confirming() ? 'revoke' : 'remote-access'),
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
          await load(generation);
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
        await load(generation);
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
        await load(generation);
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
    setBuiltinAdvertiseHost(advertiseHost: string) {
      const current = builtinDraft();
      if (current) setBuiltinDraft({ ...current, advertiseHost });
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
      const url = builtinStatus()?.webUrl;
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
