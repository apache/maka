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

import { signal } from 'nsh';
import type { createHost } from './host';
import { createBakaTranscriptCore } from './bakaTranscriptCore';

export type { BakaOutboxStatus, BakaTranscriptMessage } from './bakaTranscriptCore';
export {
  bakaChatHidesRow,
  resolveBakaHiddenTailAnchorKey,
  bakaTurnActivity,
  bakaTurnEnding,
  bakaTurnStartTimestamps,
  parseBakaMessageSequence,
  replyToBakaMessage,
  reportedWorker,
  rowStartTimestamp,
  summarizeBakaReplyExcerpt,
  summarizeTextExcerpt,
} from './bakaTranscriptCore';
export type { ActiveWorker } from './bakaTranscriptCore';

/** Reactive view of the Baka's transcript; see `createBakaTranscriptCore`. */
export function createBakaTranscript(
  host: Pick<ReturnType<typeof createHost>, 'query' | 'subscribe'>,
  sessionId: string,
  known: () => string | null | undefined = () => undefined,
) {
  const version = signal(0);
  const workerIdsVersion = signal(0);
  let lastWorkerIds: ReadonlySet<string> | null = null;
  let core: ReturnType<typeof createBakaTranscriptCore> | undefined;
  core = createBakaTranscriptCore(
    host as never,
    sessionId,
    () => {
      if (core) {
        const nextWorkerIds = core.workerSessionIds();
        if (nextWorkerIds !== lastWorkerIds) {
          lastWorkerIds = nextWorkerIds;
          workerIdsVersion.set(workerIdsVersion() + 1);
        }
      }
      version.set(version() + 1);
    },
    undefined,
    // Read through a signal so a later answer from the application is noticed.
    () => known(),
  );
  const bound = core;
  lastWorkerIds = bound.workerSessionIds();
  return {
    isBaka: () => (version(), known(), bound.isBaka()),
    /** `unknown` until the Host answers; Chat must not treat unknown as ordinary. */
    identity: () => (version(), known(), bound.identity()),
    whenIdentified: bound.whenIdentified,
    outboxStatus: () => (version(), bound.outboxStatus()),
    forTurn: (turnId: string) => (version(), bound.forTurn(turnId)),
    turns: () => (version(), bound.turns()),
    workerSessionIds: () => (workerIdsVersion(), bound.workerSessionIds()),
    latest: () => (version(), bound.latest()),
    hasMoreBefore: () => (version(), bound.hasMoreBefore()),
    coversBefore: (timestamp: number | null) => (version(), bound.coversBefore(timestamp)),
    loadOlder: () => bound.loadOlder(),
    ensureTurnLoaded: (
      turnId: string,
      options?: { isActive?: () => boolean; stopBefore?: number },
    ) => bound.ensureTurnLoaded(turnId, options),
    ensureCoveredBefore: (timestamp: number, options?: { isActive?: () => boolean }) =>
      bound.ensureCoveredBefore(timestamp, options),
    applyChoiceResolution: bound.applyChoiceResolution,
    close: () => bound.close(),
  };
}
