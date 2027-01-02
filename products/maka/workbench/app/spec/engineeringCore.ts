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

import { parseSpecSourceRef, type SpecSourceRef } from './sourceRefCore.ts';

function str(value: unknown, fallback = ''): string {
  if (value === null || value === undefined) return fallback;
  return String(value);
}

export type CompareMetric = {
  readonly label: string;
  readonly value: string;
};

export type CompareSide = {
  readonly label: string;
  readonly badge: string;
  readonly summary: string;
  readonly code: string;
  readonly language: string;
  readonly metrics: readonly CompareMetric[];
  readonly items: readonly string[];
  readonly sourceRef: SpecSourceRef | null;
};

export function parseCompareSide(raw: unknown, fallbackLabel: string): CompareSide {
  if (!raw || typeof raw !== 'object') {
    return {
      label: fallbackLabel,
      badge: '',
      summary: '',
      code: '',
      language: '',
      metrics: [],
      items: [],
      sourceRef: null,
    };
  }
  const obj = raw as Record<string, unknown>;
  const rawMetrics = Array.isArray(obj.metrics) ? (obj.metrics as unknown[]) : [];
  const metrics: CompareMetric[] = rawMetrics
    .filter((m): m is Record<string, unknown> => Boolean(m) && typeof m === 'object')
    .map((m) => ({
      label: str(m.label),
      value: str(m.value),
    }))
    .filter((m) => m.label || m.value);

  return {
    label: str(obj.label, fallbackLabel),
    badge: str(obj.badge),
    summary: str(obj.summary),
    code: str(obj.code),
    language: str(obj.language),
    metrics,
    items: Array.isArray(obj.items)
      ? (obj.items as unknown[]).map((x) => str(x)).filter(Boolean)
      : [],
    sourceRef: parseSpecSourceRef(obj.sourceRef),
  };
}

export function hasCompareContent(before: CompareSide, after: CompareSide): boolean {
  return Boolean(
    before.summary ||
      before.code ||
      before.metrics.length > 0 ||
      before.items.length > 0 ||
      after.summary ||
      after.code ||
      after.metrics.length > 0 ||
      after.items.length > 0,
  );
}

export const FLOW_NODE_MIN_WIDTH = 120;
export const FLOW_HORIZONTAL_GAP = 64;
export const FLOW_HORIZONTAL_CHROME_PAD = 56;
export const FLOW_VERTICAL_MIN_NODE_WIDTH = 160;
export const FLOW_VERTICAL_MAX_RIGHT_RESERVE = 128;

/**
 * Derives the exact minimum frame width needed to render all nodes horizontally
 * without overflowing or clipping (nodes * 120 + (nodes - 1) * 64 + 56).
 */
export function computeFlowMinHorizontalWidth(nodeCount: number): number {
  const n = Math.max(0, Math.trunc(nodeCount));
  if (n <= 1) return 0;
  return n * FLOW_NODE_MIN_WIDTH + (n - 1) * FLOW_HORIZONTAL_GAP + FLOW_HORIZONTAL_CHROME_PAD;
}

/**
 * Single source of truth for whether a FlowDiagram edge is active (animated with flowPhase).
 * Shared by both animation startup and forward/back-edge Canvas draw paths so display links
 * never run idle when no drawn edge actually consumes flowPhase.
 */
export function isFlowEdgeActive(
  edge: { readonly active?: boolean },
  fromStatus?: string,
  toStatus?: string,
): boolean {
  return Boolean(edge.active || fromStatus === 'doing' || toStatus === 'doing');
}

/**
 * Determines whether a FlowDiagram node should be rendered as an interactive button.
 * Single-node diagrams stay clickable when bound to `selected`, listening to `on.select`,
 * or carrying a clickable `sourceRef`.
 */
