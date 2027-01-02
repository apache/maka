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

import { viewRuntimeContext } from './plugins/viewContext';
import { activityTitle, type ToolRendererLookup } from './toolActivityPresentation';
import { Canvas, computed, effect, PanResponder, platform, Scroll, signal, Text, View } from 'nsh';
import type { CanvasRenderingContext2D, JSX } from 'nsh';
import { Tab, Tabs } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { formatDuration } from './duration';
import { TokenCount } from './TokenCount';
import type { Row } from './history';
import { Icon, type IconName } from './Icon';
import type { ImagePreview } from './ImageThumbnail';
import { currentLocale, tr } from './locale';
import { mix, readable } from './look';
import { MessageRow, type MessageViewState } from './MessageRow';
import type { MessageSenders } from './messageSenders';
import { formatCompactCount, formatCount, formatDecimal } from './numberFormat';
import { RequestContextView } from './trajectory/RequestContextView';
import type { RequestContextLocator, RequestContextTab } from './trajectory/requestContextCore';
import type { RequestContextStore } from './trajectory/requestContextStore';
import { turnOutcome, type ToolRowTiming, type TurnPresentation } from './processGroups';
import type { ToolActivity } from './toolActivity';
import {
  type AgentHistoryRequest,
  type TrajectoryRange,
  type TrajectoryRecordKind,
  type TrajectorySelection,
  type TrajectoryTimeline,
  type TrajectoryTimelineSpan,
  type TrajectoryZoomAnchor,
  resolveToolTiming,
  trajectoryHitTest,
  trajectoryOverlaps,
  trajectoryRecordKind,
  trajectoryRequestThroughput,
  trajectorySelectionFromRange,
  trajectorySelectionRange,
  trajectoryTokenBreakdown,
  trajectoryZoom,
  trajectoryZoomAnchorFromRange,
  trajectoryZoomAnchorRange,
} from './trajectory';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  Tooltip,
  resolveChartSeriesColors,
  resolveFocusRingStyle,
  resolveInteractiveTransition,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const inputStyleOf = (t: ResolvedTheme) => ({
  fontSize: isTouchIdiom() ? 16 : FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : isTouchIdiom() ? 22 : 20,
});
const codeStyleOf = (t: ResolvedTheme) => ({
  fontFamily: 'monospace' as const,
  fontSize: FONT_SIZES.small,
  lineHeight: t.terminal ? 16 : 20,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};

type KindVisual = {
  label: string;
  fg: string;
  bg: string;
  bar: string;
};

function surfaceTint(base: string, color: string, amount: number): string {
  return platform.idiom === 'terminal' ? theme().colors.surface : mix(base, color, amount);
}

function badgeFg(color: string, bg: string): string {
  return platform.idiom === 'terminal' ? color : readable(color, bg, 4.5);
}

function semanticSeries() {
  const [, , violet, , , slate] = resolveChartSeriesColors(theme(), 'panel');
  const subtool = theme().terminal
    ? theme().colors.warning
    : mix(theme().colors.warning, theme().colors.muted, 0.25);
  return { violet: violet!, slate: slate!, subtool };
}

function kindLabel(kind: TrajectoryRecordKind | 'request'): string {
  switch (kind) {
    case 'user':
      return tr('User');
    case 'assistant':
      return tr('Assistant');
    case 'request':
      return tr('Model');
    case 'thinking':
      return tr('Thinking');
    case 'tool':
      return tr('Tool');
    case 'subtool':
      return tr('Subtool');
    case 'context':
      return tr('Context');
    case 'compaction':
      return tr('Compaction');
    case 'system':
      return tr('System');
    case 'failure':
      return tr('Error');
  }
}

function kindBarColor(
  kind: TrajectoryRecordKind | 'request',
  series: ReturnType<typeof semanticSeries>,
): string {
  switch (kind) {
    case 'user':
      return theme().colors.accent;
    case 'assistant':
    case 'request':
      return series.violet;
    case 'thinking':
      return series.slate;
    case 'tool':
      return theme().colors.warning;
    case 'subtool':
      return series.subtool;
    case 'context':
      return theme().colors.success;
    case 'compaction':
    case 'system':
      return theme().colors.secondary;
    case 'failure':
      return theme().colors.danger;
  }
}

function kindVisual(kind: TrajectoryRecordKind | 'request'): KindVisual {
  const dark = theme().dark;
  const base = theme().colors.background;
  const series = semanticSeries();
  const label = kindLabel(kind);
  const bar = kindBarColor(kind, series);

  const make = (fg: string, tintColor: string, amount: number) => {
    const bg = surfaceTint(base, tintColor, amount);
    return { label, fg: badgeFg(fg, bg), bg, bar };
  };

  switch (kind) {
    case 'user':
      return make(theme().colors.accentText, theme().colors.accent, dark ? 0.18 : 0.12);
    case 'assistant':
      return make(series.violet, series.violet, dark ? 0.18 : 0.12);
    case 'request':
      return make(series.violet, series.violet, dark ? 0.16 : 0.11);
    case 'thinking':
      return make(series.slate, series.slate, dark ? 0.18 : 0.12);
    case 'tool':
      return make(theme().colors.warning, theme().colors.warning, dark ? 0.18 : 0.13);
    case 'subtool':
      return make(series.subtool, theme().colors.warning, dark ? 0.12 : 0.08);
    case 'context':
      return make(theme().colors.success, theme().colors.success, dark ? 0.18 : 0.12);
    case 'compaction':
    case 'system':
      return {
        label,
        fg: badgeFg(theme().colors.secondary, theme().colors.surface),
        bg: theme().colors.surface,
        bar,
      };
    case 'failure':
      return make(theme().colors.danger, theme().colors.danger, dark ? 0.2 : 0.13);
  }
}

export function trajectoryRole(row: Row): string {
  return kindLabel(trajectoryRecordKind(row));
}

export function trajectoryLabel(row: Row, plugins: ToolRendererLookup | null): string {
  if (!row.tool?.call) return trajectoryRole(row);
  return activityTitle(row.tool.call, plugins) || row.tool.call.name || trajectoryRole(row);
}

const dimmedOpacity = () => (theme().dark ? 0.26 : 0.34);
const badgeColumnWidth = (desktop: boolean) => (desktop ? (isCjkLocale() ? 76 : 104) : 72);
const foldColumnWidth = (desktop: boolean) => (desktop ? 36 : 32);

function timeOfDay(value: number | undefined): string {
  if (value === undefined) return '';
  const date = new Date(value);
  return [date.getHours(), date.getMinutes(), date.getSeconds()]
    .map((part) => String(part).padStart(2, '0'))
    .join(':');
}

function timelineTime(value: number, milliseconds: boolean): string {
  const time = timeOfDay(value);
  return milliseconds ? time + '.' + String(Math.floor(value) % 1000).padStart(3, '0') : time;
}

const timestamp = (row: Row) => timeOfDay(row.timestamp);
const oneLine = (text: string) => text.slice(0, 300).replace(/\s+/g, ' ').trim();
const ellipsis = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

const isCjkLocale = () => /^(zh|ja|ko)/i.test(currentLocale());

function KindBadge(props: { kind(): TrajectoryRecordKind | 'request'; dimmed?: () => boolean }) {
  const visual = () => kindVisual(props.kind());
  const isTerminal = () => theme().terminal;
  const fg = () => (isTerminal() && props.dimmed?.() ? theme().colors.muted : visual().fg);
  return (
    <View
      style={{
        height: isTerminal() ? 16 : 19,
        paddingHorizontal: 5,
        borderRadius: resolveThemeNominalRadius(theme(), 4),
        backgroundColor: visual().bg,
        justifyContent: 'center',
        alignItems: 'center',
        maxWidth: '100%',
        flexShrink: 1,
      }}
    >
      <Text
        style={{
          fontSize: FONT_SIZES.caption,
          lineHeight: 16,
          fontWeight: FONT_WEIGHTS.semibold,
          color: fg(),
          ...ellipsis,
        }}
      >
        {visual().label}
      </Text>
    </View>
  );
}

function ToolbarPill(props: {
  icon: IconName;
  label(): string;
  tooltip?(): string;
  active?(): boolean;
  accent?(): boolean;
  disabled?(): boolean;
  onPress(): void;
}) {
  const pressed = () => Boolean(props.active?.());
  const accent = () => Boolean(props.accent?.());
  const disabled = () => Boolean(props.disabled?.());
  const bg = () => {
    if (accent())
      return surfaceTint(
        theme().surfaces.panel.background,
        theme().colors.accent,
        theme().dark ? 0.18 : 0.12,
      );
    if (pressed()) return theme().surfaces.panel.states.selected;
    return 'transparent';
  };
  const fg = () => {
    if (disabled()) return theme().colors.muted;
    if (accent()) return theme().colors.accentText;
    return pressed() ? theme().colors.text : theme().colors.secondary;
  };
  return (
    <Button
      emphasis="quiet"
      accessibilityLabel={props.tooltip?.() ?? props.label()}
      tooltip={renderTip(() => props.tooltip?.() ?? props.label())}
      selected={pressed()}
      disabled={disabled()}
      onPress={props.onPress}
      style={{
        minHeight: theme().terminal ? 16 : 22,
        height: theme().terminal ? 16 : 22,
        paddingHorizontal: 7,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), 5),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
        backgroundColor: bg(),
        opacity: disabled() ? 0.45 : 1,
      }}
      hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
      activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <Icon name={props.icon} size={12} color={fg()} />
      <Text
        style={{
          fontSize: FONT_SIZES.small,
          lineHeight: 16,
          fontWeight: pressed() || accent() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
          color: fg(),
          ...ellipsis,
        }}
      >
        {props.label()}
      </Text>
    </Button>
  );
}

