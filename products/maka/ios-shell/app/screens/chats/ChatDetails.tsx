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

import { Canvas, computed, Text, token, View } from 'nsh';
import { hasLiquidGlass } from 'nsh/mobile';
import { Progress } from 'nsh/base';
import { remainingPercent, shortUsagePeriod } from '../../../../workbench/app/composerUsageSummary';
import {
  formatUsageBalance,
  remainingShare,
  usageSeverity,
  type UsageLimit,
} from '../../../../workbench/app/usageLimitsPresentation';
import type { ChatUsage } from './chatUsage';
import type { AgentSessionMetrics } from '../../bridge';
import { currentLocale, tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { glassSurfaceStyle, GroupRow, InsetGroup } from '../../ui';

export function contextRatio(metrics: AgentSessionMetrics) {
  const { contextTokens, contextWindow } = metrics;
  return contextTokens != null && contextWindow != null && contextWindow > 0
    ? contextTokens / contextWindow
    : null;
}

function percent(ratio: number) {
  const format = new Intl.NumberFormat(currentLocale(), { style: 'percent' });
  return ratio > 0 && ratio < 0.01 ? '<' + format.format(0.01) : format.format(ratio);
}

function contextReading(metrics: AgentSessionMetrics) {
  const { contextTokens, contextWindow, approximate } = metrics;
  const format = new Intl.NumberFormat(currentLocale());
  const approx = approximate ? '≈' : '';
  const ratio = contextRatio(metrics);
  return [
    contextTokens == null ? null : approx + format.format(contextTokens),
    contextWindow != null && contextWindow > 0 ? format.format(contextWindow) : null,
    ratio == null ? null : approx + percent(ratio),
  ] as const;
}

function ContextRing(props: { ratio: number }) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={{ width: 16, height: 16, flexShrink: 0 }}
      draw={(cx) => {
        cx.lineWidth = 2;
        cx.strokeStyle = token('separator');
        cx.beginPath();
        cx.arc(8, 8, 6.5, 0, Math.PI * 2);
        cx.stroke();
        if (props.ratio <= 0) return;
        cx.strokeStyle = token('glass-muted');
        cx.beginPath();
        const start = -Math.PI / 2;
        cx.arc(8, 8, 6.5, start, start + Math.min(1, props.ratio) * Math.PI * 2);
        cx.stroke();
      }}
    />
  );
}

function quotaColor(limit: UsageWindow) {
  switch (usageSeverity(limit.usedPercent)) {
    case 'warning':
      return token('warning-ink');
    case 'danger':
      return token('glass-destructive');
    case 'normal':
      return undefined;
  }
}

function UsageProgress(props: { label: string; value: number; limit?: UsageWindow }) {
  return (
    <Progress
      value={props.value}
      accessibilityLabel={props.label}
      style={{ width: 56 }}
      trackStyle={{ height: 4, borderRadius: 2, backgroundColor: token('separator') }}
      indicatorStyle={{
        height: 4,
        borderRadius: 2,
        backgroundColor: (props.limit && quotaColor(props.limit)) ?? token('glass-accent'),
      }}
    />
  );
}

type UsageWindow = Extract<UsageLimit, { kind: 'window' }>;

function windowText(limit: UsageWindow) {
  return [shortUsagePeriod(limit.period), percent(remainingPercent(limit.usedPercent) / 100)]
    .filter(Boolean)
    .join(' ');
}

// Leave room for a localized “12h 100 %” plus both insets.
const usageLabelWidth = 64;
const usagePadding = 8;
export function usagePillWidth(scale: number) {
  return usagePadding * 2 + Math.ceil(usageLabelWidth * Math.max(1, Math.min(1.5, scale)));
}

