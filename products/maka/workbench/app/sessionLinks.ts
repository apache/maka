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
import { cleanup, computed, effect, signal } from 'nsh';
import {
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  buildTurnWindowBounds,
  classifyAssetKind,
  compareAnchors,
  createDocumentTargetsCache,
  createScanPublishScheduler,
  DEFAULT_MAX_SESSION_ASSETS,
  documentTargets,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractFoldedWorkerReportSummaries,
  extractHistoryAttachmentMentions,
  extractWorkerReportSummary,
  filterSessionAssets,
  isActiveStreamingRow,
  isAmbiguousAttachmentTarget,
  isBakaTurnReportsReady,
  isMoreCompleteCoverage,
  isPreviewableHistoryImageMime,
  isScanEligibleHistoryRow,
  matchesAssetFilter,
  mayContainMarkdownTarget,
  normalizeAssetTarget,
  preferBakaTurnFallback,
  preferMoreCompleteRow,
  preferNewerStreamingRow,
  recentLinks,
  reportedImageSessionFromSummaries,
  resolveBakaTurnJumpTarget,
  rowTextCoverage,
  SessionAssetIndex,
  toRowCoverageSummary,
  workerReportSenderSession,
  type BakaTurnFallbackPosition,
  type BakaTurnJumpResolution,
  type DocumentTarget,
  type NormalizedAssetTarget,
  type RowCoverageSummary,
  type RowTextCoverage,
  type SessionAssetActor,
  type SessionAssetAnchor,
  type SessionAssetFilter,
  type SessionAssetHistoryAttachment,
  type SessionAssetKind,
  type SessionAssetMention,
  type SessionLink,
  type TurnWindowBounds,
  type WorkerReportSummary,
} from './sessionLinksCore';

export {
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  buildTurnWindowBounds,
  classifyAssetKind,
  compareAnchors,
  createDocumentTargetsCache,
  createScanPublishScheduler,
  DEFAULT_MAX_SESSION_ASSETS,
  documentTargets,
  mayContainMarkdownTarget,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractFoldedWorkerReportSummaries,
  extractHistoryAttachmentMentions,
  extractWorkerReportSummary,
  filterSessionAssets,
  isActiveStreamingRow,
  isAmbiguousAttachmentTarget,
  isBakaTurnReportsReady,
  isMoreCompleteCoverage,
  isPreviewableHistoryImageMime,
  isScanEligibleHistoryRow,
  matchesAssetFilter,
  normalizeAssetTarget,
  preferBakaTurnFallback,
  preferMoreCompleteRow,
  preferNewerStreamingRow,
  recentLinks,
  reportedImageSessionFromSummaries,
  resolveBakaTurnJumpTarget,
  rowTextCoverage,
  SessionAssetIndex,
  toRowCoverageSummary,
  workerReportSenderSession,
  type BakaTurnFallbackPosition,
  type BakaTurnJumpResolution,
  type DocumentTarget,
  type TurnWindowBounds,
  type NormalizedAssetTarget,
  type RowCoverageSummary,
  type RowTextCoverage,
  type SessionAssetActor,
  type SessionAssetAnchor,
  type SessionAssetFilter,
  type SessionAssetHistoryAttachment,
  type SessionAssetKind,
  type SessionAssetMention,
  type SessionLink,
  type WorkerReportSummary,
};

type LinkList = () => readonly SessionLink[];
type ReadAttachment = (ref: AgentAttachmentIsImageRead) => Promise<boolean>;

export function createAttachmentLookup(read: ReadAttachment) {
  const results = new Map<string, Promise<boolean>>();
  const queued = new Map<string, { run(): void; cancel(): void }>();
  let active = 0;
  let disposed = false;
  const drain = () => {
    if (disposed) return;
    for (const [key, job] of queued) {
      if (active >= 4) break;
      queued.delete(key);
      active++;
      job.run();
    }
  };
  const lookup = (links: readonly SessionLink[]) => {
    if (disposed) return new Map<string, Promise<boolean>>();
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
  const clear = () => {
    for (const [key, job] of queued) {
      results.delete(key);
      job.cancel();
    }
    queued.clear();
  };
  const dispose = () => {
    disposed = true;
    clear();
    results.clear();
  };
  return Object.assign(lookup, { clear, dispose });
}

export function inspectorAttachmentKinds(links: LinkList, read: ReadAttachment) {
  const lookup = createAttachmentLookup(read);
  const verifiedSet = new Set<string>();
  const verifiedImages = signal(new Set<string>());
  cleanup(() => {
    lookup.dispose();
    verifiedSet.clear();
  });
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
