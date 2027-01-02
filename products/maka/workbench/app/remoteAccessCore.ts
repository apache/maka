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

export type RemoteAccessSubpage = 'root' | 'connect-computer' | 'advanced';
export type ConnectComputerTab = 'join' | 'invite';
export type QrChannel = 'public' | 'local';
export type AccessSummaryKind = 'off' | 'starting' | 'lan' | 'public' | 'error';
export type UnifiedDeviceKind = 'phone' | 'computer';
export type UnifiedDeviceChannel = 'direct' | 'lan' | 'server';
export type RemoteErrorKind =
  | 'port_in_use'
  | 'auth_or_cert'
  | 'unreachable'
  | 'invite_expired'
  | 'unknown';

export type ServerScopeLite = 'builtin' | 'external';

export type StatusPathLite = {
  source: 'serverDefault' | 'manualPublic' | 'localDirect';
  status: 'disabled' | 'starting' | 'connected' | 'error';
  error: string | null;
};

export type StatusSummaryInput = {
  directoryRole: 'none' | 'builtin' | 'joined' | 'invalidMembership';
  paths: readonly StatusPathLite[];
  pairingPaths: readonly ('serverDefault' | 'manualPublic' | 'localDirect')[];
  builtinStatus: {
    config: { enabled: boolean };
    state: 'stopped' | 'running' | 'error';
    error: string | null;
  };
  externalServer?: {
    serverUrl: string;
  };
};

export type AccessSummary = {
  kind: AccessSummaryKind;
  isBuiltinRunning: boolean;
  isJoinedExternal: boolean;
  isPublicConnected: boolean;
  errorDetail: string | null;
};

export type PairedDeviceInput = {
  peerId: string;
  label: string;
  createdAt: string;
  lastActiveAt: string | null;
};

export type ServerHostInput = {
  rootId: string;
  peerId: string;
  displayName: string;
  online: boolean;
  relayUrls?: readonly unknown[];
  version: string | null;
  contractMismatch: boolean;
  updateSupported: boolean;
};

export type ServerDeviceInput = {
  peerId: string;
  displayName: string;
  role: 'device' | 'control';
  hostRootId?: string | null;
};

export type ServerDirectoryInput = {
  instanceId: string;
  hosts: readonly ServerHostInput[];
  devices: readonly ServerDeviceInput[];
};

export type ServerAccessDeviceInput = {
  peerId: string;
  name: string;
  canSetAdmin: boolean;
  hostAdmin: boolean;
  allowedOnHost: boolean;
  grantApplied: boolean;
};

export type ServerAccessRosterInput = {
  rosterId: string;
  devices: readonly ServerAccessDeviceInput[];
};

export type UnifiedDeviceRevokeAction =
  | { kind: 'paired'; peerId: string; label: string }
  | {
      kind: 'server-host';
      scope: ServerScopeLite;
      instanceId: string;
      rootId: string;
      displayName: string;
    }
  | {
      kind: 'server-device';
      scope: ServerScopeLite;
      instanceId: string;
      peerId: string;
      displayName: string;
    };

export type UnifiedDeviceUpdateAction = {
  scope: ServerScopeLite;
  instanceId: string;
  computer: ServerHostInput;
};

export type UnifiedDeviceAccess = {
  rosterId: string;
  peerId: string;
  canSetAdmin: boolean;
  hostAdmin: boolean;
  allowedOnHost: boolean;
  grantApplied: boolean;
};

export type UnifiedDevice = {
  key: string;
  peerId: string;
  kind: UnifiedDeviceKind;
  name: string;
  channel: UnifiedDeviceChannel;
  online: boolean | null;
  hasNativeRoute?: boolean;
  createdAt: string | null;
  lastActiveAt: string | null;
  version: string | null;
  contractMismatch: boolean;
  linkedHostName: string | null;
  isControl: boolean;
  revokeActions: UnifiedDeviceRevokeAction[];
  updateAction: UnifiedDeviceUpdateAction | null;
  serverAccess: UnifiedDeviceAccess | null;
};

export type PairingCodeLayout = {
  moduleSize: number;
  quietModules: number;
  qrPx: number;
  canvasSize: number;
  offset: number;
};

