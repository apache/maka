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
import { registerHooks } from 'node:module';
import test from 'node:test';

const fixtures = {
  nsh: `export function signal(value) {
    return Object.assign(() => value, { set(next) { value = next; } });
  }
  export const platform = { idiom: 'desktop' };
  export const Clipboard = { writeText: (value) => globalThis.remoteFixture.copy(value) };
  export const openUrl = (url) => globalThis.remoteFixture.openUrl(url);`,
  'maka/host':
    'export const host = new Proxy({}, { get: (_, key) => globalThis.remoteFixture[key] });',
  './locale': 'export const tr = (key) => key;',
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (Object.hasOwn(fixtures, specifier)) {
      return {
        url: 'data:text/javascript,' + encodeURIComponent(fixtures[specifier]),
        shortCircuit: true,
      };
    }
    if (specifier.startsWith('.') && !/\.[cm]?[jt]sx?$/.test(specifier)) {
      return next(specifier + '.ts', context);
    }
    return next(specifier, context);
  },
});
const { createRemoteAccessSettings } = await import('../app/remoteAccessSettingsState.ts');
hooks.deregister();

const started = 1_900_000_000_000;
const flush = () => new Promise((done) => setImmediate(done));
const peer = { peerId: 'phone', label: 'Phone' };

async function setup(t, ttl = 300_000) {
  t.mock.timers.enable({ apis: ['Date', 'setInterval', 'setTimeout'], now: started });
  let next = {
    config: {
      enabled: true,
      relayOnly: true,
      relays: [
        {
          endpoint: { url: 'https://relay.example.org/', quicPort: null, certSha256: null },
          caDerPath: null,
          hasAuthToken: true,
        },
      ],
    },
    status: 'connected',
    connectedRelays: ['https://relay.example.org/'],
    sas: null,
  };
  let devices = [];
  let hung = false;
  let pending = true;
  const polled = [];
  const writes = [];
  const copies = [];
  let builtinState = {
    config: {
      enabled: false,
      apiPort: 3341,
      relayPort: 3340,
      bindMode: 'localOnly',
      advertiseHost: null,
      allowInsecureHttp: false,
    },
    state: 'stopped',
    webUrl: null,
    serverUrl: null,
    certSha256: null,
    adminToken: null,
    error: null,
    blockedReason: null,
  };
  globalThis.remoteFixture = {
    remoteAccessStatus: async (inviteId) => {
      polled.push(inviteId);
      if (hung) return new Promise(() => {});
      return {
        ...next,
        inviteState:
          inviteId !== 'invite'
            ? null
            : !pending
              ? 'consumed'
              : Date.now() >= started + ttl
                ? 'expired'
                : 'pending',
      };
    },
    normalizeRemoteRelayUrl: (url) => {
      try {
        return new URL(url).href;
      } catch {
        return null;
      }
    },
    updateRemoteAccess: async (value, tokens) => {
      writes.push({ value, tokens });
      return next.config;
    },
    listPairedDevices: async () => devices,
    prepareDevicePairing: async () => ({
      inviteId: 'invite',
      uri: 'maka://pair/v1?payload=test',
      expiresAtMs: started + ttl,
    }),
    builtinServerStatus: async () => builtinState,
    updateBuiltinServer: async (config) => {
      const nextHasToken = config.relayAuthTokenClear
        ? false
        : config.relayAuthToken
          ? true
          : Boolean(builtinState.hasRelayAuthToken) &&
            !config.allowInsecureHttp &&
            config.bindMode !== 'localOnly';
      builtinState = {
        config: { ...config, relayAuthToken: null, relayAuthTokenClear: false },
        hasRelayAuthToken: nextHasToken,
        state: config.enabled ? 'running' : 'stopped',
        webUrl: config.enabled ? `http://127.0.0.1:${config.apiPort}/` : null,
        serverUrl: config.enabled ? `http://127.0.0.1:${config.apiPort}` : null,
        certSha256: null,
        adminToken: config.enabled ? 'maka_adm_testtoken' : null,
        error: null,
        blockedReason: null,
      };
      return builtinState;
    },
    copy: async (value) => {
      copies.push(value);
    },
    openUrl: async () => ({ opened: true }),
  };
  const owner = createRemoteAccessSettings();
  owner.activate();
  await flush();
  t.after(() => {
    owner.deactivate();
    delete globalThis.remoteFixture;
  });
  return {
    owner,
    copies,
    polled,
    writes,
    config: (change) => {
      next = { ...next, config: { ...next.config, ...change } };
    },
    sas: () => {
      next = { ...next, sas: { peerId: peer.peerId, sas: '123456', at: Date.now() } };
    },
    addPeer: () => {
      devices = [peer];
    },
    redeem: () => {
      pending = false;
      devices = [peer];
    },
    hang: () => {
      hung = true;
    },
  };
}

