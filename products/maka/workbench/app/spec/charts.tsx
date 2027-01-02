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

import {
  Canvas,
  platform,
  signal,
  Text,
  View,
  type JSX,
  type TextStyle,
  type ViewStyle,
} from 'nsh';
import {
  Area,
  Bar,
  Cell,
  Dot,
  Grid as PlotGrid,
  Line,
  Pie,
  Plot,
  PlotAxis,
  type Curve,
  type PlotMotion,
} from 'nsh/base/plot';
import {
  FONT_WEIGHTS,
  StatusDot,
  proportionalLineHeight,
  resolveThemeCornerRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import type { SpecElementRenderContext } from './runtime.tsx';
import {
  SINGLE_LINE_ELLIPSIS,
  SourceRefChip,
  SpecEmptyState,
  TABULAR_NUMS,
  continuousCorner,
  resolveSpecFloatingCardStyle,
  resolveSpecSurface,
  resolveSpecTone,
  shiftOklchLightness,
  useSpecSurfaceDepth,
} from './surface.tsx';

export type ChartMessage =
  | 'No items'
  | 'Sparkline'
  | 'Line chart'
  | 'Area chart'
  | 'Bar chart'
  | 'Pie chart'
  | 'Scatter chart'
  | 'Heatmap'
  | 'Value'
  | 'Slice {index}';

export type ChartTheme = {
  colors: Record<
    | 'accent'
    | 'success'
    | 'warning'
    | 'danger'
    | 'muted'
    | 'secondary'
    | 'text'
    | 'line'
    | 'cardRaised',
    string
  >;
  palette: () => string[];
  frameStyle: () => ViewStyle;
  captionTextStyle: TextStyle;
  secondaryTextStyle: TextStyle;
  captionSize: number;
  titleWeight: TextStyle['fontWeight'];
  tr: (key: ChartMessage, values?: Readonly<Record<string, string | number>>) => string;
};

type SeriesItem = {
  key: string;
  label: string;
  color: string;
};

function resolveSemanticColor(
  raw: unknown,
  fallback: string,
  resolved: ReturnType<typeof useResolvedTheme>,
  C: ChartTheme['colors'],
): string {
  if (typeof raw !== 'string' || !raw)
    return resolveSpecTone('accent', resolved).solid === fallback ? fallback : fallback;
  switch (raw) {
    case 'accent':
      return resolveSpecTone('accent', resolved).solid;
    case 'success':
      return resolveSpecTone('success', resolved).solid;
    case 'warning':
      return resolveSpecTone('warning', resolved).solid;
    case 'danger':
      return resolveSpecTone('danger', resolved).solid;
    case 'muted':
      return C.muted;
    case 'secondary':
      return C.secondary;
    default:
      return raw;
  }
}

function str(value: unknown, fallback = ''): string {
  if (value === null || value === undefined) return fallback;
  return String(value);
}

function resolveCurve(raw: unknown): Curve {
  if (raw === 'linear' || raw === 'stepAfter' || raw === 'natural') return raw;
  return 'natural';
}

function formatNumberCompact(value: number): string {
  if (!Number.isFinite(value)) return '0';
  const abs = Math.abs(value);
  if (abs >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (abs >= 10_000) return `${(value / 1_000).toFixed(1)}k`;
  if (Number.isInteger(value)) return value.toLocaleString();
  return Number(value.toFixed(2)).toLocaleString();
}

function parseSeries(
  raw: unknown,
  theme: ChartTheme,
  resolved: ReturnType<typeof useResolvedTheme>,
): SeriesItem[] {
  const palette = theme.palette();
  if (!Array.isArray(raw)) return [];
  const out: SeriesItem[] = [];
  for (let i = 0; i < raw.length; i++) {
    const entry = raw[i];
    if (!entry || typeof entry !== 'object') continue;
    const obj = entry as Record<string, unknown>;
    const key = str(obj.key);
    if (!key) continue;
    const label = str(obj.label, key);
    const color = resolveSemanticColor(
      obj.color,
      palette[i % palette.length]!,
      resolved,
      theme.colors,
    );
    out.push({ key, label, color });
  }
  return out;
}

function parseRows(raw: unknown): Record<string, unknown>[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter(
    (item): item is Record<string, unknown> =>
      item !== null && typeof item === 'object' && !Array.isArray(item),
  );
}

function defaultChartHeight(raw: unknown, fallback = 184): number {
  const requested = typeof raw === 'number' && Number.isFinite(raw) ? raw : fallback;
  const clamped = Math.max(88, Math.min(480, Math.round(requested)));
  return platform.idiom === 'terminal' ? Math.max(64, Math.min(160, clamped)) : clamped;
}

function resolvePlotMotion(): PlotMotion | null {
  const resolved = () => useResolvedTheme();
  if (resolved().terminal || resolved().reducedMotion) return null;
  const easeOutStrong: [number, number, number, number] = [0.22, 1, 0.36, 1];
  return {
    appear: { duration: 420, easing: easeOutStrong },
    update: { duration: 240, easing: easeOutStrong },
    enter: { duration: 130, easing: 'easeOut' },
    exit: { duration: 110, easing: 'easeOut' },
    pointer: { stiffness: 380, damping: 34, mass: 0.9 },
  };
}

function PlotTooltipCard(props: {
  theme: ChartTheme;
  heading?: string;
  entries: readonly { label: string; value: string; color?: string }[];
}) {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle } = props.theme;
  const captionSize = () => resolved().typography.fontSizes.caption;
  return (
    <View
      style={{
        ...resolveSpecFloatingCardStyle(resolved()),
        paddingHorizontal: 12,
        paddingVertical: 8,
        gap: 4,
        minWidth: 108,
      }}
    >
      <If when={Boolean(props.heading)}>
        <Text
          style={{
            ...captionTextStyle,
            fontSize: captionSize(),
            lineHeight: proportionalLineHeight(captionSize(), resolved().terminal),
            fontWeight: FONT_WEIGHTS.semibold,
            color: C.text,
            ...SINGLE_LINE_ELLIPSIS,
          }}
        >
          {props.heading}
        </Text>
      </If>
      <Each of={props.entries} key={(entry, idx) => `${idx}:${entry.label}`}>
        {(entry) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, minWidth: 0 }}>
              <If when={Boolean(entry().color)}>
                <StatusDot color={entry().color} surface="floating" />
              </If>
              <Text
                style={{
                  ...captionTextStyle,
                  fontSize: captionSize(),
                  lineHeight: proportionalLineHeight(captionSize(), resolved().terminal),
                  color: C.secondary,
                  ...SINGLE_LINE_ELLIPSIS,
                }}
              >
                {entry().label}
              </Text>
            </View>
            <Text
              style={{
                ...captionTextStyle,
                fontSize: captionSize(),
                lineHeight: proportionalLineHeight(captionSize(), resolved().terminal),
                fontWeight: FONT_WEIGHTS.semibold,
                color: C.text,
                ...TABULAR_NUMS,
              }}
            >
              {entry().value}
            </Text>
          </View>
        )}
      </Each>
    </View>
  );
}

