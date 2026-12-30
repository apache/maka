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

import type { ReplyArtifact } from './replyAttachment';

export type ReplyImageSource = ReplyArtifact | { kind: 'workspace'; path: string };

export function replyImageKey(source: ReplyImageSource) {
  return JSON.stringify(
    source.kind === 'workspace'
      ? [source.kind, source.path]
      : [source.kind, source.sessionId, source.id],
  );
}

export function replyGallery(sources: readonly ReplyImageSource[], selected: ReplyImageSource) {
  const key = replyImageKey(selected);
  const index = sources.findIndex((source) => replyImageKey(source) === key);
  const item = (source: ReplyImageSource) => ({ location: { kind: 'remote' as const, source } });
  return {
    ...item(selected),
    imageOnly: true as const,
    gallery: index >= 0 && sources.length > 1 ? { items: sources.map(item), index } : undefined,
  };
}

export function replyImageName(source: ReplyImageSource, name: string, original: string) {
  return source.kind === 'artifact' && /^tool-result-image-\d+$/.test(name.trim())
    ? original
    : name;
}