test('refreshes a clean draft on Host changes without overwriting local edits', async (t) => {
  const { owner, config } = await setup(t);
  config({ enabled: false });
  await owner.refresh();
  assert.equal(owner.draft().enabled, false);
  owner.setEnabled(true);
  config({ relayOnly: false });
  await owner.refresh();
  assert.equal(owner.draft().enabled, true);
  assert.equal(owner.draft().relayOnly, true);
  owner.discard();
  assert.equal(owner.draft().enabled, false);
  assert.equal(owner.draft().relayOnly, false);
});

for (const [label, ttl, advance] of [
  ['the 120-second SAS window', 300_000, 120_000],
  ['the pairing invitation', 30_000, 30_000],
]) {
  test(`clears live SAS at expiry of ${label} even if polling hangs`, async (t) => {
    const { owner, sas, hang } = await setup(t, ttl);
    sas();
    await owner.refresh();
    assert.equal(owner.sas(), null, 'a handshake alone must not be shown');
    t.mock.timers.tick(1);
    owner.pair();
    await flush();
    assert.equal(owner.sas(), null, 'an earlier handshake does not belong to a new invite');
    sas();
    await owner.refresh();
    assert.equal(owner.sas()?.sas, '123456');
    hang();
    t.mock.timers.tick(advance);
    assert.equal(owner.sas(), null);
  });
}

test('clears a redeemed QR without any SAS notice', async (t) => {
  const { owner, redeem } = await setup(t);
  owner.pair();
  await flush();
  assert.ok(owner.activeInvite()?.qr);
  assert.equal(owner.sas(), null);
  redeem();
  await owner.refresh();
  assert.equal(owner.activeInvite(), null);
  assert.equal(owner.pairing().kind, 'idle');
});

test('shows a handshake alongside the QR and does not infer redemption from peer changes', async (t) => {
  const { owner, sas, addPeer, redeem } = await setup(t);
  owner.pair();
  await flush();
  sas();
  addPeer();
  await owner.refresh();
  assert.equal(owner.sas()?.sas, '123456');
  assert.ok(owner.activeInvite()?.qr);
  redeem();
  await owner.refresh();
  assert.equal(owner.sas(), null);
  assert.equal(owner.activeInvite(), null);
});

test('copy provides transient feedback without making the settings busy', async (t) => {
  const { owner, copies } = await setup(t);
  const copying = owner.copy('peer', 'full-peer-id');
  assert.equal(owner.busy(), false);
  await copying;
  assert.deepEqual(copies, ['full-peer-id']);
  assert.equal(owner.copied(), 'peer');
  t.mock.timers.tick(2000);
  assert.equal(owner.copied(), '');
});

test('live polling keeps the expired state and stops querying its invite ID', async (t) => {
  const { owner, polled } = await setup(t, 2000);
  owner.pair();
  await flush();
  t.mock.timers.tick(1000);
  await flush();
  assert.equal(polled.at(-1), 'invite');
  for (let i = 0; i < 3; i++) {
    t.mock.timers.tick(1000);
    await flush();
    assert.equal(owner.pairing().kind, 'expired');
    assert.equal(owner.activeInvite(), null);
    assert.equal(polled.at(-1), null);
  }
});

test('relay token actions follow normalized URL identity, not the edited row', async (t) => {
  const { owner, writes } = await setup(t);
  const relay = () => owner.draft().relays[0];
  const id = relay().id;
  owner.editRelay(id, { auth: 'clear' });
  owner.editRelay(id, { url: ' https://RELAY.example.org:443 ' });
  assert.equal(owner.hasSavedToken(relay()), true);
  assert.equal(owner.relayAuth(relay()), 'clear');
  owner.editRelay(id, { url: 'https://relay.example.org:8443' });
  assert.equal(owner.hasSavedToken(relay()), false);
  assert.equal(owner.relayAuth(relay()), 'keep');
  owner.editRelay(id, { auth: 'replace', token: 'for-that-url-only' });
  owner.editRelay(id, { url: 'https://other.example.org' });
  owner.save();
  await flush();
  assert.equal(writes[0].value.relays[0].auth.kind, 'keep');
  assert.deepEqual(writes[0].tokens, [null]);
});

