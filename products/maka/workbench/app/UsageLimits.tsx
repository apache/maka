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

import { cleanup, computed, effect, lifecycle, platform, signal, Text, View } from 'nsh';
import { formatDuration } from './duration';
import { useHost } from './host';
import { currentLocale, tr } from './locale';
import { formatCompactCount, formatDecimal } from './numberFormat';
import {
  DAY_SECONDS,
  describeUsageLayout,
  formatRelativeReset,
  formatUsageBalance,
  HOUR_SECONDS,
  MINUTE_SECONDS,
  remainingShare,
  TABLE_GRID_COLUMNS,
  usageSeverity,
  WEEK_SECONDS,
  type UsageLayoutMode,
  type UsageLimit,
  type UsagePeriod,
  type UsageTone,
} from './usageLimitsPresentation';
import {
  createUsageLimitsSubscription,
  type UsageLimitsHost,
  type UsageObservation,
  type UsageTarget,
} from './usageLimitsReading';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import { SkeletonBlock, SkeletonGroup } from './Loading';
import { TokenCount } from './TokenCount';

export type { UsageLimit };
type UsageQuantity = NonNullable<Extract<UsageLimit, { kind: 'window' }>['quantity']>;

const DURATION_UNITS = [
  ['week', WEEK_SECONDS],
  ['day', DAY_SECONDS],
  ['hour', HOUR_SECONDS],
  ['minute', MINUTE_SECONDS],
  ['second', 1],
] as const;

const singleLine = { numberOfLines: 1 } as const;
const truncate = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const usageCaptionStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: useResolvedTheme().terminal ? 16 : 20,
});
const mutedCaption = () => ({
  ...usageCaptionStyle(),
  color: useResolvedTheme().surfaces.group.foregrounds.muted,
});
const secondaryCaption = () => ({
  ...usageCaptionStyle(),
  color: useResolvedTheme().surfaces.group.foregrounds.secondary,
});
const numericRight = () => ({
  ...usageCaptionStyle(),
  fontVariant: ['tabular-nums'] as ['tabular-nums'],
  textAlign: 'right' as const,
});
export const usageToneColor = (tone: UsageTone | undefined) => {
  const theme = useResolvedTheme();
  return tone === 'danger'
    ? resolveSurfaceStatusForeground(theme, 'group', 'danger')
    : tone === 'warning'
      ? resolveSurfaceStatusForeground(theme, 'group', 'warning')
      : theme.surfaces.group.foregrounds.secondary;
};

function formatUnitDuration(seconds: number) {
  const [unit, size] = DURATION_UNITS.find(([, step]) => seconds % step === 0) ?? DURATION_UNITS[4];
  if (unit === 'second' && seconds >= 60) return formatDuration(seconds * 1000);
  return new Intl.NumberFormat(currentLocale(), {
    style: 'unit',
    unit,
    unitDisplay: 'short',
  }).format(seconds / size);
}

const compactPeriod = (period: UsagePeriod | null | undefined) =>
  !period
    ? ''
    : period.kind === 'monthly'
      ? tr('Monthly')
      : period.seconds === WEEK_SECONDS
        ? tr('Weekly')
        : formatUnitDuration(period.seconds);

export function usageLabel(limit: UsageLimit) {
  if (limit.kind === 'balance') return limit.label ?? tr('Balance');
  if (limit.kind === 'unlimited') return limit.label ?? tr('Usage limit');
  const period =
    limit.period?.kind === 'monthly'
      ? tr('Monthly limit')
      : limit.period?.kind === 'duration'
        ? limit.period.seconds === WEEK_SECONDS
          ? tr('Weekly limit')
          : tr('{duration} limit', { duration: formatUnitDuration(limit.period.seconds) })
        : '';
  return [limit.label, period].filter(Boolean).join(' · ') || tr('Usage limit');
}

function formatResetText(resetsAt: number) {
  const rel = formatRelativeReset(resetsAt, Date.now());
  if (rel === 'soon') return tr('Soon');
  return (
    rel ??
    new Date(resetsAt * 1000).toLocaleDateString(currentLocale(), {
      month: 'short',
      day: 'numeric',
    })
  );
}

