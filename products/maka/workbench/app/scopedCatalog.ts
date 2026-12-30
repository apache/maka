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

import { batch, cleanup, effect, signal } from 'nsh';
import type {
  AgentSession,
  AgentSessionFilter,
  AgentSessionKind,
  AgentSessionListScope,
  AgentSessionPage,
} from '../../../../packages/plugin-sdk/src/index.js';
import { assembleChildren } from './bakaTranscriptCore';
import type { Host } from './host';
import { isObservationCancelled } from './text';

export type ScopedCatalogOptions = {
  kind?: AgentSessionKind;
  filter?: AgentSessionFilter;
  rootsOnly?: boolean;
  excludeScheduled?: boolean;
};

/** One-shot read of every page in a catalog scope (used for on-demand actions like sibling stepping). */
export async function loadScopedCatalog(
  host: Pick<Host, 'query'>,
  scope: AgentSessionListScope,
  options?: ScopedCatalogOptions,
): Promise<AgentSession[]> {
  const filter = options?.filter ?? 'all';
  const rootsOnly = options?.rootsOnly;
  const excludeScheduled = options?.excludeScheduled;
  const first = await host.query('agent', 'list', {
    ...(options?.kind && { kind: options.kind }),
    filter,
    includeArchived: false,
    ...(rootsOnly !== undefined ? { rootsOnly } : {}),
    ...(excludeScheduled && { excludeScheduled }),
    scope,
    position: { kind: 'start' },
  });
  return assembleChildren<AgentSession, AgentSessionPage>(first, (previous) =>
    host.query('agent', 'list', {
      ...(options?.kind && { kind: options.kind }),
      filter,
      includeArchived: false,
      ...(rootsOnly !== undefined ? { rootsOnly } : {}),
      ...(excludeScheduled && { excludeScheduled }),
      scope,
      position: {
        kind: 'after',
        cursor: previous.after!,
      },
    }),
  );
}

/**
 * The conversations of one catalog scope, kept current by the Host's catalog stream: the
 * stream pushes each change, so nothing is polled. Reads only while `scoped` gives a scope.
 */
export function createScopedCatalog(
  host: Pick<Host, 'query' | 'subscribe'>,
  scoped: () => AgentSessionListScope | null,
  options?: ScopedCatalogOptions,
) {
  const filter = options?.filter ?? 'all';
  const rootsOnly = options?.rootsOnly;
  const excludeScheduled = options?.excludeScheduled;
  const children = signal<readonly AgentSession[]>([]);
  const totalCount = signal<number | null>(null);
  const ready = signal(false);
  let shown = '';
  effect(() => {
    const scope = scoped();
    ready.set(false);
    totalCount.set(null);
    if (!scope) {
      if (shown !== '') {
        shown = '';
        children.set([]);
      }
      return;
    }
    if (shown !== '') {
      shown = '';
      children.set([]);
    }
    let stopped = false;
    let stream: { next(): Promise<AgentSessionPage | null>; close(): Promise<void> } | null = null;
    void (async () => {
      for (let reconnects = 0; !stopped; ) {
        try {
          const opened = await host.subscribe('agent', 'catalog', {
            ...(options?.kind && { kind: options.kind }),
            filter,
            includeArchived: false,
            ...(rootsOnly !== undefined ? { rootsOnly } : {}),
            ...(excludeScheduled && { excludeScheduled }),
            scope,
            position: { kind: 'start' },
          });
          if (stopped) {
            await opened.close();
            return;
          }
          stream = opened;
          let lastRevision: string | null = null;
          try {
            while (!stopped) {
              const page = await opened.next();
              if (stopped) return;
              if (page === null) throw new Error('client subscription cancelled');
              reconnects = 0;
              if (page.revision === lastRevision) continue;
              try {
                const rows = await assembleChildren<AgentSession, AgentSessionPage>(
                  page,
                  (previous) =>
                    host.query('agent', 'list', {
                      ...(options?.kind && { kind: options.kind }),
                      filter,
                      includeArchived: false,
                      ...(rootsOnly !== undefined ? { rootsOnly } : {}),
                      ...(excludeScheduled && { excludeScheduled }),
                      scope,
                      position: {
                        kind: 'after',
                        cursor: previous.after!,
                      },
                    }),
                );
                if (!stopped) {
                  lastRevision = page.revision;
                  // The catalog revision moves with any conversation: keep the list when it did not.
                  const key = JSON.stringify(rows);
                  batch(() => {
                    if (key !== shown) {
                      shown = key;
                      children.set(rows);
                    }
                    totalCount.set(page.totalCount ?? null);
                    ready.set(true);
                  });
                }
              } catch {
                // The catalog moved or a read failed: keep the last list. A moved catalog pushes
                // its next window, and any later change pushes again.
              }
            }
          } finally {
            if (stream === opened) {
              stream = null;
              await opened.close().catch(() => {});
            }
          }
        } catch (reason) {
          if (stopped) return;
          ready.set(false);
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          throw reason;
        }
      }
    })().catch(() => {
      if (!stopped) {
        totalCount.set(null);
        if (shown !== '') {
          shown = '';
          children.set([]);
        }
      }
    });
    cleanup(() => {
      stopped = true;
      const open = stream;
      stream = null;
      if (open) void open.close().catch(() => {});
    });
  });
  return Object.assign(() => children(), {
    ready: () => ready(),
    totalCount: () => totalCount(),
  });
}