test('built-in Maka Server validates distinct ports and applies updates', async (t) => {
  const { owner } = await setup(t);
  assert.equal(owner.builtinStatus()?.state, 'stopped');
  owner.setBuiltinEnabled(true);
  owner.setBuiltinApiPort('3340');
  owner.setBuiltinRelayPort('3340');
  owner.saveBuiltin();
  assert.equal(owner.builtinError(), 'Web & API port and Relay port must be different.');

  owner.setBuiltinApiPort('3341');
  owner.saveBuiltin();
  await flush();
  assert.equal(owner.builtinError(), '');
  assert.equal(owner.builtinStatus()?.state, 'running');
  assert.equal(owner.builtinStatus()?.webUrl, 'http://127.0.0.1:3341/');
  assert.equal(owner.builtinDirty(), false);

  // Custom bind IP, TLS cert validation, QUIC/relay-auth HTTPS guard, and Storage deep-link.
  const opened = [];
  globalThis.remoteFixture.openUrl = async (url) => opened.push(url);
  owner.openBuiltinWebUrl('storage');
  assert.deepEqual(opened, ['http://127.0.0.1:3341/#storage']);

  owner.setBuiltinBindMode('custom');
  owner.editBuiltin({ bindIp: '' });
  owner.saveBuiltin();
  assert.equal(owner.builtinError(), 'Enter a bind IP address for custom network mode.');

  owner.editBuiltin({ bindIp: '100.64.0.5' });
  owner.setBuiltinTlsMode('custom');
  owner.editBuiltin({ tlsCertPath: '/etc/maka/cert.pem', tlsKeyPath: '' });
  owner.saveBuiltin();
  assert.equal(owner.builtinError(), 'Custom TLS requires both certificate and private key paths.');

  owner.editBuiltin({
    tlsKeyPath: '/etc/maka/key.pem',
    quicPort: '3342',
    relayAuthAction: 'replace',
    relayAuthToken: 'secret-token',
    webEnabled: true,
    webOrigins: 'https://maka.example.com, https://console.example.com',
    notifyWebhook: 'https://hooks.example.com/maka',
    stateDir: '/var/lib/maka-server',
    mirrorEnabled: false,
  });
  owner.saveBuiltin();
  await flush();
  assert.equal(owner.builtinError(), '');
  const saved = owner.builtinStatus().config;
  assert.equal(saved.bindMode, 'custom');
  assert.equal(saved.bindIp, '100.64.0.5');
  assert.equal(saved.quicPort, 3342);
  assert.equal(saved.tlsCertPath, '/etc/maka/cert.pem');
  assert.equal(saved.tlsKeyPath, '/etc/maka/key.pem');
  assert.equal(saved.relayAuthToken, null);
  assert.equal(owner.builtinStatus().hasRelayAuthToken, true);

  // Empty/whitespace Replace must be rejected before submit rather than silently clearing the saved token.
  owner.editBuiltin({ relayAuthAction: 'replace', relayAuthToken: '   ' });
  owner.saveBuiltin();
  assert.equal(owner.builtinError(), 'Enter a Bearer token, or choose Keep or Clear.');
  assert.equal(owner.builtinStatus().hasRelayAuthToken, true);
  owner.editBuiltin({ relayAuthAction: 'keep', relayAuthToken: '' });
  assert.deepEqual(saved.webOrigins, ['https://maka.example.com', 'https://console.example.com']);
  assert.equal(saved.notifyWebhook, 'https://hooks.example.com/maka');
  assert.equal(saved.stateDir, '/var/lib/maka-server');
  assert.equal(saved.mirrorEnabled, false);

  // Switching from custom HTTPS (with QUIC + custom PEM + relay auth token) back to Plain HTTP or LocalOnly
  // must save cleanly without disabled HTTPS fields blocking the user.
  owner.setBuiltinTlsMode('http');
  owner.saveBuiltin();
  await flush();

  assert.equal(owner.builtinError(), '');
  assert.equal(owner.builtinStatus().config.allowInsecureHttp, true);
  assert.equal(owner.builtinStatus().config.quicPort, null);
  assert.equal(owner.builtinStatus().config.tlsCertPath, null);
  assert.equal(owner.builtinStatus().hasRelayAuthToken, false);

  owner.setBuiltinBindMode('localOnly');
  owner.saveBuiltin();
  await flush();
  assert.equal(owner.builtinError(), '');
  assert.equal(owner.builtinStatus().config.bindMode, 'localOnly');
  assert.equal(owner.builtinStatus().config.allowInsecureHttp, false);
});

