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

import { randomUUID } from 'crypto';
import type { Input, Output } from './host';

export type RootWriteMethod =
  | 'create'
  | 'send'
  | 'respond'
  | 'openBaka'
  | 'markRead'
  | 'markBakaRead'
  | 'import';

export type RootWrite<M extends RootWriteMethod> = Readonly<{
  rootId: string;
  operationId: string;
  method: M;
  input: Input<'agent', M>;
}>;

export type PendingRootWrite = { [M in RootWriteMethod]: RootWrite<M> }[RootWriteMethod];

export type RootMutationReply<M extends RootWriteMethod> =
  | { kind: 'returned'; value: Output<'agent', M> }
  | { kind: 'rejected'; error: string };

export function rootWrite<M extends RootWriteMethod>(
  rootId: string,
  method: M,
  input: Input<'agent', M>,
  operationId: string = randomUUID(),
): RootWrite<M> {
  return { rootId, operationId, method, input };
}

/** Owned by the Workbench so revisiting a pane or reconnecting retains the original intent. */
export function createRootWrites<M extends RootWriteMethod>(
  method: M,
  dispatch: (write: RootWrite<M>) => Promise<RootMutationReply<M>>,
  changed: () => void,
) {
  const pending = new Map<string, RootWrite<M>[]>();
  const running = new Map<string, Promise<Output<'agent', M>>>();
  const key = (rootId: string, scope: string) => JSON.stringify([rootId, scope]);
  const get = (rootId: string, scope: string) => pending.get(key(rootId, scope))?.[0];

  const run = (scope: string, write: RootWrite<M>) => {
    const existing = running.get(write.operationId);
    if (existing) return existing;
    const slot = key(write.rootId, scope);
    const result = (async () => {
      const reply = await dispatch(write);
      const remaining = pending
        .get(slot)
        ?.filter(({ operationId }) => operationId !== write.operationId);
      if (remaining?.length) pending.set(slot, remaining);
      else pending.delete(slot);
      if (reply.kind === 'rejected') throw new Error(reply.error);
      return reply.value;
    })().finally(() => {
      running.delete(write.operationId);
      changed();
    });
    running.set(write.operationId, result);
    changed();
    return result;
  };

  return {
    get,
    all: () => [...pending.values()].map(([write]) => write!),
    running: (write: RootWrite<M>) => running.has(write.operationId),
    restore(entries: readonly { scope: string; write: RootWrite<M> }[]) {
      const restored = new Map<string, Map<string, RootWrite<M>>>();
      for (const { scope, write } of entries) {
        const slot = key(write.rootId, scope);
        const writes = restored.get(slot) ?? new Map<string, RootWrite<M>>();
        writes.set(write.operationId, write);
        restored.set(slot, writes);
      }
      // Journal rows arrive oldest first. Preserve a local intent that failed before it reached SQLite.
      for (const [slot, writes] of restored) {
        for (const write of pending.get(slot) ?? [])
          if (!writes.has(write.operationId)) writes.set(write.operationId, write);
        pending.set(slot, [...writes.values()]);
      }
      if (restored.size) changed();
    },
    start(rootId: string, scope: string, input: Input<'agent', M>) {
      const slot = key(rootId, scope);
      if (pending.has(slot))
        throw new Error('An operation in this scope is awaiting confirmation.');
      const write = rootWrite(rootId, method, input);
      pending.set(slot, [write]);
      return run(scope, write);
    },
    retry(rootId: string, scope: string) {
      const write = get(rootId, scope);
      if (!write) throw new Error('No operation in this scope is awaiting confirmation.');
      return run(scope, write);
    },
  };
}

export type RootWrites<M extends RootWriteMethod> = ReturnType<typeof createRootWrites<M>>;
