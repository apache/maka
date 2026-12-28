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

import type {
  AgentWorkerProgress,
  AgentWorkerProgressFrame,
  AgentExecutionResult,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ObservedState } from './bakaTranscriptCore';

export function trackWorkerProgress(
  execution: (
    run: Pick<AgentWorkerProgress, 'sessionId' | 'runId'>,
  ) => Promise<AgentExecutionResult>,
  onProgress: (rows: ReadonlyMap<string, AgentWorkerProgress>) => void,
  onReceipts: (rows: ReadonlyMap<string, ObservedState>) => void,
) {
  let progress: ReadonlyMap<string, AgentWorkerProgress> = new Map();
  // Observe only runs seen live. Bound both outstanding receipt lookups and visible receipts.
  const recent = new Map<string, { state?: ObservedState; timer: ReturnType<typeof setTimeout> }>();
  const publish = () =>
    onReceipts(
      new Map([...recent].flatMap(([id, item]) => (item.state ? [[id, item.state] as const] : []))),
    );
  const forget = (id: string) => {
    const item = recent.get(id);
    if (!item) return;
    clearTimeout(item.timer);
    recent.delete(id);
    publish();
  };
  const removed = async ({ sessionId, runId }: AgentWorkerProgress) => {
    forget(sessionId);
    if (recent.size >= 4) forget(recent.keys().next().value!);
    const item = {
      timer: setTimeout(() => forget(sessionId), 12000),
      state: undefined as ObservedState | undefined,
    };
    recent.set(sessionId, item);
    // Progress ownership can drop just before durable terminal publication.
    for (const delay of [0, 250, 1000]) {
      if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
      if (recent.get(sessionId) !== item) return;
      try {
        const receipt = await execution({ sessionId, runId });
        if (recent.get(sessionId) !== item || receipt.kind !== 'found') return;
        const state = receipt.execution.state;
        if (state.kind === 'completed' || state.kind === 'failed' || state.kind === 'cancelled') {
          item.state = state.kind;
        } else if (state.kind === 'waiting') {
          if (state.waits.some((wait) => wait.kind === 'blocker')) item.state = 'blocked';
          else if (state.authorityUnavailable) item.state = 'awaitingAccess';
          else if (
            state.waits.some((wait) => wait.kind === 'retry' || wait.kind === 'provider_backoff')
          )
            item.state = 'retrying';
        }
        if (item.state) {
          publish();
          return;
        }
      } catch (cause) {
        console.warn('Could not read worker execution', cause);
        return;
      }
    }
  };

  return {
    accept(frame: AgentWorkerProgressFrame) {
      const rows = frame.snapshot ? new Map<string, AgentWorkerProgress>() : new Map(progress);
      let changed = frame.snapshot;
      for (const id of frame.remove) {
        const row = rows.get(id);
        if (row && rows.delete(id)) {
          changed = true;
          void removed(row);
        }
      }
      for (const row of frame.upsert) {
        const prev = rows.get(row.sessionId);
        // A parent stream sequences replacements as well as updates within a run.
        if (!prev || prev.seq < row.seq) {
          forget(row.sessionId);
          rows.set(row.sessionId, row);
          changed = true;
        }
      }
      if (changed) {
        progress = rows;
        onProgress(rows);
      }
    },
    clearProgress() {
      progress = new Map();
      onProgress(progress);
    },
    reset() {
      for (const item of recent.values()) clearTimeout(item.timer);
      recent.clear();
      this.clearProgress();
      publish();
    },
  };
}