test('openBuiltinWebUrl prefers loopback localWebUrl and in-place invites generate QR and CLI commands', async (t) => {
  const { owner } = await setup(t);
  globalThis.remoteFixture.builtinServerStatus = async () => ({
    config: {
      enabled: true,
      apiPort: 3341,
      relayPort: 3340,
      bindMode: 'network',
      advertiseHost: '192.168.1.20',
      allowInsecureHttp: false,
    },
    state: 'running',
    webUrl: 'https://192.168.1.20:3341/',
    localWebUrl: 'http://127.0.0.1:54321/',
    localApiUrl: 'http://127.0.0.1:54321/',
    serverUrl: 'https://192.168.1.20:3341/',
    certSha256: 'a'.repeat(64),
    adminToken: 'adm',
    error: null,
    blockedReason: null,
  });
  const inviteRequests = [];
  globalThis.remoteFixture.builtinServerInvite = async (req) => {
    inviteRequests.push(req);
    return {
      instanceId: 'inst-lan',
      serverUrl: 'https://192.168.1.20:3341/',
      localApiUrl: 'http://127.0.0.1:54321/',
      localWebUrl: 'http://127.0.0.1:54321/',
      token: 'join_tok',
      certSha256: 'a'.repeat(64),
      role: req.role,
      control: req.control,
      expiresAtMs: started + 3_600_000,
      maxUses: 1,
      inviteUri: `maka://server/v1?url=https%3A%2F%2F192.168.1.20%3A3341%2F&invite=join_tok&role=${req.role}`,
      cliCommand:
        req.role === 'host'
          ? 'maka host join https://192.168.1.20:3341/ --invite join_tok'
          : null,
    };
  };
  await owner.refresh();
  const opened = [];
  globalThis.remoteFixture.openUrl = async (url) => opened.push(url);
  owner.openBuiltinWebUrl('storage');
  assert.deepEqual(opened, ['http://127.0.0.1:54321/#storage']);

  owner.setBuiltinInviteControl(true);
  await owner.createBuiltinInvite('host');
  assert.equal(inviteRequests[0].role, 'host');
  assert.equal(inviteRequests[0].control, true);
  assert.ok(owner.builtinInvite()?.cliCommand?.includes('maka host join'));
  assert.ok(owner.builtinInvite()?.qr);

  await owner.createBuiltinInvite('device');
  assert.equal(owner.builtinInvite()?.role, 'device');
  assert.equal(owner.builtinInvite()?.cliCommand, null);
  owner.openBuiltinInviteInBrowser();
  assert.deepEqual(opened, [
    'http://127.0.0.1:54321/#storage',
    'http://127.0.0.1:54321/#invite=join_tok',
  ]);
});

test('unified join detects invite role hint, joins atomically, and leave resets mode', async (t) => {
  const { owner } = await setup(t);
  const joinCalls = [];
  let left = 0;
  globalThis.remoteFixture.joinMakaServer = async (req) => {
    joinCalls.push(req);
    return { joined: { serverUrl: req.serverUrl }, clientAttached: true };
  };
  globalThis.remoteFixture.leaveMakaServer = async () => {
    left++;
  };

  owner.setJoinInviteLink(
    `maka://server/v1?url=https%3A%2F%2Ffleet.example%2F&invite=dev_tok&pin=${'b'.repeat(64)}&role=device`,
  );
  assert.equal(owner.joinExposeAsHost(), false, 'role=device invite must default to client-only');

  owner.setJoinInviteLink(
    `maka://server/v1?url=https%3A%2F%2Ffleet.example%2F&invite=host_tok&pin=${'b'.repeat(64)}&role=host`,
  );
  assert.equal(owner.joinExposeAsHost(), true, 'role=host invite must default to Host + Client');
  owner.setJoinDisplayName('Mac Studio');
  await owner.joinServer();
  assert.equal(joinCalls.length, 1);
  assert.equal(joinCalls[0].exposeAsHost, true);
  assert.equal(joinCalls[0].inviteToken, 'host_tok');
  assert.equal(joinCalls[0].displayName, 'Mac Studio');
  assert.equal(owner.joinInviteLink(), '');

  owner.requestLeaveServer();
  assert.equal(owner.confirmingLeave(), true);
  await owner.leaveServer();
  assert.equal(left, 1);
  assert.equal(owner.confirmingLeave(), false);
  assert.equal(owner.mode(), 'off');
});