export function TrajectoryToolbar(props: {
  capsuleInset: number;
  query(): string;
  search(value: string): void;
  durationMode(): boolean;
  toggleDurationMode(): void;
  allCollapsed(): boolean;
  canFold(): boolean;
  toggleAll(): void;
  canFoldSubcalls(): boolean;
  subcallsCollapsed(): boolean;
  toggleSubcalls(): void;
  hasOlder(): boolean;
  loadOlder(): Promise<boolean>;
  hasRange(): boolean;
  clearRange(): void;
}) {
  const loading = signal(false);
  const older = async () => {
    if (loading()) return;
    loading.set(true);
    try {
      await props.loadOlder();
    } finally {
      loading.set(false);
    }
  };
  const desktop = () => !theme().terminal;
  return (
    <View
      style={{
        marginTop: props.capsuleInset,
        flexDirection: 'row',
        alignItems: 'center',
        flexWrap: 'wrap',
        gap: 6,
        paddingHorizontal: 10,
        paddingVertical: desktop() ? 5 : 0,
        backgroundColor: theme().surfaces.panel.background,
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          flexWrap: 'wrap',
          gap: 2,
          flex: 1,
          minWidth: 0,
        }}
      >
        <ToolbarPill
          icon="activity"
          label={() => tr('Duration')}
          tooltip={() => tr('Use actual duration on timeline')}
          active={props.durationMode}
          onPress={props.toggleDurationMode}
        />
        <ToolbarPill
          icon={props.allCollapsed() ? 'right' : 'down'}
          label={() => tr('Timeline turns')}
          tooltip={() => (props.allCollapsed() ? tr('Expand all turns') : tr('Collapse all turns'))}
          active={props.allCollapsed}
          disabled={() => !props.canFold()}
          onPress={props.toggleAll}
        />
        <If when={props.canFoldSubcalls() || props.subcallsCollapsed()}>
          <ToolbarPill
            icon={props.subcallsCollapsed() ? 'right' : 'down'}
            label={() => tr('Subcalls')}
            tooltip={() =>
              props.subcallsCollapsed() ? tr('Expand all subcalls') : tr('Collapse all subcalls')
            }
            active={props.subcallsCollapsed}
            disabled={() => !props.canFoldSubcalls()}
            onPress={props.toggleSubcalls}
          />
        </If>
        <If when={props.hasOlder()}>
          <ToolbarPill
            icon="up"
            label={() => (loading() ? tr('Loading session history…') : tr('Load older records'))}
            disabled={loading}
            onPress={() => void older()}
          />
        </If>
        <If when={props.hasRange()}>
          <ToolbarPill
            icon="close"
            label={() => tr('Clear filter')}
            tooltip={() => tr('Clear timeline selection')}
            accent={() => true}
            onPress={props.clearRange}
          />
        </If>
      </View>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 5,
          height: desktop() ? 24 : 16,
          width: desktop() ? 216 : 160,
          maxWidth: '100%',
          paddingHorizontal: 7,
          borderRadius: resolveThemeNominalRadius(theme(), 6),
          backgroundColor: theme().colors.surface,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
        }}
      >
        <Icon name="search" size={12} color={theme().colors.muted} />
        <Input
          accessibilityLabel={tr('Search execution records')}
          placeholder={tr('Search loaded records…')}
          value={props.query()}
          onChange={({ value }) => props.search(value)}
          autoCapitalize="none"
          autoCorrect={false}
          style={{
            ...inputStyleOf(theme()),
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            flex: 1,
            minWidth: 0,
            height: desktop() ? 22 : 16,
            paddingHorizontal: 0,
            color: theme().colors.text,
            placeholderColor: theme().colors.muted,
            backgroundColor: 'transparent',
          }}
        />
        <If when={props.query().length > 0}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Clear search')}
            onPress={() => props.search('')}
            style={{
              width: 16,
              minHeight: 16,
              height: 16,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: resolveThemeNominalRadius(theme(), 4),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="close" size={11} color={theme().colors.muted} />
          </Button>
        </If>
      </View>
    </View>
  );
}

function firstTokenLatency(start: number | null | undefined, first: number | null | undefined) {
  if (start == null || first == null || first < start) return undefined;
  return formatDuration(first - start, 'milliseconds');
}

function spanTooltip(span: TrajectoryTimelineSpan): string {
  const parts: string[] = [kindLabel(span.kind)];
  if (span.timestamp != null) parts.push(timelineTime(span.timestamp, true));
  if (span.durationMs != null) parts.push(formatDuration(span.durationMs, 'milliseconds'));
  if (span.firstTokenMs != null) {
    parts.push(tr('First token latency') + ' ' + formatDuration(span.firstTokenMs, 'milliseconds'));
  }
  return parts.join(' · ');
}

function spanColor(
  span: TrajectoryTimelineSpan,
  series: ReturnType<typeof semanticSeries>,
): string {
  if (span.outcome === 'error') return theme().colors.danger;
  if (span.outcome === 'aborted') return theme().colors.warning;
  if (span.running) return theme().colors.muted;
  return kindBarColor(span.kind, series);
}

const LANE_TOP = [8, 22, 36] as const;
const TERMINAL_LANE_TOP = [2, 18, 34] as const;

function fillRoundRect(
  cx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const rr = Math.min(r, w / 2, h / 2);
  if (rr <= 0.5) {
    cx.fillRect(x, y, w, h);
    return;
  }
  cx.beginPath();
  cx.moveTo(x + rr, y);
  cx.lineTo(x + w - rr, y);
  cx.quadraticCurveTo(x + w, y, x + w, y + rr);
  cx.lineTo(x + w, y + h - rr);
  cx.quadraticCurveTo(x + w, y + h, x + w - rr, y + h);
  cx.lineTo(x + rr, y + h);
  cx.quadraticCurveTo(x, y + h, x, y + h - rr);
  cx.lineTo(x, y + rr);
  cx.quadraticCurveTo(x, y, x + rr, y);
  cx.closePath();
  cx.fill();
}