/**
 * Computes integer pixel geometry for a QR grid while guaranteeing a full
 * 4-module white quiet zone on all sides, even for long public-relay pairing
 * URIs (e.g. 89x89 or 105x105 grids).
 */
export function computePairingCodeLayout(
  gridLength: number,
  minBoxSize = 176,
  maxTarget = 260,
): PairingCodeLayout {
  const quietModules = 4;
  const safeLength = Math.max(1, gridLength);
  const totalModules = safeLength + quietModules * 2;
  const moduleSize = Math.max(2, Math.min(4, Math.floor(maxTarget / totalModules)));
  const requiredSize = totalModules * moduleSize;
  const canvasSize = Math.max(minBoxSize, requiredSize);
  const qrPx = safeLength * moduleSize;
  const offset = Math.floor((canvasSize - qrPx) / 2);
  return { moduleSize, quietModules, qrPx, canvasSize, offset };
}

export function isRemoteTurnOffUncertain(input: {
  devicesLoading: boolean;
  deviceError: string;
  builtinDirectoryError: string;
  externalDirectoryError: string;
  expectBuiltinDirectory: boolean;
  builtinDirectoryLoaded: boolean;
  expectExternalDirectory: boolean;
  externalDirectoryLoaded: boolean;
}): boolean {
  if (
    input.devicesLoading ||
    input.deviceError.trim() ||
    input.builtinDirectoryError.trim() ||
    input.externalDirectoryError.trim()
  ) {
    return true;
  }
  if (input.expectBuiltinDirectory && !input.builtinDirectoryLoaded) return true;
  if (input.expectExternalDirectory && !input.externalDirectoryLoaded) return true;
  return false;
}

export function shortPeerId(id: string): string {
  return id.length > 12 ? id.slice(0, 8) + '…' + id.slice(-4) : id;
}

export function formatSasCode(raw: string): string {
  const compact = raw.replace(/\s+/g, '');
  if (compact.length === 6) {
    return compact.slice(0, 3) + ' ' + compact.slice(3);
  }
  return raw.trim();
}

export function parseJoinInviteRole(raw: string) {
  const role = URL.parse(raw.trim())?.searchParams.get('role');
  return role === 'host' || role === 'device' || role === 'any' ? role : null;
}

export function resolveJoinRole(input: {
  directoryRole: StatusSummaryInput['directoryRole'] | undefined;
  fleet: { serverUrl?: string | null } | null | undefined;
  inviteRole: ReturnType<typeof parseJoinInviteRole>;
  shareComputer: boolean;
  busy: boolean;
}) {
  const { directoryRole, fleet, inviteRole, shareComputer, busy } = input;
  const showSwitch = !!fleet && !fleet.serverUrl && directoryRole !== 'joined';
  const exposeAsHost = directoryRole === 'none' && (!showSwitch || shareComputer);
  const submission = exposeAsHost ? 'host' : inviteRole === 'host' ? null : 'device';
  return { showSwitch, switchDisabled: busy || directoryRole !== 'none', submission } as const;
}

