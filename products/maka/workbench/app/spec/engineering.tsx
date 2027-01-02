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
  cleanup,
  computed,
  createAnimatedValue,
  effect,
  platform,
  signal,
  Text,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import {
  Button,
  FONT_WEIGHTS,
  Pill,
  StatusDot,
  UiIcon,
  capsuleRadius,
  compositeOver,
  concentricRadius,
  proportionalLineHeight,
  readable,
  resolveFocusRingStyle,
  resolveThemeCornerRadius,
  useResolvedTheme,
  withAlpha,
  type PillTone,
} from '@maka-agent/ui';
import { resolveCodePalette, tokenizeCodeLine, type CodePalette } from './codeHighlight.ts';
import {
  FLOW_HORIZONTAL_GAP,
  FLOW_NODE_MIN_WIDTH,
  applyFlowNodeSelect,
  computeFlowBackEdgeCurve,
  computeFlowBackEdgeReserve,
  computeFlowMinHorizontalWidth,
  createFlowSelectionState,
  formatTraceStepPrimary,
  formatTraceTerminalLine,
  hasCompareContent,
  isFlowEdgeActive,
  isFlowNodeClickable,
  parseCompareSide,
  parseTraceSteps,
  resolveActiveFlowSelection,
  syncExternalFlowSelection,
  type CompareSide,
} from './engineeringCore.ts';
import { useBoundField, type SpecElementRenderContext } from './runtime.tsx';
import { parseSpecSourceRef, type SpecSourceRef } from './sourceRefCore.ts';
import {
  SINGLE_LINE_ELLIPSIS,
  SPEC_SPRING,
  SourceRefChip,
  SpecEmptyState,
  SpecReveal,
  SpecSurfaceScope,
  TABULAR_NUMS,
  continuousCorner,
  resolveSpecSurface,
  resolveSpecTone,
  specTransition,
  useSpecSurfaceDepth,
} from './surface.tsx';

const theme = () => useResolvedTheme();

function str(value: unknown, fallback = ''): string {
  if (value === null || value === undefined) return fallback;
  return String(value);
}

function num(value: unknown, fallback = 0): number {
  const n = typeof value === 'number' ? value : Number(value);
  return Number.isFinite(n) ? n : fallback;
}

type EngineeringStatus =
  | 'todo'
  | 'doing'
  | 'done'
  | 'failed'
  | 'changed'
  | 'dim'
  | 'ok'
  | 'slow'
  | 'error'
  | 'improved';

function statusToPillTone(status: string | undefined): PillTone {
  switch (status) {
    case 'doing':
    case 'active':
    case 'changed':
      return 'accent';
    case 'done':
    case 'ok':
    case 'improved':
    case 'success':
      return 'success';
    case 'failed':
    case 'error':
    case 'danger':
      return 'danger';
    case 'slow':
    case 'warning':
      return 'warning';
    default:
      return 'neutral';
  }
}

/**
 * Renders an interactive button when clickable, or a clean View otherwise.
 * Prevents non-clickable tiles/rows from taking disabled dimming or fake hover states.
 */
function InteractiveBox(props: {
  clickable: () => boolean;
  accessibilityLabel: string;
  onPress: () => void;
  onHoverChange?: (hovered: boolean) => void;
  onLayout?: (event: {
    bounds: { origin: { x: number; y: number }; size: { width: number; height: number } };
  }) => void;
  style: () => ViewStyle;
  hoverStyle?: () => ViewStyle;
  activeStyle?: () => ViewStyle;
  children: JSX.Element;
}) {
  return (
    <If
      when={props.clickable()}
      else={
        <View
          onLayout={props.onLayout}
          onMouseEnter={props.onHoverChange ? () => props.onHoverChange!(true) : undefined}
          onMouseLeave={props.onHoverChange ? () => props.onHoverChange!(false) : undefined}
          style={props.style()}
        >
          {props.children}
        </View>
      }
    >
      <Button
        emphasis="bare"
        accessibilityLabel={props.accessibilityLabel}
        onLayout={props.onLayout}
        onMouseEnter={props.onHoverChange ? () => props.onHoverChange!(true) : undefined}
        onMouseLeave={props.onHoverChange ? () => props.onHoverChange!(false) : undefined}
        onPress={props.onPress}
        style={{ minHeight: 0, ...props.style() }}
        hoverStyle={props.hoverStyle?.()}
        activeStyle={props.activeStyle?.()}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        {props.children}
      </Button>
    </If>
  );
}

function EngineeringFrame(props: {
  ctx: SpecElementRenderContext;
  title: () => string;
  subtitle?: () => string;
  badge?: () => string;
  sourceRef?: () => SpecSourceRef | null;
  headerRight?: JSX.Element;
  onWidth?: (width: number) => void;
  children: JSX.Element;
}) {
  const t = () => theme();
  const surface = useSpecSurfaceDepth();
  const container = () =>
    resolveSpecSurface(t(), surface, surface.depth === 0 ? 'card' : 'well', { inset: 4 });
  const effectiveRef = () => props.sourceRef?.() ?? props.ctx.sourceRef();

  return (
    <View
      onLayout={
        props.onWidth
          ? ({ bounds }) => {
              const w = Math.round(bounds.size.width);
              if (w > 0) props.onWidth!(w);
            }
          : undefined
      }
      style={{
        width: '100%',
        minWidth: 0,
        padding: t().terminal ? 8 : 16,
        gap: 12,
        ...container().style,
        overflow: 'hidden',
      }}
    >
      <If
        when={Boolean(
          props.title() ||
            props.subtitle?.() ||
            props.badge?.() ||
            effectiveRef() ||
            props.headerRight,
        )}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'flex-start',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, minWidth: 0 }}>
              <If when={Boolean(props.title())}>
                <Text
                  style={{
                    fontSize: t().typography.fontSizes.body,
                    lineHeight: proportionalLineHeight(t().typography.fontSizes.body, t().terminal),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: t().colors.text,
                    flexShrink: 1,
                    ...SINGLE_LINE_ELLIPSIS,
                  }}
                >
                  {props.title()}
                </Text>
              </If>
              <If when={Boolean(props.badge?.())}>
                <Pill tone="neutral" label={props.badge!()} surface="sheet" />
              </If>
            </View>
            <If when={Boolean(props.subtitle?.())}>
              <Text
                style={{
                  fontSize: t().typography.fontSizes.secondary,
                  lineHeight: proportionalLineHeight(
                    t().typography.fontSizes.secondary,
                    t().terminal,
                  ),
                  color: t().colors.muted,
                  ...SINGLE_LINE_ELLIPSIS,
                }}
              >
                {props.subtitle!()}
              </Text>
            </If>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}>
            {props.headerRight}
            <SourceRefChip
              sourceRef={effectiveRef}
              canOpen={() => props.ctx.canOpenSourceRef(effectiveRef())}
              onOpen={(ref) => void props.ctx.openSourceRef(ref)}
              compact
            />
          </View>
        </View>
      </If>
      <SpecSurfaceScope inset={4} radius={container().radius}>
        {props.children}
      </SpecSurfaceScope>
    </View>
  );
}

/** Draws a clean filled vector triangle arrowhead oriented along (angle). */
function drawArrowHead(
  cx: Parameters<NonNullable<Parameters<typeof Canvas>[0]['draw']>>[0],
  tipX: number,
  tipY: number,
  angle: number,
  size: number,
  color: string,
) {
  const spread = 0.44;
  cx.fillStyle = color;
  cx.beginPath();
  cx.moveTo(tipX, tipY);
  cx.lineTo(tipX - size * Math.cos(angle - spread), tipY - size * Math.sin(angle - spread));
  cx.lineTo(tipX - size * Math.cos(angle + spread), tipY - size * Math.sin(angle + spread));
  cx.closePath();
  cx.fill();
}

/** Draws a crisp rounded label pill centered at (x, y) on a Canvas. */
function drawCanvasPill(
  cx: Parameters<NonNullable<Parameters<typeof Canvas>[0]['draw']>>[0],
  x: number,
  y: number,
  label: string,
  opts: {
    bg: string;
    border: string;
    ink: string;
    radius: number;
    fontSize?: number;
    bold?: boolean;
  },
) {
  const size = opts.fontSize ?? 12;
  cx.font = `${opts.bold ? 600 : 500} ${size}px system-ui`;
  const m = cx.measureText(label);
  const padX = 5;
  const w = Math.ceil(m.width) + padX * 2;
  const h = size + 8;
  const left = x - w / 2;
  const top = y - h / 2;
  cx.fillStyle = opts.bg;
  cx.beginPath();
  cx.roundRect(left, top, w, h, opts.radius > 0 ? h / 2 : 0);
  cx.fill();
  cx.strokeStyle = opts.border;
  cx.lineWidth = 1;
  cx.stroke();
  cx.fillStyle = opts.ink;
  cx.textAlign = 'center';
  cx.textBaseline = 'middle';
  cx.fillText(label, x, y + 0.5);
}

/** Renders a single syntax-highlighted code line as one native paragraph with inline spans. */
function HighlightedCodeLine(props: {
  text: string;
  language?: string;
  palette: () => CodePalette;
  fontSize: () => number;
  lineHeight: () => number;
}) {
  const tokens = computed(() => tokenizeCodeLine(props.text, props.language));
  return (
    <Text
      style={{
        fontFamily: 'monospace',
        fontSize: props.fontSize(),
        lineHeight: props.lineHeight(),
        color: props.palette().plain,
        flex: 1,
        minWidth: 0,
        ...SINGLE_LINE_ELLIPSIS,
      }}
    >
      <If when={tokens().length > 0} else={' '}>
        <Each of={tokens()} key={(tok, i) => `${i}:${tok.kind}:${tok.text}`}>
          {(tok) => <Text style={{ color: props.palette()[tok().kind] }}>{tok().text}</Text>}
        </Each>
      </If>
    </Text>
  );
}

