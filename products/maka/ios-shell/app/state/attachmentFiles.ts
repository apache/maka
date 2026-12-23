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

import type { UploadFile } from 'maka/host';
import type { AttachmentInfo, DraftAttachment, PickerKind } from './attachments';

export type Local = { picker?: PickerKind | 'drop' } & (
  | { url: string; staged?: never }
  | { staged: UploadFile; url?: never }
);

export function localFile(file: Blob | UploadFile, picker: PickerKind): Local {
  return 'mime' in file ? { picker, staged: file } : { picker, url: URL.createObjectURL(file) };
}

export function releaseLocal(local: Local) {
  if (local.staged) local.staged.dispose();
  else URL.revokeObjectURL(local.url);
}

export function uploadSource(local: Local) {
  return local.staged ?? local.url;
}

export function takeExport(file: Blob | UploadFile, current: boolean) {
  if (!current && 'mime' in file) file.dispose();
  return current;
}

export function mediaFailure(
  entry: Extract<DraftAttachment, { kind: 'preparing' | 'encodeFailed' }>,
  info: AttachmentInfo,
  video: DraftAttachment['video'],
  code: string | undefined,
): DraftAttachment {
  const { key, media, picker } = entry;
  const tooLarge = code === 'too_large';
  if (code === 'memory' && !(picker === 'camera' && media.video)) {
    media.dispose();
    return { key, info, kind: 'failed', reason: 'memory', action: 'pick', picker };
  } else if (picker === 'camera' && media.video && (tooLarge || !video)) {
    return { key, info, video, media, picker, kind: 'captureFailed', tooLarge };
  } else if (video && !tooLarge) {
    return { ...entry, video, kind: 'encodeFailed' };
  } else {
    media.dispose();
    const reason = tooLarge ? 'too_large' : 'invalid_file';
    return { key, info, kind: 'failed', reason, action: 'pick', picker };
  }
}