test('mode switcher discards uncommitted builtin draft, triggers leave on Off, and isolates server scopes', async (t) => {
  const { owner } = await setup(t);

  // 1. Clicking Host a Server then switching to Join without saving must discard builtinDirty.
  owner.setMode('builtin');
  assert.equal(owner.builtinDirty(), true);
  owner.setMode('join');
  assert.equal(owner.builtinDirty(), false);
  assert.equal(owner.builtinDraft()?.enabled, false);

  // 2. When connected client-only to external server A, clicking Off opens Leave confirmation
  //    instead of hiding the Leave button in a fake Off view.
  globalThis.remoteFixture.fleetServerStatus = async () => ({
    serverUrl: 'https://server-a.example/',
    builtinAttached: false,
    builtinInstanceId: null,
    devicePeerId: 'self-peer',
  });
  const scopesRequested = [];
  globalThis.remoteFixture.serverDirectory = async (scope) => {
    scopesRequested.push(scope);
    if (scope === 'builtin') {
      throw new Error('Built-in Maka Server is not attached');
    }
    return {
      instanceId: 'ext-inst-a',
      directoryRevision: 3,
      hosts: [],
      devices: [{ peerId: 'self-peer', displayName: 'My Mac', role: 'control', joinedAtMs: 1 }],
    };
  };
  await owner.refresh();
  assert.equal(owner.mode(), 'join');
  owner.setMode('off');
  assert.equal(owner.confirmingLeave(), true);
  assert.equal(owner.mode(), 'join');
  owner.cancelLeaveServer();

  // 3. Managed relay cliOverride=true without blockedReason='cliOverride' must NOT lock the mode switcher,
  //    and builtin directory errors must stay isolated to builtin scope without falling back to external server A.
  globalThis.remoteFixture.remoteAccessStatus = async () => ({
    config: { enabled: false, relayOnly: false, relays: [] },
    status: 'connected',
    peerId: 'host-peer',
    connectedRelays: ['https://127.0.0.1:3340/'],
    sas: null,
    inviteState: null,
    error: null,
    cliOverride: true,
    externalServer: null,
  });
  globalThis.remoteFixture.builtinServerStatus = async () => ({
    config: { enabled: true, apiPort: 3341, relayPort: 3340, bindMode: 'localOnly', allowInsecureHttp: false },
    state: 'running',
    webUrl: 'http://127.0.0.1:3341/',
    localWebUrl: 'http://127.0.0.1:3341/',
    localApiUrl: 'http://127.0.0.1:3341/',
    serverUrl: 'http://127.0.0.1:3341/',
    certSha256: null,
    adminToken: 'adm',
    error: null,
    blockedReason: null,
    instanceId: 'inst-b',
  });
  await owner.refresh();
  assert.equal(owner.cliLaunchOverride(), false);
  assert.equal(owner.directoryFor('builtin'), null);
  assert.match(owner.directoryErrorFor('builtin'), /not attached/);
  assert.equal(owner.directoryFor('external')?.directoryRevision, 3);
  assert.ok(scopesRequested.includes('builtin'));
  assert.ok(scopesRequested.includes('external'));

  // 4. While Built-in Server B is running AND external client-only membership A exists:
  //    clicking Off must draft stopping Built-in Server B (NOT trigger external Leave!),
  //    and clicking Discard must restore selectedMode back to builtin!
  owner.setMode('off');
  assert.equal(owner.confirmingLeave(), false);
  assert.equal(owner.builtinDirty(), true);
  assert.equal(owner.builtinDraft()?.enabled, false);
  owner.discard();
  assert.equal(owner.builtinDirty(), false);
  assert.equal(owner.mode(), 'builtin');

  // 5. Pending revoke confirmation is invalidated if the target server instance changes.
  owner.requestServerRevoke({
    kind: 'device',
    scope: 'external',
    instanceId: 'ext-inst-a',
    peerId: 'other-peer',
    displayName: 'Old Phone',
  });
  assert.ok(owner.serverRevokeTarget());
  globalThis.remoteFixture.serverDirectory = async (scope) => ({
    instanceId: scope === 'external' ? 'ext-inst-b' : 'inst-b',
    directoryRevision: 4,
    hosts: [],
    devices: [],
  });
  await owner.refresh();
  assert.equal(owner.serverRevokeTarget(), null);
});
