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

import { computed, Scroll, signal, Text, token, View, windowSize } from 'nsh';
import { Line, Plot } from 'nsh/base/plot';
import type {
  SpecComponentRegistry,
  SpecElementRenderContext,
} from '../../../workbench/app/spec/runtime';
import { compareTableCells } from '../../../workbench/app/spec/sort';
import { spacing, type } from '../theme/tokens';
import { Button } from '../ui/Button';
import { Icon } from '../ui/Icon';
import { num, str } from './values';

const body = () => ({ ...type.subheadline, color: token('foreground') });
const title = () => ({ ...type.subheadlineMedium, color: token('foreground') });
const row = { flexDirection: 'row', alignItems: 'center', gap: 8 } as const;
const start = { ...row, alignItems: 'flex-start' } as const;
const line = () => ({ borderTopColor: token('separator'), borderTopWidth: spacing.hairline });
const pair = { ...row, flexWrap: 'wrap', justifyContent: 'space-between' } as const;
const panel = () => ({
  padding: 12,
  gap: 4,
  borderRadius: spacing.groupRadius,
  backgroundColor: token('inline-card'),
});

function color(value: unknown) {
  const key = str(value);
  if (['success', 'tip', 'up', 'completed'].includes(key)) return token('approval-accepted');
  if (['danger', 'error', 'destructive', 'caution', 'down'].includes(key))
    return token('glass-destructive');
  if (['pending', 'secondary', 'outline'].includes(key)) return token('muted-foreground');
  return token(key === 'warning' ? 'warning-ink' : 'primary');
}

const Detail = (props: { value: unknown; ink?: string }) => (
  <If when={str(props.value)}>
    <Text
      style={{ ...type.footnote, color: props.ink ?? token('muted-foreground'), flexShrink: 1 }}
    >
      {str(props.value)}
    </Text>
  </If>
);

const stripe = (enabled: unknown, i: number) =>
  enabled && i % 2 ? token('inline-card') : undefined;
const array = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const record = (v: unknown): v is Record<string, unknown> =>
  !!v && typeof v === 'object' && !Array.isArray(v);

