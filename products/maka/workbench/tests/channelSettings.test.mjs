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
  aggregateChannelStatuses,
  buildChannelSearchItems,
  channelAccountStatusTone,
  channelSettingsPages,
  createChannelStatusRefresher,
  decodeChannelSearchTarget,
  encodeChannelSearchTarget,
  isChannelSettingsContribution,
  nextChannelKey,
  resolveChannelTabStatus,
  resolveSelectedChannel,
} from '../app/channelSettingsCore.ts';
import { filterSettings } from '../app/settingsSearch.ts';

function makeSettingsContribution({
  key,
  id = 'settings',
  packageId,
  title,
  translations = {},
  section,
  displayName,
  localizations = {},
}) {
  return {
    key,
    id,
    instance: {
      instance: [key],
      path: [key],
      package: { id: packageId, revision: 'sha256-test' },
      presentation: {
        displayName: displayName ?? title,
        description: '',
        localizations,
      },
      configuration: {},
      module: 'ui/index.js',
      definitionBasis: 'def',
      bindingBasis: 'bind',
      imports: {},
      contributions: {},
    },
    declaration: {
      kind: 'settings',
      title: { fallback: title, translations },
      ...(section !== undefined ? { section } : {}),
    },
  };
}

test('channelSettingsPages filters strictly to kind=settings with section=channels', () => {
  const general = makeSettingsContribution({
    key: 'settings:general',
    id: 'general',
    packageId: 'maka.agent.settings',
    title: 'General',
  });
  const nullSection = makeSettingsContribution({
    key: 'settings:network',
    id: 'network',
    packageId: 'maka.agent.settings',
    title: 'Network',
    section: null,
  });
  const alpha = makeSettingsContribution({
    key: 'channel-alpha:settings',
    packageId: 'example.channel.alpha',
    title: 'Alpha Chat',
    section: 'channels',
  });
  const beta = makeSettingsContribution({
    key: 'channel-beta:settings',
    packageId: 'example.channel.beta',
    title: 'Beta Chat',
    section: 'channels',
  });
  const nonSettings = {
    ...alpha,
    key: 'channel-alpha:view',
    declaration: { kind: 'view', contract: 'example.view' },
  };

  assert.equal(isChannelSettingsContribution(general), false);
  assert.equal(isChannelSettingsContribution(nullSection), false);
  assert.equal(isChannelSettingsContribution(nonSettings), false);
  assert.equal(isChannelSettingsContribution(alpha), true);

  const discovered = channelSettingsPages([general, alpha, nullSection, nonSettings, beta]);
  assert.deepEqual(
    discovered.map((item) => item.key),
    ['channel-alpha:settings', 'channel-beta:settings'],
  );
});

test('resolveSelectedChannel auto-selects first channel and recovers when active channel disappears', () => {
  const alpha = makeSettingsContribution({
    key: 'channel-alpha:settings',
    packageId: 'example.channel.alpha',
    title: 'Alpha Chat',
    section: 'channels',
  });
  const beta = makeSettingsContribution({
    key: 'channel-beta:settings',
    packageId: 'example.channel.beta',
    title: 'Beta Chat',
    section: 'channels',
  });

  assert.equal(resolveSelectedChannel([], null), null);
  assert.equal(resolveSelectedChannel([], alpha.key), null);
  assert.equal(resolveSelectedChannel([alpha], null)?.key, alpha.key);
  assert.equal(resolveSelectedChannel([alpha, beta], null)?.key, alpha.key);
  assert.equal(resolveSelectedChannel([alpha, beta], beta.key)?.key, beta.key);
  // Active channel removed -> automatically falls back to first remaining channel.
  assert.equal(resolveSelectedChannel([alpha], beta.key)?.key, alpha.key);
});

test('nextChannelKey wraps across channels for arrow and Home/End keys', () => {
  const channels = ['a', 'b', 'c'].map((name) =>
    makeSettingsContribution({
      key: `channel-${name}:settings`,
      packageId: `example.channel.${name}`,
      title: name.toUpperCase(),
      section: 'channels',
    }),
  );

  assert.equal(nextChannelKey([], null, 'ArrowRight'), null);
  assert.equal(nextChannelKey([channels[0]], channels[0].key, 'ArrowRight'), null);

  assert.equal(nextChannelKey(channels, channels[0].key, 'ArrowRight'), channels[1].key);
  assert.equal(nextChannelKey(channels, channels[2].key, 'ArrowRight'), channels[0].key);
  assert.equal(nextChannelKey(channels, channels[0].key, 'ArrowDown'), channels[1].key);
  assert.equal(nextChannelKey(channels, channels[0].key, 'ArrowLeft'), channels[2].key);
  assert.equal(nextChannelKey(channels, channels[1].key, 'ArrowUp'), channels[0].key);
  assert.equal(nextChannelKey(channels, channels[1].key, 'Home'), channels[0].key);
  assert.equal(nextChannelKey(channels, channels[0].key, 'Home'), null);
  assert.equal(nextChannelKey(channels, channels[0].key, 'End'), channels[2].key);
  assert.equal(nextChannelKey(channels, channels[2].key, 'End'), null);
  assert.equal(nextChannelKey(channels, channels[0].key, 'Enter'), null);
});

