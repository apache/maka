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

type Request = { requestId: string };

const SETTLE_MS = 450;

export type InteractionQueue<T> = {
  rows: T[];
  sync: 'loading' | 'ready' | { error: string };
  responding: T | null;
};

// Keep keyed question editors mounted until the next authoritative snapshot.
export function reconnectInteractions<T>({ rows }: InteractionQueue<T>): InteractionQueue<T> {
  return { rows, sync: 'loading', responding: null };
}

export function canSubmitInteraction<T>(queue: InteractionQueue<T>, record: T) {
  return queue.sync === 'ready' && !queue.responding && queue.rows.includes(record);
}

export function pendingRequests<T extends Request>(
  pending: readonly T[],
  receipts: readonly { record: Request }[],
): readonly T[] {
  if (!receipts.length) return pending;
  const completed = new Set(receipts.map(({ record }) => record.requestId));
  return pending.filter(({ requestId }) => !completed.has(requestId));
}

export type DeckFocus = {
  requestId: string | null;
  index: number;
  locked: boolean;
};

export function createApprovalDeck(
  publish: (focus: DeckFocus) => void,
  handoff: (requestId: string | null) => void,
) {
  let requestId: string | null = null;
  let index = -1;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const notify = () => publish({ requestId, index, locked: timer !== undefined });

  function settle(moveFocus: boolean) {
    if (moveFocus) handoff(requestId);
    timer = undefined;
    notify();
  }

  function sync(pending: readonly Request[], step: -1 | 0 | 1 = 0) {
    if (disposed) return false;
    const count = pending.length;
    const current = pending.findIndex((row) => row.requestId === requestId);
    const next =
      current < 0 ? Math.min(Math.max(index, 0), count - 1) : (current + step + count) % count;
    const id = pending[next]?.requestId ?? null;
    if (id === requestId && index === next) return false;
    const changed = id !== requestId;
    if (changed && (requestId !== null || timer !== undefined)) {
      clearTimeout(timer);
      timer = setTimeout(() => settle(step === 0), SETTLE_MS);
    }
    requestId = id;
    index = next;
    notify();
    return changed;
  }

  return {
    sync,
    canRespond(id: string, pending: readonly Request[], busy: boolean) {
      return !busy && timer === undefined && id === requestId && pending[index]?.requestId === id;
    },
    dispose() {
      disposed = true;
      clearTimeout(timer);
      requestId = null;
    },
  };
}

type Interaction = Request & { execution: { sessionId: string; runId: string; turnId: string } };

export function matchingOutcome<T>(
  submitted: Interaction,
  receipt: (Interaction & { outcome: T }) | null,
): T | null {
  return receipt?.requestId === submitted.requestId &&
    receipt.execution.sessionId === submitted.execution.sessionId &&
    receipt.execution.runId === submitted.execution.runId &&
    receipt.execution.turnId === submitted.execution.turnId
    ? receipt.outcome
    : null;
}
