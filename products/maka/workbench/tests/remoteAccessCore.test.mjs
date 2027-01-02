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

import assert from 'node:assert/strict';
import test from 'node:test';
import { pairingQr } from '../app/pairingQr.ts';
import {
  buildUnifiedDevices,
  classifyRemoteError,
  computeAccessSummary,
  computePairingCodeLayout,
  formatSasCode,
  isRemoteTurnOffUncertain,
  parseJoinInviteRole,
  resolveJoinRole,
  resolveQrChannels,
  resolveRemoteAccessAnchorSubpage,
} from '../app/remoteAccessCore.ts';

const joinInput = {
  directoryRole: 'none',
  fleet: { serverUrl: null },
  inviteRole: null,
  shareComputer: true,
  busy: false,
};

test('sharing is available only when idle with no directory role', () => {
  for (const directoryRole of ['none', 'builtin', 'invalidMembership']) {
    for (const busy of [true, false]) {
      const role = resolveJoinRole({ ...joinInput, directoryRole, busy });
      assert.equal(role.showSwitch, true);
      assert.equal(role.switchDisabled, busy || directoryRole !== 'none');
    }
  }
});

test('a pasted host invitation cannot submit as a device, even with a hidden switch', () => {
  const inviteRole = parseJoinInviteRole('  maka://join?token=example&role=host#details  ');
  assert.equal(inviteRole, 'host');
  for (const directoryRole of ['builtin', 'invalidMembership', 'joined', undefined]) {
    for (const fleet of [null, joinInput.fleet, { serverUrl: 'https://maka.example.com' }]) {
      const role = resolveJoinRole({ ...joinInput, directoryRole, fleet, inviteRole });
      assert.equal(role.submission, null);
      assert.equal(
        role.showSwitch,
        Boolean(fleet && !fleet.serverUrl && directoryRole !== 'joined'),
      );
    }
  }
});

test('a host invitation requires sharing even after a manual toggle', () => {
  const input = { ...joinInput, inviteRole: parseJoinInviteRole('maka://join?role=host') };
  assert.equal(resolveJoinRole(input).submission, 'host');
  assert.equal(resolveJoinRole({ ...input, shareComputer: false }).submission, null);
  assert.equal(resolveJoinRole({ ...input, shareComputer: false, fleet: null }).submission, 'host');
});

test('device, any, unscoped invitations and codes still allow device joins', () => {
  for (const [link, expected] of [
    ['maka://join?role=device', 'device'],
    ['maka://join?role=any', 'any'],
    ['maka://join', null],
    ['123456', null],
  ]) {
    const inviteRole = parseJoinInviteRole(link);
    assert.equal(inviteRole, expected);
    for (const directoryRole of ['builtin', 'invalidMembership', 'joined']) {
      assert.equal(
        resolveJoinRole({ ...joinInput, directoryRole, inviteRole }).submission,
        'device',
      );
    }
    assert.equal(
      resolveJoinRole({ ...joinInput, inviteRole, shareComputer: false }).submission,
      'device',
    );
  }
  for (const inviteRole of ['any', null]) {
    assert.equal(resolveJoinRole({ ...joinInput, inviteRole }).submission, 'host');
  }
});

