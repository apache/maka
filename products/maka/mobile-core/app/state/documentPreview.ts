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

export const maxPreviewBytes = 32 * 1024 * 1024;

// Raster formats shared by the iOS decoder and agent.attachmentImage.
const previewImageMimeTypes = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/avif',
]);

export const isPreviewableImage = (mimeType: string) => previewImageMimeTypes.has(mimeType);

export function canThumbnail(info: { mimeType: string; bytes: number }) {
  return isPreviewableImage(info.mimeType) && info.bytes > 0 && info.bytes <= maxPreviewBytes;
}

export const isVideo = (mimeType: string) => mimeType.startsWith('video/');

export function documentCandidate<T extends { mimeType: string }>(info: T | undefined) {
  return info && !isPreviewableImage(info.mimeType) && !isVideo(info.mimeType) ? info : null;
}

type Source = { kind: 'loading' | 'failed' } | { kind: 'ready'; url: string };

export function documentRoute(source: Source, supported: boolean, draftKey?: number) {
  if (!supported || draftKey !== undefined) return { kind: 'viewer' } as const;
  if (source.kind !== 'ready') return { kind: 'download' } as const;
  return { kind: 'native', url: source.url } as const;
}

export function documentResult(
  current: object | null,
  presented: object,
  result: 'dismissed' | 'failed',
  draftKey?: number,
) {
  if (current !== presented) return null;
  if (result === 'failed') return { route: 'viewer', action: 'previewFailed' } as const;
  return draftKey === undefined
    ? ({ route: 'close' } as const)
    : ({ route: 'viewer', action: null } as const);
}
