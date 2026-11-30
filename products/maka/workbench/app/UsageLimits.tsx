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
import { formatUsageBalance, usageSeverity, type UsageTone } from './composerUsageSummary';
import { formatDuration } from './duration';
import { useHost } from './host';
import { currentLocale, tr } from './locale';
import { formatDecimal } from './numberFormat';
import {
  describeRelativeReset,
  describeUsageLayout,
  paceRemainingPercent,
  remainingShare,
  WEEK_SECONDS,
  type UsageLimit,
  type UsagePeriod,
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
import { UsageLimitsSkeleton } from './Loading';
import { TokenCount } from './TokenCount';

export type { UsageLimit };
type UsageQuantity = NonNullable<Extract<UsageLimit, { kind: 'window' }>['quantity']>;

const DURATION_UNITS = [
  ['week', WEEK_SECONDS],
  ['day', 86_400],
  ['hour', 3_600],
  ['minute', 60],
  ['second', 1],
] as const;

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
    <If when={usage() !== null} else={<UsageLimitsSkeleton label={tr('Loading usage limits…')} />}>
      <View style={{ gap: terminal ? 0 : 6, marginTop: terminal ? 0 : 8 }}>
        <If when={message()}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{message()}</Text>
        </If>
        <UsageLimitsList limits={limits} />
      </View>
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

function tableColumns(
  hasWindow: boolean,
  hasPeriod: boolean,
  hasReset: boolean,
  compact: boolean,
  terminal: boolean,
) {
  if (terminal) {
    const count = hasWindow ? (hasPeriod ? 2 : 1) + 1 + (hasReset ? 1 : 0) : hasPeriod ? 3 : 2;
    return Array(count).fill('max-content').join(' ');
  }
  if (!hasWindow) {
    return !compact && hasPeriod
      ? 'max-content max-content minmax(48px, 1fr)'
      : 'minmax(0, 1fr) max-content';
  }
  const bar = compact ? 'minmax(48px, 1fr)' : 'minmax(48px, 180px)';
  const tracks = !compact && hasPeriod ? ['max-content', 'max-content', bar] : ['max-content', bar];
  tracks.push('max-content');
  if (hasReset) tracks.push('max-content');
  return tracks.join(' ');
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
  /** Narrow popover layout: places group names on sub-header rows above aligned metric rows. */
  compact?: boolean;
}) {
  const terminal = platform.idiom === 'terminal';
  const compact = () => Boolean(props.compact) && !terminal;
  const clock = signal(Date.now());
  const layout = computed(() => describeUsageLayout(props.limits()));
  const needsTick = computed(() => {
    const nowMs = Math.max(clock(), Date.now());
    return props.limits().some((limit) => {
      if (limit.kind !== 'window' || limit.resetsAt == null) return false;
      const diffMs = limit.resetsAt * 1000 - nowMs;
      return diffMs > 0 && diffMs <= WEEK_SECONDS * 1000;
    });
  });

  effect(() => {
    if (lifecycle() !== 'active') return;
    clock.set(Date.now());
    if (!needsTick()) return;
    const id = setInterval(() => clock.set(Date.now()), 60_000);
    cleanup(() => clearInterval(id));
  });

  const groupedInline = () => !compact() && layout().hasPeriodColumn;
  const disabledSpan = () =>
    Math.max(1, (layout().hasWindow ? (terminal ? 1 : 2) : 0) + (layout().hasResetColumn ? 1 : 0));

  return (
    <If when={layout().rows.length > 0}>
      <View
        style={{
          width: '100%',
          minWidth: 0,
          maxWidth: !terminal && !compact() && !layout().hasWindow ? 360 : undefined,
          display: 'grid',
          gridTemplateColumns: tableColumns(
            layout().hasWindow,
            layout().hasPeriodColumn,
            layout().hasResetColumn,
            compact(),
            terminal,
          ),
          columnGap: terminal ? 16 : compact() ? 8 : 12,
          rowGap: terminal ? 0 : 8,
          alignItems: 'center',
          justifyContent: 'start',
        }}
      >
        <Each of={layout().rows} key={(item) => item.key}>
          {(entry, index) => {
            const limit = () => entry().limit;
            const win = () => {
              const current = limit();
              return current.kind === 'window' ? current : null;
            };
            const summary = () => {
              const current = limit();
              return current.kind === 'balance' || current.kind === 'unlimited' ? current : null;
            };
            const periodText = () => {
              const current = limit();
              return current.kind === 'window' || current.kind === 'disabled'
                ? compactPeriod(current.period)
                : '';
            };
            const primaryText = () => {
              const { limit: current, paired, groupHeading } = entry();
              if (paired) return groupHeading ?? '';
              return current.label || periodText() || tr('Usage limit');
            };
            const compactHeading = () => {
              const heading = entry().groupHeading;
              if (!heading) return null;
              return heading.toLowerCase() === periodText().toLowerCase() ? null : heading;
            };
            const resetAt = () => win()?.resetsAt ?? null;
            const tone = () => usageSeverity(win()?.usedPercent ?? 0);
            const remaining = () => remainingShare(win()?.usedPercent ?? 0);

            return (
              <>
                <If when={compact() && compactHeading() !== null}>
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
                        when={groupedInline() && entry().paired}
                        else={
                          <Text
                            style={[
                              {
                                gridColumn: groupedInline() ? 'span 2' : undefined,
                                ...captionTextStyle,
                                color: entry().paired ? C.muted : C.secondary,
                                maxWidth: compact()
                                  ? 112
                                  : terminal
                                    ? undefined
                                    : groupedInline()
                                      ? 260
                                      : 220,
                              },
                              truncate,
                            ]}
                          >
                            {entry().paired ? periodText() : primaryText()}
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
                                  disabledSpan() > 1 ? `span ${disabledSpan()}` : undefined,
                                ...captionTextStyle,
                                color: C.muted,
                                textAlign: 'right',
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
                          style={[{ ...numericRight, color: usageToneColor(tone()) }, singleLine]}
                        >
                          {`${formatDecimal(remaining(), 2)}%`}
                        </Text>
                        <If when={layout().hasResetColumn}>
                          <Text
                            accessibilityElementsHidden={resetAt() === null}
                            tooltip={textTooltip(() => {
                              const ts = resetAt();
                              return ts !== null ? formatResetTooltip(ts) : undefined;
                            })}
                            style={[{ ...numericRight, color: C.muted }, singleLine]}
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
                      justifyContent: 'space-between',
                      gap: terminal ? 16 : compact() ? 8 : 12,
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