export function TrajectoryOverview(props: {
  timeline(): TrajectoryTimeline;
  selection(): TrajectorySelection | null;
  select(selection: TrajectorySelection | null): void;
  jump(key: string): void;
  selectedKey(): string | null;
  searchMatches(): ReadonlySet<string> | null;
}) {
  const desktop = () => !theme().terminal;
  const trackHeight = () => (desktop() ? 52 : 48);
  const zoom = signal<TrajectoryZoomAnchor | null>(null);
  const drag = signal<TrajectoryRange | null>(null);
  const focusedKey = signal<string | null>(null);
  const width = signal(0);
  let left = 0;
  let anchorPageX: number | undefined;
  let anchorLocalX = 0;
  let anchorLocalY = 0;
  let dragged = false;
  let dragWindow: TrajectoryRange | undefined;
  let lastMode = props.timeline().mode;

  effect(() => {
    const mode = props.timeline().mode;
    if (mode !== lastMode) {
      lastMode = mode;
      zoom.set(null);
      focusedKey.set(null);
    }
  });

  const domain = () => props.timeline().domain;
  const resolvedSelection = computed(() =>
    trajectorySelectionRange(props.timeline(), props.selection()),
  );
  const window = computed(() => {
    const all = domain();
    if (!all) return null;
    return trajectoryZoomAnchorRange(props.timeline(), zoom()) ?? all;
  });
  const span = () => Math.max(1e-6, window()!.end - window()!.start);
  const activeRange = () => drag() ?? resolvedSelection();
  const x = (value: number) =>
    Math.min(width(), Math.max(0, ((value - window()!.start) / span()) * width()));

  const zoomBy = (factor: number) => {
    const timeline = props.timeline();
    const all = timeline.domain;
    const view = window();
    if (!all || !view) return;
    const focus = factor < 1 ? (resolvedSelection() ?? view) : view;
    const size =
      factor < 1 ? Math.min(span() / 2, Math.max(1, focus.end - focus.start)) : span() * factor;
    const next = trajectoryZoom(all, (focus.start + focus.end) / 2, size);
    zoom.set(trajectoryZoomAnchorFromRange(timeline, next));
  };

  const visibleSpans = computed(() => {
    const view = window();
    if (!view) return [];
    return props.timeline().spans.filter((item) => trajectoryOverlaps(view, item.start, item.end));
  });

  const visibleBoundaries = computed(() => {
    const view = window();
    if (!view) return [];
    return props.timeline().turnBoundaries.filter((b) => b.at > view.start && b.at < view.end);
  });

  const hitTest = (localX: number, localY: number): TrajectoryTimelineSpan | null => {
    const view = window();
    if (!view) return null;
    return trajectoryHitTest(
      visibleSpans(),
      view,
      width(),
      props.timeline().mode,
      localX,
      localY,
      trackHeight(),
    );
  };

  const updateDrag = (pageX: number) => {
    const view = dragWindow;
    if (anchorPageX === undefined || !view || width() <= 0) return;
    const at = (position: number) => {
      const ratio = Math.max(0, Math.min(1, (position - left) / width()));
      const raw = view.start + ratio * (view.end - view.start);
      return props.timeline().mode === 'duration' ? Math.round(raw) : raw;
    };
    drag.set({ start: at(Math.min(anchorPageX, pageX)), end: at(Math.max(anchorPageX, pageX)) });
  };

  const pan = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, gesture) =>
      Math.abs(gesture.dx) >= 5 && Math.abs(gesture.dx) >= Math.abs(gesture.dy),
    onPanResponderGrant: (event) => {
      anchorPageX = event.pageX;
      anchorLocalX = event.locationX;
      anchorLocalY = event.locationY;
      left = event.pageX - event.locationX;
      dragged = false;
      dragWindow = window() ?? undefined;
    },
    onPanResponderMove: (event, gesture) => {
      if (!dragged && Math.abs(gesture.dx) >= 5) dragged = true;
      if (dragged) updateDrag(event.pageX);
    },
    onPanResponderRelease: (event) => {
      if (dragged) {
        updateDrag(event.pageX);
        const range = drag();
        drag.set(null);
        if (range && range.end > range.start) {
          props.select(trajectorySelectionFromRange(props.timeline(), range));
        }
      } else {
        drag.set(null);
        const hit = hitTest(anchorLocalX, anchorLocalY);
        if (hit) {
          focusedKey.set(hit.key);
          props.jump(hit.key);
        }
      }
      dragged = false;
    },
    onPanResponderTerminate: () => {
      drag.set(null);
      dragged = false;
    },
  });

  const isZoomed = () => {
    const all = domain();
    const view = window();
    return Boolean(all && view && view.end - view.start < all.end - all.start);
  };

  const stepFocus = (delta: number) => {
    const items = visibleSpans();
    if (items.length === 0) return;
    const current = focusedKey() ?? props.selectedKey();
    const index = current ? items.findIndex((item) => item.key === current) : -1;
    const next =
      index < 0
        ? delta > 0
          ? 0
          : items.length - 1
        : Math.max(0, Math.min(items.length - 1, index + delta));
    focusedKey.set(items[next]!.key);
  };

  const laneLabels = () => [tr('User'), tr('Model'), tr('Tool')];
  const trackLabel = computed(() => {
    const key = focusedKey();
    if (!key) return tr('Trajectory');
    const item = visibleSpans().find((span) => span.key === key);
    return item ? `${tr('Trajectory')}: ${spanTooltip(item)}` : tr('Trajectory');
  });

  const drawTimeline = (cx: CanvasRenderingContext2D) => {
    const w = width();
    const h = trackHeight();
    const view = window();
    if (w <= 0 || !view) return;
    const lw = theme().geometry.lineWidth;
    const laneTop = desktop() ? LANE_TOP : TERMINAL_LANE_TOP;
    const bh = desktop() ? 8 : 12;

    cx.globalAlpha = 0.6;
    cx.fillStyle = theme().colors.lineSoft;
    cx.fillRect(0, desktop() ? 18 : 16, w, lw);
    cx.fillRect(0, desktop() ? 33 : 32, w, lw);

    cx.globalAlpha = 1;
    cx.fillStyle = theme().colors.line;
    for (const boundary of visibleBoundaries()) {
      cx.fillRect(x(boundary.at), 0, lw, h);
    }

    const range = activeRange();
    if (range !== null && trajectoryOverlaps(view, range.start, range.end)) {
      const sx = x(range.start);
      const ex = x(range.end);
      const sw = Math.max(2, ex - sx);
      cx.fillStyle = theme().colors.accent;
      cx.globalAlpha = 0.16;
      cx.fillRect(sx, 0, sw, h);
      cx.globalAlpha = 0.8;
      cx.fillRect(sx, 0, 1.5, h);
      cx.fillRect(Math.max(0, sx + sw - 1.5), 0, 1.5, h);
    }

    const gap = props.timeline().mode === 'sequence' ? 1 : 0;
    const matches = props.searchMatches();
    const selKey = props.selectedKey();
    const focKey = focusedKey();
    const barRadius = desktop() ? resolveThemeNominalRadius(theme(), 2) : 0;
    const series = semanticSeries();

    for (const item of visibleSpans()) {
      const bx = Math.min(Math.max(0, w - 3), x(item.start));
      const bw = Math.max(3, x(item.end) - bx - gap);
      const by = laneTop[item.lane];
      const isSelected = selKey === item.key;
      const isFocused = focKey === item.key;
      const isDimmed =
        (range !== null && !trajectoryOverlaps(range, item.start, item.end)) ||
        (matches !== null && !matches.has(item.key));

      cx.globalAlpha = isSelected || isFocused ? 1 : isDimmed ? 0.22 : 0.88;
      cx.fillStyle = spanColor(item, series);
      fillRoundRect(cx, bx, by, bw, bh, barRadius);

      if (item.firstToken != null && item.firstToken > item.start) {
        const tw = Math.min(bw, Math.max(0, x(item.firstToken) - bx));
        if (tw > 0.5) {
          cx.globalAlpha = 0.45;
          cx.fillStyle = theme().colors.surface;
          cx.fillRect(bx, by, tw, bh);
        }
      }

      if (isSelected || isFocused) {
        cx.globalAlpha = 1;
        cx.strokeStyle = theme().colors.text;
        cx.lineWidth = 1;
        cx.strokeRect(bx + 0.5, by + 0.5, Math.max(1, bw - 1), bh - 1);
      }
    }
    cx.globalAlpha = 1;
  };

  return (
    <If when={window() !== null}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'stretch',
          height: desktop() ? 52 : 48,
          backgroundColor: theme().colors.surface,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
        }}
      >
        <View
          style={{
            width: desktop() ? 48 : 56,
            borderRightWidth: theme().geometry.lineWidth,
            borderRightColor: theme().colors.lineSoft,
            paddingRight: desktop() ? 6 : 8,
            paddingVertical: desktop() ? 5 : 0,
            justifyContent: desktop() ? 'space-around' : 'flex-start',
            alignItems: 'flex-end',
          }}
        >
          <Each of={laneLabels()} key={(label) => label}>
            {(label) => (
              <Text
                style={{
                  fontSize: desktop() ? 10 : 12,
                  lineHeight: desktop() ? 11 : 16,
                  height: desktop() ? undefined : 16,
                  color: theme().colors.muted,
                  ...ellipsis,
                }}
              >
                {label()}
              </Text>
            )}
          </Each>
        </View>
        <View
          focusable
          accessibilityLabel={trackLabel()}
          onLayout={({ bounds }) => width.set(bounds.size.width)}
          onBlur={() => focusedKey.set(null)}
          onKeyDown={(event) => {
            if (event.key === 'ArrowLeft') {
              stepFocus(-1);
            } else if (event.key === 'ArrowRight') {
              stepFocus(1);
            } else if (event.key === 'Enter' || event.key === ' ') {
              const key = focusedKey() ?? props.selectedKey();
              if (key) props.jump(key);
            } else if (event.key === 'Escape' && props.selection() !== null) {
              props.select(null);
            }
          }}
          {...pan.panHandlers}
          style={{
            position: 'relative',
            flex: 1,
            minWidth: 0,
            overflow: 'hidden',
            cursor: desktop() ? 'crosshair' : 'default',
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Canvas
            accessibilityElementsHidden
            style={[
              { position: 'absolute', left: 0, top: 0, width: width(), height: trackHeight() },
              { pointerEvents: 'none' },
            ]}
            draw={drawTimeline}
          />
        </View>
        <If when={props.timeline().spans.length > 2}>
          <View
            style={{
              width: desktop() ? (isZoomed() ? 64 : 44) : isZoomed() ? 72 : 48,
              borderLeftWidth: theme().geometry.lineWidth,
              borderLeftColor: theme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 2,
              paddingHorizontal: 3,
            }}
          >
            <If when={isZoomed()}>
              <Button
                emphasis="quiet"
                accessibilityLabel={tr('Reset timeline zoom')}
                tooltip={renderTip(() => tr('Reset timeline zoom'))}
                onPress={() => zoom.set(null)}
                style={{
                  width: 18,
                  minHeight: 18,
                  height: 18,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 4),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Icon name="refresh" size={11} color={theme().colors.secondary} />
              </Button>
            </If>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Zoom out timeline')}
              tooltip={renderTip(() => tr('Zoom out timeline'))}
              disabled={!isZoomed()}
              onPress={() => zoomBy(2)}
              style={{
                width: 18,
                minHeight: 18,
                height: 18,
                paddingHorizontal: 0,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                alignItems: 'center',
                justifyContent: 'center',
                opacity: isZoomed() ? 1 : 0.35,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="minus" size={11} color={theme().colors.secondary} />
            </Button>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Zoom in timeline')}
              tooltip={renderTip(() => tr('Zoom in timeline'))}
              disabled={span() <= 2}
              onPress={() => zoomBy(0.5)}
              style={{
                width: 18,
                minHeight: 18,
                height: 18,
                paddingHorizontal: 0,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                alignItems: 'center',
                justifyContent: 'center',
                opacity: span() <= 2 ? 0.35 : 1,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="plus" size={11} color={theme().colors.secondary} />
            </Button>
          </View>
        </If>
      </View>
    </If>
  );
}

export function TrajectoryTurn(props: {
  turn(): TurnPresentation;
  turnIndex(): number;
  recordCount(): number;
  opening(): Row | undefined;
  collapsed(): boolean;
  canFold(): boolean;
  active(): boolean;
  dimmed(): boolean;
  toggle(): void;
}) {
  const title = () => {
    const opening = props.opening();
    const text = opening?.role === 'user' ? oneLine(opening.text) : '';
    return text || timeOfDay(props.turn().timing?.startedAt) || tr('Execution turn');
  };
  const outcome = () => turnOutcome(props.turn());
  const statusColor = () => {
    const state = outcome();
    if (state === 'failed') return theme().colors.danger;
    if (state === 'aborted') return theme().colors.warning;
    if (state === 'completed') return theme().colors.success;
    return props.turn().active ? theme().colors.accent : theme().colors.muted;
  };
  const statusLabel = () => {
    const state = outcome();
    if (state === 'failed') return tr('Failed');
    if (state === 'aborted') return tr('Stopped');
    if (state === 'completed') return tr('Completed');
    return props.turn().active ? tr('Working…') : '';
  };
  const durationLabel = () => {
    const time = props.turn().timing;
    return time?.finished ? formatDuration(time.finished.at - time.startedAt, 'tenths') : '';
  };
  const turnNum = () => props.turnIndex();
  const active = () => props.active();
  const desktop = () => !theme().terminal;
  const dimText = () => !desktop() && props.dimmed();

  return (
    <View
      style={{
        position: 'relative',
        marginTop: turnNum() > 1 ? (desktop() ? 6 : 0) : 0,
        borderTopWidth: turnNum() > 1 ? (desktop() ? 2 : 1) : 0,
        borderTopColor: theme().colors.line,
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
        backgroundColor: theme().colors.surface,
        opacity: desktop() && props.dimmed() ? dimmedOpacity() : 1,
      }}
    >
      <If when={active()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 2,
            backgroundColor: theme().colors.accent,
          }}
        />
      </If>
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('Turn {n}', { n: turnNum() }) + ' · ' + title()}
        disabled={!props.canFold()}
        onPress={props.toggle}
        style={{
          minHeight: desktop() ? 28 : 16,
          height: desktop() ? 28 : 16,
          paddingLeft: 10,
          paddingRight: 12,
          paddingVertical: 0,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 7,
          backgroundColor: 'transparent',
          borderRadius: 0,
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <If when={props.canFold()}>
          <Icon
            name={props.collapsed() ? 'right' : 'down'}
            size={12}
            color={theme().colors.muted}
          />
        </If>
        <View
          style={{
            height: desktop() ? 18 : 16,
            paddingHorizontal: 5,
            borderRadius: resolveThemeNominalRadius(theme(), 4),
            backgroundColor: active()
              ? surfaceTint(
                  theme().colors.surface,
                  theme().colors.accent,
                  theme().dark ? 0.22 : 0.14,
                )
              : theme().colors.raised,
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Text
            style={{
              ...codeStyleOf(theme()),
              fontSize: FONT_SIZES.micro,
              lineHeight: desktop() ? 13 : 16,
              fontWeight: FONT_WEIGHTS.semibold,
              color: dimText()
                ? theme().colors.muted
                : active()
                  ? theme().colors.accentText
                  : theme().colors.secondary,
            }}
          >
            {tr('Turn {n}', { n: turnNum() })}
          </Text>
        </View>
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            fontWeight: FONT_WEIGHTS.medium,
            color: dimText() ? theme().colors.muted : theme().colors.text,
            flex: 1,
            minWidth: 0,
            ...ellipsis,
          }}
        >
          {title()}
        </Text>
        <If when={props.collapsed() && props.recordCount() > 0}>
          <Text
            style={{
              fontSize: FONT_SIZES.caption,
              lineHeight: 16,
              color: theme().colors.muted,
              flexShrink: 0,
            }}
          >
            {'… ' + tr('{count} records', { count: props.recordCount() })}
          </Text>
        </If>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <If when={statusLabel().length > 0}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: dimText() ? theme().colors.muted : statusColor(),
                }}
              />
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 16,
                  color: dimText()
                    ? theme().colors.muted
                    : outcome() === 'failed'
                      ? theme().colors.danger
                      : theme().colors.muted,
                }}
              >
                {statusLabel()}
              </Text>
            </View>
          </If>
          <If when={durationLabel().length > 0}>
            <Text
              style={{
                ...codeStyleOf(theme()),
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: theme().colors.muted,
              }}
            >
              {durationLabel()}
            </Text>
          </If>
        </View>
      </Button>
    </View>
  );
}

const requestLabel = (request: AgentHistoryRequest, index?: number) => {
  if (index != null) {
    return request.purpose === 'summary'
      ? tr('Compaction #{n}', { n: index })
      : tr('Request #{n}', { n: index });
  }
  return request.purpose === 'summary' ? tr('Compaction request') : tr('Model request');
};

function requestStatus(request: AgentHistoryRequest): string {
  switch (request.retry?.kind) {
    case 'scheduled':
      return tr('Retry at {time}', { time: timeOfDay(request.retry.at) });
    case 'started':
      return tr('Retried');
    case 'cancelled':
      return tr('Retry cancelled');
  }
  switch (request.finished?.outcome) {
    case 'success':
      return tr('Completed');
    case 'error':
      return tr('Failed');
    case 'aborted':
      return tr('Stopped');
    case 'unknown':
      return tr('Unknown');
    default:
      return request.startedAt == null ? tr('Input recorded') : tr('Working…');
  }
}

function requestDotColor(request: AgentHistoryRequest): string {
  if (request.retry?.kind === 'scheduled' || request.retry?.kind === 'started')
    return theme().colors.warning;
  switch (request.finished?.outcome) {
    case 'success':
      return theme().colors.success;
    case 'error':
      return theme().colors.danger;
    case 'aborted':
      return theme().colors.warning;
    case 'unknown':
      return theme().colors.muted;
    default:
      return theme().colors.accent;
  }
}

export function TrajectoryRequest(props: {
  request(): AgentHistoryRequest;
  requestIndex(): number;
  selected(): boolean;
  activeTurn(): boolean;
  dimmed(): boolean;
  hasFoldColumn(): boolean;
  select(): void;
  onDoubleSelect?(): void;
}) {
  const desktop = () => !theme().terminal;
  let lastPressAt = 0;
  const isError = () => props.request().finished?.outcome === 'error';
  const badgeWidth = () => badgeColumnWidth(desktop());
  const dimText = () => !desktop() && props.dimmed() && !props.selected();

  const tokenSummary = () => {
    const usage = props.request().finished?.usage;
    if (!usage) return '';
    const parts: string[] = [];
    if (usage.input_tokens != null) parts.push('↑' + formatCompactCount(usage.input_tokens));
    if (usage.output_tokens != null) parts.push('↓' + formatCompactCount(usage.output_tokens));
    return parts.join(' ');
  };

  const timingSummary = () => {
    const { startedAt, firstTokenAt, finished } = props.request();
    const parts: string[] = [];
    const ttft = firstTokenLatency(startedAt, firstTokenAt);
    if (ttft) parts.push('TTFT ' + ttft);
    if (startedAt != null && finished) {
      parts.push(formatDuration(Math.max(0, finished.at - startedAt), 'tenths'));
    } else if (!finished) {
      parts.push(requestStatus(props.request()));
    }
    return parts.join(' · ');
  };

  const selectedBg = () =>
    desktop()
      ? surfaceTint(
          theme().colors.background,
          isError() ? theme().colors.danger : theme().colors.accent,
          theme().dark ? 0.14 : 0.08,
        )
      : theme().colors.raised;

  return (
    <View
      style={{
        position: 'relative',
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
        backgroundColor: props.selected() ? selectedBg() : theme().colors.background,
        opacity: desktop() && props.dimmed() && !props.selected() ? dimmedOpacity() : 1,
      }}
    >
      <If when={props.activeTurn() && !props.selected()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 2,
            backgroundColor: desktop()
              ? surfaceTint(
                  theme().colors.background,
                  theme().colors.accent,
                  theme().dark ? 0.45 : 0.35,
                )
              : theme().colors.accent,
          }}
        />
      </If>
      <If when={props.selected()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 3,
            backgroundColor: isError() ? theme().colors.danger : theme().colors.accent,
          }}
        />
      </If>
      <Button
        emphasis="quiet"
        pressScale="none"
        accessibilityLabel={tr('Inspect model request {model}', { model: props.request().modelId })}
        selected={props.selected()}
        onPress={() => {
          const now = Date.now();
          if (props.onDoubleSelect && now - lastPressAt < 340) {
            lastPressAt = 0;
            props.onDoubleSelect();
            return;
          }
          lastPressAt = now;
          props.select();
        }}
        style={{
          minHeight: desktop() ? 24 : 16,
          height: desktop() ? 24 : 16,
          width: '100%',
          borderRadius: 0,
          paddingLeft: 10 + (props.hasFoldColumn() ? foldColumnWidth(desktop()) + 4 : 0),
          paddingVertical: 0,
          paddingRight: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          backgroundColor: 'transparent',
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <View
          style={{
            width: badgeWidth(),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-end',
            gap: 5,
            flexShrink: 0,
          }}
        >
          <View
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              backgroundColor: dimText() ? theme().colors.muted : requestDotColor(props.request()),
              flexShrink: 0,
            }}
          />
          <Text
            style={{
              ...codeStyleOf(theme()),
              fontSize: FONT_SIZES.micro,
              lineHeight: desktop() ? 13 : 16,
              color: dimText()
                ? theme().colors.muted
                : isError()
                  ? theme().colors.danger
                  : theme().colors.muted,
              flexShrink: 1,
              minWidth: 0,
              ...ellipsis,
            }}
          >
            {requestLabel(props.request(), props.requestIndex())}
          </Text>
        </View>
        <View
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Text
            style={{
              ...codeStyleOf(theme()),
              fontSize: FONT_SIZES.caption,
              lineHeight: 16,
              color: dimText() ? theme().colors.muted : theme().colors.secondary,
              flexShrink: 1,
              minWidth: 0,
              ...ellipsis,
            }}
          >
            {props.request().modelId}
          </Text>
          <If when={Boolean(props.request().finished?.diagnostic)}>
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: dimText()
                  ? theme().colors.muted
                  : isError()
                    ? theme().colors.danger
                    : theme().colors.warning,
                flex: 1,
                minWidth: 0,
                ...ellipsis,
              }}
            >
              {oneLine(props.request().finished!.diagnostic!)}
            </Text>
          </If>
        </View>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}>
          <If when={tokenSummary().length > 0}>
            <Text
              style={{
                ...codeStyleOf(theme()),
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: theme().colors.muted,
              }}
            >
              {tokenSummary()}
            </Text>
          </If>
          <If when={timingSummary().length > 0}>
            <Text
              style={{
                ...codeStyleOf(theme()),
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: dimText()
                  ? theme().colors.muted
                  : isError()
                    ? theme().colors.danger
                    : theme().colors.muted,
              }}
            >
              {timingSummary()}
            </Text>
          </If>
        </View>
      </Button>
    </View>
  );
}