test('computeAccessSummary distinguishes off, lan, public, and error states', () => {
  assert.equal(
    computeAccessSummary({
      directoryRole: 'none',
      paths: [],
      pairingPaths: [],
      builtinStatus: { config: { enabled: false }, state: 'stopped', error: null },
    }).kind,
    'off',
  );

  assert.equal(
    computeAccessSummary({
      directoryRole: 'builtin',
      paths: [
        { source: 'localDirect', status: 'connected', error: null },
        { source: 'serverDefault', status: 'connected', error: null },
      ],
      pairingPaths: ['serverDefault'],
      builtinStatus: { config: { enabled: true }, state: 'running', error: null },
    }).kind,
    'lan',
  );

  assert.equal(
    computeAccessSummary({
      directoryRole: 'builtin',
      paths: [{ source: 'manualPublic', status: 'connected', error: null }],
      pairingPaths: ['manualPublic'],
      builtinStatus: { config: { enabled: true }, state: 'running', error: null },
    }).kind,
    'public',
  );

  assert.equal(
    computeAccessSummary({
      directoryRole: 'joined',
      paths: [],
      pairingPaths: [],
      builtinStatus: { config: { enabled: false }, state: 'stopped', error: null },
      externalServer: { serverUrl: 'https://maka.example.com' },
    }).kind,
    'public',
  );

  const invalid = computeAccessSummary({
    directoryRole: 'invalidMembership',
    paths: [],
    pairingPaths: [],
    builtinStatus: { config: { enabled: false }, state: 'stopped', error: 'membership revoked' },
  });
  assert.equal(invalid.kind, 'error');
  assert.equal(invalid.errorDetail, 'membership revoked');

  const builtinFail = computeAccessSummary({
    directoryRole: 'builtin',
    paths: [],
    pairingPaths: [],
    builtinStatus: { config: { enabled: true }, state: 'error', error: 'Address already in use' },
  });
  assert.equal(builtinFail.kind, 'error');
  assert.equal(builtinFail.errorDetail, 'Address already in use');

  // Pending manual public relay registration with built-in server disabled must stay
  // in a connecting state rather than falling back to off (where the primary CTA
  // would turn on the separate built-in server).
  assert.equal(
    computeAccessSummary({
      directoryRole: 'none',
      paths: [{ source: 'manualPublic', status: 'starting', error: null }],
      pairingPaths: [],
      builtinStatus: { config: { enabled: false }, state: 'stopped', error: null },
    }).kind,
    'starting',
  );

  // Built-in server enabled before it finishes starting reports starting until running.
  assert.equal(
    computeAccessSummary({
      directoryRole: 'builtin',
      paths: [],
      pairingPaths: [],
      builtinStatus: { config: { enabled: true }, state: 'stopped', error: null },
    }).kind,
    'starting',
  );

  // Running built-in server stays usable over LAN while a public relay is still starting.
  assert.equal(
    computeAccessSummary({
      directoryRole: 'builtin',
      paths: [{ source: 'manualPublic', status: 'starting', error: null }],
      pairingPaths: [],
      builtinStatus: { config: { enabled: true }, state: 'running', error: null },
    }).kind,
    'lan',
  );
});

test('resolveQrChannels prefers public relay when both channels exist and falls back cleanly', () => {
  assert.deepEqual(resolveQrChannels({ canPair: false, builtinRunning: false }), {
    available: [],
    active: null,
  });
  assert.deepEqual(resolveQrChannels({ canPair: false, builtinRunning: true }), {
    available: ['local'],
    active: 'local',
  });
  assert.deepEqual(resolveQrChannels({ canPair: true, builtinRunning: true }), {
    available: ['public', 'local'],
    active: 'public',
  });
  assert.deepEqual(resolveQrChannels({ canPair: true, builtinRunning: true, preferred: 'local' }), {
    available: ['public', 'local'],
    active: 'local',
  });
  assert.deepEqual(
    resolveQrChannels({ canPair: false, builtinRunning: true, preferred: 'public' }),
    {
      available: ['local'],
      active: 'local',
    },
  );
});