export function UsageButton(props: {
  width: number;
  limit: UsageWindow | null;
  metrics: AgentSessionMetrics | null;
  onPress: () => void;
}) {
  const ratio = () => props.metrics && contextRatio(props.metrics);
  const label = () => {
    const metrics = props.metrics;
    const value = props.limit
      ? [tr('Provider'), tr('Remaining'), windowText(props.limit)]
      : [
          tr('Context'),
          tr('Used'),
          metrics && contextReading(metrics)[2],
          metrics?.contextLastKnown && tr('Last request'),
        ];
    return [tr('Usage & Details'), ...value].filter(Boolean).join(', ');
  };
  return (
    <View
      role="button"
      hitSlop={{ top: 4, bottom: 4 }}
      activeStyle={hasLiquidGlass ? undefined : { backgroundColor: token('glass-pressed-bg') }}
      testID="chat-keyboard-usage"
      accessibilityLabel={label()}
      onPress={props.onPress}
      style={{
        width: props.width,
        ...glassSurfaceStyle(18, { interactive: true }),
        minHeight: 36,
        paddingHorizontal: usagePadding,
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
    >
      <If
        when={props.limit}
        else={
          <If when={ratio() != null}>
            <ContextRing ratio={ratio()!} />
          </If>
        }
      >
        {(limit) => (
          <Text
            maxFontSizeMultiplier={(props.width - 2 * usagePadding) / usageLabelWidth}
            style={{
              ...type.caption,
              color: quotaColor(limit()) ?? token('glass-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {windowText(limit())}
          </Text>
        )}
      </If>
    </View>
  );
}

function limitTitle(limit: UsageLimit) {
  const period = 'period' in limit ? shortUsagePeriod(limit.period) : '';
  return [limit.label, period].filter(Boolean).join(' · ') || tr('Provider');
}

function limitValue(limit: UsageLimit) {
  switch (limit.kind) {
    case 'window': {
      const remaining = tr('Remaining') + ' ' + percent(remainingPercent(limit.usedPercent) / 100);
      if (limit.resetsAt == null) return remaining;
      const time = new Intl.DateTimeFormat(currentLocale(), {
        month: 'short',
        day: 'numeric',
        hour: 'numeric',
        minute: '2-digit',
      }).format(limit.resetsAt * 1000);
      return remaining + ' · ' + tr('Resets {time}', { time });
    }
    case 'balance': {
      const format = new Intl.NumberFormat(currentLocale(), {
        maximumFractionDigits: 2,
      });
      return (
        tr('Remaining') +
        ' ' +
        formatUsageBalance(limit.amount, limit.unit, (value) => format.format(value))
      );
    }
    case 'disabled':
      return tr('Disabled');
    case 'unlimited':
      return tr('Unlimited');
  }
}

export function ChatDetails(props: {
  usage: ChatUsage;
  title: string;
  metrics: AgentSessionMetrics | null;
  cached: boolean;
}) {
  const share = () => props.metrics && contextRatio(props.metrics);
  const context = computed(() => {
    const metrics = props.metrics;
    if (!metrics) return tr('No usage data yet');
    const [used, window, ratio] = contextReading(metrics);
    if (used !== null && window !== null) {
      const tokens = tr('{used} / {window} tokens', { used, window });
      return ratio === null ? tokens : tokens + ' · ' + tr('Used') + ' ' + ratio;
    }
    if (used !== null) return tr('{used} tokens used', { used });
    if (window !== null) return tr('{window} token window', { window });
    return tr('No usage data yet');
  });
  const speed = () => {
    const tps = props.metrics?.outputTokensPerSecond;
    return tps == null
      ? tr('Not measured')
      : tr('{rate} tok/s', {
          rate: new Intl.NumberFormat(currentLocale(), {
            minimumFractionDigits: 1,
            maximumFractionDigits: 1,
          }).format(tps),
        });
  };
  const source = () => {
    const metrics = props.metrics;
    if (!metrics) return undefined;
    return metrics.connectionId ? metrics.modelId + ' · ' + metrics.connectionId : metrics.modelId;
  };
  return (
    <View style={{ paddingTop: 8 }}>
      <Text
        style={{
          ...type.headline,
          color: token('foreground'),
          marginHorizontal: spacing.pageX,
          marginBottom: 16,
        }}
      >
        {props.title}
      </Text>
      <If when={props.usage}>
        {(usage) => (
          <InsetGroup variant="glass" header={usage().source || tr('Provider')}>
            <Each of={usage().limits} key={(_, index) => index}>
              {(limit, index) => (
                <GroupRow
                  variant="glass"
                  title={limitTitle(limit())}
                  subtitle={limitValue(limit())}
                  trailing={
                    <If when={limit().kind === 'window'}>
                      <UsageProgress
                        label={limitTitle(limit()) + ' · ' + tr('Remaining')}
                        limit={limit() as UsageWindow}
                        value={remainingShare((limit() as UsageWindow).usedPercent)}
                      />
                    </If>
                  }
                  divider={index() < usage().limits.length - 1}
                />
              )}
            </Each>
          </InsetGroup>
        )}
      </If>
      <InsetGroup
        variant="glass"
        header={tr('Usage')}
        footer={
          [source(), props.cached ? tr('Last synced') : undefined].filter(Boolean).join(' · ') ||
          undefined
        }
      >
        <GroupRow
          variant="glass"
          title={tr('Context')}
          subtitle={context()}
          trailing={
            <If when={share() != null}>
              <UsageProgress label={tr('Context') + ' · ' + tr('Used')} value={share()! * 100} />
            </If>
          }
          divider={!!props.metrics}
        />
        <If when={props.metrics?.contextLastKnown}>
          <GroupRow
            variant="glass"
            title={tr('Last request')}
            subtitle={tr('Context from the last request. Newer content isn’t included.')}
            divider
          />
        </If>
        <If when={props.metrics}>
          <GroupRow variant="glass" title={tr('Output speed')} subtitle={speed()} />
        </If>
      </InsetGroup>
    </View>
  );
}
