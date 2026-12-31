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

import { UiError, errorText, renderText, type UiText } from './text';
import { currentLocale, tr } from './locale';
import { formatDuration } from './duration';
import { formatCompactCount, formatCount } from './numberFormat';
import { TokenCount } from './TokenCount';
import { cleanup, computed, inputAction, platform, Scroll, signal, Text, View } from 'nsh';
import type {
  ExecutorTurnUsage,
  PromptCacheUsage,
  ServiceMethods,
  SettingsUsageRead,
  UsageActivityCursor,
  UsageFence,
  UsageModelAttempt,
} from '../../../../packages/plugin-sdk/src/index.js';
import { useHost } from './host';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import { DialogClose, DialogHeader, ModalDialog } from './ModalDialog';

type Reading =
  | { kind: 'loading'; checked: number }
  | { kind: 'ready'; attempts: UsageModelAttempt[] }
  | { kind: 'failed'; message: UiText };
type Counter =
  | 'input_tokens'
  | 'output_tokens'
  | 'reasoning_tokens'
  | 'cache_read_tokens'
  | 'cache_write_tokens';

function total(attempts: UsageModelAttempt[], key: Counter | 'costUsd') {
  let value = 0;
  let reported = 0;
  for (const attempt of attempts) {
    const next = key === 'costUsd' ? attempt.costUsd : attempt.usage[key];
    if (next == null) continue;
    if (key !== 'costUsd' && (!Number.isSafeInteger(next) || next < 0)) return null;
    value += next;
    reported++;
  }
  const validSum = key === 'costUsd' ? Number.isFinite(value) : Number.isSafeInteger(value);
  return reported > 0 && validSum ? { value, reported } : null;
}

function withCoverage(value: string, reported: number, requests: number): string {
  return reported === requests
    ? value
    : tr('{value} ({reported}/{requests} requests)', {
        value,
        reported,
        requests,
      });
}

export function cacheHitRate(cache: PromptCacheUsage): string {
  const format = new Intl.NumberFormat(currentLocale(), {
    style: 'percent',
    maximumFractionDigits: 1,
  });
  const rate = cache.readTokens / cache.inputTokens;
  if (rate > 0 && rate < 0.001) return `<${format.format(0.001)}`;
  if (rate > 0.999 && rate < 1) return `>${format.format(0.999)}`;
  return format.format(rate);
}

function positiveCount(value: number | null | undefined): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

export function executorCompactTokenSummary(usage: ExecutorTurnUsage): string {
  const total = positiveCount(usage.totalTokens);
  if (total !== null) return formatCompactCount(total);
  const input = positiveCount(usage.tokens.input_tokens);
  const output = positiveCount(usage.tokens.output_tokens);
  if (input !== null && output !== null) return formatCompactCount(input + output);
  if (input !== null) return formatCompactCount(input);
  if (output !== null) return formatCompactCount(output);
  return '';
}

export function executorUsageSummary(usage: ExecutorTurnUsage, exact = false): string {
  const format = exact ? formatCount : formatCompactCount;
  const total = positiveCount(usage.totalTokens);
  if (total !== null) return tr('{count} tokens', { count: format(total) });
  const input = positiveCount(usage.tokens.input_tokens);
  const output = positiveCount(usage.tokens.output_tokens);
  return [
    input === null ? '' : tr('{count} input tokens', { count: format(input) }),
    output === null ? '' : tr('{count} output tokens', { count: format(output) }),
  ]
    .filter(Boolean)
    .join(' · ');
}

