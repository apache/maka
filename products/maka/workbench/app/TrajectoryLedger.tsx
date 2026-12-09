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
import { computed, inputAction, PanResponder, platform, Scroll, signal, Text, View } from 'nsh';
import type { JSX, ViewRef } from 'nsh';
import { Input } from 'nsh/base';
import { formatDuration } from './duration';
import { TokenCount } from './TokenCount';
import type { Row } from './history';
import { Icon, type IconName } from './Icon';
import type { ImagePreview } from './ImageThumbnail';
import { currentLocale, tr } from './locale';
import { mix } from './look';
import { MessageRow, type MessageViewState } from './MessageRow';
import { formatCompactCount, formatCount } from './numberFormat';
import { turnOutcome, type TurnPresentation } from './processGroups';
import type { ToolActivity } from './toolActivity';
import {
  type AgentHistoryRequest,
  type TrajectoryRange,
  type TrajectoryRecordKind,
  type TrajectoryTimeline,
  type TrajectoryTimelineSpan,
  trajectoryOverlaps,
  trajectoryRecordKind,
  trajectoryZoom,
} from './trajectory';
import {
  Button,
  C,
  codeTextStyle,
  fontWeights,
  IconButton,
  inputTextStyle,
  isDark,
  lineWidth,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  stateLayer,
  textTooltip,
} from './ui';

type KindVisual = {
  label: string;
  fg: string;
  bg: string;
  bar: string;
};

function kindVisual(kind: TrajectoryRecordKind | 'request'): KindVisual {
  const dark = isDark();
  const base = C.background;
  const violet = dark ? '#b6a3f0' : '#6e4fb3';
  const slate = dark ? '#96a8c6' : '#4f5e78';
  const terminal = platform.idiom === 'terminal';
  const tint = (color: string, amount: number) => (terminal ? C.surface : mix(base, color, amount));

  switch (kind) {
    case 'user':
      return {
        label: tr('User'),
        fg: C.accentText,
        bg: tint(C.accent, dark ? 0.18 : 0.12),
        bar: C.accent,
      };
    case 'assistant':
      return {
        label: tr('Assistant'),
        fg: violet,
        bg: tint(violet, dark ? 0.18 : 0.12),
        bar: violet,
      };
    case 'request':
      return {
        label: tr('Model'),
        fg: violet,
        bg: tint(violet, dark ? 0.16 : 0.11),
        bar: violet,
      };
    case 'thinking':
      return {
        label: tr('Thinking'),
        fg: slate,
        bg: tint(slate, dark ? 0.18 : 0.12),
        bar: slate,
      };
    case 'tool':
      return {
        label: tr('Tool'),
        fg: C.warning,
        bg: tint(C.warning, dark ? 0.18 : 0.13),
        bar: C.warning,
      };
    case 'subtool':
      return {
        label: tr('Subtool'),
        fg: terminal ? C.warning : mix(C.warning, C.muted, 0.25),
        bg: tint(C.warning, dark ? 0.12 : 0.08),
        bar: terminal ? C.warning : mix(C.warning, C.muted, 0.2),
      };
    case 'context':
      return {
        label: tr('Context'),
        fg: C.success,
        bg: tint(C.success, dark ? 0.18 : 0.12),
        bar: C.success,
      };
    case 'compaction':
      return {
        label: tr('Compaction'),
        fg: C.secondary,
        bg: C.surface,
        bar: C.secondary,
      };
    case 'system':
      return {
        label: tr('System'),
        fg: C.secondary,
        bg: C.surface,
        bar: C.secondary,
      };
    case 'failure':
      return {
        label: tr('Error'),
        fg: C.danger,
        bg: tint(C.danger, dark ? 0.2 : 0.13),
        bar: C.danger,
      };
  }
}

export function trajectoryRole(row: Row): string {
  return kindVisual(trajectoryRecordKind(row)).label;
}

export function trajectoryLabel(row: Row, plugins: ToolRendererLookup | null): string {
  if (!row.tool?.call) return trajectoryRole(row);
  return activityTitle(row.tool.call, plugins) || row.tool.call.name || trajectoryRole(row);
}

const dimmedOpacity = () => (isDark() ? 0.26 : 0.34);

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

