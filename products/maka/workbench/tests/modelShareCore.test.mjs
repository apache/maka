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
import {
  buildShareScope,
  classifyExpiry,
  createShareDraft,
  draftSharesExternalAgents,
  editShareDraft,
  extractUriDelivery,
  formatTokenCount,
  parseTokenLimit,
  resolveTokenLimit,
  isPlausibleModelShareUri,
  isShareDraftValid,
  normalizeModelShareUri,
  partitionProviderShares,
  resolveGrantExpiresAtMs,
  sourceStatusMeta,
  toggleConnectionSelection,
  toggleModelSelection,
  toggleRuntimeSelection,
} from '../app/modelShareCore.ts';

test('createShareDraft preselects connection when opened from a card and defaults external agents off', () => {
  const fromCard = createShareDraft('conn-openai', true);
  assert.equal(fromCard.mode, 'create');
  assert.equal(fromCard.modelsMode, 'selected');
  assert.deepEqual(fromCard.selectedConnectionIds, ['conn-openai']);
  assert.equal(fromCard.externalMode, 'none');
  assert.equal(draftSharesExternalAgents(fromCard), false);
  assert.equal(isShareDraftValid(fromCard), true);

  const fromHeader = createShareDraft(null, true);
  assert.equal(fromHeader.modelsMode, 'all');
  assert.equal(fromHeader.externalMode, 'none');
  assert.equal(isShareDraftValid(fromHeader), true);

  const noConns = createShareDraft(null, false);
  assert.equal(noConns.modelsMode, 'none');
  assert.equal(isShareDraftValid(noConns), false);
});

test('toggleConnectionSelection and toggleModelSelection handle whole-connection expansion and deduplication', () => {
  let draft = createShareDraft('conn-a', true);
  draft = toggleModelSelection(draft, 'conn-a', 'gpt-5', ['gpt-5', 'gpt-5-mini', 'o3']);
  assert.deepEqual(draft.selectedConnectionIds, []);
  assert.deepEqual(draft.selectedModels, [
    { connectionId: 'conn-a', modelId: 'gpt-5-mini' },
    { connectionId: 'conn-a', modelId: 'o3' },
  ]);

  draft = toggleModelSelection(draft, 'conn-a', 'o3', ['gpt-5', 'gpt-5-mini', 'o3']);
  assert.deepEqual(draft.selectedModels, [{ connectionId: 'conn-a', modelId: 'gpt-5-mini' }]);

  draft = toggleConnectionSelection(draft, 'conn-a');
  assert.deepEqual(draft.selectedConnectionIds, ['conn-a']);
  assert.deepEqual(draft.selectedModels, []);

  draft = toggleConnectionSelection(draft, 'conn-b');
  const scope = buildShareScope(draft);
  assert.deepEqual(scope, {
    models: {
      mode: 'selected',
      connectionIds: ['conn-a', 'conn-b'],
      models: [],
    },
    externalAgents: { mode: 'none' },
  });
});

test('buildShareScope collapses empty selected scopes to none and strips models covered by whole connections', () => {
  const scope = buildShareScope({
    mode: 'create',
    shareId: null,
    modelsMode: 'selected',
    selectedConnectionIds: ['conn-b', 'conn-a', 'conn-a'],
    selectedModels: [
      { connectionId: 'conn-a', modelId: 'redundant' },
      { connectionId: 'conn-c', modelId: 'm2' },
      { connectionId: 'conn-c', modelId: 'm1' },
      { connectionId: 'conn-c', modelId: 'm1' },
    ],
    externalMode: 'selected',
    selectedRuntimes: [],
    note: '',
    expiryPreset: 'never',
    existingGrantExpiresAtMs: null,
  });
  assert.deepEqual(scope, {
    models: {
      mode: 'selected',
      connectionIds: ['conn-a', 'conn-b'],
      models: [
        { connectionId: 'conn-c', modelId: 'm1' },
        { connectionId: 'conn-c', modelId: 'm2' },
      ],
    },
    externalAgents: { mode: 'none' },
  });

  const emptySelected = {
    ...createShareDraft(null, false),
    modelsMode: 'selected',
    externalMode: 'selected',
  };
  assert.equal(isShareDraftValid(emptySelected), false);
});

test('draftSharesExternalAgents reflects external agent warning trigger accurately', () => {
  let draft = createShareDraft(null, true);
  assert.equal(draftSharesExternalAgents(draft), false);

  draft = { ...draft, externalMode: 'selected', selectedRuntimes: [] };
  assert.equal(draftSharesExternalAgents(draft), false);

  draft = toggleRuntimeSelection(draft, 'codex');
  assert.equal(draftSharesExternalAgents(draft), true);

  draft = toggleRuntimeSelection(draft, 'codex');
  assert.equal(draftSharesExternalAgents(draft), false);

  draft = { ...draft, externalMode: 'all' };
  assert.equal(draftSharesExternalAgents(draft), true);
});

