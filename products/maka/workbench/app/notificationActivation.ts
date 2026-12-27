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

import type { AgentSessionKind } from '../../../../packages/plugin-sdk/src/index.js';

export function encodeNotificationTarget(rootId: string, sessionId: string): string {
  return JSON.stringify([rootId, sessionId]);
}

export function parseNotificationTarget(id: string): { rootId: string; sessionId: string } | null {
  let target: unknown;
  try {
    target = JSON.parse(id);
  } catch (reason) {
    if (reason instanceof SyntaxError) return null;
    throw reason;
  }
  if (!Array.isArray(target) || target.length !== 2) return null;
  const [rootId, sessionId] = target;
  if (typeof rootId !== 'string' || !rootId || typeof sessionId !== 'string' || !sessionId) {
    return null;
  }
  return { rootId, sessionId };
}

type KnownSessionSummary = {
  readonly id: string;
  readonly kind: AgentSessionKind;
  readonly title?: string | null;
};

type KnownSessionCatalog = () => readonly KnownSessionSummary[] | null | undefined;

type KnownSessionSources = {
  readonly catalogs: readonly KnownSessionCatalog[];
  readonly bakaSessionId?: () => string | null;
  readonly bakaHead?: () => {
    readonly sessionId?: string | null;
    readonly isBaka?: boolean;
  } | null;
  readonly openSessionId?: () => string | null;
};

function findKnownSession(
  sessionId: string,
  catalogs: readonly KnownSessionCatalog[],
): KnownSessionSummary | null {
  for (const readCatalog of catalogs) {
    const catalog = readCatalog();
    if (!catalog) continue;
    for (const session of catalog) {
      if (session.id === sessionId) return session;
    }
  }
  return null;
}

function isKnownBakaSession(
  sessionId: string,
  sources: Pick<KnownSessionSources, 'bakaSessionId' | 'bakaHead'>,
): boolean {
  const bakaSessionId = sources.bakaSessionId?.();
  if (bakaSessionId && sessionId === bakaSessionId) return true;
  const bakaHead = sources.bakaHead?.();
  return Boolean(bakaHead?.isBaka && bakaHead.sessionId && bakaHead.sessionId === sessionId);
}

export function resolveKnownSessionKind(
  sessionId: string,
  sources: KnownSessionSources,
): AgentSessionKind | null {
  const known = findKnownSession(sessionId, sources.catalogs);
  if (known) return known.kind;
  if (isKnownBakaSession(sessionId, sources)) return 'agent';
  if (sources.openSessionId?.() === sessionId) return 'agent';
  return null;
}

export function resolveSessionWindowTitle(options: {
  selectedSessionId: string | null;
  activeHandle: { readonly sessionId: string; title(): string | null } | null;
  sources: Omit<KnownSessionSources, 'openSessionId'>;
  labels: { readonly bakaTitle: string; readonly untitledTitle: string };
}): string | null {
  const id = options.selectedSessionId;
  if (id === null) return null;
  if (options.activeHandle?.sessionId === id) {
    const liveTitle = options.activeHandle.title();
    if (liveTitle !== null) return liveTitle;
  }
  const known = findKnownSession(id, options.sources.catalogs);
  if (known?.title) return known.title;
  if (isKnownBakaSession(id, options.sources)) return options.labels.bakaTitle;
  return known ? options.labels.untitledTitle : null;
}