function LegendRow(props: {
  theme: ChartTheme;
  items: () => readonly { label: string; color: string; endValue?: string }[];
}) {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle } = props.theme;
  return (
    <If when={props.items().length > 1}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12, alignItems: 'center' }}>
        <Each of={props.items()} key={(item) => `${item.label}:${item.color}`}>
          {(item) => (
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <StatusDot color={item().color} surface="group" />
              <Text
                style={{
                  ...captionTextStyle,
                  fontSize: resolved().typography.fontSizes.caption,
                  lineHeight: proportionalLineHeight(
                    resolved().typography.fontSizes.caption,
                    resolved().terminal,
                  ),
                  color: C.secondary,
                  ...SINGLE_LINE_ELLIPSIS,
                }}
              >
                {item().label}
              </Text>
              <If when={Boolean(item().endValue)}>
                <Text
                  style={{
                    ...captionTextStyle,
                    fontSize: resolved().typography.fontSizes.caption,
                    lineHeight: proportionalLineHeight(
                      resolved().typography.fontSizes.caption,
                      resolved().terminal,
                    ),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: C.text,
                    ...TABULAR_NUMS,
                  }}
                >
                  {item().endValue}
                </Text>
              </If>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

function ChartFrame(props: {
  ctx: SpecElementRenderContext;
  theme: ChartTheme;
  title: () => string;
  empty: () => boolean;
  headerRight?: JSX.Element;
  legend?: () => readonly { label: string; color: string; endValue?: string }[];
  children: JSX.Element;
}) {
  const resolved = () => useResolvedTheme();
  const surface = useSpecSurfaceDepth();
  const { colors: C, secondaryTextStyle, titleWeight, tr } = props.theme;
  const frame = () =>
    resolveSpecSurface(resolved(), surface, surface.depth === 0 ? 'card' : 'well', { inset: 4 });

  return (
    <View
      style={{
        width: '100%',
        minWidth: 0,
        padding: platform.idiom === 'terminal' ? 8 : 16,
        gap: 12,
        ...frame().style,
      }}
    >
      <If when={Boolean(props.title() || props.ctx.sourceRef() || props.headerRight)}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <If when={Boolean(props.title())}>
            <Text
              style={{
                ...secondaryTextStyle,
                fontSize: resolved().typography.fontSizes.secondary,
                lineHeight: proportionalLineHeight(
                  resolved().typography.fontSizes.secondary,
                  resolved().terminal,
                ),
                fontWeight: titleWeight,
                color: C.text,
                flex: 1,
                minWidth: 0,
                ...SINGLE_LINE_ELLIPSIS,
              }}
            >
              {props.title()}
            </Text>
          </If>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}>
            {props.headerRight}
            <SourceRefChip
              sourceRef={props.ctx.sourceRef}
              canOpen={() => props.ctx.canOpenSourceRef()}
              onOpen={(ref) => void props.ctx.openSourceRef(ref)}
              compact
            />
          </View>
        </View>
      </If>
      <If when={!props.empty()} else={<SpecEmptyState message={tr('No items')} />}>
        {props.children}
        <If when={Boolean(props.legend)}>
          <LegendRow theme={props.theme} items={props.legend!} />
        </If>
      </If>
    </View>
  );
}

/**
 * Native Canvas sparkline with smooth Catmull-Rom cubic Bezier curve, top-to-bottom area
 * fade gradient, crisp glazed stroke, and luminous endpoint dot + outer halo.
 */
export function MiniSparkline(props: {
  theme: ChartTheme;
  values: () => number[];
  width?: () => number;
  height?: () => number;
  color?: () => string;
  label?: () => string;
}) {
  const resolved = () => useResolvedTheme();
  const { colors: C, tr } = props.theme;
  const vals = () => props.values();
  const w = () => props.width?.() ?? (platform.idiom === 'terminal' ? 96 : 112);
  const h = () => props.height?.() ?? (platform.idiom === 'terminal' ? 28 : 36);
  const stroke = () => props.color?.() ?? resolveSpecTone('accent', resolved()).solid;

  return (
    <If when={vals().length > 0}>
      <If
        when={!resolved().terminal}
        else={
          <Plot
            data={vals().map((v, idx) => ({ idx, value: v }))}
            y="value"
            interactive={false}
            motion={null}
            accessibilityLabel={props.label?.() || tr('Sparkline')}
            style={{ width: w(), height: h(), flexShrink: 0 }}
          >
            <Line curve="natural" style={{ stroke: stroke(), strokeWidth: 1.5 }} />
          </Plot>
        }
      >
        <Canvas
          accessibilityLabel={props.label?.() || tr('Sparkline')}
          style={{ width: w(), height: h(), flexShrink: 0 }}
          draw={(cx, { width, height }) => {
            const list = vals();
            if (list.length === 0 || width <= 0 || height <= 0) return;
            const t = resolved();
            const color = stroke();
            const padX = 4;
            const padTop = 6;
            const padBottom = 4;
            const usableW = Math.max(1, width - padX * 2);
            const usableH = Math.max(1, height - padTop - padBottom);
            let minV = list[0]!;
            let maxV = list[0]!;
            for (let i = 1; i < list.length; i++) {
              if (list[i]! < minV) minV = list[i]!;
              if (list[i]! > maxV) maxV = list[i]!;
            }
            const span = maxV - minV || 1;
            const pts = list.map((v, i) => ({
              x: list.length === 1 ? padX + usableW / 2 : padX + (i / (list.length - 1)) * usableW,
              y: padTop + (1 - (v - minV) / span) * usableH,
            }));

            const buildCurve = () => {
              cx.beginPath();
              cx.moveTo(pts[0]!.x, pts[0]!.y);
              if (pts.length === 2) {
                cx.lineTo(pts[1]!.x, pts[1]!.y);
              } else {
                for (let i = 0; i < pts.length - 1; i++) {
                  const p0 = pts[Math.max(0, i - 1)]!;
                  const p1 = pts[i]!;
                  const p2 = pts[i + 1]!;
                  const p3 = pts[Math.min(pts.length - 1, i + 2)]!;
                  const cp1x = p1.x + (p2.x - p0.x) / 6;
                  const cp1y = Math.max(
                    padTop,
                    Math.min(height - padBottom, p1.y + (p2.y - p0.y) / 6),
                  );
                  const cp2x = p2.x - (p3.x - p1.x) / 6;
                  const cp2y = Math.max(
                    padTop,
                    Math.min(height - padBottom, p2.y - (p3.y - p1.y) / 6),
                  );
                  cx.bezierCurveTo(cp1x, cp1y, cp2x, cp2y, p2.x, p2.y);
                }
              }
            };

            if (pts.length > 1) {
              buildCurve();
              cx.lineTo(pts[pts.length - 1]!.x, height - 1);
              cx.lineTo(pts[0]!.x, height - 1);
              cx.closePath();
              const grad = cx.createLinearGradient(0, padTop, 0, height);
              grad.addColorStop(0, withAlpha(color, t.dark ? 0.28 : 0.2));
              grad.addColorStop(1, withAlpha(color, 0));
              cx.fillStyle = grad;
              cx.fill();
            }

            buildCurve();
            cx.strokeStyle = color;
            cx.lineWidth = 2;
            cx.lineCap = 'round';
            cx.lineJoin = 'round';
            cx.stroke();

            const last = pts[pts.length - 1]!;
            cx.fillStyle = withAlpha(color, t.dark ? 0.28 : 0.22);
            cx.beginPath();
            cx.arc(last.x, last.y, 6, 0, Math.PI * 2);
            cx.fill();

            cx.fillStyle = color;
            cx.beginPath();
            cx.arc(last.x, last.y, 2.75, 0, Math.PI * 2);
            cx.fill();
          }}
        />
      </If>
    </If>
  );
}

export function renderSparkline(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle } = theme;
  const p = ctx.props;
  const values = () => {
    const raw = p().data;
    if (!Array.isArray(raw)) return [];
    return raw.map(Number).filter(Number.isFinite);
  };
  const label = () => str(p().label);
  const color = () =>
    resolveSemanticColor(p().color, resolveSpecTone('accent', resolved()).solid, resolved(), C);
  const width = () =>
    typeof p().width === 'number' && Number.isFinite(p().width)
      ? Math.max(48, Math.round(p().width as number))
      : platform.idiom === 'terminal'
        ? 96
        : 128;
  const height = () =>
    typeof p().height === 'number' && Number.isFinite(p().height)
      ? Math.max(24, Math.round(p().height as number))
      : platform.idiom === 'terminal'
        ? 28
        : 36;

  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
      <MiniSparkline
        theme={theme}
        values={values}
        width={width}
        height={height}
        color={color}
        label={label}
      />
      <If when={Boolean(label())}>
        <Text
          style={{
            ...captionTextStyle,
            color: C.muted,
            ...TABULAR_NUMS,
            ...SINGLE_LINE_ELLIPSIS,
          }}
        >
          {label()}
        </Text>
      </If>
    </View>
  );
}