type InspectorTab = { id: string; label: string };

function Inspector(props: {
  kind?: () => TrajectoryRecordKind | 'request';
  title(): string;
  subtitle?(): string;
  subtitleColor?(): string;
  headerExtra?: () => JSX.Element | undefined;
  expanded?: () => boolean;
  onToggleExpand?: () => void;
  tabs?: () => InspectorTab[];
  activeTab?: () => string;
  onSelectTab?: (id: string) => void;
  unpaddedBody?: () => boolean;
  close(): void;
  children: JSX.Element;
}) {
  const desktop = () => !theme().terminal;
  return (
    <View
      style={{
        flex: 1,
        flexDirection: 'column',
        minHeight: 0,
        minWidth: 0,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          height: desktop() ? 38 : 24,
          paddingLeft: 12,
          paddingRight: 8,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
          flexShrink: 0,
        }}
      >
        <If when={props.kind !== undefined}>
          <KindBadge kind={props.kind!} />
        </If>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: 18,
            fontWeight: FONT_WEIGHTS.semibold,
            ...ellipsis,
            color: theme().colors.text,
            flex: 1,
            minWidth: 0,
          }}
        >
          {props.title()}
        </Text>
        {props.headerExtra?.()}
        <If when={Boolean(props.subtitle?.())}>
          <Text
            style={{
              ...codeStyleOf(theme()),
              fontSize: FONT_SIZES.caption,
              lineHeight: 16,
              color: props.subtitleColor?.() ?? theme().colors.muted,
              flexShrink: 0,
            }}
          >
            {props.subtitle?.()}
          </Text>
        </If>
        <If when={Boolean(props.onToggleExpand && desktop())}>
          <IconButton
            icon={props.expanded?.() ? 'minimize' : 'expand'}
            label={
              props.expanded?.()
                ? tr('Return to docked view (Esc)')
                : tr('Expand context drawer (E)')
            }
            onPress={() => props.onToggleExpand?.()}
          />
        </If>
        <IconButton
          emphasis="quiet"
          size="sm"
          icon="close"
          label={tr('Close record details')}
          onPress={props.close}
        />
      </View>
      <If when={Boolean(props.tabs && props.tabs().length > 0)}>
        <Tabs
          orientation="horizontal"
          indicatorStyle={{
            bottom: 0,
            height: 2,
            marginHorizontal: 8,
            borderRadius: 1,
            backgroundColor: theme().colors.accent,
          }}
          style={{
            flexDirection: 'row',
            alignItems: 'stretch',
            height: desktop() ? 32 : 20,
            paddingHorizontal: 8,
            gap: 2,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.lineSoft,
          }}
        >
          <Each of={props.tabs!()} key={(tab) => tab.id}>
            {(tab) => {
              const active = () => props.activeTab?.() === tab().id;
              return (
                <Tab
                  selected={active()}
                  accessibilityLabel={tab().label}
                  onPress={() => props.onSelectTab?.(tab().id)}
                  style={{
                    paddingHorizontal: 9,
                    justifyContent: 'center',
                    alignItems: 'center',
                    borderRadius: 0,
                    ...resolveInteractiveTransition(theme()),
                    backgroundColor: 'transparent',
                  }}
                  hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                  activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                  focusVisibleStyle={resolveFocusRingStyle(theme())}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                      color: active() ? theme().colors.accentText : theme().colors.muted,
                    }}
                  >
                    {tab().label}
                  </Text>
                </Tab>
              );
            }}
          </Each>
        </Tabs>
      </If>
      <If
        when={Boolean(props.unpaddedBody?.())}
        else={
          <Scroll style={{ flex: 1, minHeight: 0 }}>
            <View style={{ padding: 12, gap: 10 }}>{props.children}</View>
          </Scroll>
        }
      >
        <View style={{ flex: 1, flexDirection: 'column', minHeight: 0, minWidth: 0 }}>
          {props.children}
        </View>
      </If>
    </View>
  );
}