function KindBadge(props: { kind(): TrajectoryRecordKind | 'request' }) {
  const visual = () => kindVisual(props.kind());
  return (
    <View
      style={{
        height: platform.idiom === 'terminal' ? 16 : 19,
        paddingHorizontal: 5,
        borderRadius: radius(4),
        backgroundColor: visual().bg,
        justifyContent: 'center',
        alignItems: 'center',
        flexShrink: 0,
      }}
    >
      <Text
        style={{
          fontSize: platform.idiom === 'terminal' ? 11 : 10.5,
          lineHeight: 14,
          fontWeight: fontWeights.semibold,
          color: visual().fg,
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
    if (accent()) return mix(C.panel, C.accent, isDark() ? 0.18 : 0.12);
    if (pressed()) return stateLayer('selected');
    return 'transparent';
  };
  const fg = () => {
    if (disabled()) return C.muted;
    if (accent()) return C.accentText;
    return pressed() ? C.text : C.secondary;
  };
  return (
    <Button
      accessibilityLabel={props.tooltip?.() ?? props.label()}
      tooltip={textTooltip(() => props.tooltip?.() ?? props.label())}
      selected={pressed()}
      disabled={disabled()}
      onPress={props.onPress}
      style={{
        height: platform.idiom === 'terminal' ? 18 : 22,
        paddingHorizontal: 7,
        borderRadius: radius(5),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
        backgroundColor: bg(),
        opacity: disabled() ? 0.45 : 1,
      }}
      hoverStyle={quietHoverStyle()}
      activeStyle={quietActiveStyle()}
      focusStyle={quietFocusStyle()}
    >
      <Icon name={props.icon} size={12} color={fg()} />
      <Text
        style={{
          fontSize: 11.5,
          lineHeight: 15,
          fontWeight: pressed() || accent() ? fontWeights.medium : fontWeights.regular,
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
  const desktop = platform.idiom !== 'terminal';
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        flexWrap: 'wrap',
        gap: 6,
        paddingHorizontal: 10,
        paddingVertical: desktop ? 5 : 3,
        backgroundColor: C.panel,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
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
          height: desktop ? 24 : 18,
          width: desktop ? 216 : 160,
          maxWidth: '100%',
          paddingHorizontal: 7,
          borderRadius: radius(6),
          backgroundColor: C.surface,
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
        }}
      >
        <Icon name="search" size={12} color={C.muted} />
        <Input
          accessibilityLabel={tr('Search execution records')}
          placeholder={tr('Search loaded records…')}
          value={props.query()}
          onChange={({ value }) => props.search(value)}
          autoCapitalize="none"
          autoCorrect={false}
          style={{
            ...inputTextStyle,
            fontSize: 11.5,
            lineHeight: 15,
            flex: 1,
            minWidth: 0,
            height: desktop ? 22 : 16,
            paddingHorizontal: 0,
            color: C.text,
            placeholderColor: C.muted,
            backgroundColor: 'transparent',
          }}
        />
        <If when={props.query().length > 0}>
          <Button
            accessibilityLabel={tr('Clear search')}
            onPress={() => props.search('')}
            style={{
              width: 16,
              height: 16,
              borderRadius: radius(4),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="close" size={11} color={C.muted} />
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
  const parts: string[] = [kindVisual(span.kind).label];
  if (span.timestamp != null) parts.push(timelineTime(span.timestamp, true));
  if (span.durationMs != null) parts.push(formatDuration(span.durationMs, 'milliseconds'));
  if (span.firstTokenMs != null) {
    parts.push(tr('First token latency') + ' ' + formatDuration(span.firstTokenMs, 'milliseconds'));
  }
  return parts.join(' · ');
}

function spanColor(span: TrajectoryTimelineSpan): string {
  if (span.outcome === 'error') return C.danger;
  if (span.outcome === 'aborted') return C.warning;
  if (span.running) return C.muted;
  return kindVisual(span.kind).bar;
}

const LANE_TOP = [8, 22, 36] as const;

export function TrajectoryOverview(props: {
  timeline(): TrajectoryTimeline;
  selection(): TrajectoryRange | null;
  select(range: TrajectoryRange | null): void;
  jump(key: string): void;
  selectedKey(): string | null;
  searchMatches(): ReadonlySet<string> | null;
}) {
  const zoom = signal<{ mode: TrajectoryTimeline['mode']; range: TrajectoryRange } | null>(null);
  const drag = signal<TrajectoryRange | null>(null);
  const width = signal(0);
  let tracks: ViewRef | undefined;
  let left = 0;
  let anchor: number | undefined;
  let dragWindow: TrajectoryRange | undefined;

  const domain = () => props.timeline().domain;
  const window = computed(() => {
    const all = domain();
    if (!all) return null;
    const current = zoom();
    if (!current || current.mode !== props.timeline().mode) return all;
    const view = current.range;
    const clampedStart = Math.max(all.start, Math.min(all.end, view.start));
    const clampedEnd = Math.max(clampedStart, Math.min(all.end, view.end));
    if (clampedEnd - clampedStart >= all.end - all.start || clampedEnd <= clampedStart) return all;
    return trajectoryZoom(all, (clampedStart + clampedEnd) / 2, clampedEnd - clampedStart);
  });
  const span = () => Math.max(1e-6, window()!.end - window()!.start);
  const activeRange = () => drag() ?? props.selection();
  const x = (value: number) =>
    Math.min(width(), Math.max(0, ((value - window()!.start) / span()) * width()));

  const zoomBy = (factor: number) => {
    const all = domain();
    const view = window();
    if (!all || !view) return;
    const focus = factor < 1 ? (props.selection() ?? view) : view;
    const size =
      factor < 1 ? Math.min(span() / 2, Math.max(1, focus.end - focus.start)) : span() * factor;
    const next = trajectoryZoom(all, (focus.start + focus.end) / 2, size);
    zoom.set(
      next.end - next.start < all.end - all.start
        ? { mode: props.timeline().mode, range: next }
        : null,
    );
  };

  const updateDrag = (pageX: number) => {
    const view = dragWindow;
    if (anchor === undefined || !view || width() <= 0) return;
    const at = (position: number) => {
      const ratio = Math.max(0, Math.min(1, (position - left) / width()));
      const raw = view.start + ratio * (view.end - view.start);
      return props.timeline().mode === 'duration' ? Math.round(raw) : raw;
    };
    drag.set({ start: at(Math.min(anchor, pageX)), end: at(Math.max(anchor, pageX)) });
  };

  const pan = PanResponder.create({
    onStartShouldSetPanResponderCapture: (event) => {
      anchor = event.pageX;
      return false;
    },
    onMoveShouldSetPanResponderCapture: (_, gesture) =>
      Math.abs(gesture.dx) >= 5 && Math.abs(gesture.dx) >= Math.abs(gesture.dy),
    onPanResponderGrant: (event) => {
      dragWindow = window() ?? undefined;
      updateDrag(event.pageX);
    },
    onPanResponderMove: (event) => updateDrag(event.pageX),
    onPanResponderRelease: (event) => {
      updateDrag(event.pageX);
      const range = drag();
      drag.set(null);
      if (range && range.end > range.start) props.select(range);
    },
    onPanResponderTerminate: () => drag.set(null),
  });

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

  const isZoomed = () => {
    const all = domain();
    const view = window();
    return Boolean(all && view && view.end - view.start < all.end - all.start);
  };

  const desktop = platform.idiom !== 'terminal';
  const laneLabels = () => [tr('User'), tr('Model'), tr('Tool')];

  return (
    <If when={window() !== null}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'stretch',
          height: desktop ? 52 : 36,
          backgroundColor: C.surface,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
      >
        <View
          style={{
            width: desktop ? 48 : 42,
            borderRightWidth: lineWidth(),
            borderRightColor: C.lineSoft,
            paddingRight: 6,
            paddingVertical: desktop ? 5 : 2,
            justifyContent: 'space-around',
            alignItems: 'flex-end',
          }}
        >
          <Each of={laneLabels()} key={(label) => label}>
            {(label) => (
              <Text
                style={{
                  fontSize: 10,
                  lineHeight: 11,
                  color: C.muted,
                  ...ellipsis,
                }}
              >
                {label()}
              </Text>
            )}
          </Each>
        </View>
        <View
          ref={tracks}
          onLayout={async ({ bounds }) => {
            width.set(bounds.size.width);
            const measured = await tracks?.measure();
            if (measured) left = measured.pagePosition.x;
          }}
          {...pan.panHandlers}
          style={{
            position: 'relative',
            flex: 1,
            minWidth: 0,
            overflow: 'hidden',
            cursor: 'crosshair',
          }}
        >
          <If when={desktop}>
            <View
              style={{
                position: 'absolute',
                pointerEvents: 'none',
                left: 0,
                right: 0,
                top: 18,
                height: lineWidth(),
                backgroundColor: C.lineSoft,
                opacity: 0.6,
              }}
            />
            <View
              style={{
                position: 'absolute',
                pointerEvents: 'none',
                left: 0,
                right: 0,
                top: 33,
                height: lineWidth(),
                backgroundColor: C.lineSoft,
                opacity: 0.6,
              }}
            />
          </If>

          <Each of={visibleBoundaries()} key={(b) => b.key}>
            {(b) => (
              <View
                style={{
                  position: 'absolute',
                  pointerEvents: 'none',
                  top: 0,
                  bottom: 0,
                  left: x(b().at),
                  width: lineWidth(),
                  backgroundColor: C.line,
                }}
              />
            )}
          </Each>

          <If
            when={
              activeRange() !== null &&
              trajectoryOverlaps(window()!, activeRange()!.start, activeRange()!.end)
            }
          >
            <View
              style={{
                position: 'absolute',
                pointerEvents: 'none',
                left: x(activeRange()!.start),
                width: Math.max(2, x(activeRange()!.end) - x(activeRange()!.start)),
                top: 0,
                bottom: 0,
                backgroundColor: C.accent,
                opacity: 0.16,
              }}
            />
            <View
              style={{
                position: 'absolute',
                pointerEvents: 'none',
                left: x(activeRange()!.start),
                width: 1.5,
                top: 0,
                bottom: 0,
                backgroundColor: C.accent,
                opacity: 0.8,
              }}
            />
            <View
              style={{
                position: 'absolute',
                pointerEvents: 'none',
                left: Math.max(0, x(activeRange()!.end) - 1.5),
                width: 1.5,
                top: 0,
                bottom: 0,
                backgroundColor: C.accent,
                opacity: 0.8,
              }}
            />
          </If>

          <Each of={visibleSpans()} key={(item) => item.key}>
            {(item) => {
              const barLeft = () => {
                const raw = x(item().start);
                return Math.min(Math.max(0, width() - 3), raw);
              };
              const barRight = () => x(item().end);
              const gap = () => (props.timeline().mode === 'sequence' ? 1 : 0);
              const barWidth = () => Math.max(3, barRight() - barLeft() - gap());
              const isSelected = () => props.selectedKey() === item().key;
              const dimmed = () => {
                const range = activeRange();
                if (range && !trajectoryOverlaps(range, item().start, item().end)) return true;
                const matches = props.searchMatches();
                if (matches && !matches.has(item().key)) return true;
                return false;
              };
              const ttftWidth = () => {
                const ft = item().firstToken;
                if (ft == null || ft <= item().start) return 0;
                return Math.min(barWidth(), Math.max(0, x(ft) - barLeft()));
              };
              const color = () => spanColor(item());
              return (
                <Button
                  accessibilityLabel={spanTooltip(item())}
                  tooltip={textTooltip(() => spanTooltip(item()))}
                  onPress={inputAction(props.jump, item().key)}
                  style={{
                    position: 'absolute',
                    left: barLeft(),
                    top: desktop ? LANE_TOP[item().lane] : 4 + item().lane * 10,
                    width: barWidth(),
                    height: desktop ? 8 : 6,
                    minWidth: 0,
                    minHeight: 0,
                    padding: 0,
                    overflow: 'hidden',
                    cursor: 'pointer',
                    backgroundColor: color(),
                    borderRadius: radius(2),
                    opacity: isSelected() ? 1 : dimmed() ? 0.22 : 0.88,
                    borderWidth: isSelected() ? 1 : 0,
                    borderColor: C.text,
                  }}
                  hoverStyle={{ opacity: 1 }}
                  activeStyle={{ opacity: 0.7 }}
                  focusStyle={{ borderWidth: 1, borderColor: C.text }}
                >
                  <If when={ttftWidth() > 0}>
                    <View
                      style={{
                        pointerEvents: 'none',
                        position: 'absolute',
                        left: 0,
                        top: 0,
                        bottom: 0,
                        width: ttftWidth(),
                        backgroundColor: C.surface,
                        opacity: 0.45,
                      }}
                    />
                  </If>
                </Button>
              );
            }}
          </Each>
        </View>
        <If when={desktop && props.timeline().spans.length > 2}>
          <View
            style={{
              width: isZoomed() ? 64 : 44,
              borderLeftWidth: lineWidth(),
              borderLeftColor: C.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 2,
              paddingHorizontal: 3,
            }}
          >
            <If when={isZoomed()}>
              <Button
                accessibilityLabel={tr('Reset timeline zoom')}
                tooltip={textTooltip(() => tr('Reset timeline zoom'))}
                onPress={() => zoom.set(null)}
                style={{
                  width: 18,
                  height: 18,
                  borderRadius: radius(4),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="refresh" size={11} color={C.secondary} />
              </Button>
            </If>
            <Button
              accessibilityLabel={tr('Zoom out timeline')}
              tooltip={textTooltip(() => tr('Zoom out timeline'))}
              disabled={!isZoomed()}
              onPress={() => zoomBy(2)}
              style={{
                width: 18,
                height: 18,
                borderRadius: radius(4),
                alignItems: 'center',
                justifyContent: 'center',
                opacity: isZoomed() ? 1 : 0.35,
              }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="minus" size={11} color={C.secondary} />
            </Button>
            <Button
              accessibilityLabel={tr('Zoom in timeline')}
              tooltip={textTooltip(() => tr('Zoom in timeline'))}
              disabled={span() <= 2}
              onPress={() => zoomBy(0.5)}
              style={{
                width: 18,
                height: 18,
                borderRadius: radius(4),
                alignItems: 'center',
                justifyContent: 'center',
                opacity: span() <= 2 ? 0.35 : 1,
              }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="plus" size={11} color={C.secondary} />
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
    if (state === 'failed') return C.danger;
    if (state === 'aborted') return C.warning;
    if (state === 'completed') return C.success;
    return props.turn().active ? C.accent : C.muted;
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
  const desktop = platform.idiom !== 'terminal';

  return (
    <View
      style={{
        position: 'relative',
        marginTop: turnNum() > 1 ? 6 : 0,
        borderTopWidth: turnNum() > 1 ? (desktop ? 2 : 1) : 0,
        borderTopColor: C.line,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
        backgroundColor: C.surface,
        opacity: props.dimmed() ? dimmedOpacity() : 1,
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
            backgroundColor: C.accent,
          }}
        />
      </If>
      <Button
        accessibilityLabel={tr('Turn {n}', { n: turnNum() }) + ' · ' + title()}
        disabled={!props.canFold()}
        onPress={props.toggle}
        style={{
          height: desktop ? 28 : 20,
          paddingLeft: 10,
          paddingRight: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 7,
          backgroundColor: 'transparent',
          borderRadius: 0,
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <If when={props.canFold()}>
          <Icon name={props.collapsed() ? 'right' : 'down'} size={12} color={C.muted} />
        </If>
        <View
          style={{
            height: desktop ? 18 : 14,
            paddingHorizontal: 5,
            borderRadius: radius(4),
            backgroundColor: active() ? mix(C.surface, C.accent, isDark() ? 0.22 : 0.14) : C.raised,
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Text
            style={{
              ...codeTextStyle,
              fontSize: 10,
              lineHeight: 13,
              fontWeight: fontWeights.semibold,
              color: active() ? C.accentText : C.secondary,
            }}
          >
            {tr('Turn {n}', { n: turnNum() })}
          </Text>
        </View>
        <Text
          style={{
            fontSize: 12,
            lineHeight: 16,
            fontWeight: fontWeights.medium,
            color: C.text,
            flex: 1,
            minWidth: 0,
            ...ellipsis,
          }}
        >
          {title()}
        </Text>
        <If when={props.collapsed() && props.recordCount() > 0}>
          <Text style={{ fontSize: 11, lineHeight: 14, color: C.muted, flexShrink: 0 }}>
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
                  backgroundColor: statusColor(),
                }}
              />
              <Text
                style={{
                  fontSize: 11,
                  lineHeight: 14,
                  color: outcome() === 'failed' ? C.danger : C.muted,
                }}
              >
                {statusLabel()}
              </Text>
            </View>
          </If>
          <If when={durationLabel().length > 0}>
            <Text style={{ ...codeTextStyle, fontSize: 11, lineHeight: 14, color: C.muted }}>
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
  if (request.retry?.kind === 'scheduled' || request.retry?.kind === 'started') return C.warning;
  switch (request.finished?.outcome) {
    case 'success':
      return C.success;
    case 'error':
      return C.danger;
    case 'aborted':
      return C.warning;
    case 'unknown':
      return C.muted;
    default:
      return C.accent;
  }
}

export function TrajectoryRequest(props: {
  request(): AgentHistoryRequest;
  requestIndex(): number;
  selected(): boolean;
  activeTurn(): boolean;
  dimmed(): boolean;
  select(): void;
}) {
  const desktop = platform.idiom !== 'terminal';
  const isError = () => props.request().finished?.outcome === 'error';
  const badgeWidth = () => (desktop ? (isCjkLocale() ? 72 : 86) : 56);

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
    platform.idiom === 'terminal'
      ? C.raised
      : mix(C.background, isError() ? C.danger : C.accent, isDark() ? 0.14 : 0.08);

  return (
    <View
      style={{
        position: 'relative',
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
        backgroundColor: props.selected() ? selectedBg() : C.background,
        opacity: props.dimmed() && !props.selected() ? dimmedOpacity() : 1,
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
            backgroundColor: mix(C.background, C.accent, isDark() ? 0.45 : 0.35),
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
            backgroundColor: isError() ? C.danger : C.accent,
          }}
        />
      </If>
      <Button
        accessibilityLabel={tr('Inspect model request {model}', { model: props.request().modelId })}
        selected={props.selected()}
        onPress={props.select}
        style={{
          height: desktop ? 24 : 18,
          width: '100%',
          borderRadius: 0,
          paddingLeft: 10,
          paddingRight: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          backgroundColor: 'transparent',
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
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
              backgroundColor: requestDotColor(props.request()),
              flexShrink: 0,
            }}
          />
          <Text
            style={{
              ...codeTextStyle,
              fontSize: 10,
              lineHeight: 13,
              color: isError() ? C.danger : C.muted,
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
              ...codeTextStyle,
              fontSize: 11,
              lineHeight: 14,
              color: C.secondary,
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
                fontSize: 11,
                lineHeight: 14,
                color: isError() ? C.danger : C.warning,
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
            <Text style={{ ...codeTextStyle, fontSize: 10.5, lineHeight: 14, color: C.muted }}>
              {tokenSummary()}
            </Text>
          </If>
          <If when={timingSummary().length > 0}>
            <Text
              style={{
                ...codeTextStyle,
                fontSize: 10.5,
                lineHeight: 14,
                color: isError() ? C.danger : C.muted,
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
  tabs?: () => InspectorTab[];
  activeTab?: () => string;
  onSelectTab?: (id: string) => void;
  close(): void;
  children: JSX.Element;
}) {
  const desktop = platform.idiom !== 'terminal';
  return (
    <View style={{ flex: 1, minHeight: 0, minWidth: 0, backgroundColor: C.panel }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          height: desktop ? 38 : 26,
          paddingLeft: 12,
          paddingRight: 8,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
      >
        <If when={props.kind !== undefined}>
          <KindBadge kind={props.kind!} />
        </If>
        <Text
          style={{
            fontSize: 12.5,
            lineHeight: 17,
            fontWeight: fontWeights.semibold,
            ...ellipsis,
            color: C.text,
            flex: 1,
            minWidth: 0,
          }}
        >
          {props.title()}
        </Text>
        <If when={Boolean(props.subtitle?.())}>
          <Text
            style={{
              ...codeTextStyle,
              fontSize: 11,
              lineHeight: 14,
              color: props.subtitleColor?.() ?? C.muted,
              flexShrink: 0,
            }}
          >
            {props.subtitle?.()}
          </Text>
        </If>
        <IconButton icon="close" label={tr('Close record details')} onPress={props.close} />
      </View>
      <If when={Boolean(props.tabs && props.tabs().length > 0)}>
        <View
          role="tablist"
          style={{
            flexDirection: 'row',
            alignItems: 'stretch',
            height: desktop ? 32 : 22,
            paddingHorizontal: 8,
            gap: 2,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
          }}
        >
          <Each of={props.tabs!()} key={(tab) => tab.id}>
            {(tab) => {
              const active = () => props.activeTab?.() === tab().id;
              return (
                <Button
                  role="tab"
                  selected={active()}
                  accessibilityLabel={tab().label}
                  onPress={() => props.onSelectTab?.(tab().id)}
                  style={{
                    position: 'relative',
                    paddingHorizontal: 9,
                    justifyContent: 'center',
                    alignItems: 'center',
                    borderRadius: 0,
                    backgroundColor: 'transparent',
                  }}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Text
                    style={{
                      fontSize: 12,
                      lineHeight: 16,
                      fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                      color: active() ? C.accentText : C.muted,
                    }}
                  >
                    {tab().label}
                  </Text>
                  <If when={active()}>
                    <View
                      style={{
                        position: 'absolute',
                        left: 8,
                        right: 8,
                        bottom: 0,
                        height: 2,
                        borderRadius: 1,
                        backgroundColor: C.accent,
                      }}
                    />
                  </If>
                </Button>
              );
            }}
          </Each>
        </View>
      </If>
      <Scroll style={{ flex: 1, minHeight: 0 }}>
        <View style={{ padding: 12, gap: 10 }}>{props.children}</View>
      </Scroll>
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
      <Text style={{ fontSize: 12, lineHeight: 16, color: C.muted }}>{props.label}</Text>
      <If
        when={typeof props.value === 'number'}
        else={
          <Text
            style={{
              ...codeTextStyle,
              fontSize: 12,
              lineHeight: 16,
              color: props.accent ?? C.text,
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
          style={{ ...codeTextStyle, fontSize: 12, lineHeight: 16, color: props.accent ?? C.text }}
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
        borderRadius: radius(8),
        backgroundColor: C.surface,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        gap: 4,
      }}
    >
      <Text
        style={{
          fontSize: 11,
          lineHeight: 14,
          fontWeight: fontWeights.semibold,
          color: C.secondary,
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
  request(): AgentHistoryRequest;
  requestIndex?(): number;
  close(): void;
}) {
  const tab = signal<'overview' | 'timing' | 'usage'>('overview');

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
    const outTokens = finished?.usage?.output_tokens ?? undefined;
    const throughput =
      outTokens != null && outTokens > 0 && genMs != null && genMs >= 50
        ? ((outTokens * 1000) / genMs).toFixed(1) + ' tok/s'
        : undefined;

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
    const usage = props.request().finished?.usage;
    if (!usage) return [];
    const items = [
      { key: 'input', count: usage.input_tokens ?? 0, color: C.accent },
      { key: 'cacheRead', count: usage.cache_read_tokens ?? 0, color: C.success },
      { key: 'cacheWrite', count: usage.cache_write_tokens ?? 0, color: C.warning },
      {
        key: 'output',
        count: usage.output_tokens ?? 0,
        color: isDark() ? '#b6a3f0' : '#6e4fb3',
      },
      {
        key: 'reasoning',
        count: usage.reasoning_tokens ?? 0,
        color: isDark() ? '#96a8c6' : '#52607a',
      },
    ].filter((item) => item.count > 0);
    const total = items.reduce((sum, item) => sum + item.count, 0);
    if (total <= 0) return [];
    return items.map((item) => ({ ...item, share: item.count / total }));
  });

  const tabs = () => [
    { id: 'overview', label: tr('Overview') },
    { id: 'timing', label: tr('Timing') },
    { id: 'usage', label: tr('Token usage') },
  ];

  const isError = () => props.request().finished?.outcome === 'error';

  return (
    <Inspector
      kind={() => (props.request().purpose === 'summary' ? 'compaction' : 'request')}
      title={() => requestLabel(props.request(), props.requestIndex?.())}
      subtitle={() => requestStatus(props.request())}
      subtitleColor={() => requestDotColor(props.request())}
      tabs={tabs}
      activeTab={tab}
      onSelectTab={(id) => tab.set(id as 'overview' | 'timing' | 'usage')}
      close={props.close}
    >
      <View style={{ gap: 10 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingHorizontal: 10,
            paddingVertical: 7,
            borderRadius: radius(6),
            backgroundColor: C.surface,
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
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
              ...codeTextStyle,
              fontSize: 12,
              lineHeight: 16,
              color: C.text,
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
              borderRadius: radius(6),
              backgroundColor: mix(
                C.surface,
                isError() ? C.danger : C.warning,
                isDark() ? 0.16 : 0.1,
              ),
              borderWidth: lineWidth(),
              borderColor: isError() ? C.danger : C.warning,
            }}
          >
            <Text
              style={{
                ...codeTextStyle,
                fontSize: 11.5,
                lineHeight: 16,
                color: isError() ? C.danger : C.warning,
                userSelect: 'text',
              }}
            >
              {props.request().finished!.diagnostic!}
            </Text>
          </View>
        </If>

        <If when={(tab() === 'overview' || tab() === 'timing') && timingRows().length > 0}>
          <InspectorSection title={tr('Timing')}>
            <Each of={timingRows()} key={(row) => row.label}>
              {(row) => <MetricRow label={row().label} value={row().value} />}
            </Each>
          </InspectorSection>
        </If>

        <If when={(tab() === 'overview' || tab() === 'usage') && usageRows().length > 0}>
          <InspectorSection title={tr('Token usage')}>
            <If when={tokenBarSegments().length > 0}>
              <View
                style={{
                  flexDirection: 'row',
                  height: 6,
                  borderRadius: 3,
                  overflow: 'hidden',
                  backgroundColor: C.raised,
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
          </InspectorSection>
        </If>
      </View>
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
  selected(): boolean;
  activeTurn(): boolean;
  dimmed(): boolean;
  progress(): ToolActivity['phase'] | null;
  select(): void;
  canFold(): boolean;
  folded(): boolean;
  subcallCount(): number;
  toggle?(): void;
}) {
  const plugins = viewRuntimeContext();
  const desktop = platform.idiom !== 'terminal';
  const kind = () => trajectoryRecordKind(props.row());
  const isTool = () => kind() === 'tool' || kind() === 'subtool';
  const isError = () =>
    Boolean(
      props.row().tool?.result?.isError ||
        props.row().tool?.result?.settlement === 'rejected' ||
        props.row().role === 'failure',
    );
  const depth = () => Math.min(3, props.row().tool?.call?.ancestorToolUseIds.length ?? 0);
  const badgeWidth = () => (desktop ? (isCjkLocale() ? 72 : 86) : 56);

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
    platform.idiom === 'terminal'
      ? C.raised
      : mix(C.background, isError() ? C.danger : C.accent, isDark() ? 0.14 : 0.08);

  return (
    <View
      style={{
        position: 'relative',
        flexDirection: 'row',
        alignItems: 'center',
        height: desktop ? 30 : 20,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
        backgroundColor: props.selected() ? selectedBg() : C.background,
        opacity: props.dimmed() && !props.selected() ? dimmedOpacity() : 1,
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
            backgroundColor: mix(C.background, C.accent, isDark() ? 0.45 : 0.35),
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
            backgroundColor: isError() ? C.danger : C.accent,
          }}
        />
      </If>
      <Button
        accessibilityLabel={tr('Inspect {record}', {
          record: trajectoryLabel(props.row(), plugins),
        })}
        tooltip={textTooltip(() => {
          const secondary = secondaryText();
          return secondary ? primaryText() + ' — ' + secondary : primaryText();
        })}
        selected={props.selected()}
        onPress={props.select}
        style={{
          height: '100%',
          flex: 1,
          minWidth: 0,
          borderRadius: 0,
          paddingLeft: 10,
          paddingRight: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          backgroundColor: 'transparent',
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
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
          <KindBadge kind={kind} />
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
                backgroundColor: C.line,
                flexShrink: 0,
              }}
            />
          </If>
          <Text
            style={{
              ...(isTool() ? codeTextStyle : {}),
              fontSize: isTool() ? 12 : 12.5,
              lineHeight: 16,
              fontWeight: isTool() ? fontWeights.medium : fontWeights.regular,
              color: kind() === 'failure' ? C.danger : kind() === 'thinking' ? C.secondary : C.text,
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
                ...codeTextStyle,
                fontSize: 11.5,
                lineHeight: 15,
                color: C.secondary,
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
              <Text style={{ fontSize: 11, lineHeight: 14, color: C.muted }}>→</Text>
              <Text
                style={{
                  ...codeTextStyle,
                  fontSize: 11.5,
                  lineHeight: 15,
                  color:
                    inlineResult()!.tone === 'danger'
                      ? C.danger
                      : inlineResult()!.tone === 'warning'
                        ? C.warning
                        : C.secondary,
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
                borderRadius: radius(4),
                backgroundColor: C.surface,
                flexShrink: 0,
              }}
            >
              <Icon name="paperclip" size={10} color={C.muted} />
              <Text style={{ ...codeTextStyle, fontSize: 10, lineHeight: 13, color: C.muted }}>
                {String(attachmentCount())}
              </Text>
            </View>
          </If>
        </View>
        <Text
          style={{
            ...codeTextStyle,
            fontSize: 11,
            lineHeight: 14,
            color: C.muted,
            flexShrink: 0,
          }}
        >
          {timestamp(props.row())}
        </Text>
      </Button>
      <If when={props.canFold()}>
        <Button
          accessibilityLabel={
            props.folded() ? tr('Expand tool subcalls') : tr('Collapse tool subcalls')
          }
          tooltip={textTooltip(() =>
            props.folded() ? tr('Expand tool subcalls') : tr('Collapse tool subcalls'),
          )}
          onPress={props.toggle!}
          style={{
            position: 'absolute',
            left: 8,
            height: 19,
            paddingHorizontal: 4,
            borderRadius: radius(4),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 2,
            backgroundColor: props.folded() ? C.surface : 'transparent',
          }}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
          focusStyle={quietFocusStyle()}
        >
          <Icon name={props.folded() ? 'right' : 'down'} size={11} color={C.muted} />
          <If when={props.subcallCount() > 0}>
            <Text style={{ ...codeTextStyle, fontSize: 10, lineHeight: 13, color: C.muted }}>
              {String(props.subcallCount())}
            </Text>
          </If>
        </Button>
      </If>
    </View>
  );
}

export function TrajectoryInspector(props: {
  row(): Row;
  rowId: string;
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

  const metaRows = computed(() => {
    const row = props.row();
    const rows: Array<{ label: string; value: string }> = [
      {
        label: tr('Started at'),
        value: row.timestamp != null ? timelineTime(row.timestamp, true) : '',
      },
    ];
    if (row.closedAt != null && row.timestamp != null && row.closedAt >= row.timestamp) {
      rows.push({
        label: tr('Duration'),
        value: formatDuration(row.closedAt - row.timestamp, 'milliseconds'),
      });
    }
    if (row.tool?.call?.name) {
      rows.push({ label: tr('Tool'), value: row.tool.call.name });
    }
    if (row.tool?.result?.settlement) {
      rows.push({ label: tr('Details'), value: row.tool.result.settlement });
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
      subtitle={() => timestamp(props.row())}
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
                borderRadius: radius(6),
                backgroundColor: C.surface,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
              }}
            >
              <Each of={metaRows()} key={(entry) => entry.label}>
                {(entry) => (
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                    <Text style={{ fontSize: 11, lineHeight: 14, color: C.muted }}>
                      {entry().label}
                    </Text>
                    <Text
                      style={{
                        ...codeTextStyle,
                        fontSize: 11,
                        lineHeight: 14,
                        color: C.text,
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
            <If when={props.row().timestamp != null}>
              <MetricRow label="timestamp" value={String(props.row().timestamp)} />
            </If>
          </InspectorSection>
          <If when={props.row().text.length > 0}>
            <View
              style={{
                padding: 10,
                borderRadius: radius(8),
                backgroundColor: C.surface,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
              }}
            >
              <Text
                style={{
                  ...codeTextStyle,
                  fontSize: 11.5,
                  lineHeight: 17,
                  color: C.text,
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