export function computeAccessSummary(status: StatusSummaryInput): AccessSummary {
  const { directoryRole, paths, pairingPaths, builtinStatus } = status;
  const isBuiltinRunning = directoryRole === 'builtin' && builtinStatus.state === 'running';
  const isJoinedExternal = directoryRole === 'joined';
  const isPublicConnected = paths.some(
    (p) =>
      (p.source === 'manualPublic' || (isJoinedExternal && p.source === 'serverDefault')) &&
      p.status === 'connected',
  );
  const hasPublicPairing = pairingPaths.some(
    (p) => p === 'manualPublic' || (isJoinedExternal && p === 'serverDefault'),
  );
  const hasLocalConnected = paths.some(
    (p) => p.source === 'localDirect' && p.status === 'connected',
  );
  const hasStartingPath = paths.some((p) => p.status === 'starting');
  const firstPathError = paths.find((p) => p.status === 'error' && p.error)?.error ?? null;

  if (directoryRole === 'invalidMembership') {
    return {
      kind: 'error',
      isBuiltinRunning: false,
      isJoinedExternal: false,
      isPublicConnected,
      errorDetail: builtinStatus.error || 'Invalid server membership',
    };
  }
  if (directoryRole === 'builtin' && builtinStatus.state === 'error') {
    return {
      kind: 'error',
      isBuiltinRunning: false,
      isJoinedExternal: false,
      isPublicConnected,
      errorDetail: builtinStatus.error,
    };
  }
  if (
    !isBuiltinRunning &&
    !isJoinedExternal &&
    paths.length > 0 &&
    paths.every((p) => p.status === 'error')
  ) {
    return {
      kind: 'error',
      isBuiltinRunning: false,
      isJoinedExternal: false,
      isPublicConnected: false,
      errorDetail: firstPathError,
    };
  }

  if (isPublicConnected || isJoinedExternal || hasPublicPairing) {
    return {
      kind: 'public',
      isBuiltinRunning,
      isJoinedExternal,
      isPublicConnected,
      errorDetail: null,
    };
  }

  if (isBuiltinRunning || hasLocalConnected || pairingPaths.length > 0) {
    return {
      kind: 'lan',
      isBuiltinRunning,
      isJoinedExternal: false,
      isPublicConnected: false,
      errorDetail: null,
    };
  }

  if ((directoryRole === 'builtin' && builtinStatus.config.enabled) || hasStartingPath) {
    return {
      kind: 'starting',
      isBuiltinRunning: false,
      isJoinedExternal: false,
      isPublicConnected: false,
      errorDetail: null,
    };
  }

  return {
    kind: 'off',
    isBuiltinRunning: false,
    isJoinedExternal: false,
    isPublicConnected: false,
    errorDetail: null,
  };
}

export function resolveQrChannels(input: {
  canPair: boolean;
  builtinRunning: boolean;
  preferred?: QrChannel | null;
}): { available: QrChannel[]; active: QrChannel | null } {
  const available: QrChannel[] = [];
  if (input.canPair) available.push('public');
  if (input.builtinRunning) available.push('local');
  if (!available.length) return { available, active: null };
  if (input.preferred && available.includes(input.preferred)) {
    return { available, active: input.preferred };
  }
  return { available, active: available[0]! };
}