function MetricRow(props: { label: string; value: string | number; accent?: string }) {
  return (
    <View
      style={{
        flexDirection: 'row',
        justifyContent: 'space-between',
        alignItems: 'center',
        gap: 12,
        paddingVertical: 3,
      }}
    >
      <Text style={{ fontSize: FONT_SIZES.small, lineHeight: 16, color: theme().colors.muted }}>
        {props.label}
      </Text>
      <If
        when={typeof props.value === 'number'}
        else={
          <Text
            style={{
              ...codeStyleOf(theme()),
              fontSize: FONT_SIZES.small,
              lineHeight: 16,
              color: props.accent ?? theme().colors.text,
              userSelect: 'text',
            }}
          >
            {props.value}
          </Text>
        }
      >
        <TokenCount
          label={props.label}
          value={props.value as number}
          style={{
            ...codeStyleOf(theme()),
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            color: props.accent ?? theme().colors.text,
          }}
        />
      </If>
    </View>
  );
}

function InspectorSection(props: { title: string; children: JSX.Element }) {
  return (
    <View
      style={{
        padding: 10,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        backgroundColor: theme().colors.surface,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        gap: 4,
      }}
    >
      <Text
        style={{
          fontSize: FONT_SIZES.caption,
          lineHeight: 16,
          fontWeight: FONT_WEIGHTS.semibold,
          color: theme().colors.secondary,
          marginBottom: 2,
        }}
      >
        {props.title}
      </Text>
      {props.children}
    </View>
  );
}