export function isFlowNodeClickable(options: {
  readonly hasSourceRef: boolean;
  readonly nodeCount: number;
  readonly hasSelectedBinding: boolean;
  readonly hasSelectListener: boolean;
}): boolean {
  return Boolean(
    options.hasSourceRef ||
      options.nodeCount > 1 ||
      options.hasSelectedBinding ||
      options.hasSelectListener,
  );
}

export type FlowBackEdgeReserve = {
  readonly bottom: number;
  readonly right: number;
};

/**
 * Computes extra container padding needed for FlowDiagram arched back-edges so
 * multi-back-edge graphs never clip while capping vertical right-channel width to
 * protect readable node widths on narrow mobile viewports.
 */
export function computeFlowBackEdgeReserve(
  backEdgeCount: number,
  vertical: boolean,
  containerWidth?: number,
): FlowBackEdgeReserve {
  const count = Math.max(0, Math.trunc(backEdgeCount));
  if (count === 0) return { bottom: 0, right: 0 };
  if (vertical) {
    const raw = Math.min(FLOW_VERTICAL_MAX_RIGHT_RESERVE, 56 + count * 24);
    if (
      typeof containerWidth === 'number' &&
      Number.isFinite(containerWidth) &&
      containerWidth > 0
    ) {
      const available = Math.max(
        0,
        Math.floor(containerWidth - FLOW_HORIZONTAL_CHROME_PAD - FLOW_VERTICAL_MIN_NODE_WIDTH),
      );
      return { bottom: 0, right: Math.min(raw, available) };
    }
    return { bottom: 0, right: raw };
  }
  return { bottom: 32 + count * 22, right: 0 };
}

export type FlowRect = {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
};

export type FlowBackEdgeCurve = {
  readonly x1: number;
  readonly y1: number;
  readonly c1x: number;
  readonly c1y: number;
  readonly c2x: number;
  readonly c2y: number;
  readonly x2: number;
  readonly y2: number;
  readonly arrowAngle: number;
  readonly labelX: number;
  readonly labelY: number;
};

/**
 * Computes cubic Bezier back-edge geometry:
 * - Horizontal layout: arches cleanly underneath the row and enters target bottom-center upward.
 * - Vertical layout: routes through a capped outer channel to the right of all node tiles
 *   so return arcs never cut through intermediate nodes or overflow the container right edge.
 */
export function computeFlowBackEdgeCurve(
  rFrom: FlowRect,
  rTo: FlowRect,
  backIndex: number,
  vertical: boolean,
  maxRightEdge?: number,
  rightReserve?: number,
  backTotal?: number,
): FlowBackEdgeCurve {
  const idx = Math.max(0, Math.trunc(backIndex));
  if (vertical) {
    const x1 = rFrom.x + rFrom.width;
    const y1 = rFrom.y + rFrom.height * 0.5;
    const baseRight = Math.max(maxRightEdge ?? 0, x1, rTo.x + rTo.width);
    const total = Math.max(1, Math.trunc(backTotal ?? idx + 1));
    const usableReserve =
      typeof rightReserve === 'number' && Number.isFinite(rightReserve)
        ? Math.max(0, rightReserve)
        : FLOW_VERTICAL_MAX_RIGHT_RESERVE;
    const x2 = rTo.x + rTo.width + (usableReserve > 0 ? Math.min(2, usableReserve) : 0);
    const y2 = rTo.y + rTo.height * 0.5;
    const maxOffset = usableReserve >= 16 ? usableReserve - 6 : usableReserve;
    const minOffset =
      usableReserve > 0 ? Math.min(maxOffset, Math.min(28, Math.max(4, usableReserve * 0.45))) : 0;
    const offset =
      usableReserve === 0
        ? 0
        : total === 1
          ? Math.min(maxOffset, Math.max(minOffset, 34))
          : minOffset + ((maxOffset - minOffset) * idx) / (total - 1);
    const channelX = baseRight + offset;
    return {
      x1,
      y1,
      c1x: channelX,
      c1y: y1,
      c2x: channelX,
      c2y: y2,
      x2,
      y2,
      arrowAngle: Math.PI,
      labelX: baseRight + Math.max(0, offset - 4),
      labelY: (y1 + y2) / 2,
    };
  }

  const x1 = rFrom.x + rFrom.width * 0.5;
  const y1 = rFrom.y + rFrom.height;
  const x2 = rTo.x + rTo.width * 0.5;
  const y2 = rTo.y + rTo.height + 2;
  const baseBottom = Math.max(y1, y2) + 28 + idx * 22;
  return {
    x1,
    y1,
    c1x: x1,
    c1y: baseBottom,
    c2x: x2,
    c2y: baseBottom,
    x2,
    y2,
    arrowAngle: -Math.PI / 2,
    labelX: (x1 + x2) / 2,
    labelY: baseBottom - 4,
  };
}