const formatResetTooltip = (resetsAt: number) =>
  tr('Resets {time}', {
    time: new Date(resetsAt * 1000).toLocaleString(currentLocale(), {
      month: 'short',
      day: 'numeric',
      hour: 'numeric',
      minute: '2-digit',
    }),
  });

const formatSummaryValue = (limit: Extract<UsageLimit, { kind: 'balance' | 'unlimited' }>) =>
  limit.kind === 'balance'
    ? formatUsageBalance(limit.amount, limit.unit, (v) => formatDecimal(v, 2))
    : tr('Unlimited');

const formatQuantityText = (q: UsageQuantity) => {
  const left = Math.max(0, q.limit - q.used);
  return q.unit === 'tokens'
    ? `${formatCompactCount(left)} / ${tr('{count} tokens', { count: formatCompactCount(q.limit) })}`
    : `${formatDecimal(left, 2)} / ${formatDecimal(q.limit, 2)}${q.unit ? ` ${q.unit}` : ''}`;
};

export function useUsageLimits(target: () => UsageTarget | null) {
  const host = useHost();
  const observation = signal<UsageObservation | null>(null);
  const subscription = createUsageLimitsSubscription(host as unknown as UsageLimitsHost, (next) =>
    observation.set(next),
  );
  cleanup(subscription.dispose);
  effect(() => {
    subscription.sync(target(), lifecycle() === 'active');
  });
  return observation;
}

export function UsageLimits(props: { target: () => UsageTarget }) {
  const observation = useUsageLimits(props.target);
  const usage = () => observation()?.reading ?? null;
  const limits = () => {
    const result = usage()?.result;
    return result?.kind === 'ready' ? result.limits : [];
  };
  const message = () => {
    const reading = usage();
    if (!reading) return '';
    if (reading.refreshFailed) return tr('Last usage refresh failed');
    switch (reading.result.kind) {
      case 'ready':
        return limits().length ? '' : tr('No usage limits reported');
      case 'unsupported':
        return '';
      case 'authentication_required':
        return tr('Update the connection credential to see usage limits');
      case 'usage_credential_required':
        return tr('Add or update the usage access key');
      case 'unavailable':
      case 'superseded':
        return tr('Usage limits unavailable');
    }
  };
  const terminal = platform.idiom === 'terminal';
  return (
    <If when={usage() !== null} else={<UsageLimitsSkeleton />}>
      <If when={Boolean(message()) || limits().length > 0}>
        <View style={{ gap: terminal ? 0 : 6, marginTop: terminal ? 0 : 8 }}>
          <If when={message()}>
            <Text style={mutedCaption()}>{message()}</Text>
          </If>
          <UsageLimitsList limits={limits} />
        </View>
      </If>
    </If>
  );
}

function UsageLimitsSkeleton() {
  return (
    <SkeletonGroup
      delay={0}
      label={tr('Loading usage limits…')}
      style={{
        width: '100%',
        minWidth: 0,
        display: 'grid',
        gridTemplateColumns: TABLE_GRID_COLUMNS,
        columnGap: 12,
        rowGap: 8,
        alignItems: 'center',
        justifyContent: 'start',
        marginTop: 8,
      }}
    >
      {[0, 1].map((i) => (
        <>
          <View style={{ height: 16, justifyContent: 'center' }}>
            <SkeletonBlock width={i === 0 ? 84 : 56} height={11} radius={3} />
          </View>
          <SkeletonBlock width="100%" height={4} radius={2} />
          <SkeletonBlock width={32} height={11} radius={3} style={{ justifySelf: 'end' }} />
          <SkeletonBlock width={54} height={11} radius={3} style={{ justifySelf: 'end' }} />
        </>
      ))}
    </SkeletonGroup>
  );
}