test('channel search targets round-trip safely and reject malformed inputs', () => {
  const rootEncoded = encodeChannelSearchTarget('channel-alpha:settings', null);
  assert.deepEqual(decodeChannelSearchTarget(rootEncoded), {
    channelKey: 'channel-alpha:settings',
    anchorId: null,
  });

  const anchorEncoded = encodeChannelSearchTarget('channel-alpha:settings', 'qr-login');
  assert.deepEqual(decodeChannelSearchTarget(anchorEncoded), {
    channelKey: 'channel-alpha:settings',
    anchorId: 'qr-login',
  });

  assert.equal(decodeChannelSearchTarget('not-json'), null);
  assert.equal(decodeChannelSearchTarget('[]'), null);
  assert.equal(decodeChannelSearchTarget('["", null]'), null);
  assert.equal(decodeChannelSearchTarget('["k", 123]'), null);
});

test('buildChannelSearchItems preserves sub-channel and anchor searchability through filterSettings', () => {
  const alpha = makeSettingsContribution({
    key: 'channel-alpha:settings',
    packageId: 'example.channel.alpha',
    title: 'Alpha Messenger',
    translations: { 'zh-CN': '阿尔法消息' },
    section: 'channels',
  });
  const beta = makeSettingsContribution({
    key: 'channel-beta:settings',
    packageId: 'example.channel.beta',
    title: 'Beta Relay',
    translations: { 'zh-CN': '贝塔通道' },
    section: 'channels',
  });

  const childMap = new Map([
    [
      alpha.key,
      [
        { id: 'alpha-qr', title: 'QR sign-in', keywords: ['qr', '扫码'] },
        { id: 'alpha-pairings', title: 'Sender pairings', keywords: ['approve', '审批'] },
      ],
    ],
    [beta.key, [{ id: 'beta-webhook', title: 'Webhook token', keywords: ['webhook'] }]],
  ]);

  const items = buildChannelSearchItems(
    [alpha, beta],
    (item) => item.declaration.title.fallback,
    (item) => childMap.get(item.key) ?? [],
  );

  const destinations = items.map((item) => ({
    ...item,
    page: 'settings:channels',
    group: item.group ?? 'Channels',
  }));

  const byChineseName = filterSettings(destinations, '阿尔法消息');
  assert.ok(byChineseName.length >= 1);
  assert.deepEqual(decodeChannelSearchTarget(byChineseName[0].id), {
    channelKey: alpha.key,
    anchorId: null,
  });

  const byAnchor = filterSettings(destinations, 'Webhook token');
  assert.equal(byAnchor.length, 1);
  assert.deepEqual(decodeChannelSearchTarget(byAnchor[0].id), {
    channelKey: beta.key,
    anchorId: 'beta-webhook',
  });
});

test('channelAccountStatusTone maps account states and ignores disabled or unknown states', () => {
  assert.equal(channelAccountStatusTone({ enabled: false, status: 'error' }), undefined);
  assert.equal(
    channelAccountStatusTone({
      enabled: false,
      status: 'connected',
      pairings: [{ decision: 'pending' }],
    }),
    undefined,
  );
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'error' }), 'danger');
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'session_expired' }), 'danger');
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'failed' }), 'danger');
  assert.equal(
    channelAccountStatusTone({
      enabled: true,
      status: 'error',
      pairings: [{ decision: 'pending' }],
    }),
    'danger',
  );
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'connecting' }), 'warning');
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'reconnecting' }), 'warning');
  assert.equal(
    channelAccountStatusTone({
      enabled: true,
      status: 'connected',
      statusDetail: 'context_expired',
    }),
    'warning',
  );
  assert.equal(
    channelAccountStatusTone({
      enabled: true,
      status: 'connected',
      pairings: [{ decision: 'approved' }, { decision: 'pending' }],
    }),
    'warning',
  );
  assert.equal(
    channelAccountStatusTone({
      enabled: true,
      status: 'connected',
      pairings: [{ decision: 'approved' }, { decision: 'denied' }],
    }),
    'success',
  );
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'awaiting_login' }), undefined);
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'awaiting_token' }), undefined);
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'stopped' }), undefined);
  assert.equal(channelAccountStatusTone({ enabled: true, status: '' }), undefined);
  assert.equal(channelAccountStatusTone({ enabled: true, status: 'unknown_future' }), undefined);
  assert.equal(channelAccountStatusTone({ enabled: true, status: null }), undefined);
});

