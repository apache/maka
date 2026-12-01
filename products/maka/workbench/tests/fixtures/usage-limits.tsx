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
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SettingsRow, SettingsSwitch } from '../../app/SettingsPage';
import { UsageLimitsList } from '../../app/UsageLimits';
import {
  DAY_SECONDS,
  HOUR_SECONDS,
  WEEK_SECONDS,
  type UsageLimit,
} from '../../app/usageLimitsPresentation';

const activeTimers = signal(0);
const nativeSetInterval = globalThis.setInterval;
const nativeClearInterval = globalThis.clearInterval;
const liveIds = new Set<ReturnType<typeof setInterval>>();

globalThis.setInterval = ((...args: Parameters<typeof setInterval>) => {
  const id = nativeSetInterval(...args);
  liveIds.add(id);
  activeTimers.set(liveIds.size);
  return id;
}) as typeof setInterval;

globalThis.clearInterval = ((id?: ReturnType<typeof setInterval>) => {
  if (id !== undefined && liveIds.delete(id)) activeTimers.set(liveIds.size);
  return nativeClearInterval(id);
}) as typeof clearInterval;

const FIVE_HOURS = { kind: 'duration', seconds: 5 * HOUR_SECONDS } as const;
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS } as const;
const THIRTY_DAYS = { kind: 'duration', seconds: 30 * DAY_SECONDS } as const;

type Scenario = 'mixed' | 'short' | 'long' | 'balance' | 'stale' | 'localized';

function scenarioLimits(scenario: Scenario, nowSeconds: number): UsageLimit[] {
  if (scenario === 'short') {
    return [
      {
        kind: 'window',
        label: 'Session',
        period: FIVE_HOURS,
        usedPercent: 40,
        resetsAt: nowSeconds + 120,
      },
    ];
  }
  if (scenario === 'long') {
    return [
      {
        kind: 'window',
        label: 'Monthly plan',
        period: THIRTY_DAYS,
        usedPercent: 30,
        resetsAt: nowSeconds + 10 * DAY_SECONDS,
      },
    ];
  }
  if (scenario === 'balance') {
    return [{ kind: 'balance', label: 'Purchased credits', amount: -12.5, unit: '$' }];
  }
  if (scenario === 'stale') {
    return [
      {
        kind: 'window',
        label: 'Cached',
        period: FIVE_HOURS,
        usedPercent: 40,
        resetsAt: nowSeconds - 120,
      },
    ];
  }
  if (scenario === 'localized') {
    return [
      {
        kind: 'window',
        label: 'Gemini Models',
        period: WEEKLY,
        usedPercent: 0,
        resetsAt: nowSeconds + 23 * HOUR_SECONDS + 59 * 60,
      },
    ];
  }
  return [
    {
      kind: 'window',
      label: 'Gemini Models',
      period: FIVE_HOURS,
      usedPercent: 12,
      resetsAt: nowSeconds + 2 * HOUR_SECONDS,
    },
    {
      kind: 'window',
      label: 'Gemini Models',
      period: WEEKLY,
      usedPercent: 80,
      resetsAt: nowSeconds + 3 * DAY_SECONDS,
    },
    { kind: 'window', label: 'Session', usedPercent: 25 },
    { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
    { kind: 'balance', label: 'Purchased credits', amount: -12.5, unit: '$' },
  ];
}

mount(() => {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const scenario = signal<Scenario>('mixed');
  const compact = signal(false);
  const showBelow = signal(true);
  const agentEnabled = signal(true);
  const presses = signal(0);
  const anchor = signal(Math.floor(Date.now() / 1000));
  const limits = () => scenarioLimits(scenario(), anchor());

  const selectScenario = (next: Scenario, isCompact = false, locale = 'en') => {
    currentLocale.set(locale);
    compact.set(isCompact);
    anchor.set(Math.floor(Date.now() / 1000));
    scenario.set(next);
  };

  return (
    <View style={{ padding: 16, gap: 12 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
        <Button onPress={() => selectScenario('mixed', true)}>
          <Text>Compact</Text>
        </Button>
        <Button onPress={() => selectScenario('localized', true, 'fr')}>
          <Text>French compact</Text>
        </Button>
        <Button onPress={() => selectScenario('short')}>
          <Text>Short</Text>
        </Button>
        <Button onPress={() => selectScenario('long')}>
          <Text>Long</Text>
        </Button>
        <Button onPress={() => selectScenario('balance')}>
          <Text>Balance</Text>
        </Button>
        <Button onPress={() => selectScenario('stale')}>
          <Text>Stale</Text>
        </Button>
        <Button onPress={() => showBelow.set(!showBelow())}>
          <Text>Toggle below</Text>
        </Button>
      </View>
      <Text>{() => `Timers: ${activeTimers()} · Presses: ${presses()}`}</Text>
      <If
        when={scenario() === 'localized'}
        else={
          <View style={{ width: compact() ? 304 : 640 }}>
            <SettingsRow
              label="Provider"
              description="3 models"
              leading={<View accessibilityLabel="Brand mark" style={{ width: 20, height: 20 }} />}
              opens
              onPress={() => presses.set(presses() + 1)}
              below={
                showBelow()
                  ? () => (
                      <UsageLimitsList limits={limits} layout={compact() ? 'compact' : 'table'} />
                    )
                  : undefined
              }
            />
            <View testID="agent-switch-row">
              <SettingsSwitch
                label="Agent"
                leading={<View style={{ width: 20, height: 20 }} />}
                checked={agentEnabled()}
                onPress={() => agentEnabled.set(!agentEnabled())}
                below={() => (
                  <If when={agentEnabled()}>
                    <UsageLimitsList
                      limits={() => [
                        { kind: 'balance', label: 'Agent credits', amount: 5, unit: '$' },
                      ]}
                    />
                  </If>
                )}
              />
            </View>
          </View>
        }
      >
        <View style={{ alignItems: 'flex-start' }}>
          <View testID="compact-popover" style={{ minWidth: 304, padding: 12 }}>
            <UsageLimitsList limits={limits} layout="compact" />
          </View>
        </View>
      </If>
    </View>
  );
});
