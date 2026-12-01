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

import { cleanup, computed, effect, lifecycle, platform, signal, Text, untracked, View } from 'nsh';
import { formatDuration } from './duration';
import { useHost } from './host';
import { currentLocale, tr } from './locale';
import { formatDecimal } from './numberFormat';
import {
  compactGroupHeading,
  DAY_SECONDS,
  describeRelativeReset,
  describeUsageLayout,
  formatUsageBalance,
  HOUR_SECONDS,
  MINUTE_SECONDS,
  needsUsageClockTick,
  paceRemainingPercent,
  remainingShare,
  USAGE_BAR_MAX_WIDTH,
  usageSeverity,
  WEEK_SECONDS,
  type UsageLayoutMode,
  type UsageLimit,
  type UsagePeriod,
  type UsageTone,
} from './usageLimitsPresentation';
import {
  peekUsageLimits,
  usageTargetKey,
  watchUsageLimits,
  type UsageLimitsHost,
  type UsageObservation,
  type UsageTarget,
} from './usageLimitsReading';
import { C, captionTextStyle, textTooltip } from './ui';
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

const sharedMinuteClock = signal(Date.now());
let minuteClockSubscribers = 0;
let minuteClockTimer: ReturnType<typeof setInterval> | undefined;

function useMinuteClock(limits: () => UsageLimit[], includePace: boolean) {
  effect(() => {
    limits();
    if (lifecycle() !== 'active') return;
    const now = Date.now();
    if (now !== untracked(sharedMinuteClock)) sharedMinuteClock.set(now);
  });
  const ticking = computed(() => needsUsageClockTick(limits(), sharedMinuteClock(), includePace));
  effect(() => {
    if (lifecycle() !== 'active' || !ticking()) return;
    if (minuteClockSubscribers++ === 0) {
      minuteClockTimer = setInterval(() => sharedMinuteClock.set(Date.now()), 60_000);
    }
    cleanup(() => {
      if (--minuteClockSubscribers === 0 && minuteClockTimer !== undefined) {
        clearInterval(minuteClockTimer);
        minuteClockTimer = undefined;
      }
    });
  });
  return sharedMinuteClock;
}

function formatUnitDuration(seconds: number) {
  const [unit, size] = DURATION_UNITS.find(([, step]) => seconds % step === 0) ?? DURATION_UNITS[4];
  if (unit === 'second' && seconds >= 60) return formatDuration(seconds * 1000);
  return new Intl.NumberFormat(currentLocale(), {
    style: 'unit',
    unit,
    unitDisplay: 'short',
  }).format(seconds / size);
}

function compactPeriod(period: UsagePeriod | null | undefined) {
  if (!period) return '';
  if (period.kind === 'monthly') return tr('Monthly');
  return period.seconds === WEEK_SECONDS ? tr('Weekly') : formatUnitDuration(period.seconds);
}

function usageWindow(seconds: number) {
  return seconds === WEEK_SECONDS
    ? tr('Weekly limit')
    : tr('{duration} limit', { duration: formatUnitDuration(seconds) });
}

export function usageLabel(limit: UsageLimit) {
  if (limit.kind === 'balance') return limit.label ?? tr('Balance');
  if (limit.kind === 'unlimited') return limit.label ?? tr('Usage limit');
  const period =
    limit.period?.kind === 'monthly'
      ? tr('Monthly limit')
      : limit.period?.kind === 'duration'
        ? usageWindow(limit.period.seconds)
        : '';
  return [limit.label, period].filter(Boolean).join(' · ') || tr('Usage limit');
}

function formatResetText(resetsAt: number, nowMs: number) {
  const part = describeRelativeReset(resetsAt, nowMs);
  switch (part.kind) {
    case 'soon':
      return tr('Soon');
    case 'minutes':
      return tr('in {minutes}m', { minutes: part.minutes });
    case 'hours':
      return part.minutes === 0
        ? tr('in {hours}h', { hours: part.hours })
        : tr('in {hours}h {minutes}m', { hours: part.hours, minutes: part.minutes });
    case 'days':
      return part.hours === 0
        ? tr('in {days}d', { days: part.days })
        : tr('in {days}d {hours}h', { days: part.days, hours: part.hours });
    case 'date':
      return new Date(part.timestampMs).toLocaleDateString(currentLocale(), {
        month: 'short',
        day: 'numeric',
      });
  }
}