test('aggregateChannelStatuses applies danger > warning > success priority per provider package', () => {
  assert.deepEqual(aggregateChannelStatuses(null), {});
  assert.deepEqual(aggregateChannelStatuses(undefined), {});
  assert.deepEqual(aggregateChannelStatuses([]), {});

  const aggregated = aggregateChannelStatuses([
    { providerPackage: 'maka.channel.alpha', enabled: true, status: 'connected' },
    { providerPackage: 'maka.channel.alpha', enabled: true, status: 'connecting' },
    { providerPackage: 'maka.channel.alpha', enabled: true, status: 'error' },
    { providerPackage: 'maka.channel.beta', enabled: true, status: 'connected' },
    {
      providerPackage: 'maka.channel.beta',
      enabled: true,
      status: 'connected',
      pairings: [{ decision: 'pending' }],
    },
    { providerPackage: 'maka.channel.beta', enabled: false, status: 'session_expired' },
    { providerPackage: 'maka.channel.gamma', enabled: true, status: 'connected' },
    { providerPackage: 'maka.channel.gamma', enabled: true, status: 'stopped' },
    { providerPackage: 'maka.channel.delta', enabled: false, status: 'error' },
    { providerPackage: 'maka.channel.delta', enabled: true, status: 'awaiting_token' },
    { providerPackage: '   ', enabled: true, status: 'connected' },
  ]);

  assert.deepEqual(aggregated, {
    'maka.channel.alpha': 'danger',
    'maka.channel.beta': 'warning',
    'maka.channel.gamma': 'success',
  });
});

test('resolveChannelTabStatus resolves by contribution key first and falls back to provider package', () => {
  const alpha = makeSettingsContribution({
    key: 'channel-alpha:settings',
    packageId: 'maka.channel.alpha',
    title: 'Alpha',
    section: 'channels',
  });
  const beta = makeSettingsContribution({
    key: 'channel-beta:settings',
    packageId: 'maka.channel.beta',
    title: 'Beta',
    section: 'channels',
  });

  assert.equal(resolveChannelTabStatus(alpha, undefined), undefined);
  assert.equal(resolveChannelTabStatus(alpha, null), undefined);
  assert.equal(resolveChannelTabStatus(alpha, { 'maka.channel.alpha': 'success' }), 'success');
  assert.equal(
    resolveChannelTabStatus(alpha, {
      'maka.channel.alpha': 'success',
      'channel-alpha:settings': 'danger',
    }),
    'danger',
  );
  assert.equal(resolveChannelTabStatus(beta, { 'maka.channel.alpha': 'success' }), undefined);
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('createChannelStatusRefresher runs queued refresh after unmount and quick remount while in flight', async () => {
  const requests = [];
  const published = [];
  const refresher = createChannelStatusRefresher({
    query() {
      const req = deferred();
      requests.push(req);
      return req.promise;
    },
    onStatuses(next) {
      published.push(next);
    },
  });

  refresher.mount();
  refresher.refresh();
  assert.equal(requests.length, 1);

  refresher.unmount();
  refresher.mount();
  refresher.refresh();
  assert.equal(requests.length, 1);

  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

  requests[0].resolve([{ providerPackage: 'maka.channel.alpha', enabled: true, status: 'error' }]);
  await flush();

  assert.deepEqual(published, []);
  assert.equal(requests.length, 2);

  requests[1].resolve([
    { providerPackage: 'maka.channel.alpha', enabled: true, status: 'connected' },
  ]);
  await flush();

  assert.deepEqual(published, [{ 'maka.channel.alpha': 'success' }]);
});

test('createChannelStatusRefresher drops stale results on unmount and recovers after query failure', async () => {
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
  const requests = [];
  const published = [];
  const refresher = createChannelStatusRefresher({
    query() {
      const req = deferred();
      requests.push(req);
      return req.promise;
    },
    onStatuses(next) {
      published.push(next);
    },
  });

  refresher.refresh();
  assert.equal(requests.length, 0);

  refresher.mount();
  refresher.refresh();
  refresher.refresh();
  refresher.refresh();
  assert.equal(requests.length, 1);

  refresher.unmount();
  requests[0].resolve([{ providerPackage: 'maka.channel.alpha', enabled: true, status: 'error' }]);
  await flush();
  assert.equal(requests.length, 1);
  assert.deepEqual(published, []);

  refresher.mount();
  refresher.refresh();
  refresher.refresh();
  assert.equal(requests.length, 2);

  requests[1].reject(new Error('transient_network_error'));
  await flush();
  assert.equal(requests.length, 3);

  requests[2].resolve([
    { providerPackage: 'maka.channel.beta', enabled: true, status: 'connecting' },
  ]);
  await flush();
  assert.deepEqual(published, [{ 'maka.channel.beta': 'warning' }]);
});
