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

import type { PasteEvent } from 'nsh';
import type { AttachmentInfo, DraftAttachment, PickerKind, UploadResult } from './attachments';

// NSH MAX_PICKED applies to a single provider batch, never to a draft.
export const pickerBatch = 100;
const residentBytes = 64 * 1024 * 1024;
export const maxBytes = 16 * 1024 * 1024;
export type DroppedFile = {
  size?: number;
  file: File | null;
  name: string;
  status: 'read' | 'tooLarge';
};

export function selectionLimit(picker: PickerKind, replace?: number) {
  return replace === undefined && picker !== 'camera' ? pickerBatch : 1;
}

export function availableBytes(drafts: ReadonlyMap<string, readonly DraftAttachment[]>) {
  let bytes = residentBytes;
  for (const items of drafts.values()) {
    for (const item of items) {
      if (item.local?.url) bytes -= item.info.bytes;
    }
  }
  return Math.max(0, bytes);
}

type Drafts = Parameters<typeof availableBytes>[0];

export function canOpenPicker(picker: PickerKind, drafts: Drafts) {
  return picker !== 'camera' || availableBytes(drafts) >= maxBytes;
}

export function classifyPick(size: number, file: File | null, drafts: Drafts) {
  if (size > maxBytes) return 'too_large';
  if (!file || file.size > availableBytes(drafts)) return 'memory';
  return file;
}

export function prepareFailure(code: string | undefined, recording: boolean, loadedVideo: boolean) {
  if (code === 'memory' && !recording) return 'memory';
  if (recording && (code === 'too_large' || !loadedVideo)) return 'captureFailed';
  if (loadedVideo && code !== 'too_large') return 'encodeFailed';
  return code === 'too_large' ? 'too_large' : 'invalid_file';
}

export function mediaFailure(
  entry: Extract<DraftAttachment, { kind: 'preparing' | 'encodeFailed' }>,
  info: AttachmentInfo,
  video: DraftAttachment['video'],
  code: string | undefined,
): DraftAttachment {
  const { key, media, picker } = entry;
  const reason = prepareFailure(code, picker === 'camera' && media.video, !!video);
  if (reason === 'captureFailed') {
    return {
      key,
      info,
      video,
      media,
      picker: 'camera',
      kind: reason,
      tooLarge: code === 'too_large',
    };
  }
  if (reason === 'encodeFailed') return { ...entry, video, kind: reason };
  media.dispose();
  return { key, info, kind: 'failed', reason, action: 'pick', picker };
}

export function reviewBatch(
  files: DroppedFile[],
  drafts: ReadonlyMap<string, readonly DraftAttachment[]>,
) {
  if (!files.length) return { kind: 'empty' } as const;
  if (files.length > pickerBatch) return { kind: 'limit' } as const;
  const accepted: File[] = [];
  let bytes = 0;
  for (const { file, name, status, size } of files) {
    if (!file && size !== undefined && size <= maxBytes) return { kind: 'memory' } as const;
    if (status === 'tooLarge' || !file || file.size > maxBytes)
      return { kind: 'too_large', name } as const;
    accepted.push(file);
    bytes += file.size;
  }
  if (bytes > availableBytes(drafts)) return { kind: 'memory' } as const;
  return {
    kind: 'review',
    accepted,
    fits: (current: Drafts) => bytes <= availableBytes(current),
  } as const;
}

export function pasteBatch({ files, tooLarge, uris }: PasteEvent) {
  if (!files.length && !tooLarge.length && !uris.length) return;
  const batch: DroppedFile[] = files.map((file) => ({ file, name: file.name, status: 'read' }));
  for (const { name, size } of tooLarge) batch.push({ file: null, name, size, status: 'tooLarge' });
  return batch;
}

export function replacement(picker: PickerKind | 'drop' | undefined) {
  if (picker === 'drop') return { action: 'pick' as const, picker: 'files' as const };
  return picker && picker !== 'camera'
    ? { action: 'pick' as const, picker }
    : { action: 'remove' as const };
}

export function settleUpload(
  current: Extract<DraftAttachment, { kind: 'uploading' }>,
  result: UploadResult,
  sessionId: string,
  picker: PickerKind | 'drop' | undefined,
): DraftAttachment {
  const { key, info, local: preview, replyImageId } = current;
  if (result.kind === 'uploaded') {
    const { sessionId: target, ...record } = result.attachment;
    if (target === sessionId) {
      return {
        key,
        info: record,
        local: preview,
        video: current.video,
        replyImageId,
        kind: 'ready',
      };
    }
    console.warn('Host returned an attachment for a different session', target);
    result = { kind: 'unconfirmed' };
  }
  const reason =
    result.kind === 'rejected'
      ? result.reason
      : result.kind === 'cancelled'
        ? 'not_submitted'
        : result.kind;
  const recovery =
    reason === 'not_submitted' && preview
      ? { action: 'retry' as const }
      : replacement(
          reason === 'invalid_file' || reason === 'not_submitted' || reason === 'too_large'
            ? picker
            : undefined,
        );
  const keep = recovery.action === 'retry' || picker === 'camera';

  return {
    key,
    info,
    replyImageId,
    kind: 'failed',
    reason,
    ...recovery,
    video: current.video,
    local: keep ? preview : undefined,
  };
}