// ============================================================================
// 1. FlowDiagram: Native <Canvas> Bezier topology + real back-edges + 120Hz flow
// ============================================================================

type FlowNode = {
  id: string;
  label: string;
  detail: string;
  badge: string;
  status: EngineeringStatus;
  sourceRef: SpecSourceRef | null;
};

type FlowEdge = {
  from: string;
  to: string;
  label: string;
  active: boolean;
  dashed: boolean;
  status?: string;
};

type BoxRect = { x: number; y: number; width: number; height: number };

export function renderFlowDiagram(ctx: SpecElementRenderContext): JSX.Element {
  const t = () => theme();
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const width = signal(0);
  const boundSelected = useBoundField(ctx.bindings, 'selected', () => undefined);
  const externalSelected = () =>
    typeof p().selected === 'string' && p().selected ? (p().selected as string) : null;
  const selectionModel = createFlowSelectionState(externalSelected());
  const ownSelected = signal<string | null>(selectionModel.ownSelected);
  const hoveredId = signal<string | null>(null);
  const nodeRects = signal<ReadonlyMap<string, BoxRect>>(new Map());
  const flowPhase = createAnimatedValue(0);

  effect(() => {
    const synced = syncExternalFlowSelection(selectionModel, externalSelected());
    ownSelected.set(synced);
  });

  const flowData = computed(() => {
    const rawNodes = Array.isArray(p().nodes) ? (p().nodes as unknown[]) : [];
    const nodes: FlowNode[] = rawNodes
      .filter((n): n is Record<string, unknown> => Boolean(n) && typeof n === 'object')
      .map((n, idx) => ({
        id: str(n.id, `node-${idx}`),
        label: str(n.label, `Step ${idx + 1}`),
        detail: str(n.detail),
        badge: str(n.badge),
        status: str(n.status, 'todo') as EngineeringStatus,
        sourceRef: parseSpecSourceRef(n.sourceRef),
      }));

    const rawEdges = Array.isArray(p().edges) ? (p().edges as unknown[]) : [];
    const edges: FlowEdge[] = rawEdges
      .filter((e): e is Record<string, unknown> => Boolean(e) && typeof e === 'object')
      .map((e) => ({
        from: str(e.from),
        to: str(e.to),
        label: str(e.label),
        active: Boolean(e.active),
        dashed: Boolean(e.dashed),
        status: typeof e.status === 'string' ? e.status : undefined,
      }))
      .filter((e) => e.from && e.to);

    const nodeIndex = new Map<string, number>();
    const nodeById = new Map<string, FlowNode>();
    for (let i = 0; i < nodes.length; i++) {
      const n = nodes[i]!;
      nodeIndex.set(n.id, i);
      nodeById.set(n.id, n);
    }

    const backEdges: FlowEdge[] = [];
    const forwardEdges: FlowEdge[] = [];
    let hasActiveEdge = false;
    for (const e of edges) {
      const fromI = nodeIndex.get(e.from);
      const toI = nodeIndex.get(e.to);
      if (fromI === undefined || toI === undefined) continue;
      if (isFlowEdgeActive(e, nodeById.get(e.from)?.status, nodeById.get(e.to)?.status)) {
        hasActiveEdge = true;
      }
      if (toI <= fromI) {
        backEdges.push(e);
      } else {
        forwardEdges.push(e);
      }
    }
    return { nodes, edges, forwardEdges, backEdges, nodeIndex, nodeById, hasActiveEdge };
  });

  effect(() => {
    const animate = flowData().hasActiveEdge && !t().terminal && !t().reducedMotion;
    if (!animate) {
      flowPhase.stop();
      flowPhase.set(0);
      return;
    }
    flowPhase.set(0);
    void flowPhase.keyframes([0, -44], {
      duration: 1400,
      easing: 'linear',
      iterations: 'infinite',
    });
    cleanup(() => flowPhase.stop());
  });

  const activeSelectedId = () => {
    // Subscribe to ownSelected so uncontrolled clicks re-render reactively
    const _local = ownSelected();
    return resolveActiveFlowSelection(
      selectionModel,
      externalSelected(),
      Boolean(boundSelected.path()),
    );
  };

  const vertical = () => {
    if (p().direction === 'vertical') return true;
    if (t().terminal || platform.idiom === 'phone') return true;
    const w = width();
    return w > 0 && w < computeFlowMinHorizontalWidth(flowData().nodes.length);
  };

  const backReserve = () =>
    computeFlowBackEdgeReserve(flowData().backEdges.length, vertical(), width());
  const wellSurface = () => resolveSpecSurface(t(), surface, 'well', { inset: 4 });
  const sharp = () => t().terminal || resolveThemeCornerRadius(t(), { kind: 'sheet' }) <= 0;

  return (
    <EngineeringFrame
      ctx={ctx}
      title={() => str(p().title)}
      subtitle={() => str(p().subtitle)}
      onWidth={(w) => {
        if (Math.abs(w - width()) >= 8) width.set(w);
      }}
    >
      <If
        when={flowData().nodes.length > 0}
        else={<SpecEmptyState message="No flow stages to display" />}
      >
        <View
          style={{
            width: '100%',
            position: 'relative',
            paddingTop: 12,
            paddingLeft: 12,
            paddingRight: 12 + backReserve().right,
            paddingBottom: 12 + backReserve().bottom,
            ...wellSurface().style,
          }}
        >
          {/* Native 120Hz Canvas topology layer for Bezier edges, back-edges, and animated flow */}
          <If when={!t().terminal}>
            <Canvas
              accessibilityElementsHidden
              style={[
                { position: 'absolute', top: 0, left: 0, right: 0, bottom: 0 },
                { pointerEvents: 'none' },
              ]}
              draw={(cx, { width: cw, height: ch }) => {
                const current = t();
                const data = flowData();
                const rects = nodeRects();
                const hov = hoveredId();
                const isVert = vertical();
                const wellBg = wellSurface().backgroundHex;
                const accentTone = resolveSpecTone('doing', current, wellBg);
                const neutralStroke = withAlpha(
                  current.colors.secondary,
                  current.dark ? 0.52 : 0.45,
                );
                const pillBg = current.surfaces.sheet.background;

                if (cw <= 0 || ch <= 0 || rects.size === 0) return;

                const isIncident = (e: FlowEdge) => hov === null || e.from === hov || e.to === hov;

                // 1. Forward & branch edges
                for (const e of data.forwardEdges) {
                  const rFrom = rects.get(e.from);
                  const rTo = rects.get(e.to);
                  if (!rFrom || !rTo) continue;

                  const fromNode = data.nodeById.get(e.from);
                  const toNode = data.nodeById.get(e.to);
                  const active = isFlowEdgeActive(e, fromNode?.status, toNode?.status);
                  const edgeTone = e.status
                    ? resolveSpecTone(e.status, current, wellBg)
                    : active
                      ? accentTone
                      : null;
                  const incident = isIncident(e);
                  const strokeColor = edgeTone
                    ? readable(edgeTone.solid, wellBg, 3.0)
                    : neutralStroke;
                  const alpha = hov !== null && !incident ? 0.24 : 1;

                  let x1: number;
                  let y1: number;
                  let x2: number;
                  let y2: number;
                  let c1x: number;
                  let c1y: number;
                  let c2x: number;
                  let c2y: number;
                  let arrowAngle: number;
                  let labelX: number;
                  let labelY: number;

                  if (!isVert) {
                    x1 = rFrom.x + rFrom.width;
                    y1 = rFrom.y + rFrom.height / 2;
                    x2 = rTo.x - 2;
                    y2 = rTo.y + rTo.height / 2;
                    const span = Math.max(16, Math.abs(x2 - x1));
                    const isJump =
                      (data.nodeIndex.get(e.to) ?? 0) - (data.nodeIndex.get(e.from) ?? 0) > 1;
                    if (isJump) {
                      const arcLift = Math.min(34, 18 + span * 0.08);
                      c1x = x1 + span * 0.25;
                      c1y = y1 - arcLift;
                      c2x = x2 - span * 0.25;
                      c2y = y2 - arcLift;
                      labelX = (x1 + x2) / 2;
                      labelY = Math.min(y1, y2) - arcLift * 0.78;
                    } else {
                      c1x = x1 + span * 0.45;
                      c1y = y1;
                      c2x = x2 - span * 0.45;
                      c2y = y2;
                      labelX = (x1 + x2) / 2;
                      labelY = (y1 + y2) / 2 - 14;
                    }
                    arrowAngle = Math.atan2(y2 - c2y, x2 - c2x);
                  } else {
                    x1 = rFrom.x + rFrom.width / 2;
                    y1 = rFrom.y + rFrom.height;
                    x2 = rTo.x + rTo.width / 2;
                    y2 = rTo.y - 2;
                    const span = Math.max(12, Math.abs(y2 - y1));
                    c1x = x1;
                    c1y = y1 + span * 0.5;
                    c2x = x2;
                    c2y = y2 - span * 0.5;
                    arrowAngle = Math.PI / 2;
                    labelX = (x1 + x2) / 2 + 44;
                    labelY = (y1 + y2) / 2;
                  }

                  cx.save();
                  cx.globalAlpha = alpha;
                  cx.strokeStyle = strokeColor;
                  cx.lineWidth = active || (hov !== null && incident) ? 2 : 1.5;
                  cx.lineCap = 'round';
                  if (e.dashed) cx.setLineDash([5, 4]);
                  cx.beginPath();
                  cx.moveTo(x1, y1);
                  cx.bezierCurveTo(c1x, c1y, c2x, c2y, x2, y2);
                  cx.stroke();

                  // Animated 120Hz specular flow dash on active edges
                  if (active && !current.reducedMotion) {
                    cx.setLineDash([7, 15]);
                    cx.lineDashOffset = flowPhase;
                    cx.strokeStyle = current.dark
                      ? 'rgba(255,255,255,0.62)'
                      : withAlpha(edgeTone ? edgeTone.solidSoft : current.colors.accent, 0.95);
                    cx.lineWidth = 2.25;
                    cx.beginPath();
                    cx.moveTo(x1, y1);
                    cx.bezierCurveTo(c1x, c1y, c2x, c2y, x2, y2);
                    cx.stroke();
                  }

                  cx.setLineDash([]);
                  drawArrowHead(cx, x2, y2, arrowAngle, 7, strokeColor);

                  if (e.label) {
                    drawCanvasPill(cx, labelX, labelY, e.label, {
                      bg: pillBg,
                      border: edgeTone ? edgeTone.border : withAlpha(current.colors.line, 0.72),
                      ink: edgeTone ? edgeTone.ink : current.colors.secondary,
                      radius: sharp() ? 0 : 10,
                      fontSize: 12,
                    });
                  }
                  cx.restore();
                }

                // 2. Real arched Bezier back-edges (bottom arc in horizontal, right outer channel in vertical)
                let maxNodeRight = 0;
                for (const rect of rects.values()) {
                  maxNodeRight = Math.max(maxNodeRight, rect.x + rect.width);
                }
                data.backEdges.forEach((e, bIdx) => {
                  const rFrom = rects.get(e.from);
                  const rTo = rects.get(e.to);
                  if (!rFrom || !rTo) return;
                  const fromNode = data.nodeById.get(e.from);
                  const toNode = data.nodeById.get(e.to);
                  const active = isFlowEdgeActive(e, fromNode?.status, toNode?.status);
                  const incident = isIncident(e);
                  const tone = resolveSpecTone(
                    e.status ?? (active ? 'doing' : 'warning'),
                    current,
                    wellBg,
                  );
                  const alpha = hov !== null && !incident ? 0.24 : 1;
                  const curve = computeFlowBackEdgeCurve(
                    rFrom,
                    rTo,
                    bIdx,
                    isVert,
                    maxNodeRight,
                    backReserve().right,
                    data.backEdges.length,
                  );

                  const backStroke = readable(tone.solid, wellBg, 3.0);
                  cx.save();
                  cx.globalAlpha = alpha;
                  cx.strokeStyle = backStroke;
                  cx.lineWidth = 1.75;
                  cx.lineCap = 'round';
                  cx.setLineDash([6, 4]);
                  cx.beginPath();
                  cx.moveTo(curve.x1, curve.y1);
                  cx.bezierCurveTo(curve.c1x, curve.c1y, curve.c2x, curve.c2y, curve.x2, curve.y2);
                  cx.stroke();

                  if (active && !current.reducedMotion) {
                    cx.setLineDash([6, 16]);
                    cx.lineDashOffset = flowPhase;
                    cx.strokeStyle = current.dark ? 'rgba(255,255,255,0.58)' : tone.solidSoft;
                    cx.lineWidth = 2;
                    cx.beginPath();
                    cx.moveTo(curve.x1, curve.y1);
                    cx.bezierCurveTo(
                      curve.c1x,
                      curve.c1y,
                      curve.c2x,
                      curve.c2y,
                      curve.x2,
                      curve.y2,
                    );
                    cx.stroke();
                  }

                  cx.setLineDash([]);
                  drawArrowHead(cx, curve.x2, curve.y2, curve.arrowAngle, 7, backStroke);

                  if (e.label) {
                    drawCanvasPill(cx, curve.labelX, curve.labelY, e.label, {
                      bg: pillBg,
                      border: tone.border,
                      ink: tone.ink,
                      radius: sharp() ? 0 : 10,
                      fontSize: 12,
                    });
                  }
                  cx.restore();
                });
              }}
            />
          </If>

          {/* Interactive node tiles */}
          <View
            style={{
              width: '100%',
              flexDirection: vertical() ? 'column' : 'row',
              alignItems: 'stretch',
              gap: vertical() ? 24 : FLOW_HORIZONTAL_GAP,
            }}
          >
            <Each of={flowData().nodes} key={(node) => node.id}>
              {(node, idx) => {
                const tile = () =>
                  resolveSpecSurface(
                    t(),
                    { depth: surface.depth + 1, outerRadius: wellSurface().radius },
                    'tile',
                    {
                      inset: 4,
                    },
                  );
                const tone = () => resolveSpecTone(node().status, t(), tile().backgroundHex);
                const isSelected = () => activeSelectedId() === node().id;
                const isHovered = () => hoveredId() === node().id;
                const clickable = () =>
                  isFlowNodeClickable({
                    hasSourceRef: Boolean(
                      node().sourceRef && ctx.canOpenSourceRef(node().sourceRef),
                    ),
                    nodeCount: flowData().nodes.length,
                    hasSelectedBinding: Boolean(boundSelected.path()),
                    hasSelectListener: Boolean(ctx.element().on?.select),
                  });

                return (
                  <SpecReveal
                    index={idx()}
                    onLayout={({ bounds }) => {
                      const rect: BoxRect = {
                        x: Math.round(bounds.origin.x) + 12,
                        y: Math.round(bounds.origin.y) + 12,
                        width: Math.round(bounds.size.width),
                        height: Math.round(bounds.size.height),
                      };
                      if (rect.width <= 0 || rect.height <= 0) return;
                      const prev = nodeRects().get(node().id);
                      if (
                        prev &&
                        Math.abs(prev.x - rect.x) < 2 &&
                        Math.abs(prev.y - rect.y) < 2 &&
                        Math.abs(prev.width - rect.width) < 2 &&
                        Math.abs(prev.height - rect.height) < 2
                      ) {
                        return;
                      }
                      const next = new Map(nodeRects());
                      next.set(node().id, rect);
                      nodeRects.set(next);
                    }}
                    style={{
                      flex: vertical() ? undefined : 1,
                      minWidth: vertical() ? 0 : FLOW_NODE_MIN_WIDTH,
                    }}
                  >
                    <InteractiveBox
                      clickable={clickable}
                      accessibilityLabel={node().label}
                      onHoverChange={(h) => hoveredId.set(h ? node().id : null)}
                      onPress={() => {
                        const nextId = applyFlowNodeSelect(selectionModel, node().id, {
                          hasBinding: Boolean(boundSelected.path()),
                          writeBinding: (val) => boundSelected.write(val),
                          emitSelect: () => ctx.emit('select'),
                        });
                        ownSelected.set(nextId);
                        if (node().sourceRef) void ctx.openSourceRef(node().sourceRef);
                      }}
                      style={() => ({
                        width: '100%',
                        minWidth: 0,
                        flexDirection: 'column',
                        alignItems: 'stretch',
                        justifyContent: 'flex-start',
                        paddingHorizontal: 12,
                        paddingVertical: 12,
                        gap: 4,
                        ...tile().style,
                        backgroundColor:
                          isSelected() || node().status === 'doing' || node().status === 'failed'
                            ? tone().fill
                            : tile().backgroundHex,
                        borderWidth: 1,
                        borderColor:
                          isSelected() ||
                          isHovered() ||
                          node().status === 'doing' ||
                          node().status === 'failed'
                            ? tone().border
                            : withAlpha(t().colors.line, t().dark ? 0.56 : 0.72),
                        ...specTransition(
                          t(),
                          'background-color, border-color, box-shadow',
                          t().motion.hoverIn,
                        ),
                      })}
                      hoverStyle={() => ({
                        borderColor: tone().solid,
                        backgroundColor: tone().fill,
                      })}
                      activeStyle={() => ({
                        backgroundColor: withAlpha(tone().solid, t().dark ? 0.24 : 0.16),
                      })}
                    >
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          gap: 8,
                        }}
                      >
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            flex: 1,
                            minWidth: 0,
                          }}
                        >
                          <StatusDot
                            tone={tone().dotTone}
                            color={tone().solid}
                            surface="sheet"
                            ring={node().status === 'todo' || node().status === 'dim'}
                          />
                          <Text
                            style={{
                              fontSize: t().typography.fontSizes.secondary,
                              lineHeight: proportionalLineHeight(
                                t().typography.fontSizes.secondary,
                                t().terminal,
                              ),
                              fontWeight: FONT_WEIGHTS.semibold,
                              color: tone().isDim ? tone().ink : t().colors.text,
                              flexShrink: 1,
                              ...SINGLE_LINE_ELLIPSIS,
                            }}
                          >
                            {node().label}
                          </Text>
                        </View>
                        <If
                          when={Boolean(node().sourceRef && ctx.canOpenSourceRef(node().sourceRef))}
                        >
                          <UiIcon name="arrow" size={12} color={() => tone().ink} />
                        </If>
                      </View>
                      <If when={Boolean(node().detail)}>
                        <Text
                          style={{
                            fontSize: t().typography.fontSizes.caption,
                            lineHeight: proportionalLineHeight(
                              t().typography.fontSizes.caption,
                              t().terminal,
                            ),
                            color: tone().isDim ? tone().ink : t().colors.muted,
                            numberOfLines: 2,
                            textOverflow: 'ellipsis',
                          }}
                        >
                          {node().detail}
                        </Text>
                      </If>
                      <If when={Boolean(node().badge)}>
                        <View style={{ alignSelf: 'flex-start', paddingTop: 4 }}>
                          <Pill
                            tone={statusToPillTone(node().status)}
                            label={node().badge}
                            surface="sheet"
                          />
                        </View>
                      </If>
                    </InteractiveBox>
                  </SpecReveal>
                );
              }}
            </Each>
          </View>

          {/* Terminal text fallback for edges */}
          <If when={t().terminal && flowData().edges.length > 0}>
            <View style={{ gap: 4, paddingTop: 8 }}>
              <Each of={flowData().edges} key={(e, i) => `term:${i}:${e.from}:${e.to}`}>
                {(e) => (
                  <Text
                    style={{ fontSize: t().typography.fontSizes.caption, color: t().colors.muted }}
                  >
                    {`${e().from} -> ${e().to}${e().label ? ` (${e().label})` : ''}`}
                  </Text>
                )}
              </Each>
            </View>
          </If>
        </View>
      </If>
    </EngineeringFrame>
  );
}