export function buildUnifiedDevices(input: {
  pairedDevices: readonly PairedDeviceInput[];
  builtinDirectory: ServerDirectoryInput | null;
  externalDirectory: ServerDirectoryInput | null;
  serverDevices: ServerAccessRosterInput | null;
  selfHostPeerId: string;
  selfDevicePeerId: string;
  canRevokeBuiltin: boolean;
  canRevokeExternal: boolean;
}): UnifiedDevice[] {
  const accessByPeer = new Map<string, UnifiedDeviceAccess>();
  if (input.serverDevices) {
    for (const dev of input.serverDevices.devices) {
      accessByPeer.set(dev.peerId, {
        rosterId: input.serverDevices.rosterId,
        peerId: dev.peerId,
        canSetAdmin: dev.canSetAdmin,
        hostAdmin: dev.hostAdmin,
        allowedOnHost: dev.allowedOnHost,
        grantApplied: dev.grantApplied,
      });
    }
  }

  const revokeKey = (action: UnifiedDeviceRevokeAction): string => {
    switch (action.kind) {
      case 'paired':
        return `paired:${action.peerId}`;
      case 'server-host':
        return `server-host:${action.scope}:${action.instanceId}:${action.rootId}`;
      case 'server-device':
        return `server-device:${action.scope}:${action.instanceId}:${action.peerId}`;
    }
  };
  const mergeRevokes = (
    target: UnifiedDeviceRevokeAction[],
    additions: readonly UnifiedDeviceRevokeAction[],
  ): UnifiedDeviceRevokeAction[] => {
    const seen = new Set(target.map(revokeKey));
    const merged = [...target];
    for (const action of additions) {
      const k = revokeKey(action);
      if (!seen.has(k)) {
        seen.add(k);
        merged.push(action);
      }
    }
    return merged;
  };

  const hostNamesByRoot = new Map<string, string>();
  const computersByKey = new Map<string, UnifiedDevice>();

  const ingestHosts = (
    scope: ServerScopeLite,
    dir: ServerDirectoryInput | null,
    canRevoke: boolean,
  ) => {
    if (!dir) return;
    for (const host of dir.hosts) {
      const displayName = host.displayName.trim() || shortPeerId(host.rootId || host.peerId);
      hostNamesByRoot.set(host.rootId, displayName);
      if (input.selfHostPeerId && host.peerId === input.selfHostPeerId) continue;
      const dedupeKey = host.rootId || host.peerId;
      const existing = computersByKey.get(dedupeKey);
      const revokeActions: UnifiedDeviceRevokeAction[] = canRevoke
        ? [
            {
              kind: 'server-host',
              scope,
              instanceId: dir.instanceId,
              rootId: host.rootId,
              displayName,
            },
          ]
        : [];
      const next: UnifiedDevice = {
        key: `computer:${dedupeKey}`,
        peerId: host.peerId,
        kind: 'computer',
        name: displayName,
        channel: scope === 'builtin' ? 'lan' : 'server',
        online: host.online,
        hasNativeRoute: host.relayUrls ? host.relayUrls.length > 0 : true,
        createdAt: null,
        lastActiveAt: null,
        version: host.version,
        contractMismatch: host.contractMismatch,
        linkedHostName: null,
        isControl: false,
        revokeActions,
        updateAction:
          host.online && host.updateSupported
            ? {
                scope,
                instanceId: dir.instanceId,
                computer: host,
              }
            : null,
        serverAccess: accessByPeer.get(host.peerId) ?? null,
      };
      if (!existing) {
        computersByKey.set(dedupeKey, next);
      } else if (
        (!existing.online && next.online) ||
        (existing.channel === 'lan' && next.channel === 'server')
      ) {
        next.revokeActions = mergeRevokes(existing.revokeActions, next.revokeActions);
        computersByKey.set(dedupeKey, next);
      } else {
        existing.revokeActions = mergeRevokes(existing.revokeActions, next.revokeActions);
      }
    }
  };

  ingestHosts('builtin', input.builtinDirectory, input.canRevokeBuiltin);
  ingestHosts('external', input.externalDirectory, input.canRevokeExternal);

  const phonesByPeer = new Map<string, UnifiedDevice>();

  for (const device of input.pairedDevices) {
    const name = device.label.trim() || shortPeerId(device.peerId);
    phonesByPeer.set(device.peerId, {
      key: `device:${device.peerId}`,
      peerId: device.peerId,
      kind: 'phone',
      name,
      channel: 'direct',
      online: null,
      createdAt: device.createdAt,
      lastActiveAt: device.lastActiveAt,
      version: null,
      contractMismatch: false,
      linkedHostName: null,
      isControl: false,
      revokeActions: [{ kind: 'paired', peerId: device.peerId, label: name }],
      updateAction: null,
      serverAccess: accessByPeer.get(device.peerId) ?? null,
    });
  }

  const ingestDevices = (
    scope: ServerScopeLite,
    dir: ServerDirectoryInput | null,
    canRevoke: boolean,
  ) => {
    if (!dir) return;
    for (const device of dir.devices) {
      if (input.selfDevicePeerId && device.peerId === input.selfDevicePeerId) continue;
      if (input.selfHostPeerId && device.peerId === input.selfHostPeerId) continue;
      const linkedHostName = device.hostRootId
        ? (hostNamesByRoot.get(device.hostRootId) ?? null)
        : null;
      const name = device.displayName.trim() || shortPeerId(device.peerId);
      const serverRevoke: UnifiedDeviceRevokeAction[] = canRevoke
        ? [
            {
              kind: 'server-device',
              scope,
              instanceId: dir.instanceId,
              peerId: device.peerId,
              displayName: name,
            },
          ]
        : [];
      const existing = phonesByPeer.get(device.peerId);
      if (existing) {
        if (!existing.linkedHostName && linkedHostName) existing.linkedHostName = linkedHostName;
        if (device.role === 'control') existing.isControl = true;
        if (!existing.serverAccess) existing.serverAccess = accessByPeer.get(device.peerId) ?? null;
        if (serverRevoke.length) {
          existing.revokeActions = mergeRevokes(existing.revokeActions, serverRevoke);
        }
        continue;
      }
      phonesByPeer.set(device.peerId, {
        key: `device:${device.peerId}`,
        peerId: device.peerId,
        kind: 'phone',
        name,
        channel: scope === 'builtin' ? 'lan' : 'server',
        online: null,
        createdAt: null,
        lastActiveAt: null,
        version: null,
        contractMismatch: false,
        linkedHostName,
        isControl: device.role === 'control',
        revokeActions: serverRevoke,
        updateAction: null,
        serverAccess: accessByPeer.get(device.peerId) ?? null,
      });
    }
  };

  ingestDevices('builtin', input.builtinDirectory, input.canRevokeBuiltin);
  ingestDevices('external', input.externalDirectory, input.canRevokeExternal);

  if (input.serverDevices) {
    for (const dev of input.serverDevices.devices) {
      if (input.selfDevicePeerId && dev.peerId === input.selfDevicePeerId) continue;
      if (input.selfHostPeerId && dev.peerId === input.selfHostPeerId) continue;
      if (phonesByPeer.has(dev.peerId)) continue;
      const alreadyComputer = [...computersByKey.values()].some((c) => c.peerId === dev.peerId);
      if (alreadyComputer) continue;
      const name = dev.name.trim() || shortPeerId(dev.peerId);
      phonesByPeer.set(dev.peerId, {
        key: `device:${dev.peerId}`,
        peerId: dev.peerId,
        kind: 'phone',
        name,
        channel: 'server',
        online: null,
        createdAt: null,
        lastActiveAt: null,
        version: null,
        contractMismatch: false,
        linkedHostName: null,
        isControl: false,
        revokeActions: [],
        updateAction: null,
        serverAccess: accessByPeer.get(dev.peerId) ?? null,
      });
    }
  }

  return [...phonesByPeer.values(), ...computersByKey.values()];
}