export type FlowSelectionState = {
  ownSelected: string | null;
  lastExternalSelected: string | null;
};

export function createFlowSelectionState(initialExternal: string | null): FlowSelectionState {
  return {
    ownSelected: initialExternal,
    lastExternalSelected: initialExternal,
  };
}

export function syncExternalFlowSelection(
  state: FlowSelectionState,
  externalSelected: string | null,
): string | null {
  if (externalSelected !== state.lastExternalSelected) {
    state.lastExternalSelected = externalSelected;
    state.ownSelected = externalSelected;
  }
  return state.ownSelected;
}

export function resolveActiveFlowSelection(
  state: FlowSelectionState,
  externalSelected: string | null,
  hasBinding: boolean,
): string | null {
  if (hasBinding) return externalSelected;
  return state.ownSelected;
}

export function applyFlowNodeSelect(
  state: FlowSelectionState,
  nodeId: string,
  options: {
    hasBinding: boolean;
    writeBinding?: (value: string) => void;
    emitSelect?: () => void;
  },
): string {
  state.ownSelected = nodeId;
  if (options.hasBinding) {
    state.lastExternalSelected = nodeId;
    options.writeBinding?.(nodeId);
  }
  options.emitSelect?.();
  return nodeId;
}

export type TraceStep = {
  readonly from: string;
  readonly to: string;
  readonly label: string;
  readonly detail: string;
  readonly kind: 'call' | 'return' | 'async' | 'error';
  readonly durationMs?: number;
  readonly sourceRef: SpecSourceRef | null;
};

export function parseTraceSteps(raw: unknown): TraceStep[] {
  const list = Array.isArray(raw) ? (raw as unknown[]) : [];
  return list
    .filter((x): x is Record<string, unknown> => Boolean(x) && typeof x === 'object')
    .map((x) => {
      const rawKind = str(x.kind, 'call');
      const kind: TraceStep['kind'] =
        rawKind === 'return' || rawKind === 'async' || rawKind === 'error' ? rawKind : 'call';
      const durationMs =
        typeof x.durationMs === 'number' && Number.isFinite(x.durationMs)
          ? Math.max(0, x.durationMs)
          : undefined;
      return {
        from: str(x.from),
        to: str(x.to),
        label: str(x.label),
        detail: str(x.detail),
        kind,
        durationMs,
        sourceRef: parseSpecSourceRef(x.sourceRef),
      };
    })
    .filter((x) => x.from && x.to && x.label);
}

export function formatTraceStepPrimary(step: TraceStep, index: number): string {
  return step.durationMs !== undefined
    ? `${index + 1}. ${step.label}  ·  ${step.durationMs}ms`
    : `${index + 1}. ${step.label}`;
}

export function formatTraceTerminalLine(step: TraceStep, index: number): string {
  const arrow = step.kind === 'return' ? '<--' : '-->';
  const dur = step.durationMs !== undefined ? ` (${step.durationMs}ms)` : '';
  const det = step.detail ? ` [${step.detail}]` : '';
  return `${index + 1}. ${step.from} ${arrow} ${step.to}: ${step.label}${det}${dur}`;
}