// ============================================================================
// 2. SequenceTrace: Native <Canvas> lifelines, activation bars & vector arrows
// ============================================================================

type TraceParticipant = {
  id: string;
  label: string;
  role: string;
  sourceRef: SpecSourceRef | null;
};

const TRACE_ROW_HEIGHT = 48;
const TRACE_ROW_HEIGHT_WITH_DETAIL = 58;
const TRACE_TOP_PAD = 12;

export function renderSequenceTrace(ctx: SpecElementRenderContext): JSX.Element {
  const t = () => theme();
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const hoveredStep = signal<number | null>(null);

  const traceData = computed(() => {
    const rawParticipants = Array.isArray(p().participants) ? (p().participants as unknown[]) : [];
    const participants: TraceParticipant[] = rawParticipants
      .filter((x): x is Record<string, unknown> => Boolean(x) && typeof x === 'object')
      .map((x, idx) => ({
        id: str(x.id, `p-${idx}`),
        label: str(x.label, str(x.id, `Actor ${idx + 1}`)),
        role: str(x.role),
        sourceRef: parseSpecSourceRef(x.sourceRef),
      }));

    const indexById = new Map<string, number>();
    for (let i = 0; i < participants.length; i++) {
      indexById.set(participants[i]!.id, i);
    }

    const steps = parseTraceSteps(p().steps);
    const hasDetail = steps.some((s) => Boolean(s.detail));
    const rowHeight = hasDetail ? TRACE_ROW_HEIGHT_WITH_DETAIL : TRACE_ROW_HEIGHT;

    return { participants, indexById, steps, rowHeight };
  });

  const wellSurface = () => resolveSpecSurface(t(), surface, 'well', { inset: 4 });
  const sharp = () => t().terminal || resolveThemeCornerRadius(t(), { kind: 'sheet' }) <= 0;

  return (
    <EngineeringFrame ctx={ctx} title={() => str(p().title)} subtitle={() => str(p().subtitle)}>
      <If
        when={traceData().participants.length > 0 && traceData().steps.length > 0}
        else={<SpecEmptyState message="No sequence trace steps recorded" />}
      >
        <View style={{ width: '100%', gap: 0 }}>
          {/* Participant header row */}
          <View style={{ flexDirection: 'row', width: '100%', gap: 8 }}>
            <Each of={traceData().participants} key={(pt) => pt.id}>
              {(pt) => {
                const tile = () =>
                  resolveSpecSurface(
                    t(),
                    { depth: surface.depth + 1, outerRadius: wellSurface().radius },
                    'tile',
                    {
                      inset: 4,
                    },
                  );
                const clickable = () =>
                  Boolean(pt().sourceRef && ctx.canOpenSourceRef(pt().sourceRef));
                const accent = () => resolveSpecTone('accent', t(), tile().backgroundHex);
                return (
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <InteractiveBox
                      clickable={clickable}
                      accessibilityLabel={pt().label}
                      onPress={() => {
                        if (pt().sourceRef) void ctx.openSourceRef(pt().sourceRef);
                      }}
                      style={() => ({
                        width: '100%',
                        minWidth: 0,
                        flexDirection: 'column',
                        alignItems: 'center',
                        justifyContent: 'center',
                        paddingHorizontal: 12,
                        paddingVertical: 8,
                        ...tile().style,
                        gap: 2,
                      })}
                      hoverStyle={() => ({
                        borderColor: accent().border,
                        backgroundColor: accent().fill,
                      })}
                      activeStyle={() => ({
                        backgroundColor: withAlpha(accent().solid, t().dark ? 0.24 : 0.16),
                      })}
                    >
                      <Text
                        style={{
                          fontSize: t().typography.fontSizes.secondary,
                          lineHeight: proportionalLineHeight(
                            t().typography.fontSizes.secondary,
                            t().terminal,
                          ),
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: t().colors.text,
                          ...SINGLE_LINE_ELLIPSIS,
                        }}
                      >
                        {pt().label}
                      </Text>
                      <If when={Boolean(pt().role)}>
                        <Text
                          style={{
                            fontSize: t().typography.fontSizes.caption,
                            lineHeight: proportionalLineHeight(
                              t().typography.fontSizes.caption,
                              t().terminal,
                            ),
                            color: t().colors.muted,
                            ...SINGLE_LINE_ELLIPSIS,
                          }}
                        >
                          {pt().role}
                        </Text>
                      </If>
                    </InteractiveBox>
                  </View>
                );
              }}
            </Each>
          </View>

          {/* Native Canvas lifelines, activation bars, vector arrows, and clean error pills */}
          <View
            style={{
              position: 'relative',
              width: '100%',
              height: TRACE_TOP_PAD + traceData().steps.length * traceData().rowHeight + 8,
              marginTop: 4,
              ...wellSurface().style,
              overflow: 'hidden',
            }}
          >
            <If when={!t().terminal}>
              <Canvas
                accessibilityElementsHidden
                style={[
                  { position: 'absolute', top: 0, left: 0, right: 0, bottom: 0 },
                  { pointerEvents: 'none' },
                ]}
                draw={(cx, { width: cw, height: ch }) => {
                  const current = t();
                  const data = traceData();
                  const count = data.participants.length;
                  if (cw <= 0 || ch <= 0 || count === 0) return;

                  const colGap = 8;
                  const colW = (cw - colGap * (count - 1)) / count;
                  const laneX = (idx: number) => idx * (colW + colGap) + colW / 2;
                  const wellBg = wellSurface().backgroundHex;
                  const accentTone = resolveSpecTone('accent', current, wellBg);
                  const dangerTone = resolveSpecTone('danger', current, wellBg);
                  const mutedLine = withAlpha(current.colors.line, current.dark ? 0.65 : 0.78);
                  const hov = hoveredStep();

                  // 1. Dashed vertical lifelines
                  cx.save();
                  cx.strokeStyle = mutedLine;
                  cx.lineWidth = 1;
                  cx.setLineDash([4, 4]);
                  for (let i = 0; i < count; i++) {
                    const lx = Math.round(laneX(i)) + 0.5;
                    cx.beginPath();
                    cx.moveTo(lx, 0);
                    cx.lineTo(lx, ch - 8);
                    cx.stroke();
                  }
                  cx.restore();

                  const rowH = data.rowHeight;
                  // 2. Activation bars on active target lifelines
                  const activeSpan = new Map<number, { start: number; end: number }>();
                  data.steps.forEach((step, sIdx) => {
                    const toI = data.indexById.get(step.to);
                    if (toI === undefined) return;
                    const yCenter = TRACE_TOP_PAD + sIdx * rowH + rowH / 2;
                    const existing = activeSpan.get(toI);
                    if (!existing) {
                      activeSpan.set(toI, { start: yCenter - 12, end: yCenter + 14 });
                    } else {
                      existing.end = yCenter + 14;
                    }
                  });

                  for (const [colIdx, span] of activeSpan.entries()) {
                    const lx = laneX(colIdx);
                    cx.fillStyle = withAlpha(accentTone.solid, current.dark ? 0.22 : 0.16);
                    cx.strokeStyle = withAlpha(accentTone.solid, current.dark ? 0.55 : 0.42);
                    cx.lineWidth = 1;
                    cx.beginPath();
                    cx.roundRect(lx - 3.5, span.start, 7, Math.max(20, span.end - span.start), 3.5);
                    cx.fill();
                    cx.stroke();
                  }

                  // 3. Vector arrows, self-call loops, clean labels, and optional detail sub-captions
                  data.steps.forEach((step, sIdx) => {
                    const fromI = data.indexById.get(step.from);
                    const toI = data.indexById.get(step.to);
                    const rowTop = TRACE_TOP_PAD + sIdx * rowH;
                    const arrowY = rowTop + 26;
                    const isError = step.kind === 'error';
                    const isReturn = step.kind === 'return';
                    const isAsync = step.kind === 'async';
                    const isHov = hov === sIdx;

                    if (isHov) {
                      cx.fillStyle = current.states.quiet;
                      cx.beginPath();
                      cx.roundRect(4, rowTop + 2, cw - 8, rowH - 4, sharp() ? 0 : 8);
                      cx.fill();
                    }

                    if (fromI === undefined || toI === undefined) {
                      cx.font = '500 12px system-ui';
                      cx.fillStyle = isError ? dangerTone.ink : current.colors.secondary;
                      cx.textAlign = 'left';
                      cx.textBaseline = 'middle';
                      cx.fillText(formatTraceTerminalLine(step, sIdx), 16, arrowY);
                      return;
                    }

                    const stroke = isError
                      ? readable(dangerTone.solid, wellBg, 3.0)
                      : isReturn
                        ? readable(current.colors.muted, wellBg, 3.0)
                        : readable(accentTone.solid, wellBg, 3.0);

                    const xFrom = laneX(fromI);
                    const xTo = laneX(toI);
                    const labelFull = formatTraceStepPrimary(step, sIdx);

                    if (fromI === toI) {
                      // Self-call rounded loop (flips left on rightmost column so it never clips)
                      const goLeft = fromI === count - 1 && count > 1;
                      const dir = goLeft ? -1 : 1;
                      const loopW = Math.min(44, Math.max(24, colW * 0.34));
                      const y1 = arrowY - 7;
                      const y2 = arrowY + 9;
                      cx.save();
                      cx.strokeStyle = stroke;
                      cx.lineWidth = isError || isHov ? 2 : 1.75;
                      cx.lineCap = 'round';
                      if (isReturn || isAsync) cx.setLineDash([5, 4]);
                      cx.beginPath();
                      cx.moveTo(xFrom + dir * 4, y1);
                      cx.bezierCurveTo(
                        xFrom + dir * (loopW + 10),
                        y1,
                        xFrom + dir * (loopW + 10),
                        y2,
                        xFrom + dir * 6,
                        y2,
                      );
                      cx.stroke();
                      cx.setLineDash([]);
                      drawArrowHead(cx, xFrom + dir * 5, y2, goLeft ? 0 : Math.PI, 6.5, stroke);
                      cx.restore();

                      const textX = goLeft ? xFrom - loopW - 10 : xFrom + loopW + 10;
                      cx.font = '500 12px system-ui';
                      cx.fillStyle = isError ? dangerTone.ink : current.colors.text;
                      cx.textAlign = goLeft ? 'right' : 'left';
                      cx.textBaseline = 'middle';
                      cx.fillText(labelFull, textX, step.detail ? arrowY - 4 : arrowY + 1);
                      if (step.detail) {
                        cx.font = '400 12px system-ui';
                        cx.fillStyle = isError
                          ? dangerTone.ink
                          : readable(current.colors.muted, wellBg, 4.5);
                        cx.fillText(step.detail, textX, arrowY + 12);
                      }
                      return;
                    }

                    const ltr = xTo > xFrom;
                    const startX = xFrom + (ltr ? 4 : -4);
                    const endX = xTo + (ltr ? -6 : 6);
                    const midX = (startX + endX) / 2;

                    cx.save();
                    cx.strokeStyle = stroke;
                    cx.lineWidth = isError || isHov ? 2 : 1.75;
                    cx.lineCap = 'round';
                    if (isReturn || isAsync) cx.setLineDash([6, 4]);
                    cx.beginPath();
                    cx.moveTo(startX, arrowY);
                    cx.lineTo(endX, arrowY);
                    cx.stroke();
                    cx.setLineDash([]);
                    drawArrowHead(cx, endX, arrowY, ltr ? 0 : Math.PI, 7, stroke);
                    cx.restore();

                    if (isError) {
                      drawCanvasPill(cx, midX, arrowY - 12, labelFull, {
                        bg: current.surfaces.sheet.background,
                        border: dangerTone.border,
                        ink: dangerTone.ink,
                        radius: sharp() ? 0 : 10,
                        fontSize: 12,
                        bold: true,
                      });
                    } else {
                      cx.font = `${isReturn ? 400 : 500} 12px system-ui`;
                      cx.fillStyle = isReturn ? current.colors.secondary : current.colors.text;
                      cx.textAlign = 'center';
                      cx.textBaseline = 'alphabetic';
                      cx.fillText(labelFull, midX, arrowY - 8);
                    }

                    if (step.detail) {
                      cx.font = `${isError ? 500 : 400} 12px system-ui`;
                      cx.fillStyle = isError
                        ? dangerTone.ink
                        : readable(current.colors.muted, wellBg, 4.5);
                      cx.textAlign = 'center';
                      cx.textBaseline = 'top';
                      cx.fillText(step.detail, midX, arrowY + 6);
                    }
                  });
                }}
              />
            </If>

            {/* Transparent hit-target overlay rows for click-to-source and hover highlight */}
            <View style={{ width: '100%', paddingTop: TRACE_TOP_PAD }}>
              <Each of={traceData().steps} key={(s, idx) => `hit:${idx}:${s.from}:${s.to}`}>
                {(step, idx) => {
                  const clickable = () =>
                    Boolean(step().sourceRef && ctx.canOpenSourceRef(step().sourceRef));
                  return (
                    <InteractiveBox
                      clickable={clickable}
                      accessibilityLabel={`${step().from} to ${step().to}: ${step().label}`}
                      onHoverChange={(h) => hoveredStep.set(h && clickable() ? idx() : null)}
                      onPress={() => {
                        if (step().sourceRef) void ctx.openSourceRef(step().sourceRef);
                      }}
                      style={() => ({
                        width: '100%',
                        height: traceData().rowHeight,
                        justifyContent: 'center',
                        paddingHorizontal: 12,
                        backgroundColor: 'transparent',
                      })}
                    >
                      <If when={t().terminal}>
                        <Text
                          style={{
                            fontSize: t().typography.fontSizes.caption,
                            color: step().kind === 'error' ? t().colors.danger : t().colors.text,
                            ...TABULAR_NUMS,
                          }}
                        >
                          {formatTraceTerminalLine(step(), idx())}
                        </Text>
                      </If>
                    </InteractiveBox>
                  );
                }}
              </Each>
            </View>
          </View>
        </View>
      </If>
    </EngineeringFrame>
  );
}