test('editShareDraft preserves existing scope, note, and custom expiry preset', () => {
  const share = {
    shareId: 'sh-1',
    status: 'active',
    scope: {
      models: {
        mode: 'selected',
        connectionIds: ['conn-1'],
        models: [{ connectionId: 'conn-2', modelId: 'claude-4' }],
      },
      externalAgents: { mode: 'selected', runtimes: ['codex'] },
    },
    scopeSummary: {
      modelsMode: 'selected',
      connectionCount: 1,
      modelCount: 1,
      externalMode: 'selected',
      externalCount: 1,
    },
    note: 'Workstation',
    inviteExpiresAtMs: 1000,
    grantExpiresAtMs: 999_999,
    tokenLimit: 500_000_000,
    createdAtMs: 100,
    updatedAtMs: 200,
    consumerName: 'Alice Mac',
    connected: true,
  };
  const draft = editShareDraft(share);
  assert.equal(draft.mode, 'edit');
  assert.equal(draft.shareId, 'sh-1');
  assert.equal(draft.note, 'Workstation');
  assert.equal(draft.expiryPreset, 'keep');
  assert.equal(draft.existingGrantExpiresAtMs, 999_999);
  assert.equal(draft.tokenPreset, 'keep');
  assert.equal(resolveTokenLimit(draft), undefined);
  assert.equal(resolveTokenLimit({ ...draft, tokenPreset: 'unlimited' }), null);
  assert.equal(resolveTokenLimit({ ...draft, tokenPreset: '100M' }), 100_000_000);
  assert.deepEqual(buildShareScope(draft), share.scope);

  const neverShare = { ...share, grantExpiresAtMs: null };
  assert.equal(editShareDraft(neverShare).expiryPreset, 'never');
});

test('resolveGrantExpiresAtMs computes presets and preserves keep as undefined', () => {
  const now = 1_700_000_000_000;
  assert.equal(resolveGrantExpiresAtMs('never', now), null);
  assert.equal(resolveGrantExpiresAtMs('keep', now), undefined);
  assert.equal(resolveGrantExpiresAtMs('24h', now), now + 86_400_000);
  assert.equal(resolveGrantExpiresAtMs('7d', now), now + 7 * 86_400_000);
  assert.equal(resolveGrantExpiresAtMs('30d', now), now + 30 * 86_400_000);
});

test('normalizeModelShareUri and isPlausibleModelShareUri handle whitespace, quotes, and invalid inputs', () => {
  assert.equal(normalizeModelShareUri('  `maka://model/abc123`  '), 'maka://model/abc123');
  assert.equal(normalizeModelShareUri('"maka://model/xyz"'), 'maka://model/xyz');
  assert.equal(isPlausibleModelShareUri('maka://model/v1.payload'), true);
  assert.equal(isPlausibleModelShareUri('  "maka://model/v1.payload"  '), true);
  assert.equal(isPlausibleModelShareUri('maka://model/'), false);
  assert.equal(isPlausibleModelShareUri('maka://model/has space'), false);
  assert.equal(isPlausibleModelShareUri('https://example.com/model'), false);
  assert.equal(isPlausibleModelShareUri(''), false);
});

test('extractUriDelivery validates progress event shape strictly', () => {
  assert.deepEqual(
    extractUriDelivery({
      shareId: 'sh-1',
      uri: 'maka://model/token',
      inviteExpiresAtMs: 12345,
      directOnly: true,
    }),
    {
      shareId: 'sh-1',
      uri: 'maka://model/token',
      inviteExpiresAtMs: 12345,
      directOnly: true,
    },
  );
  assert.equal(extractUriDelivery(null), null);
  assert.equal(extractUriDelivery({ shareId: 'sh-1' }), null);
  assert.equal(extractUriDelivery(['not-an-object']), null);
});