test('buildUnifiedDevices merges paired devices and server members, hides self and raw peer IDs', () => {
  const result = buildUnifiedDevices({
    pairedDevices: [
      {
        peerId: 'peer-iphone-1234567890abcdef',
        label: 'M4n5ter iPhone',
        createdAt: '2026-12-20T10:00:00Z',
        lastActiveAt: '2026-12-26T18:00:00Z',
      },
      {
        peerId: 'peer-unnamed-1234567890abcdef',
        label: '   ',
        createdAt: '2026-12-21T10:00:00Z',
        lastActiveAt: null,
      },
    ],
    builtinDirectory: {
      instanceId: 'builtin-1',
      hosts: [
        {
          rootId: 'self-root',
          peerId: 'self-host-peer',
          displayName: 'This Mac',
          online: true,
          version: '0.4.0',
          contractMismatch: false,
          updateSupported: true,
        },
        {
          rootId: 'linux-root',
          peerId: 'linux-host-peer',
          displayName: 'Linux Devbox',
          online: true,
          version: '0.4.0',
          contractMismatch: false,
          updateSupported: true,
        },
      ],
      devices: [
        {
          peerId: 'self-device-peer',
          displayName: 'This Mac Desktop',
          role: 'control',
          hostRootId: 'self-root',
        },
        {
          // Same phone already present in pairedDevices -> should dedupe into one row
          peerId: 'peer-iphone-1234567890abcdef',
          displayName: 'M4n5ter iPhone',
          role: 'control',
          hostRootId: 'linux-root',
        },
        {
          peerId: 'peer-ipad-abcdef1234567890',
          displayName: 'Studio iPad',
          role: 'device',
          hostRootId: null,
        },
      ],
    },
    externalDirectory: null,
    serverDevices: {
      rosterId: 'roster-1',
      devices: [
        {
          peerId: 'peer-ipad-abcdef1234567890',
          name: 'Studio iPad',
          canSetAdmin: true,
          hostAdmin: false,
          allowedOnHost: true,
          grantApplied: true,
        },
      ],
    },
    selfHostPeerId: 'self-host-peer',
    selfDevicePeerId: 'self-device-peer',
    canRevokeBuiltin: true,
    canRevokeExternal: false,
  });

  // Self host and self device are excluded; duplicate iPhone is merged.
  assert.equal(result.length, 4);

  const iphone = result.find((d) => d.peerId === 'peer-iphone-1234567890abcdef');
  assert.ok(iphone);
  assert.equal(iphone.kind, 'phone');
  assert.equal(iphone.name, 'M4n5ter iPhone');
  assert.equal(iphone.isControl, true);
  assert.equal(iphone.linkedHostName, 'Linux Devbox');
  assert.deepEqual(
    iphone.revokeActions.map((a) => a.kind),
    ['paired', 'server-device'],
  );

  const unnamed = result.find((d) => d.peerId === 'peer-unnamed-1234567890abcdef');
  assert.ok(unnamed);
  assert.equal(unnamed.name, 'peer-unn…cdef');
  assert.deepEqual(
    unnamed.revokeActions.map((a) => a.kind),
    ['paired'],
  );

  const ipad = result.find((d) => d.peerId === 'peer-ipad-abcdef1234567890');
  assert.ok(ipad);
  assert.equal(ipad.serverAccess?.rosterId, 'roster-1');
  assert.equal(ipad.serverAccess?.canSetAdmin, true);

  const linux = result.find((d) => d.peerId === 'linux-host-peer');
  assert.ok(linux);
  assert.equal(linux.kind, 'computer');
  assert.equal(linux.name, 'Linux Devbox');
  assert.equal(linux.hasNativeRoute, true);
  assert.deepEqual(
    linux.revokeActions.map((a) => a.kind),
    ['server-host'],
  );
  assert.ok(linux.updateAction);

  const noRouteResult = buildUnifiedDevices({
    pairedDevices: [],
    builtinDirectory: {
      instanceId: 'builtin-no-route',
      hosts: [
        {
          rootId: 'win-root',
          peerId: 'win-host-peer',
          displayName: 'Windows PC',
          online: true,
          relayUrls: [],
          version: '0.4.0',
          contractMismatch: false,
          updateSupported: false,
        },
      ],
      devices: [],
    },
    externalDirectory: null,
    serverDevices: null,
    selfHostPeerId: 'self-host-peer',
    selfDevicePeerId: 'self-device-peer',
    canRevokeBuiltin: false,
    canRevokeExternal: false,
  });
  assert.equal(noRouteResult.length, 1);
  assert.equal(noRouteResult[0].online, true);
  assert.equal(noRouteResult[0].hasNativeRoute, false);
});