export function renderLineChart(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const rows = () => parseRows(p().data);
  const series = () => parseSeries(p().series, theme, resolved());
  const xKey = () => str(p().xKey, 'x');
  const title = () => str(p().title);
  const curve = () => resolveCurve(p().curve);
  const height = () => defaultChartHeight(p().height);
  const hoveredIdx = signal<number | null>(null);

  const directLegend = () => {
    const list = rows();
    const lastRow = list[list.length - 1];
    return series().map((s) => ({
      label: s.label,
      color: s.color,
      endValue: lastRow ? formatNumberCompact(Number(lastRow[s.key] ?? 0)) : undefined,
    }));
  };

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const row = rows()[idx];
    if (!row) return undefined;
    const heading = str(row[xKey()], `#${idx + 1}`);
    const entries = series().map((s) => ({
      label: s.label,
      value: formatNumberCompact(Number(row[s.key] ?? 0)),
      color: s.color,
    }));
    return <PlotTooltipCard theme={theme} heading={heading} entries={entries} />;
  };

  return (
    <ChartFrame
      ctx={ctx}
      theme={theme}
      title={title}
      empty={() => rows().length === 0 || series().length === 0}
      headerRight={
        <If when={rows().length > 0 && series().length > 0}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12 }}>
            <Each of={directLegend()} key={(item) => `hdr:${item.label}`}>
              {(item) => (
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                  <StatusDot color={item().color} surface="group" />
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontSize: resolved().typography.fontSizes.caption,
                      color: C.muted,
                    }}
                  >
                    {item().label}
                  </Text>
                  <If when={Boolean(item().endValue)}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontSize: resolved().typography.fontSizes.caption,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: C.text,
                        ...TABULAR_NUMS,
                      }}
                    >
                      {item().endValue}
                    </Text>
                  </If>
                </View>
              )}
            </Each>
          </View>
        </If>
      }
    >
      <View style={{ paddingLeft: 40, paddingBottom: 24, paddingRight: 12, paddingTop: 8 }}>
        <Plot
          data={rows()}
          yScale={{ type: 'linear' }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          accessibilityLabel={title() || tr('Line chart')}
          crossLineStyle={{ width: 1, backgroundColor: withAlpha(C.text, 0.24) }}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          style={{ width: '100%', height: height() }}
        >
          <PlotGrid
            ticks={4}
            style={{ stroke: withAlpha(C.text, resolved().dark ? 0.08 : 0.065) }}
          />
          <PlotAxis
            placement="left"
            ticks={4}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingRight: 8,
            }}
          />
          <PlotAxis
            placement="bottom"
            format={(v: number) => str(rows()[Math.round(v)]?.[xKey()], '')}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingTop: 8,
            }}
          />
          <Each of={series()} key={(s) => s.key}>
            {(s) => {
              const yAccessor = (row: Record<string, unknown>) => Number(row[s().key] ?? 0);
              return (
                <>
                  <Area
                    y1={yAccessor}
                    y0={0}
                    curve={curve()}
                    backgroundStyle={{
                      backgroundImage: `linear-gradient(180deg, ${withAlpha(
                        s().color,
                        resolved().dark ? 0.22 : 0.14,
                      )} 0%, ${withAlpha(s().color, 0)} 100%)`,
                    }}
                  />
                  <Line
                    y={yAccessor}
                    curve={curve()}
                    hoverDotStyle={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: s().color,
                      borderWidth: 2,
                      borderColor: resolved().surfaces.sheet.background,
                    }}
                    style={{ stroke: s().color, strokeWidth: 2.25 }}
                  />
                </>
              );
            }}
          </Each>
        </Plot>
      </View>
    </ChartFrame>
  );
}