test('sourceStatusMeta maps connection and terminal states accurately', () => {
  assert.deepEqual(
    sourceStatusMeta({ state: 'active', connectionStatus: 'online', needsReconnectTicket: false }),
    { key: 'online', tone: 'success' },
  );
  assert.deepEqual(
    sourceStatusMeta({
      state: 'active',
      connectionStatus: 'connecting',
      needsReconnectTicket: false,
    }),
    { key: 'connecting', tone: 'warning' },
  );
  assert.deepEqual(
    sourceStatusMeta({ state: 'active', connectionStatus: 'offline', needsReconnectTicket: false }),
    { key: 'offline', tone: 'muted' },
  );
  assert.deepEqual(
    sourceStatusMeta({
      state: 'active',
      connectionStatus: 'routeExpired',
      needsReconnectTicket: false,
    }),
    { key: 'needs_new_link', tone: 'warning' },
  );
  assert.deepEqual(
    sourceStatusMeta({ state: 'active', connectionStatus: 'offline', needsReconnectTicket: true }),
    { key: 'needs_new_link', tone: 'warning' },
  );
  assert.deepEqual(
    sourceStatusMeta({
      state: 'revoked',
      connectionStatus: 'online',
      needsReconnectTicket: true,
    }),
    { key: 'revoked', tone: 'danger' },
  );
  assert.deepEqual(
    sourceStatusMeta({
      state: 'expired',
      connectionStatus: 'offline',
      needsReconnectTicket: false,
    }),
    { key: 'expired', tone: 'danger' },
  );
});

test('partitionProviderShares filters revoked rows and sorts pending and connected grants', () => {
  const base = {
    scope: { models: { mode: 'all' }, externalAgents: { mode: 'none' } },
    scopeSummary: {
      modelsMode: 'all',
      connectionCount: 0,
      modelCount: 0,
      externalMode: 'none',
      externalCount: 0,
    },
    note: '',
    inviteExpiresAtMs: 1000,
    createdAtMs: 100,
    consumerName: '',
  };
  const { pending, connected } = partitionProviderShares([
    { ...base, shareId: 'rev', status: 'revoked', updatedAtMs: 900, connected: false },
    { ...base, shareId: 'p-old', status: 'pending', updatedAtMs: 100, connected: false },
    { ...base, shareId: 'p-new', status: 'pending', updatedAtMs: 300, connected: false },
    { ...base, shareId: 'exp', status: 'expired', updatedAtMs: 500, connected: false },
    { ...base, shareId: 'off', status: 'active', updatedAtMs: 400, connected: false },
    { ...base, shareId: 'on', status: 'active', updatedAtMs: 200, connected: true },
  ]);
  assert.deepEqual(
    pending.map((s) => s.shareId),
    ['p-new', 'p-old'],
  );
  assert.deepEqual(
    connected.map((s) => s.shareId),
    ['on', 'off', 'exp'],
  );
});

test('classifyExpiry categorizes never, expired, minutes, hours, and days', () => {
  const now = 1_700_000_000_000;
  assert.deepEqual(classifyExpiry(null, now), { kind: 'never' });
  assert.deepEqual(classifyExpiry(undefined, now), { kind: 'never' });
  assert.deepEqual(classifyExpiry(now - 1, now), { kind: 'expired' });
  assert.deepEqual(classifyExpiry(now + 10 * 60_000, now), { kind: 'minutes', count: 10 });
  assert.deepEqual(classifyExpiry(now + 3 * 3_600_000, now), { kind: 'hours', count: 3 });
  assert.deepEqual(classifyExpiry(now + 5 * 86_400_000, now), { kind: 'days', count: 5 });
});

test('token limits accept exact positive counts and decimal SI suffixes', () => {
  for (const [raw, count] of [
    ['840', 840],
    ['50M', 50_000_000],
    ['1.5B', 1_500_000_000],
    [' 250k ', 250_000],
    ['1.001K', 1001],
    ['0.000001m', 1],
    ['1b', 1_000_000_000],
  ])
    assert.equal(parseTokenLimit(raw), count);
  for (const raw of ['', '0', '-1', '1e6', '10mB', '2.5', '0.0001K', '9007199254740992', '20 K']) {
    assert.equal(parseTokenLimit(raw), null);
  }
  const draft = { ...createShareDraft(), tokenPreset: 'custom', customTokens: '0' };
  assert.equal(isShareDraftValid(draft), false);
  draft.customTokens = '1.5B';
  assert.equal(isShareDraftValid(draft), true);
  assert.equal(resolveTokenLimit(draft), 1_500_000_000);
});

test('token counts round to tenths and promote rounded units', () => {
  assert.deepEqual(
    [0, 840, 12_400, 999_999, 12_400_000, 500_000_000, 1_200_000_000].map(formatTokenCount),
    ['0', '840', '12.4K', '1M', '12.4M', '500M', '1.2B'],
  );
});

test('an exhausted source can stay online and expiry takes precedence', () => {
  const source = { state: 'exhausted', connectionStatus: 'online', needsReconnectTicket: false };
  assert.deepEqual(sourceStatusMeta(source), { key: 'exhausted', tone: 'warning' });
  assert.equal(sourceStatusMeta({ ...source, connectionStatus: 'expired' }).key, 'expired');
  assert.equal(sourceStatusMeta({ ...source, connectionStatus: 'revoked' }).key, 'revoked');
});