function table({ props: p }: SpecElementRenderContext) {
  const sort = signal<{ index: number; asc: boolean } | null>(null);
  const width = signal(0);
  const columns = computed(() => {
    const rawColumns = array(p().columns);
    const fixed = rawColumns.map((raw) => {
      const value = record(raw) ? raw.width : undefined;
      return typeof value === 'number' && Number.isFinite(value)
        ? Math.min(480, Math.max(spacing.rowMinHeight, value))
        : undefined;
    });
    const flexible = fixed.filter((value) => value === undefined).length;
    const measuredWidth = width();
    const availableWidth =
      measuredWidth > 0 ? measuredWidth : Math.max(0, windowSize().width - spacing.pageX * 2);
    const remaining = availableWidth - fixed.reduce<number>((sum, value) => sum + (value ?? 0), 0);
    const flexibleWidth = Math.max(spacing.rowMinHeight, remaining / (flexible || 1));
    return rawColumns.map((raw, i) => {
      const c = record(raw) ? raw : {};
      const cellWidth = fixed[i] ?? flexibleWidth;
      const textAlign: 'left' | 'center' | 'right' =
        c.align === 'right' || c.align === 'center' ? c.align : 'left';
      return {
        key: str(c.key, String(i)),
        header: typeof raw === 'string' ? raw : str(c.header ?? c.label ?? c.key),
        sortable: typeof c.sortable === 'boolean' ? c.sortable : !!p().sortable,
        width: cellWidth,
        textAlign,
        style: { width: cellWidth, textAlign, padding: 8 },
      };
    });
  });
  const rows = () => {
    const cols = columns();
    const result = array(p().rows ?? p().data).map((r) =>
      cols.map((c, i) => String((Array.isArray(r) ? r[i] : record(r) ? r[c.key] : null) ?? '')),
    );
    const s = sort();
    if (s && cols[s.index]?.sortable)
      result.sort((a, b) => compareTableCells(a[s.index]!, b[s.index]!, s.asc));
    return result;
  };
  return (
    <View style={{ gap: 4, width: '100%' }}>
      <View
        style={{ width: '100%', borderRadius: spacing.groupRadius, overflow: 'hidden' }}
        onLayout={({ bounds }) => width.set(bounds.size.width)}
      >
        <Scroll horizontal style={{ width: '100%' }}>
          <View style={{ width: columns().reduce((sum, c) => sum + c.width, 0) }}>
            <View style={{ flexDirection: 'row', backgroundColor: token('surface-muted') }}>
              <Each of={columns()} key={(_, i) => i}>
                {(c, i) => {
                  const active = () => sort()?.index === i();
                  const label = () => (
                    <Text style={{ ...title(), ...c().style }}>{c().header}</Text>
                  );
                  return (
                    <If when={c().sortable} else={label()}>
                      <Button
                        accessibilityLabel={c().header}
                        style={{
                          width: c().width,
                          minHeight: spacing.rowMinHeight,
                          padding: 8,
                          flexDirection: 'row',
                          alignItems: 'center',
                          justifyContent:
                            c().textAlign === 'right'
                              ? 'flex-end'
                              : c().textAlign === 'center'
                                ? 'center'
                                : 'flex-start',
                          gap: 4,
                        }}
                        onPress={() => sort.set({ index: i(), asc: !active() || !sort()?.asc })}
                      >
                        <Text style={{ ...title(), flexShrink: 1 }}>{c().header}</Text>
                        <If when={active()}>
                          <Text style={{ ...title(), color: token('primary') }}>
                            {sort()?.asc ? '↑' : '↓'}
                          </Text>
                        </If>
                      </Button>
                    </If>
                  );
                }}
              </Each>
            </View>
            <Each of={rows()} key={(_, i) => i}>
              {(r, i) => (
                <View
                  class="flex-row"
                  style={{ ...line(), backgroundColor: stripe(p().striped, i()) }}
                >
                  <Each of={columns()} key={(_, j) => j}>
                    {(c, j) => <Text style={{ ...body(), ...c().style }}>{r()[j()]}</Text>}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
      </View>
      <Detail value={p().caption} />
    </View>
  );
}

function progress({ props: p, element }: SpecElementRenderContext) {
  const ink = () => color(p().color);
  const bar = element().type === 'ProgressBar';
  const percent = (): `${number}%` => {
    const value = num(bar ? p().progress : p().value);
    const max = num(bar ? p().total : p().max);
    const ratio = value / (max > 0 ? max : bar && value <= 1 ? 1 : 100);
    return `${Math.round(Math.min(1, Math.max(0, ratio)) * 100)}%`;
  };
  const show = () => bar || p().showValue !== false;
  return (
    <View style={{ gap: 4 }}>
      <If when={str(p().label) || show()}>
        <View style={pair}>
          <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
            {str(p().label)}
          </Text>
          <If when={show() && percent()}>
            <Text
              style={{
                ...type.footnote,
                color: token('muted-foreground'),
                fontVariant: ['tabular-nums'],
              }}
            >
              {percent()}
            </Text>
          </If>
        </View>
      </If>
      <View style={{ backgroundColor: token('surface-muted'), borderRadius: 4 }}>
        <View class="h-2 rounded-full" style={{ width: percent(), backgroundColor: ink() }} />
      </View>
    </View>
  );
}

export const data = {
  Badge({ props: p }) {
    const ink = () => color(p().variant);
    return (
      <View
        class="self-start rounded-full px-2 py-1"
        style={{
          borderWidth: spacing.hairline,
          borderColor: ink(),
          backgroundColor: p().variant === 'outline' ? undefined : token('inline-card'),
        }}
      >
        <Text style={{ ...type.caption, color: ink() }}>{str(p().text)}</Text>
      </View>
    );
  },
  StatusLine({ props: p }) {
    const icon = () => {
      const status = p().status;
      if (status === 'success') return 'checkCircle';
      if (status === 'warning') return 'warning';
      if (status === 'error') return 'xCircle';
      return status === 'pending' ? 'clock' : 'chat';
    };
    return (
      <View style={start}>
        <Icon name={icon()} color={color(p().status)} />
        <View style={{ ...pair, flex: 1 }}>
          <Text style={body()}>{str(p().label)}</Text>
          <Detail value={p().detail} />
        </View>
      </View>
    );
  },
  Alert: ({ props: p }) => (
    <View style={{ ...panel(), borderWidth: spacing.hairline, borderColor: color(p().type) }}>
      <Text style={{ ...title(), color: color(p().type) }}>{str(p().title)}</Text>
      <Detail value={p().description} />
    </View>
  ),
  Callout: ({ props: p }) => (
    <View style={{ ...panel(), borderLeftWidth: 3, borderLeftColor: color(p().type) }}>
      <Detail value={p().title} ink={color(p().type)} />
      <Text style={body()}>{str(p().content)}</Text>
    </View>
  ),
  Metric({ props: p }) {
    const ink = () =>
      p().trend === 'up' || p().trend === 'down' ? color(p().trend) : token('muted-foreground');
    const spark = computed(() =>
      array(p().sparkline)
        .map(Number)
        .filter(Number.isFinite)
        .map((value) => ({ value })),
    );
    return (
      <View style={panel()}>
        <Detail value={p().label} />
        <View style={pair}>
          <View style={{ ...row, flexWrap: 'wrap' }}>
            <Text style={{ ...type.title2, color: token('foreground') }}>{str(p().value)}</Text>
            <Detail value={p().change} ink={ink()} />
          </View>
          <If when={spark().length > 1}>
            <Plot
              data={spark()}
              y="value"
              interactive={false}
              accessibilityLabel={str(p().label)}
              style={{ width: 88, height: 32 }}
            >
              <Line curve="natural" style={{ stroke: ink(), strokeWidth: 1.75 }} />
            </Plot>
          </If>
        </View>
        <Detail value={p().caption} />
      </View>
    );
  },
  KeyValue({ props: p }) {
    const rows = () => {
      const { items, label, value } = p();
      if (Array.isArray(items)) return items.filter(record);
      return label === undefined ? [] : [{ key: label, value }];
    };
    return (
      <View style={{ gap: 2 }}>
        <Each of={rows()} key={(_, i) => i}>
          {(r, i) => (
            <View style={{ ...pair, backgroundColor: stripe(p().striped, i()) }}>
              <Detail value={r().key} />
              <Text style={{ ...body(), textAlign: 'right' }}>{String(r().value ?? '')}</Text>
            </View>
          )}
        </Each>
      </View>
    );
  },
  Table: table,
  List: ({ props: p, children }) => (
    <View style={{ gap: p().divided ? 0 : 6 }}>
      <Each of={array(p().items)} key={(_, i) => i}>
        {(item, i) => (
          <View
            style={p().divided ? { ...start, paddingVertical: 6, ...(i() ? line() : {}) } : start}
          >
            <Text style={{ ...body(), color: token('muted-foreground') }}>
              {p().ordered ? `${i() + 1}.` : '•'}
            </Text>
            <Text style={{ ...body(), flex: 1 }}>{str(item())}</Text>
          </View>
        )}
      </Each>
      {children()}
    </View>
  ),
  ListItem({ props: p, element, emit }) {
    const content = () => (
      <>
        <Detail value={p().leading} ink={token('primary')} />
        <View style={{ flex: 1, gap: 2 }}>
          <Text style={title()}>{str(p().title)}</Text>
          <Detail value={p().subtitle} />
        </View>
        <Detail value={p().trailing} />
      </>
    );
    return (
      <If when={!!element().on?.press} else={<View style={row}>{content()}</View>}>
        <Button
          style={{ ...row, minHeight: spacing.rowMinHeight }}
          accessibilityLabel={str(p().title)}
          onPress={() => emit('press')}
        >
          {content()}
        </Button>
      </If>
    );
  },
  Timeline: ({ props: p }) => (
    <View style={{ gap: 10 }}>
      <Each of={array(p().items).filter(record)} key={(_, i) => i}>
        {(item) => (
          <View style={start}>
            <View
              class="mt-1.5 size-2 rounded-full"
              style={{ backgroundColor: color(item().status ?? 'completed') }}
            />
            <View style={{ flex: 1, gap: 2 }}>
              <View style={pair}>
                <Text style={title()}>{str(item().title)}</Text>
                <Detail value={item().time} />
              </View>
              <Detail value={item().description} />
            </View>
          </View>
        )}
      </Each>
    </View>
  ),
  Progress: progress,
  ProgressBar: progress,
} satisfies SpecComponentRegistry;
