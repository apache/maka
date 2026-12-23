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

import type { DraftAttachment, ReadyAttachment } from './attachments';

export type DraftImage = {
  rootId: string;
  sessionId: string;
  generation: number;
  artifactId?: string;
  name: string;
  blob: Blob;
};

export function belongsToDraft(
  image: DraftImage,
  rootId: string,
  sessionId: string,
  generation: number | undefined,
) {
  return (
    image.rootId === rootId && image.sessionId === sessionId && image.generation === generation
  );
}

export function imageEntry(image: DraftImage, key: number) {
  return {
    key,
    replyImageId: image.artifactId,
    info: { name: image.name, mimeType: image.blob.type, bytes: image.blob.size },
    local: { url: URL.createObjectURL(image.blob) },
  };
}

export function putAttachment(
  items: readonly DraftAttachment[],
  item: DraftAttachment,
  replace?: number,
) {
  if (replace === undefined) return [...items, item];
  return items.map((previous) => (previous.key === replace ? item : previous));
}

export function snapshot(items: readonly DraftAttachment[]): readonly ReadyAttachment[] | null {
  return items.every((item) => item.kind === 'ready') ? items.map((item) => item.info) : null;
}