export function TrajectoryRequestInspector(props: {
  sessionId: string;
  request(): AgentHistoryRequest;
  requestIndex?(): number;
  locator(): RequestContextLocator | null;
  contextStore: RequestContextStore;
  activeTab(): RequestContextTab;
  onSelectTab(tab: RequestContextTab): void;
  expanded(): boolean;
  onToggleExpand(): void;
  previewImage?: (image: ImagePreview) => void;
  close(): void;
}) {
  const tabs = () => [
    { id: 'overview', label: tr('Overview') },
    { id: 'context', label: tr('Context') },
  ];
  const cachedOverview = computed(() => props.contextStore.cachedOverviewFor(props.locator()));
  const fidelity = () =>
    props.activeTab() === 'context'
      ? (props.contextStore.overview()?.fidelity ?? cachedOverview()?.fidelity ?? null)
      : (cachedOverview()?.fidelity ?? null);
  const timingRows = computed(() => {
    const { startedAt, firstTokenAt, finished } = props.request();
    const totalMs =
      startedAt != null && finished ? Math.max(0, finished.at - startedAt) : undefined;
    const ttftMs =
      startedAt != null && firstTokenAt != null && firstTokenAt >= startedAt
        ? firstTokenAt - startedAt
        : undefined;
    const genMs =
      firstTokenAt != null && finished && finished.at >= firstTokenAt
        ? finished.at - firstTokenAt
        : undefined;
    const speed = trajectoryRequestThroughput(finished);
    const throughput =
      speed != null ? tr('{speed} tok/s', { speed: formatDecimal(speed, 1, 1) }) : undefined;

    return [
      {
        label: tr('Started at'),
        value: startedAt == null ? undefined : timelineTime(startedAt, true),
      },
      {
        label: tr('Finished at'),
        value: finished ? timelineTime(finished.at, true) : undefined,
      },
      {
        label: tr('Duration'),
        value: totalMs != null ? formatDuration(totalMs, 'milliseconds') : undefined,
      },
      {
        label: tr('First token latency'),
        value: ttftMs != null ? formatDuration(ttftMs, 'milliseconds') : undefined,
      },
      {
        label: tr('Generation'),
        value: genMs != null ? formatDuration(genMs, 'milliseconds') : undefined,
      },
      { label: tr('Throughput'), value: throughput },
    ].filter((row): row is { label: string; value: string } => row.value !== undefined);
  });

  const usageRows = computed(() => {
    const { estimatedInputTokens, contextWindow, inputLimit, finished } = props.request();
    const usage = finished?.usage;
    return [
      { label: tr('Input tokens'), value: usage?.input_tokens },
      { label: tr('Cache read tokens'), value: usage?.cache_read_tokens },
      { label: tr('Cache write tokens'), value: usage?.cache_write_tokens },
      { label: tr('Output tokens'), value: usage?.output_tokens },
      { label: tr('Reasoning tokens'), value: usage?.reasoning_tokens },
      { label: tr('Estimated input tokens'), value: estimatedInputTokens },
      { label: tr('Context window (tokens)'), value: contextWindow },
      { label: tr('Effective input limit'), value: inputLimit },
    ].filter((row): row is { label: string; value: number } => row.value != null);
  });

  const tokenBarSegments = computed(() => {
    const { violet, slate } = semanticSeries();
    const colorOf = {
      input: theme().colors.accent,
      cacheRead: theme().colors.success,
      cacheWrite: theme().colors.warning,
      output: violet,
      reasoning: slate,
    } as const;
    return trajectoryTokenBreakdown(props.request().finished?.usage).map((seg) => ({
      ...seg,
      color: colorOf[seg.key],
    }));
  });

  const isError = () => props.request().finished?.outcome === 'error';

  return (
    <Inspector
      kind={() => (props.request().purpose === 'summary' ? 'compaction' : 'request')}
      title={() => requestLabel(props.request(), props.requestIndex?.())}
      subtitle={() => requestStatus(props.request())}
      subtitleColor={() => requestDotColor(props.request())}
      headerExtra={() => (
        <If when={fidelity() === 'reconstructed'}>
          <View
            tooltip={renderTip(() =>
              tr(
                'Reconstructed from history events; media scaling, reasoning trimming, and ephemeral injections were reclaimed',
              ),
            )}
            style={{
              paddingHorizontal: 6,
              paddingVertical: 2,
              borderRadius: resolveThemeNominalRadius(theme(), 4),
              backgroundColor: surfaceTint(
                theme().surfaces.panel.background,
                theme().colors.warning,
                theme().dark ? 0.18 : 0.12,
              ),
              flexShrink: 0,
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.micro,
                lineHeight: 13,
                fontWeight: FONT_WEIGHTS.medium,
                color: badgeFg(
                  theme().colors.warning,
                  surfaceTint(
                    theme().surfaces.panel.background,
                    theme().colors.warning,
                    theme().dark ? 0.18 : 0.12,
                  ),
                ),
              }}
            >
              {tr('Reconstructed')}
            </Text>
          </View>
        </If>
      )}
      expanded={props.expanded}
      onToggleExpand={props.onToggleExpand}
      tabs={tabs}
      activeTab={props.activeTab}
      onSelectTab={(id) => props.onSelectTab(id as RequestContextTab)}
      unpaddedBody={() => props.activeTab() === 'context'}
      close={props.close}
    >
      <If when={props.activeTab() === 'context'}>
        <RequestContextView
          sessionId={props.sessionId}
          store={props.contextStore}
          hasLocator={() => props.locator() !== null}
          expanded={props.expanded}
          previewImage={props.previewImage}
        />
      </If>
      <If when={props.activeTab() === 'overview'}>
        <View style={{ gap: 10 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 10,
              paddingVertical: 7,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
            }}
          >
            <View
              style={{
                width: 7,
                height: 7,
                borderRadius: 4,
                backgroundColor: requestDotColor(props.request()),
              }}
            />
            <Text
              style={{
                ...codeStyleOf(theme()),
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                color: theme().colors.text,
                flex: 1,
                minWidth: 0,
                userSelect: 'text',
                ...ellipsis,
              }}
            >
              {props.request().modelId}
            </Text>
          </View>

          <If when={Boolean(props.request().finished?.diagnostic)}>
            <View
              style={{
                padding: 9,
                borderRadius: resolveThemeNominalRadius(theme(), 6),
                backgroundColor: surfaceTint(
                  theme().colors.surface,
                  isError() ? theme().colors.danger : theme().colors.warning,
                  theme().dark ? 0.16 : 0.1,
                ),
                borderWidth: theme().geometry.lineWidth,
                borderColor: isError() ? theme().colors.danger : theme().colors.warning,
              }}
            >
              <Text
                style={{
                  ...codeStyleOf(theme()),
                  fontSize: FONT_SIZES.small,
                  lineHeight: 16,
                  color: isError() ? theme().colors.danger : theme().colors.warning,
                  userSelect: 'text',
                }}
              >
                {props.request().finished!.diagnostic!}
              </Text>
            </View>
          </If>

          <If when={timingRows().length > 0}>
            <InspectorSection title={tr('Timing')}>
              <Each of={timingRows()} key={(row) => row.label}>
                {(row) => <MetricRow label={row().label} value={row().value} />}
              </Each>
            </InspectorSection>
          </If>

          <If when={usageRows().length > 0}>
            <InspectorSection title={tr('Token usage')}>
              <If when={tokenBarSegments().length > 0}>
                <View
                  style={{
                    flexDirection: 'row',
                    height: 6,
                    borderRadius: 3,
                    overflow: 'hidden',
                    backgroundColor: theme().colors.raised,
                    marginBottom: 6,
                    gap: 1,
                  }}
                >
                  <Each of={tokenBarSegments()} key={(seg) => seg.key}>
                    {(seg) => (
                      <View
                        style={{
                          flex: seg().share,
                          backgroundColor: seg().color,
                          minWidth: 2,
                        }}
                      />
                    )}
                  </Each>
                </View>
              </If>
              <Each of={usageRows()} key={(row) => row.label}>
                {(row) => <MetricRow label={row().label} value={row().value} />}
              </Each>
              <If when={props.locator() !== null}>
                <View
                  style={{
                    marginTop: 6,
                    paddingTop: 6,
                    borderTopWidth: theme().geometry.lineWidth,
                    borderTopColor: theme().colors.lineSoft,
                  }}
                >
                  <Button
                    emphasis="bare"
                    pressScale="none"
                    accessibilityLabel={tr('Open model context')}
                    onPress={() => props.onSelectTab('context')}
                    style={{
                      width: '100%',
                      paddingVertical: 4,
                      paddingHorizontal: 4,
                      borderRadius: resolveThemeNominalRadius(theme(), 4),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                    }}
                    hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                    activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                    focusVisibleStyle={resolveFocusRingStyle(theme())}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.caption,
                        lineHeight: 16,
                        color: theme().colors.accentText,
                        flex: 1,
                        minWidth: 0,
                        ...ellipsis,
                      }}
                    >
                      {(() => {
                        const ov = cachedOverview();
                        if (ov) {
                          return tr(
                            'Model context · System {system} · {tools} tools · {messages} messages',
                            {
                              system: formatCompactCount(ov.systemEstimatedTokens),
                              tools: formatCount(ov.toolCount),
                              messages: formatCount(ov.messageCount),
                            },
                          );
                        }
                        return tr('Model context · {tokens} est. input', {
                          tokens: formatCompactCount(props.request().estimatedInputTokens),
                        });
                      })()}
                    </Text>
                    <Icon name="right" size={12} color={theme().colors.accentText} />
                  </Button>
                </View>
              </If>
            </InspectorSection>
          </If>
          <If when={usageRows().length === 0 && props.locator() !== null}>
            <View
              style={{
                paddingTop: 6,
                borderTopWidth: theme().geometry.lineWidth,
                borderTopColor: theme().colors.lineSoft,
              }}
            >
              <Button
                emphasis="bare"
                pressScale="none"
                accessibilityLabel={tr('Open model context')}
                onPress={() => props.onSelectTab('context')}
                style={{
                  width: '100%',
                  paddingVertical: 4,
                  paddingHorizontal: 4,
                  borderRadius: resolveThemeNominalRadius(theme(), 4),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
                hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                focusVisibleStyle={resolveFocusRingStyle(theme())}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    lineHeight: 16,
                    color: theme().colors.accentText,
                    flex: 1,
                    minWidth: 0,
                    ...ellipsis,
                  }}
                >
                  {tr('Inspect model context')}
                </Text>
                <Icon name="right" size={12} color={theme().colors.accentText} />
              </Button>
            </View>
          </If>
        </View>
      </If>
    </Inspector>
  );
}