export function renderAreaChart(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const rawRows = () => parseRows(p().data);
  const series = () => parseSeries(p().series, theme, resolved());
  const stacked = () => Boolean(p().stacked);
  const rows = () => {
    const base = rawRows();
    const s = series();
    if (!stacked() || s.length <= 1) return base;
    return base.map((row) => {
      const next: Record<string, unknown> = { ...row };
      let running = 0;
      for (const item of s) {
        const y0 = running;
        running += Number(row[item.key] ?? 0) || 0;
        next[`__y0_${item.key}`] = y0;
        next[`__y1_${item.key}`] = running;
      }
      return next;
    });
  };
  const xKey = () => str(p().xKey, 'x');
  const title = () => str(p().title);
  const curve = () => resolveCurve(p().curve);
  const height = () => defaultChartHeight(p().height);
  const hoveredIdx = signal<number | null>(null);

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const row = rawRows()[idx];
    if (!row) return undefined;
    const heading = str(row[xKey()], `#${idx + 1}`);
    const entries = series().map((s) => ({
      label: s.label,
      value: formatNumberCompact(Number(row[s.key] ?? 0)),
      color: s.color,
    }));
    return <PlotTooltipCard theme={theme} heading={heading} entries={entries} />;
  };

  return (
    <ChartFrame
      ctx={ctx}
      theme={theme}
      title={title}
      empty={() => rows().length === 0 || series().length === 0}
      legend={series}
    >
      <View style={{ paddingLeft: 40, paddingBottom: 24, paddingRight: 12, paddingTop: 8 }}>
        <Plot
          data={rows()}
          yScale={{ type: 'linear' }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          accessibilityLabel={title() || tr('Area chart')}
          crossLineStyle={{ width: 1, backgroundColor: withAlpha(C.text, 0.24) }}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          style={{ width: '100%', height: height() }}
        >
          <PlotGrid
            ticks={4}
            style={{ stroke: withAlpha(C.text, resolved().dark ? 0.08 : 0.065) }}
          />
          <PlotAxis
            placement="left"
            ticks={4}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingRight: 8,
            }}
          />
          <PlotAxis
            placement="bottom"
            format={(v: number) => str(rows()[Math.round(v)]?.[xKey()], '')}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingTop: 8,
            }}
          />
          <Each of={series()} key={(s) => s.key}>
            {(s) => {
              const y1Accessor = (row: Record<string, unknown>) =>
                stacked() && series().length > 1
                  ? Number(row[`__y1_${s().key}`] ?? 0)
                  : Number(row[s().key] ?? 0);
              const y0Accessor =
                stacked() && series().length > 1
                  ? (row: Record<string, unknown>) => Number(row[`__y0_${s().key}`] ?? 0)
                  : 0;
              return (
                <>
                  <Area
                    y1={y1Accessor}
                    y0={y0Accessor}
                    curve={curve()}
                    backgroundStyle={{
                      backgroundImage: `linear-gradient(180deg, ${withAlpha(
                        s().color,
                        resolved().dark ? 0.3 : 0.22,
                      )} 0%, ${withAlpha(s().color, 0.02)} 100%)`,
                    }}
                  />
                  <Line
                    y={y1Accessor}
                    curve={curve()}
                    hoverDotStyle={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: s().color,
                      borderWidth: 2,
                      borderColor: resolved().surfaces.sheet.background,
                    }}
                    style={{ stroke: s().color, strokeWidth: 2.25 }}
                  />
                </>
              );
            }}
          </Each>
        </Plot>
      </View>
    </ChartFrame>
  );
}

