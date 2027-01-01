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

import type { AgentAttachmentImageRead } from '../../../../../packages/plugin-sdk/src/index.js';
import { capsuleWindowId } from '../floating/FloatingOverlayController.ts';

export type MediaPreview = {
  kind: 'attachment';
  sessionId: string;
  source: AgentAttachmentImageRead['source'];
  name: string;
  mimeType: string;
  bytes: number;
};

type MediaOpener = (media: MediaPreview, focus: boolean) => boolean;
// Plugin UI bundles (composer, conversations, workspace-files) each bundle their own copy of
// this module inside the shared workbench JS realm; key the registry on a global symbol so
// attachment clicks in composer/history reach the Stage opener registered by workspace-files.
const MEDIA_OPENERS_KEY = Symbol.for('maka.workbench.mediaOpeners');
function mediaOpeners(): Set<MediaOpener> {
  const hostGlobal = globalThis as Record<PropertyKey, unknown>;
  let set = hostGlobal[MEDIA_OPENERS_KEY] as Set<MediaOpener> | undefined;
  if (!set) {
    set = new Set<MediaOpener>();
    hostGlobal[MEDIA_OPENERS_KEY] = set;
  }
  return set;
}

export function registerMediaOpener(opener: MediaOpener): () => void {
  const openers = mediaOpeners();
  openers.add(opener);
  return () => {
    openers.delete(opener);
  };
}

export function openMediaInStage(media: MediaPreview, windowId?: string): boolean {
  for (const opener of mediaOpeners()) {
    if (opener(media, windowId !== capsuleWindowId)) return true;
  }
  return false;
}