export function classifyRemoteError(raw: string): { kind: RemoteErrorKind; detail: string } {
  const detail = raw.trim();
  const lower = detail.toLowerCase();
  if (
    lower.includes('address already in use') ||
    lower.includes('eaddrinuse') ||
    lower.includes('os error 48') ||
    lower.includes('os error 98') ||
    lower.includes('os error 10048') ||
    lower.includes('failed to bind') ||
    lower.includes('port already')
  ) {
    return { kind: 'port_in_use', detail };
  }
  if (
    lower.includes('expired') ||
    lower.includes('consumed') ||
    lower.includes('already used') ||
    lower.includes('invalid invite') ||
    lower.includes('invalid invitation')
  ) {
    return { kind: 'invite_expired', detail };
  }
  if (
    lower.includes('invalid server membership') ||
    lower.includes('invalidmembership') ||
    lower.includes('membership') ||
    lower.includes('unauthorized') ||
    lower.includes('forbidden') ||
    lower.includes('401') ||
    lower.includes('403') ||
    lower.includes('revoked') ||
    lower.includes('certificate') ||
    lower.includes('x509') ||
    lower.includes('tls') ||
    lower.includes('fingerprint') ||
    lower.includes('bearer')
  ) {
    return { kind: 'auth_or_cert', detail };
  }
  if (
    lower.includes('timed out') ||
    lower.includes('timeout') ||
    lower.includes('connection refused') ||
    lower.includes('unreachable') ||
    lower.includes('failed to connect') ||
    lower.includes('dns') ||
    lower.includes('temporarily unavailable') ||
    lower.includes('http request failed') ||
    lower.includes('relay')
  ) {
    return { kind: 'unreachable', detail };
  }
  return { kind: 'unknown', detail };
}

const ADVANCED_ANCHORS = new Set([
  'relays',
  'configuration',
  'enable-remote-access',
  'relay-only-disable-direct-p2p',
  'host-peer-id',
  'connection-status',
  'connected-relays',
  'builtin-details',
  'model-sharing',
  'manual-websocket',
  'external-updates',
]);

const CONNECT_COMPUTER_ANCHORS = new Set(['connect-computer', 'join-server', 'invite-computer']);

export function resolveRemoteAccessAnchorSubpage(anchorId: string): {
  subpage: RemoteAccessSubpage;
  connectTab?: ConnectComputerTab;
} {
  if (ADVANCED_ANCHORS.has(anchorId)) {
    return { subpage: 'advanced' };
  }
  if (CONNECT_COMPUTER_ANCHORS.has(anchorId)) {
    return {
      subpage: 'connect-computer',
      connectTab: anchorId === 'invite-computer' ? 'invite' : 'join',
    };
  }
  return { subpage: 'root' };
}
