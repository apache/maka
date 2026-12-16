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

import type { AgentAttachmentIsImageRead } from '../../../../packages/plugin-sdk/src/generated/runtime.ts';
import { computed, effect, signal } from 'nsh';
import {
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  classifyAssetKind,
  DEFAULT_MAX_SESSION_ASSETS,
  documentTargets,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractHistoryAttachmentMentions,
  filterSessionAssets,
  isScanEligibleHistoryRow,
  matchesAssetFilter,
  normalizeAssetTarget,
  recentLinks,
  SessionAssetIndex,
  type DocumentTarget,
  type NormalizedAssetTarget,
  type SessionAssetActor,
  type SessionAssetAnchor,
  type SessionAssetFilter,
  type SessionAssetHistoryAttachment,
  type SessionAssetKind,
  type SessionAssetMention,
  type SessionLink,
} from './sessionLinksCore';

export {
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  classifyAssetKind,
  DEFAULT_MAX_SESSION_ASSETS,
  documentTargets,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractHistoryAttachmentMentions,
  filterSessionAssets,
  isScanEligibleHistoryRow,
  matchesAssetFilter,
  normalizeAssetTarget,
  recentLinks,
  SessionAssetIndex,
  type DocumentTarget,
  type NormalizedAssetTarget,
  type SessionAssetActor,
  type SessionAssetAnchor,
  type SessionAssetFilter,
  type SessionAssetHistoryAttachment,
  type SessionAssetKind,
  type SessionAssetMention,
  type SessionLink,
};

type LinkList = () => readonly SessionLink[];
type ReadAttachment = (ref: AgentAttachmentIsImageRead) => Promise<boolean>;

function createAttachmentLookup(read: ReadAttachment) {
  const results = new Map<string, Promise<boolean>>();
  const queued = new Map<string, { run(): void; cancel(): void }>();
  let active = 0;
  const drain = () => {
    for (const [key, job] of queued) {
      if (active >= 4) break;
      queued.delete(key);
      active++;
      job.run();
    }
  };
  return (links: readonly SessionLink[]) => {
    const current = new Set<string>();
    const probes = new Map<string, Promise<boolean>>();
    for (const link of links) {
      const ref = attachmentProbeTarget(link);
      if (!ref) continue;
      const key = JSON.stringify(ref);
      current.add(key);
      if (link.kind !== 'File') continue;
      let result = results.get(key);
      if (!result) {
        const pending = new Promise<boolean>((resolve) => {
          queued.set(key, {
            cancel: () => resolve(false),
            async run() {
              try {
                resolve(await read(ref));
              } catch (reason) {
                if (results.get(key) === pending) results.delete(key);
                console.warn('Could not identify session link attachment', reason);
                resolve(false);
              } finally {
                active--;
                drain();
              }
            },
          });
        });
        result = pending;
        results.set(key, result);
      }
      probes.set(link.key, result);
    }
    for (const key of results.keys()) {
      if (current.has(key)) continue;
      results.delete(key);
      queued.get(key)?.cancel();
      queued.delete(key);
    }
    drain();
    return probes;
  };
}

// The conversation owns the links accessor across inspector mounts.
const attachmentLookups = new WeakMap<LinkList, ReturnType<typeof createAttachmentLookup>>();

export function inspectorAttachmentKinds(links: LinkList, read: ReadAttachment) {
  let lookup = attachmentLookups.get(links);
  if (!lookup) {
    lookup = createAttachmentLookup(read);
    attachmentLookups.set(links, lookup);
  }
  const verifiedSet = new Set<string>();
  const verifiedImages = signal(new Set<string>());
  effect(() => {
    const nextProbes = lookup(links());
    let active = true;
    let pruned = false;
    for (const key of [...verifiedSet]) {
      if (!nextProbes.has(key)) {
        verifiedSet.delete(key);
        pruned = true;
      }
    }
    if (pruned) verifiedImages.set(new Set(verifiedSet));
    for (const [key, pending] of nextProbes) {
      void pending.then((image) => {
        if (!active || !image || verifiedSet.has(key)) return;
        verifiedSet.add(key);
        verifiedImages.set(new Set(verifiedSet));
      });
    }
    return () => {
      active = false;
    };
  });
  const resolve = (link: SessionLink): SessionAssetKind =>
    verifiedImages().has(link.key) ? 'Image' : link.kind;
  const forLink = (link: () => SessionLink) => {
    const kind = computed(() => resolve(link()));
    return (): SessionAssetKind => kind();
  };
  return Object.assign(forLink, { resolve });
}