export function renderBarChart(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const rows = () => parseRows(p().data);
  const explicitSeries = () => parseSeries(p().series, theme, resolved());
  const series = (): SeriesItem[] => {
    const s = explicitSeries();
    if (s.length > 0) return s;
    return [
      { key: 'value', label: tr('Value'), color: resolveSpecTone('accent', resolved()).solid },
    ];
  };
  const xKey = () => {
    if (typeof p().xKey === 'string' && p().xKey) return p().xKey as string;
    const first = rows()[0];
    if (first && 'label' in first) return 'label';
    return 'name';
  };
  const title = () => str(p().title);
  const stacked = () => Boolean(p().stacked);
  const showValues = () => Boolean(p().showValues);
  const height = () => defaultChartHeight(p().height);
  const hoveredIdx = signal<number | null>(null);
  const sharpCorners = () =>
    resolved().terminal || resolveThemeCornerRadius(resolved(), { kind: 'sheet' }) <= 0;

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const row = rows()[idx];
    if (!row) return undefined;
    const heading = str(row[xKey()], `#${idx + 1}`);
    const entries = series().map((s) => ({
      label: s.label,
      value: formatNumberCompact(Number(row[s.key] ?? 0)),
      color: s.color,
    }));
    return <PlotTooltipCard theme={theme} heading={heading} entries={entries} />;
  };

  return (
    <ChartFrame
      ctx={ctx}
      theme={theme}
      title={title}
      empty={() => rows().length === 0}
      legend={() => (series().length > 1 ? series() : [])}
    >
      <View style={{ paddingLeft: 40, paddingBottom: 24, paddingRight: 12, paddingTop: 8 }}>
        <Plot
          data={rows()}
          xScale={{ type: 'band', paddingInner: 0.28, paddingOuter: 0.14, groupPadding: 0.12 }}
          yScale={{ type: 'linear' }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          accessibilityLabel={title() || tr('Bar chart')}
          crossLineStyle={{ backgroundColor: withAlpha(C.text, resolved().dark ? 0.055 : 0.035) }}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          style={{ width: '100%', height: height() }}
        >
          <PlotGrid
            ticks={4}
            style={{ stroke: withAlpha(C.text, resolved().dark ? 0.08 : 0.065) }}
          />
          <PlotAxis
            placement="left"
            ticks={4}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingRight: 8,
            }}
          />
          <PlotAxis
            placement="bottom"
            format={(v: number) => str(rows()[Math.round(v)]?.[xKey()], '')}
            labelStyle={{
              ...captionTextStyle,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingTop: 8,
            }}
          />
          <Each of={series()} key={(s) => s.key}>
            {(s) => {
              const topHighlight = () =>
                shiftOklchLightness(s().color, resolved().dark ? 0.07 : 0.04);
              const baseTone = () =>
                shiftOklchLightness(s().color, resolved().dark ? -0.04 : -0.05);
              return (
                <Bar
                  value={(row: Record<string, unknown>) => Number(row[s().key] ?? 0)}
                  stack={stacked() ? 'total' : undefined}
                  cornerRadii={sharpCorners() ? 0 : { topLeft: 4, topRight: 4 }}
                  stagger={0.36}
                  inactiveOpacity={0.36}
                  label={
                    showValues()
                      ? (row: Record<string, unknown>) =>
                          formatNumberCompact(Number(row[s().key] ?? 0))
                      : undefined
                  }
                  labelStyle={
                    showValues()
                      ? {
                          ...captionTextStyle,
                          ...TABULAR_NUMS,
                          fontSize: resolved().typography.fontSizes.caption,
                          color: C.secondary,
                          paddingBottom: 4,
                        }
                      : undefined
                  }
                  backgroundStyle={{
                    backgroundImage: `linear-gradient(180deg, ${topHighlight()} 0%, ${baseTone()} 100%)`,
                  }}
                />
              );
            }}
          </Each>
        </Plot>
      </View>
    </ChartFrame>
  );
}