function toolTargetSummary(row: Row): string {
  const target = row.tool?.call?.externalTarget;
  if (target) {
    switch (target.kind) {
      case 'command':
        return oneLine(target.command);
      case 'file':
        return target.path;
      case 'search':
        return target.query;
    }
  }
  return '';
}

function toolStatusLabel(row: Row): string {
  const result = row.tool?.result;
  if (!result) return '';
  if (result.settlement === 'rejected') return tr('Rejected');
  if (result.settlement === 'unknown') return tr('Unknown');
  if (result.isError) return tr('Error');
  return tr('Completed');
}

function toolResultSummary(
  row: Row,
  progress: ToolActivity['phase'] | null,
): { text: string; tone: 'muted' | 'danger' | 'warning' } | null {
  const result = row.tool?.result;
  if (result) {
    if (result.settlement === 'rejected') return { text: tr('Rejected'), tone: 'warning' };
    if (result.settlement === 'unknown') return { text: tr('Unknown'), tone: 'warning' };
    if (result.isError) return { text: tr('Error'), tone: 'danger' };
    const imageCount = (result.images ?? 0) + (result.image ? 1 : 0);
    if (imageCount > 0) return { text: String(imageCount) + ' img', tone: 'muted' };
    return null;
  }
  if (progress === 'running' || (progress === 'preparing' && row.tool?.call?.dispatched)) {
    return { text: tr('Running tool'), tone: 'muted' };
  }
  if (progress === 'preparing') {
    return { text: tr('Preparing tool'), tone: 'muted' };
  }
  return null;
}

export function TrajectoryRecord(props: {
  row(): Row;
  timing?: () => ToolRowTiming | undefined;
  selected(): boolean;
  activeTurn(): boolean;
  dimmed(): boolean;
  hasFoldColumn(): boolean;
  progress(): ToolActivity['phase'] | null;
  select(): void;
  canFold(): boolean;
  folded(): boolean;
  subcallCount(): number;
  toggle?(): void;
}) {
  const plugins = viewRuntimeContext();
  const desktop = () => !theme().terminal;
  const kind = () => trajectoryRecordKind(props.row());
  const isTool = () => kind() === 'tool' || kind() === 'subtool';
  const isError = () =>
    Boolean(
      props.row().tool?.result?.isError ||
        props.row().tool?.result?.settlement === 'rejected' ||
        props.row().role === 'failure',
    );
  const depth = () => Math.min(3, props.row().tool?.call?.ancestorToolUseIds.length ?? 0);
  const badgeWidth = () => badgeColumnWidth(desktop());
  const dimText = () => !desktop() && props.dimmed() && !props.selected();

  const primaryText = () => {
    const row = props.row();
    if (row.tool) return trajectoryLabel(row, plugins);
    return oneLine(row.text) || trajectoryRole(row);
  };

  const secondaryText = () => {
    const row = props.row();
    if (!row.tool) return '';
    const target = toolTargetSummary(row);
    if (target && target !== primaryText()) return target;
    const raw = oneLine(row.text);
    if (raw && raw !== primaryText()) return raw;
    return '';
  };

  const inlineResult = () => toolResultSummary(props.row(), props.progress());
  const attachmentCount = () => props.row().attachments?.length ?? 0;

  const selectedBg = () =>
    desktop()
      ? surfaceTint(
          theme().colors.background,
          isError() ? theme().colors.danger : theme().colors.accent,
          theme().dark ? 0.14 : 0.08,
        )
      : theme().colors.raised;

  return (
    <View
      style={{
        position: 'relative',
        flexDirection: 'row',
        alignItems: 'center',
        height: desktop() ? 30 : 16,
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
        backgroundColor: props.selected() ? selectedBg() : theme().colors.background,
        opacity: desktop() && props.dimmed() && !props.selected() ? dimmedOpacity() : 1,
      }}
    >
      <If when={props.activeTurn() && !props.selected()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 2,
            backgroundColor: desktop()
              ? surfaceTint(
                  theme().colors.background,
                  theme().colors.accent,
                  theme().dark ? 0.45 : 0.35,
                )
              : theme().colors.accent,
          }}
        />
      </If>
      <If when={props.selected()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            width: 3,
            backgroundColor: isError() ? theme().colors.danger : theme().colors.accent,
          }}
        />
      </If>
      <If when={props.hasFoldColumn()}>
        <View
          style={{
            width: foldColumnWidth(desktop()),
            marginLeft: 10,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            flexShrink: 0,
          }}
        >
          <If when={props.canFold()}>
            <Button
              emphasis="quiet"
              accessibilityLabel={
                props.folded() ? tr('Expand tool subcalls') : tr('Collapse tool subcalls')
              }
              tooltip={renderTip(() =>
                props.folded() ? tr('Expand tool subcalls') : tr('Collapse tool subcalls'),
              )}
              onPress={props.toggle!}
              style={{
                minHeight: desktop() ? 19 : 16,
                height: desktop() ? 19 : 16,
                paddingHorizontal: 3,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 2,
                backgroundColor: props.folded() ? theme().colors.surface : 'transparent',
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon
                name={props.folded() ? 'right' : 'down'}
                size={11}
                color={theme().colors.muted}
              />
              <If when={props.subcallCount() > 0}>
                <Text
                  style={{
                    ...codeStyleOf(theme()),
                    fontSize: FONT_SIZES.micro,
                    lineHeight: desktop() ? 13 : 16,
                    color: theme().colors.muted,
                  }}
                >
                  {String(props.subcallCount())}
                </Text>
              </If>
            </Button>
          </If>
        </View>
      </If>
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('Inspect {record}', {
          record: trajectoryLabel(props.row(), plugins),
        })}
        tooltip={renderTip(() => {
          const secondary = secondaryText();
          return secondary ? primaryText() + ' — ' + secondary : primaryText();
        })}
        selected={props.selected()}
        onPress={props.select}
        style={{
          height: '100%',
          minHeight: 0,
          flex: 1,
          minWidth: 0,
          borderRadius: 0,
          paddingLeft: props.hasFoldColumn() ? 4 : 10,
          paddingRight: 12,
          paddingVertical: 0,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          backgroundColor: 'transparent',
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <View
          style={{
            width: badgeWidth(),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-end',
            flexShrink: 0,
          }}
        >
          <KindBadge kind={kind} dimmed={dimText} />
        </View>
        <View
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingLeft: depth() * 14,
          }}
        >
          <If when={depth() > 0}>
            <View
              style={{
                width: 2,
                height: 14,
                borderRadius: 1,
                backgroundColor: theme().colors.line,
                flexShrink: 0,
              }}
            />
          </If>
          <Text
            style={{
              ...(isTool() ? codeStyleOf(theme()) : {}),
              fontSize: isTool() ? FONT_SIZES.small : FONT_SIZES.secondary,
              lineHeight: 16,
              fontWeight: isTool() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
              color: dimText()
                ? theme().colors.muted
                : kind() === 'failure'
                  ? theme().colors.danger
                  : kind() === 'thinking'
                    ? theme().colors.secondary
                    : theme().colors.text,
              flexShrink: secondaryText().length > 0 || inlineResult() !== null ? 0 : 1,
              maxWidth: secondaryText().length > 0 ? '48%' : undefined,
              minWidth: 0,
              ...ellipsis,
            }}
          >
            {primaryText()}
          </Text>
          <If when={secondaryText().length > 0}>
            <Text
              style={{
                ...codeStyleOf(theme()),
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                color: dimText() ? theme().colors.muted : theme().colors.secondary,
                flex: 1,
                minWidth: 0,
                ...ellipsis,
              }}
            >
              {secondaryText()}
            </Text>
          </If>
          <If when={inlineResult() !== null}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                flexShrink: 1,
                minWidth: 0,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 16,
                  color: theme().colors.muted,
                }}
              >
                →
              </Text>
              <Text
                style={{
                  ...codeStyleOf(theme()),
                  fontSize: FONT_SIZES.small,
                  lineHeight: 16,
                  color: dimText()
                    ? theme().colors.muted
                    : inlineResult()!.tone === 'danger'
                      ? theme().colors.danger
                      : inlineResult()!.tone === 'warning'
                        ? theme().colors.warning
                        : theme().colors.secondary,
                  ...ellipsis,
                }}
              >
                {inlineResult()!.text}
              </Text>
            </View>
          </If>
          <If when={attachmentCount() > 0}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 2,
                paddingHorizontal: 5,
                height: 16,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                backgroundColor: theme().colors.surface,
                flexShrink: 0,
              }}
            >
              <Icon name="paperclip" size={10} color={theme().colors.muted} />
              <Text
                style={{
                  ...codeStyleOf(theme()),
                  fontSize: FONT_SIZES.micro,
                  lineHeight: desktop() ? 13 : 16,
                  color: theme().colors.muted,
                }}
              >
                {String(attachmentCount())}
              </Text>
            </View>
          </If>
        </View>
        <Text
          style={{
            ...codeStyleOf(theme()),
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: theme().colors.muted,
            flexShrink: 0,
          }}
        >
          {(() => {
            const row = props.row();
            if (!row.tool) return timestamp(row);
            const timing = resolveToolTiming(row, props.timing?.());
            return timeOfDay(timing.startedAt ?? timing.finishedAt);
          })()}
        </Text>
      </Button>
    </View>
  );
}