// ============================================================================
// 3. BeforeAfter: Syntax-highlighted code diff + metrics/summary + lifted semantic tiles
// ============================================================================

export function renderBeforeAfter(ctx: SpecElementRenderContext): JSX.Element {
  const t = () => theme();
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const width = signal(0);

  const sides = computed(() => ({
    before: parseCompareSide(p().before, 'Before'),
    after: parseCompareSide(p().after, 'After'),
  }));
  const stacked = () =>
    p().layout === 'stacked' ||
    t().terminal ||
    platform.idiom === 'phone' ||
    (width() > 0 && width() < 520);

  const renderPanel = (side: () => CompareSide, variant: 'before' | 'after') => {
    const tile = () =>
      resolveSpecSurface(
        t(),
        { depth: surface.depth + 1, outerRadius: surface.outerRadius },
        'tile',
        {
          inset: 4,
        },
      );
    const well = () =>
      resolveSpecSurface(t(), { depth: surface.depth + 2, outerRadius: tile().radius }, 'well', {
        inset: 4,
      });
    const tone = () =>
      resolveSpecTone(variant === 'before' ? 'failed' : 'done', t(), tile().backgroundHex);
    const codePalette = computed(() => resolveCodePalette(t(), well().backgroundHex, false));
    const codeLines = () => (side().code ? side().code.split('\n') : []);
    const codeSize = () => t().typography.fontSizes.caption;
    const codeLH = () => proportionalLineHeight(codeSize(), t().terminal);

    return (
      <View
        style={{
          flex: stacked() ? undefined : 1,
          minWidth: 0,
          ...tile().style,
          borderColor: tone().border,
          padding: 12,
          gap: 8,
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <View
            style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0 }}
          >
            <StatusDot tone={tone().dotTone} color={tone().solid} surface="sheet" />
            <Text
              style={{
                fontSize: t().typography.fontSizes.secondary,
                lineHeight: proportionalLineHeight(
                  t().typography.fontSizes.secondary,
                  t().terminal,
                ),
                fontWeight: FONT_WEIGHTS.semibold,
                color: tone().ink,
                ...SINGLE_LINE_ELLIPSIS,
              }}
            >
              {side().label}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}>
            <If when={Boolean(side().badge)}>
              <Pill
                tone={variant === 'before' ? 'danger' : 'success'}
                label={side().badge}
                surface="sheet"
              />
            </If>
            <SourceRefChip
              sourceRef={() => side().sourceRef}
              canOpen={() => ctx.canOpenSourceRef(side().sourceRef)}
              onOpen={(ref) => void ctx.openSourceRef(ref)}
              compact
            />
          </View>
        </View>

        <If when={Boolean(side().summary)}>
          <Text
            style={{
              fontSize: t().typography.fontSizes.secondary,
              lineHeight: proportionalLineHeight(t().typography.fontSizes.secondary, t().terminal),
              color: t().colors.secondary,
            }}
          >
            {side().summary}
          </Text>
        </If>

        <If when={side().metrics.length > 0}>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
            <Each of={side().metrics} key={(m, i) => `${i}:${m.label}:${m.value}`}>
              {(m) => (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'baseline',
                    gap: 6,
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                    ...well().style,
                  }}
                >
                  <If when={Boolean(m().label)}>
                    <Text
                      style={{
                        fontSize: t().typography.fontSizes.caption,
                        lineHeight: proportionalLineHeight(
                          t().typography.fontSizes.caption,
                          t().terminal,
                        ),
                        color: t().colors.muted,
                      }}
                    >
                      {m().label}
                    </Text>
                  </If>
                  <Text
                    style={{
                      fontSize: t().typography.fontSizes.secondary,
                      lineHeight: proportionalLineHeight(
                        t().typography.fontSizes.secondary,
                        t().terminal,
                      ),
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: tone().ink,
                      ...TABULAR_NUMS,
                    }}
                  >
                    {m().value}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={codeLines().length > 0}>
          <View
            style={{
              ...well().style,
              paddingVertical: 8,
              paddingHorizontal: 8,
              gap: 2,
            }}
          >
            <Each of={codeLines()} key={(line, i) => `${i}:${line}`}>
              {(line) => (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    paddingHorizontal: 4,
                    paddingVertical: 1,
                    backgroundColor: withAlpha(tone().solid, t().dark ? 0.08 : 0.055),
                    ...continuousCorner(t(), concentricRadius(well().radius, 4)),
                  }}
                >
                  <Text
                    style={{
                      fontFamily: 'monospace',
                      fontSize: codeSize(),
                      lineHeight: codeLH(),
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: tone().ink,
                      width: 12,
                      textAlign: 'center',
                      flexShrink: 0,
                      ...TABULAR_NUMS,
                    }}
                  >
                    {variant === 'before' ? '-' : '+'}
                  </Text>
                  <HighlightedCodeLine
                    text={line()}
                    language={side().language}
                    palette={codePalette}
                    fontSize={codeSize}
                    lineHeight={codeLH}
                  />
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={side().items.length > 0}>
          <View style={{ gap: 4 }}>
            <Each of={side().items} key={(it, i) => `${i}:${it}`}>
              {(it) => (
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <StatusDot tone={tone().dotTone} color={tone().solid} surface="sheet" />
                  <Text
                    style={{
                      fontSize: t().typography.fontSizes.secondary,
                      lineHeight: proportionalLineHeight(
                        t().typography.fontSizes.secondary,
                        t().terminal,
                      ),
                      color: t().colors.text,
                      flex: 1,
                      minWidth: 0,
                      ...TABULAR_NUMS,
                    }}
                  >
                    {it()}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </If>
      </View>
    );
  };

  return (
    <EngineeringFrame
      ctx={ctx}
      title={() => str(p().title)}
      subtitle={() => str(p().subtitle)}
      onWidth={(w) => {
        if (Math.abs(w - width()) >= 8) width.set(w);
      }}
    >
      <If
        when={hasCompareContent(sides().before, sides().after)}
        else={<SpecEmptyState message="No comparison data provided" />}
      >
        <View
          style={{
            width: '100%',
            flexDirection: stacked() ? 'column' : 'row',
            gap: 12,
            alignItems: 'stretch',
          }}
        >
          {renderPanel(() => sides().before, 'before')}
          {renderPanel(() => sides().after, 'after')}
        </View>
      </If>
    </EngineeringFrame>
  );
}

// ============================================================================
// 4. WaterfallSpans: Vertical ruler gridlines + glazed bars + dashed ghosts
// ============================================================================

type WaterfallSpan = {
  id: string;
  label: string;
  detail: string;
  startMs: number;
  durationMs: number;
  previousStartMs?: number;
  previousDurationMs?: number;
  status: string;
  sourceRef: SpecSourceRef | null;
};

export function renderWaterfallSpans(ctx: SpecElementRenderContext): JSX.Element {
  const t = () => theme();
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const width = signal(0);
  const unit = () => str(p().unit, 'ms');

  const waterfallData = computed(() => {
    const raw = Array.isArray(p().spans) ? (p().spans as unknown[]) : [];
    const spans: WaterfallSpan[] = raw
      .filter((s): s is Record<string, unknown> => Boolean(s) && typeof s === 'object')
      .map((s, idx) => {
        const startMs = Math.max(0, num(s.startMs, 0));
        const durationMs = Math.max(0, num(s.durationMs, 0));
        const prevDur =
          s.previousDurationMs !== undefined && s.previousDurationMs !== null
            ? Math.max(0, num(s.previousDurationMs, 0))
            : undefined;
        const prevStart =
          s.previousStartMs !== undefined && s.previousStartMs !== null
            ? Math.max(0, num(s.previousStartMs, startMs))
            : prevDur !== undefined
              ? startMs
              : undefined;
        return {
          id: str(s.id, `span-${idx}`),
          label: str(s.label, `Span ${idx + 1}`),
          detail: str(s.detail),
          startMs,
          durationMs,
          previousStartMs: prevStart,
          previousDurationMs: prevDur,
          status: str(s.status, prevDur !== undefined && durationMs < prevDur ? 'improved' : 'ok'),
          sourceRef: parseSpecSourceRef(s.sourceRef),
        };
      });

    const explicit = p().totalMs !== undefined ? Math.max(0, num(p().totalMs, 0)) : 0;
    let maxEnd = explicit;
    let hasGhost = false;
    let hasAnyClickable = false;
    for (const s of spans) {
      maxEnd = Math.max(maxEnd, s.startMs + s.durationMs);
      if (s.previousDurationMs !== undefined) {
        hasGhost = true;
        maxEnd = Math.max(maxEnd, (s.previousStartMs ?? s.startMs) + s.previousDurationMs);
      }
      if (s.sourceRef && ctx.canOpenSourceRef(s.sourceRef)) {
        hasAnyClickable = true;
      }
    }
    return { spans, totalScale: maxEnd, hasGhost, hasAnyClickable };
  });

  const compact = () =>
    t().terminal || platform.idiom === 'phone' || (width() > 0 && width() < 480);
  const labelColWidth = () => (compact() ? 112 : 160);
  const valueColWidth = () => {
    const base = waterfallData().hasGhost ? (compact() ? 92 : 108) : 68;
    return waterfallData().hasAnyClickable ? base + 16 : base;
  };
  const sharp = () => t().terminal || resolveThemeCornerRadius(t(), { kind: 'sheet' }) <= 0;
  const wellSurface = () => resolveSpecSurface(t(), surface, 'well', { inset: 4 });
  const fmtVal = (v: number) => `${Number.isInteger(v) ? v : Number(v.toFixed(1))}${unit()}`;

  return (
    <EngineeringFrame
      ctx={ctx}
      title={() => str(p().title)}
      subtitle={() => str(p().subtitle)}
      badge={() =>
        waterfallData().spans.length > 0 && waterfallData().totalScale > 0
          ? fmtVal(waterfallData().totalScale)
          : ''
      }
      onWidth={(w) => {
        if (Math.abs(w - width()) >= 8) width.set(w);
      }}
    >
      <If
        when={waterfallData().spans.length > 0}
        else={<SpecEmptyState message="No latency spans recorded" />}
      >
        <View style={{ width: '100%', gap: 8 }}>
          {/* Ruler header aligned with span rows */}
          <If when={waterfallData().totalScale > 0}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 12,
                paddingHorizontal: 8,
              }}
            >
              <View style={{ width: labelColWidth(), flexShrink: 0 }} />
              <View
                style={{
                  flex: 1,
                  minWidth: 0,
                  flexDirection: 'row',
                  justifyContent: 'space-between',
                }}
              >
                <Each of={[0, 0.25, 0.5, 0.75, 1]} key={(tick) => String(tick)}>
                  {(tick) => (
                    <Text
                      style={{
                        fontSize: t().typography.fontSizes.caption,
                        lineHeight: proportionalLineHeight(
                          t().typography.fontSizes.caption,
                          t().terminal,
                        ),
                        color: t().colors.muted,
                        ...TABULAR_NUMS,
                      }}
                    >
                      {fmtVal(Math.round(waterfallData().totalScale * tick()))}
                    </Text>
                  )}
                </Each>
              </View>
              <View style={{ width: valueColWidth(), flexShrink: 0 }} />
            </View>
          </If>

          {/* Spans container with continuous subtle vertical ruler gridlines */}
          <View
            style={{
              width: '100%',
              position: 'relative',
              ...wellSurface().style,
              paddingVertical: 4,
              gap: 4,
            }}
          >
            {/* Full-height vertical tick guide lines behind timeline tracks */}
            <If when={!t().terminal && waterfallData().totalScale > 0}>
              <View
                accessibilityElementsHidden
                style={[
                  {
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    left: labelColWidth() + 20,
                    right: valueColWidth() + 20,
                  },
                  { pointerEvents: 'none' },
                ]}
              >
                <Each of={[0, 25, 50, 75, 100]} key={(pct) => `grid:${pct}`}>
                  {(pct) => (
                    <View
                      style={{
                        position: 'absolute',
                        top: 0,
                        bottom: 0,
                        left: `${pct()}%`,
                        width: 1,
                        backgroundColor: withAlpha(t().colors.line, t().dark ? 0.34 : 0.42),
                      }}
                    />
                  )}
                </Each>
              </View>
            </If>

            <Each of={waterfallData().spans} key={(s) => s.id}>
              {(span) => {
                const tone = () => resolveSpecTone(span().status, t(), wellSurface().backgroundHex);
                const total = () => Math.max(1, waterfallData().totalScale);
                const leftPct = () => Math.min(100, (span().startMs / total()) * 100);
                const widthPct = () =>
                  span().durationMs <= 0
                    ? 0
                    : Math.max(1.5, Math.min(100 - leftPct(), (span().durationMs / total()) * 100));
                const ghostLeftPct = () =>
                  span().previousDurationMs !== undefined
                    ? Math.min(100, ((span().previousStartMs ?? span().startMs) / total()) * 100)
                    : 0;
                const ghostWidthPct = () =>
                  span().previousDurationMs !== undefined && span().previousDurationMs! > 0
                    ? Math.max(
                        1.5,
                        Math.min(
                          100 - ghostLeftPct(),
                          (span().previousDurationMs! / total()) * 100,
                        ),
                      )
                    : 0;
                const deltaPct = () => {
                  const prev = span().previousDurationMs;
                  if (prev === undefined || prev <= 0) return null;
                  return Math.round(((span().durationMs - prev) / prev) * 100);
                };
                const clickable = () =>
                  Boolean(span().sourceRef && ctx.canOpenSourceRef(span().sourceRef));
                const barRadius = () => (sharp() ? 0 : 4);

                return (
                  <InteractiveBox
                    clickable={clickable}
                    accessibilityLabel={span().label}
                    onPress={() => {
                      if (span().sourceRef) void ctx.openSourceRef(span().sourceRef);
                    }}
                    style={() => ({
                      width: '100%',
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 12,
                      paddingVertical: 6,
                      paddingHorizontal: 8,
                      ...continuousCorner(t(), concentricRadius(wellSurface().radius, 4)),
                      ...specTransition(t(), 'background-color', t().motion.hoverIn),
                    })}
                    hoverStyle={() => ({
                      backgroundColor: t().states.hover,
                    })}
                    activeStyle={() => ({
                      backgroundColor: t().states.press,
                    })}
                  >
                    {/* Label */}
                    <View
                      style={{
                        width: labelColWidth(),
                        flexShrink: 0,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                      }}
                    >
                      <StatusDot tone={tone().dotTone} color={tone().solid} surface="group" />
                      <View style={{ flex: 1, minWidth: 0 }}>
                        <Text
                          style={{
                            fontSize: t().typography.fontSizes.caption,
                            lineHeight: proportionalLineHeight(
                              t().typography.fontSizes.caption,
                              t().terminal,
                            ),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: tone().isDim ? tone().ink : t().colors.text,
                            ...SINGLE_LINE_ELLIPSIS,
                          }}
                        >
                          {span().label}
                        </Text>
                        <If when={Boolean(span().detail)}>
                          <Text
                            style={{
                              fontSize: t().typography.fontSizes.caption,
                              lineHeight: proportionalLineHeight(
                                t().typography.fontSizes.caption,
                                t().terminal,
                              ),
                              color: t().colors.muted,
                              ...SINGLE_LINE_ELLIPSIS,
                            }}
                          >
                            {span().detail}
                          </Text>
                        </If>
                      </View>
                    </View>

                    {/* Timeline track with dashed baseline ghost + glazed gradient bar */}
                    <View
                      style={{
                        flex: 1,
                        minWidth: 0,
                        height: 20,
                        position: 'relative',
                        justifyContent: 'center',
                        overflow: 'hidden',
                      }}
                    >
                      <If when={ghostWidthPct() > 0}>
                        <View
                          style={{
                            position: 'absolute',
                            top: 2,
                            bottom: 2,
                            left: `${ghostLeftPct()}%`,
                            width: `${ghostWidthPct()}%`,
                            backgroundColor: withAlpha(t().colors.muted, t().dark ? 0.16 : 0.12),
                            borderWidth: 1,
                            borderStyle: 'dashed',
                            borderColor: withAlpha(t().colors.muted, t().dark ? 0.5 : 0.45),
                            ...continuousCorner(t(), barRadius()),
                          }}
                        />
                      </If>
                      <If when={widthPct() > 0}>
                        <View
                          style={{
                            position: 'absolute',
                            top: 4,
                            bottom: 4,
                            left: `${leftPct()}%`,
                            width: `${widthPct()}%`,
                            backgroundColor: tone().solid,
                            ...(t().terminal || t().highContrast
                              ? {}
                              : {
                                  backgroundImage: tone().gloss,
                                  boxShadow: t().dark
                                    ? 'inset 0 1px 0 rgba(255,255,255,0.22)'
                                    : 'inset 0 1px 0 rgba(255,255,255,0.36)',
                                }),
                            ...continuousCorner(t(), barRadius()),
                          }}
                        />
                      </If>
                    </View>

                    {/* Aligned duration + delta + reserved sourceRef slot */}
                    <View
                      style={{
                        width: valueColWidth(),
                        flexShrink: 0,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-end',
                        gap: 8,
                      }}
                    >
                      <Text
                        style={{
                          fontSize: t().typography.fontSizes.caption,
                          lineHeight: proportionalLineHeight(
                            t().typography.fontSizes.caption,
                            t().terminal,
                          ),
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: t().colors.text,
                          ...TABULAR_NUMS,
                        }}
                      >
                        {fmtVal(span().durationMs)}
                      </Text>
                      <If when={deltaPct() !== null}>
                        <Text
                          style={{
                            fontSize: t().typography.fontSizes.caption,
                            lineHeight: proportionalLineHeight(
                              t().typography.fontSizes.caption,
                              t().terminal,
                            ),
                            fontWeight: FONT_WEIGHTS.medium,
                            color:
                              deltaPct()! < 0
                                ? resolveSpecTone('done', t(), wellSurface().backgroundHex).ink
                                : deltaPct()! > 0
                                  ? resolveSpecTone('failed', t(), wellSurface().backgroundHex).ink
                                  : t().colors.muted,
                            ...TABULAR_NUMS,
                          }}
                        >
                          {`${deltaPct()! > 0 ? '+' : ''}${deltaPct()}%`}
                        </Text>
                      </If>
                      <If when={waterfallData().hasAnyClickable}>
                        <View
                          style={{
                            width: 12,
                            alignItems: 'center',
                            justifyContent: 'center',
                            flexShrink: 0,
                          }}
                        >
                          <If when={clickable()}>
                            <UiIcon name="arrow" size={12} color={() => tone().ink} />
                          </If>
                        </View>
                      </If>
                    </View>
                  </InteractiveBox>
                );
              }}
            </Each>
          </View>
        </View>
      </If>
    </EngineeringFrame>
  );
}