export function renderPieChart(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const palette = () => theme.palette();
  const slices = () =>
    parseRows(p().data)
      .map((row, idx) => ({
        label: str(row.label ?? row.name, tr('Slice {index}', { index: idx + 1 })),
        value: Math.max(0, Number(row.value ?? 0) || 0),
        color: resolveSemanticColor(row.color, palette()[idx % palette().length]!, resolved(), C),
      }))
      .filter((s) => s.value > 0);
  const total = () => slices().reduce((sum, s) => sum + s.value, 0);
  const title = () => str(p().title);
  const donut = () => p().donut !== false;
  const size = () => defaultChartHeight(p().height, 164);
  const hoveredIdx = signal<number | null>(null);

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const slice = slices()[idx];
    if (!slice) return undefined;
    const pct = total() > 0 ? `${Math.round((slice.value / total()) * 100)}%` : '0%';
    return (
      <PlotTooltipCard
        theme={theme}
        entries={[
          {
            label: slice.label,
            value: `${formatNumberCompact(slice.value)} (${pct})`,
            color: slice.color,
          },
        ]}
      />
    );
  };

  return (
    <ChartFrame ctx={ctx} theme={theme} title={title} empty={() => slices().length === 0}>
      <View
        style={{
          flexDirection: platform.idiom === 'phone' ? 'column' : 'row',
          alignItems: 'center',
          gap: 16,
        }}
      >
        <Plot
          data={slices()}
          colorScale={{
            type: 'ordinal',
            domain: slices().map((s) => s.label),
            range: slices().map((s) => s.color),
          }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          accessibilityLabel={title() || tr('Pie chart')}
          style={{ width: size(), height: size(), flexShrink: 0 }}
        >
          <Pie
            value="value"
            color="label"
            innerRadius={donut() ? '58%' : 0}
            outerRadius="92%"
            padAngle={0.03}
            cornerRadius={resolveThemeCornerRadius(resolved(), { kind: 'sheet' }) <= 0 ? 0 : 4}
          />
        </Plot>
        <View
          style={{
            flex: platform.idiom === 'phone' ? undefined : 1,
            alignSelf: platform.idiom === 'phone' ? 'stretch' : undefined,
            minWidth: 0,
            gap: 4,
          }}
        >
          <Each of={slices()} key={(s) => s.label}>
            {(s, idx) => {
              const pct = () =>
                total() > 0 ? `${Math.round((s().value / total()) * 100)}%` : '0%';
              const isActive = () => hoveredIdx() === idx();
              return (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                    ...continuousCorner(resolved(), 8),
                    backgroundColor: isActive()
                      ? withAlpha(C.text, resolved().dark ? 0.08 : 0.05)
                      : 'transparent',
                  }}
                >
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      minWidth: 0,
                      flex: 1,
                    }}
                  >
                    <StatusDot color={s().color} surface="group" />
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: isActive() ? C.text : C.secondary,
                        ...SINGLE_LINE_ELLIPSIS,
                        flex: 1,
                        minWidth: 0,
                      }}
                    >
                      {s().label}
                    </Text>
                  </View>
                  <Text
                    style={{
                      ...captionTextStyle,
                      ...TABULAR_NUMS,
                      color: isActive() ? C.text : C.muted,
                      fontWeight: FONT_WEIGHTS.medium,
                      flexShrink: 0,
                    }}
                  >
                    {`${formatNumberCompact(s().value)} · ${pct()}`}
                  </Text>
                </View>
              );
            }}
          </Each>
        </View>
      </View>
    </ChartFrame>
  );
}