export function TrajectoryInspector(props: {
  senders: MessageSenders;
  row(): Row;
  rowId: string;
  timing?: () => ToolRowTiming | undefined;
  sessionId: string;
  through(): number;
  previewImage(image: ImagePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  toolProgress(id: string): ToolActivity['phase'] | null;
  maxHeight(): number;
  close(): void;
}) {
  const plugins = viewRuntimeContext();
  const viewState: MessageViewState = { expanded: signal(true), sourceMode: signal(false) };
  const tab = signal<'details' | 'raw'>('details');
  const kind = () => trajectoryRecordKind(props.row());

  const tabs = () => [
    { id: 'details', label: tr('Details') },
    { id: 'raw', label: tr('Raw') },
  ];

  const resolvedTiming = computed(() => {
    const row = props.row();
    return row.tool
      ? resolveToolTiming(row, props.timing?.())
      : { startedAt: row.timestamp, finishedAt: undefined, durationMs: undefined };
  });

  const metaRows = computed(() => {
    const row = props.row();
    const timing = resolvedTiming();
    const rows: Array<{ label: string; value: string }> = [];
    if (timing.startedAt != null) {
      rows.push({ label: tr('Started at'), value: timelineTime(timing.startedAt, true) });
    }
    if (timing.finishedAt != null) {
      rows.push({ label: tr('Finished at'), value: timelineTime(timing.finishedAt, true) });
    }
    if (timing.durationMs != null) {
      rows.push({
        label: tr('Duration'),
        value: formatDuration(timing.durationMs, 'milliseconds'),
      });
    }
    if (row.tool?.call?.name) {
      rows.push({ label: tr('Tool'), value: row.tool.call.name });
    }
    const status = toolStatusLabel(row);
    if (status) {
      rows.push({ label: tr('Status'), value: status });
    }
    if (row.attachments && row.attachments.length > 0) {
      rows.push({ label: tr('Attachments'), value: formatCount(row.attachments.length) });
    }
    return rows.filter((entry) => entry.value.length > 0);
  });

  return (
    <Inspector
      kind={kind}
      title={() => trajectoryLabel(props.row(), plugins)}
      subtitle={() => timeOfDay(resolvedTiming().startedAt ?? resolvedTiming().finishedAt)}
      tabs={tabs}
      activeTab={tab}
      onSelectTab={(id) => tab.set(id as 'details' | 'raw')}
      close={props.close}
    >
      <If when={tab() === 'details'}>
        <View style={{ gap: 10 }}>
          <If when={metaRows().length > 0}>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                gap: 8,
                paddingHorizontal: 10,
                paddingVertical: 7,
                borderRadius: resolveThemeNominalRadius(theme(), 6),
                backgroundColor: theme().colors.surface,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
              }}
            >
              <Each of={metaRows()} key={(entry) => entry.label}>
                {(entry) => (
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.caption,
                        lineHeight: 16,
                        color: theme().colors.muted,
                      }}
                    >
                      {entry().label}
                    </Text>
                    <Text
                      style={{
                        ...codeStyleOf(theme()),
                        fontSize: FONT_SIZES.caption,
                        lineHeight: 16,
                        color: theme().colors.text,
                        userSelect: 'text',
                      }}
                    >
                      {entry().value}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </If>
          <MessageRow
            item={props.row}
            ownerKey={() => props.rowId}
            sessionId={props.sessionId}
            through={props.through}
            viewState={viewState}
            senders={props.senders}
            previewImage={props.previewImage}
            previewTerminal={props.previewTerminal}
            openLink={props.openLink}
            toolProgress={props.toolProgress}
            toolMaxHeight={props.maxHeight}
            userScroll={() => {}}
          />
        </View>
      </If>
      <If when={tab() === 'raw'}>
        <View style={{ gap: 10 }}>
          <InspectorSection title={tr('Overview')}>
            <MetricRow label="role" value={props.row().role} />
            <MetricRow label="field" value={props.row().field} />
            <If when={Boolean(props.row().tool?.toolUseId)}>
              <MetricRow label="toolUseId" value={props.row().tool!.toolUseId} />
            </If>
            <If when={Boolean(props.row().tool?.call?.origin)}>
              <MetricRow label="origin" value={props.row().tool!.call!.origin} />
            </If>
            <If when={Boolean(props.row().tool?.result?.settlement)}>
              <MetricRow label="settlement" value={props.row().tool!.result!.settlement!} />
            </If>
            <If when={props.row().timestamp != null}>
              <MetricRow label="timestamp" value={String(props.row().timestamp)} />
            </If>
          </InspectorSection>
          <If when={props.row().text.length > 0}>
            <View
              style={{
                padding: 10,
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                backgroundColor: theme().colors.surface,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
              }}
            >
              <Text
                style={{
                  ...codeStyleOf(theme()),
                  fontSize: FONT_SIZES.small,
                  lineHeight: 18,
                  color: theme().colors.text,
                  userSelect: 'text',
                }}
              >
                {props.row().text}
              </Text>
            </View>
          </If>
        </View>
      </If>
    </Inspector>
  );
}