test('classifyRemoteError maps low-level failures to actionable categories and keeps raw detail', () => {
  assert.equal(
    classifyRemoteError('bind failed: Address already in use (os error 48)').kind,
    'port_in_use',
  );
  assert.equal(
    classifyRemoteError('Error: Failed to bind server socket to 0.0.0.0:3340').kind,
    'port_in_use',
  );
  assert.equal(
    classifyRemoteError('HTTP 401 Unauthorized: invalid bearer token').kind,
    'auth_or_cert',
  );
  assert.equal(classifyRemoteError('TLS x509 certificate mismatch').kind, 'auth_or_cert');
  assert.equal(classifyRemoteError('Maka Server temporarily unavailable').kind, 'unreachable');
  assert.equal(classifyRemoteError('Invitation expired or already used').kind, 'invite_expired');

  const raw = 'unexpected internal state 0xdeadbeef';
  const unknown = classifyRemoteError(raw);
  assert.equal(unknown.kind, 'unknown');
  assert.equal(unknown.detail, raw);
});

test('resolveRemoteAccessAnchorSubpage routes advanced and connect-computer search anchors', () => {
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('relays'), { subpage: 'advanced' });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('host-peer-id'), { subpage: 'advanced' });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('builtin-details'), { subpage: 'advanced' });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('model-sharing'), { subpage: 'advanced' });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('connect-computer'), {
    subpage: 'connect-computer',
    connectTab: 'join',
  });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('invite-computer'), {
    subpage: 'connect-computer',
    connectTab: 'invite',
  });
  assert.deepEqual(resolveRemoteAccessAnchorSubpage('remote-access'), { subpage: 'root' });
});

test('formatSasCode formats 6-digit verification codes into readable pairs', () => {
  assert.equal(formatSasCode('482917'), '482 917');
  assert.equal(formatSasCode('482  917'), '482 917');
  assert.equal(formatSasCode('AB-12'), 'AB-12');
});

test('computePairingCodeLayout keeps a 950-char pairing URI unclipped with a 4-module quiet zone', () => {
  const longUri = 'maka://pair/v1?payload=' + 'A'.repeat(927);
  assert.equal(longUri.length, 950);
  const grid = pairingQr(longUri);
  assert.ok(grid.length >= 89, 'expected high-density QR grid, got ' + grid.length);

  const layout = computePairingCodeLayout(grid.length, 176);
  assert.ok(layout.moduleSize >= 2);
  assert.ok(layout.offset >= 4 * layout.moduleSize);
  assert.ok(layout.offset + layout.qrPx + 4 * layout.moduleSize <= layout.canvasSize);

  const shortGrid = pairingQr('maka://server/v1?u=https://192.168.1.2:3341&t=abc123');
  const shortLayout = computePairingCodeLayout(shortGrid.length, 176);
  assert.ok(shortLayout.canvasSize >= 176);
  assert.ok(shortLayout.offset >= 4 * shortLayout.moduleSize);
  assert.ok(
    shortLayout.offset + shortLayout.qrPx + 4 * shortLayout.moduleSize <= shortLayout.canvasSize,
  );
});

test('isRemoteTurnOffUncertain treats loading or errored device/directory state as uncertain', () => {
  const base = {
    devicesLoading: false,
    deviceError: '',
    builtinDirectoryError: '',
    externalDirectoryError: '',
    expectBuiltinDirectory: true,
    builtinDirectoryLoaded: true,
    expectExternalDirectory: false,
    externalDirectoryLoaded: false,
  };
  assert.equal(isRemoteTurnOffUncertain(base), false);
  assert.equal(isRemoteTurnOffUncertain({ ...base, devicesLoading: true }), true);
  assert.equal(isRemoteTurnOffUncertain({ ...base, deviceError: 'timeout' }), true);
  assert.equal(isRemoteTurnOffUncertain({ ...base, builtinDirectoryLoaded: false }), true);
  assert.equal(
    isRemoteTurnOffUncertain({ ...base, builtinDirectoryError: 'server unavailable' }),
    true,
  );
  assert.equal(
    isRemoteTurnOffUncertain({
      ...base,
      expectExternalDirectory: true,
      externalDirectoryLoaded: false,
    }),
    true,
  );
  assert.equal(
    isRemoteTurnOffUncertain({
      ...base,
      expectExternalDirectory: true,
      externalDirectoryLoaded: true,
      externalDirectoryError: '503',
    }),
    true,
  );
  assert.equal(
    isRemoteTurnOffUncertain({
      ...base,
      expectBuiltinDirectory: false,
      builtinDirectoryLoaded: false,
    }),
    false,
  );
});
