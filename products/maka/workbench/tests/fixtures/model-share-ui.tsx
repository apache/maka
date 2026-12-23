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

import { cleanup, keymap, mount, View } from 'nsh';
import { ConnectionSettings } from '../../app/ConnectionSettings';
import type { Host } from '../../app/host';
import { createModelShareSettings } from '../../app/modelShareState';
import { createModelSettings } from '../../app/settings';
import { createSettingsOperations } from '../../app/settingsOperations';

const provider = {
  identity: { plugin: 'maka.openai', name: 'openai' },
  descriptor: {
    label: { fallback: 'OpenAI' },
    configurationSchema: { type: 'object', properties: {} },
    configurationDefaults: {},
    authentication: [{ kind: 'api_key', interactive: false }],
  },
};

function okReply(value: unknown) {
  return {
    operationId: 'op-' + Math.random().toString(16).slice(2),
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value },
        },
      },
    },
  };
}

function Fixture() {
  let dropNextProgress = false;
  let watchDelivered = false;
  let watchWaiter: ((value: unknown) => void) | null = null;

  const initialSnapshot = {
    shares: [
      {
        shareId: 'sh-pending',
        status: 'pending',
        scope: { models: { mode: 'all' }, externalAgents: { mode: 'none' } },
        scopeSummary: {
          modelsMode: 'all',
          connectionCount: 0,
          modelCount: 0,
          externalMode: 'none',
          externalCount: 0,
        },
        note: 'Teammate invite',
        tokenLimit: 10_000_000,
        tokensUsed: 0,
        inviteExpiresAtMs: Date.now() + 3_600_000,
        grantExpiresAtMs: null,
        createdAtMs: 1000,
        updatedAtMs: 1000,
        consumerName: '',
        connected: false,
      },
    ],
    sources: [
      {
        sourceId: 'src-expired-route',
        shareId: 'sh-route',
        providerRootId: 'root-a',
        providerPeerId: 'peer-a',
        providerName: 'Alice Mac',
        tokenLimit: 500_000_000,
        tokensUsed: 12_400_000,
        note: '',
        state: 'active',
        connectionStatus: 'routeExpired',
        needsReconnectTicket: true,
        alsoInSameServer: false,
        scopeSummary: {
          modelsMode: 'all',
          connectionCount: 0,
          modelCount: 0,
          externalMode: 'none',
          externalCount: 0,
        },
        expiresAtMs: null,
        createdAtMs: 1000,
        updatedAtMs: 1000,
      },
      {
        sourceId: 'src-revoked',
        shareId: 'sh-revoked',
        providerRootId: 'root-b',
        providerPeerId: 'peer-b',
        providerName: 'Bob Studio',
        tokensUsed: 840,
        note: '',
        state: 'revoked',
        connectionStatus: 'revoked',
        needsReconnectTicket: true,
        alsoInSameServer: false,
        scopeSummary: {
          modelsMode: 'all',
          connectionCount: 0,
          modelCount: 0,
          externalMode: 'none',
          externalCount: 0,
        },
        expiresAtMs: null,
        createdAtMs: 1000,
        updatedAtMs: 1000,
      },
    ],
  };

  const host = {
    rootId: 'local',
    async pendingSettings() {
      return [];
    },
    async query(endpoint: string, method: string) {
      if (endpoint === 'settings' && method === 'connections') {
        return {
          revision: 1,
          connections: [
            {
              basis: { connectionId: 'conn-openai', revision: 1 },
              name: 'OpenAI Primary',
              slug: 'openai-primary',
              provider: provider.identity,
              enabled: true,
              editable: true,
              enabledModelCount: 1,
              usageLimits: false,
            },
          ],
          next: null,
          defaultModel: null,
        };
      }
      if (endpoint === 'settings' && method === 'models') {
        return {
          kind: 'ready',
          defaultModel: null,
          choices: [
            {
              selection: { connectionId: 'conn-openai', modelId: 'gpt-5' },
              label: 'GPT-5',
              connectionName: 'OpenAI Primary',
              providerId: 'openai',
            },
          ],
        };
      }
      if (endpoint === 'settings' && method === 'providers') {
        return { providers: [provider], next: null };
      }
      throw new Error('Unexpected query ' + endpoint + '.' + method);
    },
    async subscribe(endpoint: string, method: string) {
      if (endpoint === 'settings' && method === 'watchModelShares') {
        return {
          async next() {
            if (!watchDelivered) {
              watchDelivered = true;
              return initialSnapshot;
            }
            return new Promise((resolve) => {
              watchWaiter = resolve;
            });
          },
          async close() {
            if (watchWaiter) {
              const fn = watchWaiter;
              watchWaiter = null;
              fn(null);
            }
          },
        };
      }
      throw new Error('Unexpected subscribe ' + endpoint + '.' + method);
    },
    async beginSetting(endpoint: string, method: string) {
      if (endpoint === 'settings' && method === 'createModelShareInvite') {
        const omitProgress = dropNextProgress;
        let step = 0;
        const summary = {
          shareId: omitProgress ? 'sh-missing' : 'sh-created',
          status: 'pending',
          scope: { models: { mode: 'all' }, externalAgents: { mode: 'all' } },
          scopeSummary: {
            modelsMode: 'all',
            connectionCount: 0,
            modelCount: 0,
            externalMode: 'all',
            externalCount: 0,
          },
          note: '',
          inviteExpiresAtMs: Date.now() + 3_600_000,
          grantExpiresAtMs: null,
          createdAtMs: 2000,
          updatedAtMs: 2000,
          consumerName: '',
          connected: false,
        };
        return {
          operationId: 'op-begin',
          async next() {
            step += 1;
            if (!omitProgress && step === 1) {
              return {
                kind: 'progress',
                value: {
                  shareId: 'sh-created',
                  uri: 'maka://model/live-ui-ticket',
                  inviteExpiresAtMs: Date.now() + 3_600_000,
                  directOnly: true,
                },
              };
            }
            return {
              kind: 'finished',
              reply: okReply(summary).reply,
              cleanupError: null,
            };
          },
          cancel() {},
        };
      }
      throw new Error('Unexpected beginSetting ' + method);
    },
    async settingsMutation() {
      return okReply({});
    },
  } as unknown as Host;

  const operations = createSettingsOperations(host);
  operations.pendingKnown.set(true);
  const owner = createModelSettings(host, operations, () => true);
  const modelShares = createModelShareSettings(host, operations, () => true);
  owner.activate();
  modelShares.activate();

  cleanup(
    keymap.bind(
      {
        f7: () => {
          dropNextProgress = true;
          modelShares.openCreate(null, true);
        },
        f8: () => {
          modelShares.deactivate();
        },
      },
      { when: 'always' },
    ),
  );

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <ConnectionSettings owner={owner} modelShares={modelShares} />
    </View>
  );
}

mount(() => <Fixture />);