// ============================================================================
// 5. ExecutionSteps: Multi-language syntax highlight + 120Hz spring cursor
// ============================================================================

type StepStateVar = {
  key: string;
  value: string;
  changed: boolean;
};

type ExecStep = {
  title: string;
  explanation: string;
  activeLine?: number;
  highlightLines: number[];
  state: StepStateVar[];
  badge: string;
  status: string;
  sourceRef: SpecSourceRef | null;
};

const CODE_LINE_HEIGHT = 24;
const CODE_WELL_PAD_Y = 8;

export function renderExecutionSteps(ctx: SpecElementRenderContext): JSX.Element {
  const t = () => theme();
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const boundStep = useBoundField(ctx.bindings, 'step', () => undefined);
  const language = () => str(p().language);

  const steps = computed((): ExecStep[] => {
    const raw = Array.isArray(p().steps) ? (p().steps as unknown[]) : [];
    return raw
      .filter((s): s is Record<string, unknown> => Boolean(s) && typeof s === 'object')
      .map((s, i) => {
        const rawState = Array.isArray(s.state) ? (s.state as unknown[]) : [];
        const vars = rawState
          .filter((v): v is Record<string, unknown> => Boolean(v) && typeof v === 'object')
          .map((v) => ({
            key: str(v.key),
            value: str(v.value),
            changed: Boolean(v.changed),
          }))
          .filter((v) => v.key);
        const rawHighlights = Array.isArray(s.highlightLines)
          ? (s.highlightLines as unknown[]).map((x) => Math.trunc(num(x, -1))).filter((x) => x > 0)
          : [];
        const activeLine =
          typeof s.activeLine === 'number' && Number.isFinite(s.activeLine)
            ? Math.trunc(s.activeLine)
            : undefined;
        return {
          title: str(s.title, `Step ${i + 1}`),
          explanation: str(s.explanation),
          activeLine,
          highlightLines: rawHighlights,
          state: vars,
          badge: str(s.badge),
          status: str(s.status, 'doing'),
          sourceRef: parseSpecSourceRef(s.sourceRef),
        };
      });
  });

  const codeLines = computed((): Array<{ num: number; text: string }> => {
    if (Array.isArray(p().lines)) {
      return (p().lines as unknown[])
        .filter((l): l is Record<string, unknown> => Boolean(l) && typeof l === 'object')
        .map((l, idx) => ({
          num: typeof l.num === 'number' ? Math.trunc(l.num) : idx + 1,
          text: str(l.text),
        }));
    }
    const rawCode = str(p().code);
    if (!rawCode) return [];
    const startLine =
      typeof p().startLine === 'number' && Number.isFinite(p().startLine)
        ? Math.max(1, Math.trunc(p().startLine as number))
        : 1;
    return rawCode.split('\n').map((text, idx) => ({ num: startLine + idx, text }));
  });

  const initialRaw =
    typeof p().step === 'number' && Number.isFinite(p().step)
      ? Math.trunc(p().step as number)
      : Math.trunc(num(p().initialStep, 0));
  const ownIdx = signal(Math.max(0, initialRaw));
  let lastExternalStep: number | null =
    typeof p().step === 'number' && Number.isFinite(p().step)
      ? Math.trunc(p().step as number)
      : null;

  effect(() => {
    const ext =
      typeof p().step === 'number' && Number.isFinite(p().step)
        ? Math.trunc(p().step as number)
        : null;
    if (ext !== null && ext !== lastExternalStep) {
      lastExternalStep = ext;
      ownIdx.set(Math.max(0, ext));
    }
  });

  const currentIdx = () => {
    const total = steps().length;
    if (total === 0) return 0;
    return Math.max(0, Math.min(total - 1, ownIdx()));
  };

  const setStep = (next: number) => {
    const total = steps().length;
    if (total === 0) return;
    const clamped = Math.max(0, Math.min(total - 1, next));
    ownIdx.set(clamped);
    if (boundStep.path()) {
      lastExternalStep = clamped;
      boundStep.write(clamped);
    }
    ctx.emit('change');
  };

  const currentStep = () => steps()[currentIdx()];
  const stepSourceRef = () => currentStep()?.sourceRef ?? ctx.sourceRef();

  // 120Hz spring active-line highlight cursor
  const activeRowIndex = computed(() => {
    const targetNum = currentStep()?.activeLine;
    if (targetNum === undefined) return -1;
    return codeLines().findIndex((l) => l.num === targetNum);
  });
  const cursorY = createAnimatedValue(0);
  let hasCursorInit = false;

  effect(() => {
    const rowIdx = activeRowIndex();
    if (rowIdx < 0) return;
    const targetY = CODE_WELL_PAD_Y + rowIdx * CODE_LINE_HEIGHT;
    if (!hasCursorInit || t().terminal || t().reducedMotion) {
      hasCursorInit = true;
      cursorY.set(targetY);
      return;
    }
    void cursorY.spring(targetY, SPEC_SPRING);
  });
  cleanup(() => cursorY.stop());

  const well = () => resolveSpecSurface(t(), surface, 'well', { inset: 4 });
  const footerTile = () => resolveSpecSurface(t(), surface, 'tile', { inset: 4 });
  const highlightedBg = () => compositeOver(t().states.quiet, well().backgroundHex);
  const focusedPalette = computed(() => resolveCodePalette(t(), well().backgroundHex, false));
  const highlightedPalette = computed(() => resolveCodePalette(t(), highlightedBg(), false));
  const dimmedPalette = computed(() => resolveCodePalette(t(), well().backgroundHex, true));
  const activeTone = () =>
    resolveSpecTone(currentStep()?.status ?? 'doing', t(), well().backgroundHex);
  const sharp = () => t().terminal || resolveThemeCornerRadius(t(), { kind: 'sheet' }) <= 0;

  return (
    <EngineeringFrame
      ctx={ctx}
      title={() => str(p().title)}
      subtitle={() => str(p().subtitle)}
      sourceRef={stepSourceRef}
      headerRight={
        <If when={steps().length > 1}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Button
              size="sm"
              emphasis="quiet"
              accessibilityLabel="Previous"
              disabled={currentIdx() <= 0}
              onPress={() => setStep(currentIdx() - 1)}
              style={{ minWidth: 28, paddingHorizontal: 4 }}
            >
              <UiIcon
                name="back"
                size={14}
                color={() => (currentIdx() <= 0 ? t().colors.muted : t().colors.text)}
              />
            </Button>
            <Text
              style={{
                fontSize: t().typography.fontSizes.caption,
                lineHeight: proportionalLineHeight(t().typography.fontSizes.caption, t().terminal),
                fontWeight: FONT_WEIGHTS.medium,
                color: t().colors.secondary,
                minWidth: 44,
                textAlign: 'center',
                ...TABULAR_NUMS,
              }}
            >
              {`${currentIdx() + 1} / ${steps().length}`}
            </Text>
            <Button
              size="sm"
              emphasis="quiet"
              accessibilityLabel="Next"
              disabled={currentIdx() >= steps().length - 1}
              onPress={() => setStep(currentIdx() + 1)}
              style={{ minWidth: 28, paddingHorizontal: 4 }}
            >
              <UiIcon
                name="right"
                size={14}
                color={() =>
                  currentIdx() >= steps().length - 1 ? t().colors.muted : t().colors.text
                }
              />
            </Button>
          </View>
        </If>
      }
    >
      <If
        when={steps().length > 0 || codeLines().length > 0}
        else={<SpecEmptyState message="No execution steps to trace" />}
      >
        <View style={{ width: '100%', gap: 12 }}>
          {/* Step selector pills: permanent 1px border & constant fontWeight (zero Tip 028 shift) */}
          <If when={steps().length > 1}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
              <Each of={steps()} key={(s, idx) => `${idx}:${s.title}`}>
                {(s, idx) => {
                  const isActive = () => idx() === currentIdx();
                  const tone = () => resolveSpecTone(s().status, t());
                  const pillRadius = () => (sharp() ? 0 : capsuleRadius(24));
                  return (
                    <Button
                      emphasis="bare"
                      accessibilityLabel={s().title}
                      onPress={() => setStep(idx())}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                        paddingHorizontal: 12,
                        paddingVertical: 4,
                        ...continuousCorner(t(), pillRadius()),
                        backgroundColor: isActive() ? tone().fill : t().states.quiet,
                        borderWidth: 1,
                        borderColor: isActive() ? tone().border : 'transparent',
                        ...specTransition(
                          t(),
                          'background-color, border-color',
                          t().motion.hoverIn,
                        ),
                      }}
                      hoverStyle={
                        isActive()
                          ? undefined
                          : {
                              backgroundColor: t().states.hover,
                            }
                      }
                      activeStyle={{
                        backgroundColor: tone().fill,
                      }}
                      focusStyle={resolveFocusRingStyle(t())}
                    >
                      <StatusDot
                        tone={tone().dotTone}
                        color={isActive() ? tone().solid : t().colors.muted}
                        surface="sheet"
                        ring={!isActive()}
                      />
                      <Text
                        style={{
                          fontSize: t().typography.fontSizes.caption,
                          lineHeight: proportionalLineHeight(
                            t().typography.fontSizes.caption,
                            t().terminal,
                          ),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: isActive() ? tone().ink : t().colors.secondary,
                          ...TABULAR_NUMS,
                        }}
                      >
                        {`${idx() + 1}. ${s().title}`}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
            </View>
          </If>

          {/* Code well with 120Hz spring active-line cursor + true multi-language syntax highlight */}
          <If when={codeLines().length > 0}>
            <View
              style={{
                position: 'relative',
                paddingVertical: CODE_WELL_PAD_Y,
                ...well().style,
                overflow: 'hidden',
              }}
            >
              {/* Animated 120Hz spring active-line cursor band */}
              <If when={activeRowIndex() >= 0}>
                <View
                  accessibilityElementsHidden
                  style={[
                    {
                      position: 'absolute',
                      top: 0,
                      left: 0,
                      right: 0,
                      height: CODE_LINE_HEIGHT,
                      backgroundColor: activeTone().fill,
                      borderLeftWidth: 3,
                      borderLeftColor: activeTone().solid,
                      transform: [{ translateY: cursorY }],
                      ...specTransition(t(), 'background-color, border-color', t().motion.hoverIn),
                    },
                    { pointerEvents: 'none' },
                  ]}
                />
              </If>

              <Each of={codeLines()} key={(line, idx) => `${idx}:${line.num}`}>
                {(line) => {
                  const isCurrent = () => currentStep()?.activeLine === line().num;
                  const isHighlighted = () =>
                    !isCurrent() && Boolean(currentStep()?.highlightLines.includes(line().num));
                  const hasActive = () => activeRowIndex() >= 0;
                  const useDimmed = () => hasActive() && !isCurrent() && !isHighlighted();
                  const codeSize = () => t().typography.fontSizes.caption;
                  const codeLH = () => CODE_LINE_HEIGHT;

                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        height: CODE_LINE_HEIGHT,
                        paddingHorizontal: 12,
                        gap: 12,
                        backgroundColor: isHighlighted() ? t().states.quiet : 'transparent',
                      }}
                    >
                      <Text
                        style={{
                          fontFamily: 'monospace',
                          fontSize: codeSize(),
                          lineHeight: codeLH(),
                          color: isCurrent()
                            ? activeTone().ink
                            : isHighlighted()
                              ? highlightedPalette().comment
                              : t().colors.muted,
                          fontWeight: isCurrent() ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
                          minWidth: 32,
                          textAlign: 'right',
                          flexShrink: 0,
                          ...TABULAR_NUMS,
                        }}
                      >
                        {String(line().num)}
                      </Text>
                      <HighlightedCodeLine
                        text={line().text}
                        language={language()}
                        palette={() =>
                          isHighlighted()
                            ? highlightedPalette()
                            : useDimmed()
                              ? dimmedPalette()
                              : focusedPalette()
                        }
                        fontSize={codeSize}
                        lineHeight={codeLH}
                      />
                    </View>
                  );
                }}
              </Each>
            </View>
          </If>

          {/* Explanation & watch variable chips */}
          <If when={Boolean(currentStep())}>
            <View
              style={{
                padding: 12,
                gap: 8,
                ...footerTile().style,
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    flex: 1,
                    minWidth: 0,
                  }}
                >
                  <StatusDot
                    tone={activeTone().dotTone}
                    color={activeTone().solid}
                    surface="sheet"
                  />
                  <Text
                    style={{
                      fontSize: t().typography.fontSizes.secondary,
                      lineHeight: proportionalLineHeight(
                        t().typography.fontSizes.secondary,
                        t().terminal,
                      ),
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: t().colors.text,
                      ...SINGLE_LINE_ELLIPSIS,
                    }}
                  >
                    {currentStep()!.title}
                  </Text>
                </View>
                <If when={Boolean(currentStep()!.badge)}>
                  <Pill
                    tone={statusToPillTone(currentStep()!.status)}
                    label={currentStep()!.badge}
                    surface="sheet"
                  />
                </If>
              </View>
              <If when={Boolean(currentStep()!.explanation)}>
                <Text
                  style={{
                    fontSize: t().typography.fontSizes.secondary,
                    lineHeight: proportionalLineHeight(
                      t().typography.fontSizes.secondary,
                      t().terminal,
                    ),
                    color: t().colors.secondary,
                  }}
                >
                  {currentStep()!.explanation}
                </Text>
              </If>
              <If when={currentStep()!.state.length > 0}>
                <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, paddingTop: 4 }}>
                  <Each
                    of={currentStep()!.state}
                    key={(v) => `${currentIdx()}:${v.key}:${v.value}`}
                  >
                    {(v) => {
                      const chipTone = () =>
                        resolveSpecTone(
                          v().changed ? 'changed' : 'todo',
                          t(),
                          footerTile().backgroundHex,
                        );
                      return (
                        <SpecReveal index={0}>
                          <View
                            style={{
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 6,
                              paddingHorizontal: 8,
                              paddingVertical: 4,
                              backgroundColor: v().changed
                                ? chipTone().fill
                                : t().surfaces.inline.background,
                              borderWidth: 1,
                              borderColor: v().changed
                                ? chipTone().border
                                : withAlpha(t().colors.line, t().dark ? 0.45 : 0.55),
                              ...continuousCorner(t(), sharp() ? 0 : 8),
                            }}
                          >
                            <Text
                              style={{
                                fontFamily: 'monospace',
                                fontSize: t().typography.fontSizes.caption,
                                lineHeight: proportionalLineHeight(
                                  t().typography.fontSizes.caption,
                                  t().terminal,
                                ),
                                color: t().colors.muted,
                              }}
                            >
                              {v().key}
                            </Text>
                            <Text
                              style={{
                                fontFamily: 'monospace',
                                fontSize: t().typography.fontSizes.caption,
                                lineHeight: proportionalLineHeight(
                                  t().typography.fontSizes.caption,
                                  t().terminal,
                                ),
                                fontWeight: FONT_WEIGHTS.semibold,
                                color: v().changed ? chipTone().ink : t().colors.text,
                                ...TABULAR_NUMS,
                              }}
                            >
                              {v().value}
                            </Text>
                          </View>
                        </SpecReveal>
                      );
                    }}
                  </Each>
                </View>
              </If>
            </View>
          </If>
        </View>
      </If>
    </EngineeringFrame>
  );
}
