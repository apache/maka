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

const RASTER_IMAGE_EXT_RE = /^.+\.(?:png|jpe?g|gif|webp)$/i;

export function isRasterImagePath(title: string): boolean {
  const trimmed = title.trim();
  if (!trimmed) return false;
  const leaf = trimmed.split(/[\\/]/).pop() ?? '';
  return Boolean(leaf) && !leaf.startsWith('.') && RASTER_IMAGE_EXT_RE.test(leaf);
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

const ASSET_RETRY_FRAGMENT_RE = /#retry=\d+$/;

export function stripAssetRetryFragment(uri: string): string {
  return uri.replace(ASSET_RETRY_FRAGMENT_RE, '');
}

export function withAssetRetryAttempt(uri: string, attempt: number): string {
  if (attempt <= 0 || !uri.startsWith('asset:/')) return uri;
  return `${stripAssetRetryFragment(uri)}#retry=${attempt}`;
}