export function renderScatterChart(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const xKey = () => str(p().xKey, 'x');
  const yKey = () => str(p().yKey, 'y');
  const labelKey = () => str(p().labelKey, 'label');
  const rows = () =>
    parseRows(p().data).filter((r) => {
      const xv = Number(r[xKey()]);
      const yv = Number(r[yKey()]);
      return Number.isFinite(xv) && Number.isFinite(yv);
    });
  const title = () => str(p().title);
  const color = () =>
    resolveSemanticColor(p().color, resolveSpecTone('accent', resolved()).solid, resolved(), C);
  const height = () => defaultChartHeight(p().height);
  const hoveredIdx = signal<number | null>(null);

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const row = rows()[idx];
    if (!row) return undefined;
    const label = str(row[labelKey()], `#${idx + 1}`);
    return (
      <PlotTooltipCard
        theme={theme}
        heading={label}
        entries={[
          { label: xKey(), value: formatNumberCompact(Number(row[xKey()])), color: color() },
          { label: yKey(), value: formatNumberCompact(Number(row[yKey()])), color: color() },
        ]}
      />
    );
  };

  return (
    <ChartFrame ctx={ctx} theme={theme} title={title} empty={() => rows().length === 0}>
      <View style={{ paddingLeft: 40, paddingBottom: 24, paddingRight: 12, paddingTop: 8 }}>
        <Plot
          data={rows()}
          x={(row: Record<string, unknown>) => Number(row[xKey()])}
          y={(row: Record<string, unknown>) => Number(row[yKey()])}
          xScale={{ type: 'linear' }}
          yScale={{ type: 'linear' }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          accessibilityLabel={title() || tr('Scatter chart')}
          style={{ width: '100%', height: height() }}
        >
          <PlotGrid
            ticks={4}
            style={{ stroke: withAlpha(C.text, resolved().dark ? 0.08 : 0.065) }}
          />
          <PlotAxis
            placement="left"
            ticks={4}
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingRight: 8,
            }}
          />
          <PlotAxis
            placement="bottom"
            labelStyle={{
              ...captionTextStyle,
              ...TABULAR_NUMS,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingTop: 8,
            }}
          />
          <Dot
            r={4.5}
            style={{
              fill: color(),
              stroke: resolved().surfaces.sheet.background,
              strokeWidth: 1.5,
            }}
          />
        </Plot>
      </View>
    </ChartFrame>
  );
}

