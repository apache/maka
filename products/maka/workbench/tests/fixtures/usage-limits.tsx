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

import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import { ComposerUsageLimits } from '../../app/ComposerUsageLimits';
import { HostProvider, type Host } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SettingsRow, SettingsSection, SettingsSwitch } from '../../app/SettingsPage';
import { UsageLimits, UsageLimitsList } from '../../app/UsageLimits';
import {
  DAY_SECONDS,
  HOUR_SECONDS,
  WEEK_SECONDS,
  type UsageLimit,
} from '../../app/usageLimitsPresentation';

const FIVE_H = { kind: 'duration', seconds: 5 * HOUR_SECONDS } as const;
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS } as const;

mount(() => {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const popover = signal(false);
  const agentEnabled = signal(true);
  const presses = signal(0);
  const now = Math.floor(Date.now() / 1000);

  const mixed: UsageLimit[] = [
    {
      kind: 'window',
      label: 'Gemini Models',
      period: FIVE_H,
      usedPercent: 12,
      resetsAt: now + 2 * HOUR_SECONDS,
      quantity: { used: 4_000, limit: 10_000, unit: 'tokens' },
    },
    {
      kind: 'window',
      label: 'Gemini Models',
      period: WEEKLY,
      usedPercent: 80,
      resetsAt: now + 3 * DAY_SECONDS,
    },
    {
      kind: 'window',
      label: 'Enterprise Team Production Workspace Extended Quota · Plan total',
      usedPercent: 25,
      resetsAt: now + 23 * HOUR_SECONDS + 59 * 60,
    },
    { kind: 'disabled', label: 'Burst', period: FIVE_H },
    { kind: 'balance', label: 'Purchased credits', amount: -12.5, unit: '$' },
  ];
  const many: UsageLimit[] = Array.from({ length: 12 }, (_, i) => ({
    kind: 'window',
    label: `Model Group ${Math.floor(i / 2) + 1}`,
    period: i % 2 === 0 ? FIVE_H : WEEKLY,
    usedPercent: 15 + i * 5,
    resetsAt: now + (i % 2 === 0 ? 2 * HOUR_SECONDS : 3 * DAY_SECONDS),
  }));

  let resolvePending: ((result: unknown) => void) | null = null;
  const host = {
    async query(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'externalUsageLimits') {
        return { kind: 'ready', limits: many };
      }
      if (endpoint === 'settings' && method === 'connectionUsageLimits') {
        return await new Promise((resolve) => {
          resolvePending = resolve;
        });
      }
      return { kind: 'unsupported' };
    },
  } as unknown as Host;

  return (
    <HostProvider value={host}>
      <View style={{ padding: 16, gap: 12 }}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button onPress={() => popover.set(!popover())}>
            <Text>Popover</Text>
          </Button>
          <Button
            onPress={() => {
              resolvePending?.({
                kind: 'ready',
                limits: [
                  {
                    kind: 'window',
                    label: 'Deferred',
                    usedPercent: 40,
                    resetsAt: now + 4 * HOUR_SECONDS + 10,
                  },
                ],
              });
              resolvePending = null;
            }}
          >
            <Text>Resolve usage</Text>
          </Button>
          <Text>{() => `Presses: ${presses()}`}</Text>
        </View>
        <If
          when={popover()}
          else={
            <View testID="usage-section" style={{ width: '100%' }}>
              <SettingsSection>
                <SettingsRow
                  label="Provider"
                  description="3 models"
                  leading={
                    <View accessibilityLabel="Brand mark" style={{ width: 20, height: 20 }} />
                  }
                  opens
                  onPress={() => presses.set(presses() + 1)}
                  below={<UsageLimitsList limits={() => mixed} />}
                />
                <View testID="agent-switch-row">
                  <SettingsSwitch
                    label="Agent"
                    leading={<View style={{ width: 20, height: 20 }} />}
                    checked={agentEnabled()}
                    onPress={() => agentEnabled.set(!agentEnabled())}
                    below={
                      <If when={agentEnabled()}>
                        <UsageLimitsList
                          limits={() => [
                            { kind: 'balance', label: 'Agent credits', amount: 5, unit: '$' },
                          ]}
                        />
                      </If>
                    }
                  />
                </View>
                <SettingsRow
                  label="Credits"
                  leading={<View style={{ width: 20, height: 20 }} />}
                  below={
                    <UsageLimitsList
                      limits={() => [
                        { kind: 'balance', label: 'Pool', amount: 1234567.89, unit: 'credits' },
                        {
                          kind: 'balance',
                          label: 'Organizational Prepaid Workspace Balance Allocation Summary',
                          amount: 9,
                          unit: '$',
                        },
                      ]}
                    />
                  }
                />
                <SettingsRow
                  label="Pending"
                  leading={<View style={{ width: 20, height: 20 }} />}
                  below={
                    <UsageLimits
                      target={() => ({
                        kind: 'connection',
                        connectionId: 'pending-conn',
                        basis: { connectionId: 'pending-conn', revision: 1 },
                      })}
                    />
                  }
                />
                <SettingsRow label="Plain row" />
                <SettingsSwitch
                  label="Plain switch"
                  checked={true}
                  onPress={() => {}}
                  below={
                    <UsageLimitsList
                      limits={() => [
                        { kind: 'balance', label: 'Plain credits', amount: 1, unit: '$' },
                      ]}
                    />
                  }
                />
              </SettingsSection>
            </View>
          }
        >
          <View style={{ paddingTop: 220, alignItems: 'flex-end' }}>
            <ComposerUsageLimits
              backend={() => ({
                kind: 'executor',
                selection: { executor: 'external', settings: { runtime: 'antigravity' } },
              })}
              model={() => null}
            />
          </View>
        </If>
      </View>
    </HostProvider>
  );
});