function UsageQuantityRow(props: { quantity: () => UsageQuantity | null; interactive: boolean }) {
  const q = () => props.quantity();
  return (
    <View
      style={{
        gridColumn: '1 / -1',
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        gap: 4,
        marginTop: -4,
      }}
    >
      <If
        when={props.interactive && q()?.unit === 'tokens'}
        else={
          <Text style={{ ...mutedCaption(), fontVariant: ['tabular-nums'] }}>
            {q() ? formatQuantityText(q()!) : ''}
          </Text>
        }
      >
        <TokenCount
          label={tr('Remaining tokens')}
          value={Math.max(0, (q()?.limit ?? 0) - (q()?.used ?? 0))}
          style={mutedCaption()}
        />
        <Text style={mutedCaption()}>/</Text>
        <TokenCount
          label={tr('Token limit')}
          value={q()?.limit ?? 0}
          format={(count) => tr('{count} tokens', { count })}
          style={mutedCaption()}
        />
      </If>
    </View>
  );
}

export function UsageLimitsList(props: {
  limits: () => UsageLimit[];
  /** `compact` uses fluid tracks for narrow popovers; ignored in terminal mode. */
  layout?: UsageLayoutMode;
}) {
  if (platform.idiom === 'terminal') {
    return (
      <If when={props.limits().length > 0}>
        <View style={{ width: '100%', minWidth: 0 }}>
          <Each of={props.limits()}>
            {(entry) => {
              const limit = () => entry();
              const win = () => {
                const l = limit();
                return l.kind === 'window' ? l : null;
              };
              const value = () => {
                const l = limit();
                if (l.kind === 'balance' || l.kind === 'unlimited') return formatSummaryValue(l);
                return l.kind === 'disabled'
                  ? tr('Disabled')
                  : `${Math.round(remainingShare(l.usedPercent))}%`;
              };
              const valueColor = () => {
                const l = limit();
                if (l.kind === 'window') return usageToneColor(usageSeverity(l.usedPercent));
                return l.kind === 'balance'
                  ? useResolvedTheme().surfaces.group.foregrounds.secondary
                  : useResolvedTheme().surfaces.group.foregrounds.muted;
              };
              return (
                <>
                  <View style={{ flexDirection: 'row', gap: 16, minWidth: 0 }}>
                    <Text style={[{ ...secondaryCaption(), flexShrink: 1, minWidth: 0 }, truncate]}>
                      {usageLabel(limit())}
                    </Text>
                    <Text
                      style={[
                        { ...usageCaptionStyle(), color: valueColor(), flexShrink: 0 },
                        singleLine,
                      ]}
                    >
                      {value()}
                    </Text>
                    <If when={win()?.resetsAt != null}>
                      <Text style={[{ ...mutedCaption(), flexShrink: 0 }, singleLine]}>
                        {formatResetText(win()!.resetsAt!)}
                      </Text>
                    </If>
                  </View>
                  <If when={win()?.quantity != null}>
                    <Text style={mutedCaption()}>{formatQuantityText(win()!.quantity!)}</Text>
                  </If>
                </>
              );
            }}
          </Each>
        </View>
      </If>
    );
  }

  const mode = (): UsageLayoutMode => (props.layout === 'compact' ? 'compact' : 'table');
  const layout = computed(() => describeUsageLayout(props.limits(), mode(), compactPeriod));
  const columnGap = () => (mode() === 'compact' ? 8 : 12);

  return (
    <If when={layout().rows.length > 0}>
      <View
        style={{
          width: '100%',
          minWidth: 0,
          display: 'grid',
          gridTemplateColumns: layout().gridTemplateColumns,
          columnGap: columnGap(),
          rowGap: 8,
          alignItems: 'center',
          justifyContent: 'start',
        }}
      >
        <Each of={layout().rows}>
          {(entry, index) => {
            const summary = () => {
              const r = entry();
              return r.kind === 'summary' ? r.limit : null;
            };
            const summaryLabel = () =>
              summary()?.label ||
              (summary()?.kind === 'balance' ? tr('Balance') : tr('Usage limit'));
            const summaryValue = () => (summary() ? formatSummaryValue(summary()!) : '');
            const summaryColor = () =>
              summary()?.kind === 'balance'
                ? useResolvedTheme().surfaces.group.foregrounds.secondary
                : useResolvedTheme().surfaces.group.foregrounds.muted;
            const metric = () => {
              const r = entry();
              return r.kind === 'metric' ? r : null;
            };
            const win = () => {
              const lim = metric()?.limit;
              return lim?.kind === 'window' ? lim : null;
            };
            const period = () => compactPeriod(metric()?.limit.period);
            const group = () => metric()?.group ?? null;
            const heading = () => (group() === 'head' ? (metric()?.limit.label ?? '') : '');
            const resetAt = () => win()?.resetsAt ?? null;
            const tone = () => usageSeverity(win()?.usedPercent ?? 0);
            const remaining = () => remainingShare(win()?.usedPercent ?? 0);

            return (
              <>
                <If when={group() === 'head'}>
                  <Text
                    style={[
                      {
                        gridColumn: '1 / -1',
                        ...secondaryCaption(),
                        fontWeight: FONT_WEIGHTS.medium,
                        marginTop: index() > 0 ? 4 : 0,
                      },
                      truncate,
                    ]}
                  >
                    {heading()}
                  </Text>
                </If>
                <If when={summary() !== null}>
                  <View
                    style={{
                      gridColumn: '1 / -1',
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: columnGap(),
                      minWidth: 0,
                    }}
                  >
                    <Text style={[{ ...secondaryCaption(), flexShrink: 1, minWidth: 0 }, truncate]}>
                      {summaryLabel()}
                    </Text>
                    <Text
                      style={[
                        {
                          ...numericRight(),
                          color: summaryColor(),
                          flexShrink: 0,
                        },
                        singleLine,
                      ]}
                    >
                      {summaryValue()}
                    </Text>
                  </View>
                </If>
                <If when={metric() !== null}>
                  <Text
                    style={[
                      {
                        ...usageCaptionStyle(),
                        color:
                          group() !== null
                            ? useResolvedTheme().surfaces.group.foregrounds.muted
                            : useResolvedTheme().surfaces.group.foregrounds.secondary,
                        maxWidth: mode() === 'compact' ? 112 : undefined,
                      },
                      truncate,
                    ]}
                  >
                    {group() !== null
                      ? period()
                      : metric()?.limit.label || period() || tr('Usage limit')}
                  </Text>
                  <If
                    when={win() !== null}
                    else={
                      <Text
                        style={[
                          {
                            gridColumn:
                              layout().disabledSpan > 1
                                ? `span ${layout().disabledSpan}`
                                : undefined,
                            ...mutedCaption(),
                            textAlign: 'right',
                          },
                          singleLine,
                        ]}
                      >
                        {tr('Disabled')}
                      </Text>
                    }
                  >
                    <View
                      accessibilityElementsHidden
                      style={{
                        width: '100%',
                        height: 4,
                        borderRadius: 2,
                        backgroundColor: useResolvedTheme().colors.pressed,
                        overflow: 'hidden',
                      }}
                    >
                      <View
                        style={{
                          width: `${remaining()}%`,
                          height: 4,
                          borderRadius: 2,
                          backgroundColor: usageToneColor(tone()),
                        }}
                      />
                    </View>
                    <Text
                      style={[{ ...numericRight(), color: usageToneColor(tone()) }, singleLine]}
                    >
                      {`${Math.round(remaining())}%`}
                    </Text>
                    <If when={layout().hasResetColumn}>
                      <Text
                        accessibilityElementsHidden={resetAt() === null}
                        tooltip={
                          resetAt() !== null ? (
                            <Tooltip content={formatResetTooltip(resetAt()!)} />
                          ) : undefined
                        }
                        style={[
                          {
                            ...numericRight(),
                            color: useResolvedTheme().surfaces.group.foregrounds.muted,
                          },
                          truncate,
                        ]}
                      >
                        {resetAt() !== null ? formatResetText(resetAt()!) : ''}
                      </Text>
                    </If>
                    <If when={win()?.quantity != null}>
                      <UsageQuantityRow
                        quantity={() => win()?.quantity ?? null}
                        interactive={mode() === 'compact'}
                      />
                    </If>
                  </If>
                </If>
              </>
            );
          }}
        </Each>
      </View>
    </If>
  );
}