export function renderHeatmap(ctx: SpecElementRenderContext, theme: ChartTheme): JSX.Element {
  const resolved = () => useResolvedTheme();
  const { colors: C, captionTextStyle, tr } = theme;
  const p = ctx.props;
  const xLabels = () => (Array.isArray(p().xLabels) ? (p().xLabels as unknown[]).map(String) : []);
  const yLabels = () => (Array.isArray(p().yLabels) ? (p().yLabels as unknown[]).map(String) : []);
  const cells = () => {
    const xs = xLabels();
    const ys = yLabels();
    const matrix = Array.isArray(p().values) ? (p().values as unknown[]) : [];
    const flat: Array<{ x: string; y: string; value: number }> = [];
    for (let r = 0; r < ys.length; r++) {
      const row = Array.isArray(matrix[r]) ? (matrix[r] as unknown[]) : [];
      for (let c = 0; c < xs.length; c++) {
        const val = Number(row[c] ?? 0);
        flat.push({
          x: xs[c]!,
          y: ys[r]!,
          value: Number.isFinite(val) ? val : 0,
        });
      }
    }
    return flat;
  };
  const range = () => {
    const list = cells();
    if (list.length === 0) return [0, 1] as [number, number];
    let min = list[0]!.value;
    let max = list[0]!.value;
    for (const c of list) {
      if (c.value < min) min = c.value;
      if (c.value > max) max = c.value;
    }
    return [min, max === min ? min + 1 : max] as [number, number];
  };
  const title = () => str(p().title);
  const color = () =>
    resolveSemanticColor(p().color, resolveSpecTone('accent', resolved()).solid, resolved(), C);
  const height = () => defaultChartHeight(p().height, Math.max(120, yLabels().length * 28));
  const hoveredIdx = signal<number | null>(null);

  const tooltip = () => {
    const idx = hoveredIdx();
    if (idx === null) return undefined;
    const cell = cells()[idx];
    if (!cell) return undefined;
    return (
      <PlotTooltipCard
        theme={theme}
        heading={`${cell.y} · ${cell.x}`}
        entries={[{ label: tr('Value'), value: formatNumberCompact(cell.value), color: color() }]}
      />
    );
  };

  return (
    <ChartFrame ctx={ctx} theme={theme} title={title} empty={() => cells().length === 0}>
      <View style={{ paddingLeft: 56, paddingBottom: 24, paddingRight: 8, paddingTop: 4 }}>
        <Plot
          data={cells()}
          x="x"
          y="y"
          xScale={{ type: 'band', domain: xLabels(), paddingInner: 0.08 }}
          yScale={{ type: 'band', domain: yLabels(), paddingInner: 0.08 }}
          colorScale={{
            type: 'sequential',
            domain: range(),
            range: [withAlpha(color(), 0.14), color()],
          }}
          motion={resolvePlotMotion()}
          appearGeneration={ctx.elementKey}
          tooltipContent={tooltip()}
          tooltipPlacement="pointer"
          tooltipOffset={12}
          onHoverChange={({ index }) => hoveredIdx.set(index)}
          accessibilityLabel={title() || tr('Heatmap')}
          style={{ width: '100%', height: height() }}
        >
          <PlotAxis
            placement="left"
            labelStyle={{
              ...captionTextStyle,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingRight: 8,
            }}
          />
          <PlotAxis
            placement="bottom"
            labelStyle={{
              ...captionTextStyle,
              fontSize: resolved().typography.fontSizes.caption,
              color: C.muted,
              paddingTop: 8,
            }}
          />
          <Cell
            color="value"
            cornerRadii={resolveThemeCornerRadius(resolved(), { kind: 'sheet' }) <= 0 ? 0 : 4}
          />
        </Plot>
      </View>
    </ChartFrame>
  );
}
