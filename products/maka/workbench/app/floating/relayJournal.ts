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

import type { AgentSendResult, Receipt } from '../../../../../packages/plugin-sdk/src/index.js';
import type { SendOperation } from '../host';

type Draft = { revision: number; text: string };
export type Pending = { kind: 'pending'; id: string; text: string };
type Recovery = Pending | { kind: 'draft'; text: string };

export function createRelayJournal(io: {
  load(): Promise<Draft>;
  save(revision: number, text: string): Promise<Draft>;
  reserve(revision: number): Promise<string>;
  confirm(id: string): Promise<AgentSendResult>;
  pending(): Promise<SendOperation[]>;
  recover(id: string): Promise<{ receipt: Receipt }>;
  restore(id: string, revision: number): Promise<Draft>;
  dismiss(id: string): Promise<void>;
}) {
  let saved: Draft | undefined;
  let tail = Promise.resolve();
  function write(update: (revision: number) => Promise<Draft>, requireSaved = false) {
    const result = tail.then(async () => {
      if (requireSaved && !saved) return;
      const draft = saved ?? (await io.load());
      saved = await update(draft.revision);
    });
    tail = result.catch(() => {
      saved = undefined;
    });
    return result;
  }

  async function resolve(original: SendOperation): Promise<Pending | null> {
    const {
      id,
      correlation: { draft },
    } = original;
    const pending: Pending = { kind: 'pending', id, text: draft.text };
    let { receipt, abandoned } = original;
    try {
      if (
        !abandoned &&
        (receipt?.kind !== 'recorded' ||
          receipt.outcome.kind === 'unresolved' ||
          receipt.outcome.kind === 'unknown')
      ) {
        try {
          receipt = (await io.recover(id)).receipt;
        } catch (reason) {
          // Recovery can fence an unprepared reservation without producing a Host receipt.
          abandoned = (await io.pending()).some((op) => op.id === id && op.abandoned);
          if (!abandoned) throw reason;
        }
      }
      const outcome = receipt?.kind === 'recorded' ? receipt.outcome : null;
      const value =
        outcome?.kind === 'returned' && outcome.result.kind === 'success'
          ? (outcome.result.value as AgentSendResult)
          : null;
      if (abandoned || outcome?.kind === 'not_executed' || value?.kind === 'rejected') {
        await write((revision) => io.restore(id, revision));
      } else if (value?.kind === 'queued') await io.dismiss(id);
      else if (!value) return pending;
      return null;
    } catch (reason) {
      console.warn('Checking relay delivery', id, reason);
      return pending;
    }
  }
  async function resume(dismiss?: string): Promise<Recovery> {
    await tail;
    if (dismiss) await io.dismiss(dismiss);
    saved = await io.load();
    for (const original of await io.pending()) {
      const pending = await resolve(original);
      if (pending) return pending;
    }
    return { kind: 'draft', text: saved.text };
  }
  return {
    resume,
    save: (text: string) => write((revision) => io.save(revision, text)),
    clear: () => write((revision) => io.save(revision, ''), true),
    async send() {
      await tail;
      const { revision, text } = saved!;
      let id: string | undefined;
      try {
        id = await io.reserve(revision);
        const result = await io.confirm(id);
        if (result.kind === 'rejected') throw Error(result.reason);
        if (result.kind === 'posted') throw Error('Expected an Agent conversation');
        if (result.kind === 'queued')
          void io.dismiss(id).catch((reason) => console.warn('Dismissing relay receipt', reason));
        return result;
      } catch (reason) {
        console.warn('Sending relay draft', reason);
        const attempt = id;
        try {
          const originals = await io.pending();
          const original = originals.find((op) =>
            attempt ? op.id === attempt : op.draft?.revision === revision,
          );
          if (original) {
            const pending = await resolve(original);
            if (pending) return pending;
          } else if (!attempt) throw reason;
          saved = await io.load();
          return { kind: 'draft' as const, text: saved.text };
        } catch (error) {
          saved = undefined;
          if (!attempt) throw error;
          console.warn('Reading relay receipt', attempt, error);
          return { kind: 'pending' as const, id: attempt, text };
        }
      }
    },
  };
}