function formatResetTooltip(resetsAt: number) {
  return tr('Resets {time}', {
    time: new Date(resetsAt * 1000).toLocaleString(currentLocale(), {
      month: 'short',
      day: 'numeric',
      hour: 'numeric',
      minute: '2-digit',
    }),
  });
}

export function useUsageLimits(target: () => UsageTarget | null) {
  const host = useHost();
  const observation = signal<UsageObservation | null>(null);
  let activeKey: string | null = null;
  let activeRevision: number | undefined;
  let stop: (() => void) | undefined;
  const detach = () => {
    stop?.();
    stop = undefined;
  };
  cleanup(detach);
  effect(() => {
    const current = target();
    if (!current) {
      detach();
      activeKey = null;
      activeRevision = undefined;
      observation.set(null);
      return;
    }
    const key = usageTargetKey(current);
    const revision = current.kind === 'connection' ? current.basis?.revision : undefined;
    if (lifecycle() !== 'active') {
      detach();
      if (key !== activeKey || revision !== activeRevision) {
        activeKey = key;
        activeRevision = revision;
        observation.set(peekUsageLimits(host, current));
      }
      return;
    }
    if (key === activeKey && revision === activeRevision && stop !== undefined) return;
    detach();
    activeKey = key;
    activeRevision = revision;
    observation.set(null);
    stop = watchUsageLimits(host as unknown as UsageLimitsHost, current, (next) => {
      observation.set(next);
    });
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
    if (usage()?.refreshFailed) return tr('Last usage refresh failed');
    switch (usage()?.result.kind) {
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
      default:
        return tr('Loading usage limits…');
    }
  };
  const terminal = platform.idiom === 'terminal';
  return (
    <If when={usage() !== null} else={<UsageLimitsSkeleton />}>
      <If when={Boolean(message()) || limits().length > 0}>
        <View style={{ gap: terminal ? 0 : 6, marginTop: terminal ? 0 : 8 }}>
          <If when={message()}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>{message()}</Text>
          </If>
          <UsageLimitsList limits={limits} />
        </View>
      </If>
    </If>
  );
}

const singleLine = { numberOfLines: 1 } as const;
const truncate = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const numericRight = {
  ...captionTextStyle,
  fontVariant: ['tabular-nums'] as ['tabular-nums'],
  textAlign: 'right' as const,
};
export const usageToneColor = (tone: UsageTone | undefined) =>
  tone === 'danger' ? C.danger : tone === 'warning' ? C.warning : C.secondary;

function UsageLimitsSkeleton() {
  return (
    <SkeletonGroup
      delay={0}
      label={tr('Loading usage limits…')}
      style={{
        display: 'grid',
        gridTemplateColumns: `84px minmax(48px, ${USAGE_BAR_MAX_WIDTH}px) 32px 54px`,
        columnGap: 12,
        rowGap: 8,
        alignItems: 'center',
        justifyContent: 'start',
        marginTop: 8,
      }}
    >
      {[0, 1].map((index) => (
        <>
          <View style={{ height: 16, justifyContent: 'center' }}>
            <SkeletonBlock width={index === 0 ? 84 : 56} height={11} radius={3} />
          </View>
          <SkeletonBlock width="100%" height={4} radius={2} />
          <SkeletonBlock width={32} height={11} radius={3} />
          <SkeletonBlock width={54} height={11} radius={3} />
        </>
      ))}
    </SkeletonGroup>
  );
}

function UsageBar(props: {
  remaining: () => number;
  tone: () => UsageTone;
  pace: () => number | null;
}) {
  return (
    <View
      accessibilityElementsHidden
      style={{ position: 'relative', width: '100%', height: 10, justifyContent: 'center' }}
    >
      <View style={{ height: 4, borderRadius: 2, backgroundColor: C.pressed, overflow: 'hidden' }}>
        <View
          style={{
            width: `${props.remaining()}%`,
            height: 4,
            borderRadius: 2,
            backgroundColor: usageToneColor(props.tone()),
          }}
        />
      </View>
      <If when={props.pace() !== null}>
        <View
          testID="usage-pace-marker"
          style={[
            {
              position: 'absolute',
              top: 0,
              bottom: 0,
              left: `${Math.round((props.pace() ?? 0) * 10) / 10}%`,
              width: 2,
              marginLeft: -1,
              borderRadius: 1,
              backgroundColor: C.text,
              opacity: 0.55,
            },
            { pointerEvents: 'none' },
          ]}
        />
      </If>
    </View>
  );
}

function UsageQuantityRow(props: { quantity: () => UsageQuantity | null; terminal: boolean }) {
  const total = () => props.quantity()?.limit ?? 0;
  const left = () => Math.max(0, total() - (props.quantity()?.used ?? 0));
  const unit = () => props.quantity()?.unit ?? '';
  return (
    <View
      style={{
        gridColumn: '1 / -1',
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        gap: 4,
        marginTop: props.terminal ? 0 : -4,
      }}
    >
      <If
        when={props.quantity()?.unit === 'tokens'}
        else={
          <Text style={{ ...captionTextStyle, color: C.muted, fontVariant: ['tabular-nums'] }}>
            {`${formatDecimal(left(), 2)} / ${formatDecimal(total(), 2)}${unit() ? ` ${unit()}` : ''}`}
          </Text>
        }
      >
        <TokenCount
          label={tr('Remaining tokens')}
          value={left()}
          style={{ ...captionTextStyle, color: C.muted }}
        />
        <Text style={{ ...captionTextStyle, color: C.muted }}>/</Text>
        <TokenCount
          label={tr('Token limit')}
          value={total()}
          format={(count) => tr('{count} tokens', { count })}
          style={{ ...captionTextStyle, color: C.muted }}
        />
      </If>
    </View>
  );
}

export function UsageLimitsList(props: {
  limits: () => UsageLimit[];
  /** `compact` places group names on sub-header rows for narrow popovers; ignored in terminal mode. */
  layout?: 'table' | 'compact';
}) {
  const terminal = platform.idiom === 'terminal';
  const mode = (): UsageLayoutMode =>
    terminal ? 'terminal' : props.layout === 'compact' ? 'compact' : 'table';
  const clock = useMinuteClock(props.limits, !terminal);
  const layout = computed(() => describeUsageLayout(props.limits(), mode()));
  const columnGap = () => (mode() === 'terminal' ? 16 : mode() === 'compact' ? 8 : 12);

  return (
    <If when={layout().rows.length > 0}>
      <View
        style={{
          width: '100%',
          minWidth: 0,
          maxWidth: mode() === 'table' && !layout().hasWindow ? 360 : undefined,
          display: 'grid',
          gridTemplateColumns: layout().gridTemplateColumns,
          columnGap: columnGap(),
          rowGap: terminal ? 0 : 8,
          alignItems: 'center',
          justifyContent: 'start',
        }}
      >
        <Each of={layout().rows} key={(item) => item.key}>
          {(entry, index) => {
            const summary = () => {
              const row = entry();
              return row.kind === 'summary' ? row.limit : null;
            };
            const metric = () => {
              const row = entry();
              return row.kind === 'metric' ? row : null;
            };
            const win = () => {
              const lim = metric()?.limit;
              return lim?.kind === 'window' ? lim : null;
            };
            const periodText = () => compactPeriod(metric()?.limit.period);
            const primaryText = () => {
              const row = metric();
              if (!row) return '';
              return row.paired
                ? (row.groupHeading ?? '')
                : row.limit.label || periodText() || tr('Usage limit');
            };
            const compactHeading = () => {
              const row = metric();
              return row
                ? compactGroupHeading(row.groupHeading, row.singletonGroup, periodText())
                : null;
            };
            const inlineGroup = () => Boolean(layout().groupedInline && metric()?.paired);
            const resetAt = () => win()?.resetsAt ?? null;
            const tone = () => usageSeverity(win()?.usedPercent ?? 0);
            const remaining = () => remainingShare(win()?.usedPercent ?? 0);

            return (
              <>
                <If when={mode() === 'compact' && compactHeading() !== null}>
                  <Text
                    style={[
                      {
                        gridColumn: '1 / -1',
                        ...captionTextStyle,
                        color: C.secondary,
                        fontWeight: '500',
                        marginTop: index() > 0 ? 4 : 0,
                      },
                      truncate,
                    ]}
                  >
                    {compactHeading() ?? ''}
                  </Text>
                </If>
                <If
                  when={summary() !== null}
                  else={
                    <>
                      <If
                        when={inlineGroup()}
                        else={
                          <Text
                            style={[
                              {
                                gridColumn: layout().groupedInline ? 'span 2' : undefined,
                                ...captionTextStyle,
                                color: metric()?.paired ? C.muted : C.secondary,
                                maxWidth:
                                  mode() === 'terminal'
                                    ? undefined
                                    : mode() === 'compact'
                                      ? 112
                                      : layout().groupedInline
                                        ? 260
                                        : 220,
                              },
                              truncate,
                            ]}
                          >
                            {metric()?.paired ? periodText() : primaryText()}
                          </Text>
                        }
                      >
                        <Text
                          accessibilityElementsHidden={!primaryText()}
                          style={[
                            {
                              ...captionTextStyle,
                              color: C.secondary,
                              maxWidth: terminal ? undefined : 220,
                            },
                            truncate,
                          ]}
                        >
                          {primaryText()}
                        </Text>
                        <Text style={[{ ...captionTextStyle, color: C.muted }, singleLine]}>
                          {periodText()}
                        </Text>
                      </If>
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
                                ...captionTextStyle,
                                color: C.muted,
                                textAlign: terminal ? 'left' : 'right',
                              },
                              singleLine,
                            ]}
                          >
                            {tr('Disabled')}
                          </Text>
                        }
                      >
                        <If when={!terminal}>
                          <UsageBar
                            remaining={remaining}
                            tone={tone}
                            pace={() => paceRemainingPercent(win()?.period, resetAt(), clock())}
                          />
                        </If>
                        <Text
                          style={[
                            {
                              ...numericRight,
                              color: usageToneColor(tone()),
                              textAlign: terminal && !layout().hasResetColumn ? 'left' : 'right',
                            },
                            singleLine,
                          ]}
                        >
                          {`${formatDecimal(remaining(), 2)}%`}
                        </Text>
                        <If when={layout().hasResetColumn}>
                          <Text
                            accessibilityElementsHidden={resetAt() === null}
                            tooltip={textTooltip(() =>
                              resetAt() !== null ? formatResetTooltip(resetAt()!) : undefined,
                            )}
                            style={[
                              {
                                ...numericRight,
                                color: C.muted,
                                textAlign: terminal ? 'left' : 'right',
                              },
                              singleLine,
                            ]}
                          >
                            {resetAt() !== null ? formatResetText(resetAt()!, clock()) : ''}
                          </Text>
                        </If>
                        <If when={win()?.quantity != null}>
                          <UsageQuantityRow
                            quantity={() => win()?.quantity ?? null}
                            terminal={terminal}
                          />
                        </If>
                      </If>
                    </>
                  }
                >
                  <View
                    style={{
                      gridColumn: '1 / -1',
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: terminal ? 'flex-start' : 'space-between',
                      gap: columnGap(),
                      minWidth: 0,
                    }}
                  >
                    <Text
                      style={[{ ...captionTextStyle, color: C.secondary, flexShrink: 1 }, truncate]}
                    >
                      {summary()?.label ||
                        (summary()?.kind === 'balance' ? tr('Balance') : tr('Usage limit'))}
                    </Text>
                    <Text
                      style={[
                        {
                          ...numericRight,
                          color: summary()?.kind === 'balance' ? C.secondary : C.muted,
                          flexShrink: 0,
                        },
                        singleLine,
                      ]}
                    >
                      {(() => {
                        const current = summary();
                        return current?.kind === 'balance'
                          ? formatUsageBalance(current.amount, current.unit, (v) =>
                              formatDecimal(v, 2),
                            )
                          : tr('Unlimited');
                      })()}
                    </Text>
                  </View>
                </If>
              </>
            );
          }}
        </Each>
      </View>
    </If>
  );
}
