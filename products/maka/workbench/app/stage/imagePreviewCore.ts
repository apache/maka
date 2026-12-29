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

export type ImageTabLike = {
  kind: string;
  instance: number;
  image?: { title?: string };
};

export type ImageTabLabel = {
  base: string;
  ordinal: number | null;
  badge: string | null;
  full: string;
};

export function buildImageTabLabels(
  tabs: readonly ImageTabLike[],
  fallbackTitle: string,
): Map<number, ImageTabLabel> {
  const counts = new Map<string, number>();
  const baseByInstance = new Map<number, string>();
  for (const tab of tabs) {
    if (tab.kind !== 'image') continue;
    const base = tab.image?.title?.trim() || fallbackTitle;
    baseByInstance.set(tab.instance, base);
    counts.set(base, (counts.get(base) ?? 0) + 1);
  }
  const seen = new Map<string, number>();
  const labels = new Map<number, ImageTabLabel>();
  for (const tab of tabs) {
    if (tab.kind !== 'image') continue;
    const base = baseByInstance.get(tab.instance)!;
    if ((counts.get(base) ?? 1) <= 1) {
      labels.set(tab.instance, { base, ordinal: null, badge: null, full: base });
      continue;
    }
    const ordinal = (seen.get(base) ?? 0) + 1;
    seen.set(base, ordinal);
    const badge = `#${ordinal}`;
    labels.set(tab.instance, { base, ordinal, badge, full: `${base} ${badge}` });
  }
  return labels;
}

export const INLINE_CANVAS_INSET = 8;

export function inlineFitViewport(viewport: { width: number; height: number }): {
  width: number;
  height: number;
} {
  const pad = INLINE_CANVAS_INSET * 2;
  return {
    width: viewport.width > pad ? viewport.width - pad : viewport.width,
    height: viewport.height > pad ? viewport.height - pad : viewport.height,
  };
}

export function fitImageScale(
  viewport: { width: number; height: number },
  image: { width: number; height: number } | null,
): number {
  if (
    !image ||
    viewport.width <= 0 ||
    viewport.height <= 0 ||
    image.width <= 0 ||
    image.height <= 0
  ) {
    return 1;
  }
  return Math.min(viewport.width / image.width, viewport.height / image.height);
}

export function inlineInitialScale(
  viewport: { width: number; height: number },
  image: { width: number; height: number } | null,
): number {
  return Math.min(1, fitImageScale(inlineFitViewport(viewport), image));
}

export function inlineFrameBorderWidth(scale: number, minScaleFloor: number): number {
  return 1 / Math.max(minScaleFloor, scale);
}

export function nextInlineZoomKind(currentScale: number, initialScale: number): 'actual' | 'fit' {
  if (initialScale >= 0.995) return 'fit';
  const tolerance = Math.min(initialScale * 0.02, (1 - initialScale) * 0.4);
  return Math.abs(currentScale - initialScale) <= tolerance ? 'actual' : 'fit';
}