/** Read original turn accounting at one captured usage fence, including across retries. */
export function TurnUsage(props: {
  sessionId: string;
  turnId: string;
  current(): boolean;
  reported?: ExecutorTurnUsage;
  promptCache?: PromptCacheUsage | null;
  close(): void;
}) {
  const host = useHost();
  const reading = signal<Reading>({ kind: 'loading', checked: 0 });
  let alive = true;
  let through: UsageFence | null = null;
  cleanup(() => {
    alive = false;
  });
  const active = () => alive && props.current();
  const read = async () => {
    if (!active()) return;
    reading.set({ kind: 'loading', checked: 0 });
    try {
      const matching: UsageModelAttempt[] = [];
      const seen = new Set<string>();
      let cursor: UsageActivityCursor | null = null;
      let checked = 0;
      let expectedTotal: number | null = null;
      for (;;) {
        const fence = through;
        const request: SettingsUsageRead = {
          range: {
            from: 0,
            to: Number.MAX_SAFE_INTEGER,
            sessionId: props.sessionId,
            through: fence,
          },
          selection: { kind: 'model', status: null, search: '' },
          cursor,
        };
        const page: ServiceMethods['settings']['usage']['output'] = await host.query(
          'settings',
          'usage',
          request,
        );
        if (!active()) return;
        const nextCursor = page.nextCursor ?? null;
        checked += page.attempts.length;
        if (
          (fence !== null &&
            (page.through.stateDomain !== fence.stateDomain ||
              page.through.sequence !== fence.sequence)) ||
          !Number.isSafeInteger(page.total) ||
          page.total < 0 ||
          (expectedTotal !== null && page.total !== expectedTotal) ||
          checked > page.total ||
          (nextCursor === null
            ? checked !== page.total
            : checked >= page.total || page.attempts.length === 0)
        )
          throw new UiError('The original turn usage page could not be verified.');
        through = page.through;
        expectedTotal = page.total;
        for (const activity of page.attempts) {
          if (
            activity.kind !== 'model' ||
            activity.attempt.sessionId !== props.sessionId ||
            seen.has(activity.attempt.requestId)
          )
            throw new UiError('The Host returned inconsistent model usage.');
          const attempt = activity.attempt;
          seen.add(attempt.requestId);
          const origin = attempt.origin;
          if (
            origin.kind === 'agent' &&
            origin.purpose === 'main' &&
            origin.execution.sessionId === props.sessionId &&
            origin.execution.turnId === props.turnId
          )
            matching.push(attempt);
        }
        if (nextCursor === null) break;
        cursor = nextCursor;
        reading.set({ kind: 'loading', checked });
      }
      reading.set({ kind: 'ready', attempts: matching });
    } catch (reason) {
      if (active())
        reading.set({
          kind: 'failed',
          message: errorText(reason, 'Could not read request usage.'),
        });
    }
  };
  if (!props.reported) void Promise.resolve().then(read);
  const attempts = () => {
    const result = reading();
    return result.kind === 'ready' ? result.attempts : [];
  };
  const counters = (): { key: Counter; label: string }[] => [
    { key: 'input_tokens', label: tr('Input tokens') },
    { key: 'output_tokens', label: tr('Output tokens') },
    { key: 'reasoning_tokens', label: tr('Reasoning tokens') },
    { key: 'cache_read_tokens', label: tr('Cache read tokens') },
    { key: 'cache_write_tokens', label: tr('Cache write tokens') },
  ];
  const reportedCounters = () => {
    const usage = props.reported;
    if (!usage) return [];
    const counts: { label: string; value: number | string }[] = counters().flatMap(
      ({ key, label }) => {
        const value = usage.tokens[key];
        return value == null ? [] : [{ label, value }];
      },
    );
    if (usage.totalTokens != null)
      counts.push({ label: tr('Total tokens'), value: usage.totalTokens });
    if (usage.durationMs != null)
      counts.push({ label: tr('Duration'), value: formatDuration(usage.durationMs, 'tenths') });
    return counts;
  };
  const cost = () => {
    const requests = attempts();
    const sum = total(requests, 'costUsd');
    return sum
      ? withCoverage(`$${sum.value.toFixed(6)}`, sum.reported, requests.length)
      : tr('Unavailable');
  };
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const prettyTextClass = () => (theme().terminal ? undefined : 'text-pretty');
  const retryFg = () => {
    const t = theme();
    const bg = t.surfaces.modal.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.modal.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.modal.states.press, bg);
    return resolveReadableToneAcross(t.colors.accentText, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const metricValueStyle = () => ({
    ...captionStyle(),
    color: theme().colors.text,
    fontWeight: FONT_WEIGHTS.medium,
    fontVariant: ['tabular-nums'] as ['tabular-nums'],
  });
  const renderMetricRow = (row: {
    label(): string;
    value?: () => string;
    count?: () => { value: number; format?: (count: string) => string } | null;
    index(): number;
  }) => (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'space-between',
        minHeight: theme().terminal ? 16 : 34,
        gap: 16,
        ...(row.index() > 0
          ? { borderTopWidth: theme().geometry.lineWidth, borderTopColor: theme().colors.lineSoft }
          : {}),
      }}
    >
      <Text style={{ ...captionStyle(), flex: 1, minWidth: 0, color: theme().colors.secondary }}>
        {row.label()}
      </Text>
      <View style={{ flexShrink: 0, alignItems: 'flex-end' }}>
        <If
          when={Boolean(row.count?.())}
          else={
            <Text style={[metricValueStyle(), { userSelect: 'text' }]}>
              {row.value?.() ?? tr('Unavailable')}
            </Text>
          }
        >
          <TokenCount
            value={row.count?.()?.value ?? 0}
            label={row.label()}
            format={row.count?.()?.format}
            style={metricValueStyle()}
          />
        </If>
      </View>
    </View>
  );
  const reportedRows = () => {
    const rows: { key: string; label: string; value?: string; numeric?: number }[] = [];
    if (props.promptCache) {
      rows.push({
        key: 'cache-hit',
        label: tr('Cache hit rate'),
        value: cacheHitRate(props.promptCache),
      });
    }
    for (const counter of reportedCounters()) {
      if (typeof counter.value === 'number') {
        rows.push({
          key: counter.label,
          label: counter.label,
          numeric: counter.value,
        });
      } else {
        rows.push({
          key: counter.label,
          label: counter.label,
          value: counter.value,
        });
      }
    }
    return rows;
  };
  const showReportedCard = () =>
    reportedRows().length > 0 &&
    (!!props.reported || reading().kind !== 'ready' || attempts().length === 0);
  return (
    <ModalDialog
      size="form"
      dismissOnBackdrop
      onCancel={props.close}
      style={platform.idiom === 'terminal' ? { padding: 8, gap: 8 } : undefined}
    >
      <DialogHeader
        title={props.reported ? tr('Turn usage') : tr('Main model usage')}
        trailing={<DialogClose onPress={props.close} />}
      />
      <Scroll style={{ flexShrink: 1, minHeight: 0 }}>
        <View style={{ gap: 8 }}>
          <If when={showReportedCard()}>
            <View
              style={{
                backgroundColor: theme().surfaces.group.background,
                borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                paddingHorizontal: theme().terminal ? 8 : 12,
              }}
            >
              <Each of={reportedRows()} key={(row) => row.key}>
                {(row, idx) =>
                  renderMetricRow({
                    label: () => row().label,
                    value: () => row().value ?? '',
                    count: () => (row().numeric !== undefined ? { value: row().numeric! } : null),
                    index: idx,
                  })
                }
              </Each>
            </View>
          </If>
          <If when={!props.reported && reading().kind === 'loading'}>
            <Text
              style={{
                ...captionStyle(),
                color: theme().colors.muted,
                fontVariant: ['tabular-nums'],
              }}
            >
              {tr('Reading original usage… {count} records checked', {
                count: (reading() as Extract<Reading, { kind: 'loading' }>).checked,
              })}
            </Text>
          </If>
          <If when={reading().kind === 'failed'}>
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: resolveSurfaceStatusForeground(theme(), 'modal', 'danger'),
                },
                { userSelect: 'text' },
              ]}
            >
              {reading().kind === 'failed'
                ? renderText((reading() as Extract<Reading, { kind: 'failed' }>).message)
                : ''}
            </Text>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Retry original turn usage')}
              style={resolveControlStyle(theme(), { touch: shared.isTouchIdiom() })}
              focusStyle={resolveFocusRingStyle(theme())}
              onPress={inputAction(read, {
                sessionId: props.sessionId,
                turnId: props.turnId,
                through,
              })}
            >
              <Text style={{ color: retryFg() }}>{tr('Retry')}</Text>
            </Button>
          </If>
          <If when={reading().kind === 'ready' && attempts().length === 0}>
            <Text
              class={prettyTextClass()}
              style={{ ...captionStyle(), color: theme().colors.muted }}
            >
              {tr(
                'No model usage is recorded for this turn in this conversation. Copied and imported history does not add model charges.',
              )}
            </Text>
          </If>
          <If when={reading().kind === 'ready' && attempts().length > 0}>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                color: theme().colors.muted,
                fontVariant: ['tabular-nums'],
              }}
            >
              {tr('turn.main_model_requests_count', {
                count: attempts().length,
              })}
            </Text>
            <View
              style={{
                backgroundColor: theme().surfaces.group.background,
                borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                paddingHorizontal: theme().terminal ? 8 : 12,
              }}
            >
              <If when={props.promptCache}>
                {renderMetricRow({
                  label: () => tr('Cache hit rate'),
                  value: () => (props.promptCache ? cacheHitRate(props.promptCache) : ''),
                  index: () => 0,
                })}
              </If>
              <Each of={counters()} key={(counter) => counter.key}>
                {(counter, idx) => {
                  const count = computed(() => total(attempts(), counter().key));
                  const rowIndex = () => idx() + (props.promptCache ? 1 : 0);
                  return renderMetricRow({
                    label: () => counter().label,
                    value: () => tr('Unavailable'),
                    count: () => {
                      const c = count();
                      if (c === null) return null;
                      return {
                        value: c.value,
                        format: (formatted) =>
                          withCoverage(formatted, c.reported, attempts().length),
                      };
                    },
                    index: rowIndex,
                  });
                }}
              </Each>
              {renderMetricRow({
                label: () => tr('Recorded cost'),
                value: cost,
                index: () => counters().length + (props.promptCache ? 1 : 0),
              })}
            </View>
            <Text
              class={prettyTextClass()}
              style={{ fontSize: FONT_SIZES.caption, lineHeight: 16, color: theme().colors.muted }}
            >
              {tr('Auxiliary requests and tools are counted separately.')}
            </Text>
          </If>
        </View>
      </Scroll>
    </ModalDialog>
  );
}
