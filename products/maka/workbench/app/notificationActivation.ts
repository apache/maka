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

type KnownSessionSummary = {
  readonly id: string;
  readonly kind: AgentSessionKind;
  readonly title?: string | null;
};

type KnownSessionCatalog = () => readonly KnownSessionSummary[] | null | undefined;

type KnownSessionSources = {
  readonly catalogs: readonly KnownSessionCatalog[];
  readonly botSessionId?: () => string | null;
  readonly botHead?: () => { readonly sessionId?: string | null; readonly isBot?: boolean } | null;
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

function isKnownBotSession(
  sessionId: string,
  sources: Pick<KnownSessionSources, 'botSessionId' | 'botHead'>,
): boolean {
  const botSessionId = sources.botSessionId?.();
  if (botSessionId && sessionId === botSessionId) return true;
  const botHead = sources.botHead?.();
  return Boolean(botHead?.isBot && botHead.sessionId && botHead.sessionId === sessionId);
}

export function resolveKnownSessionKind(
  sessionId: string,
  sources: KnownSessionSources,
): AgentSessionKind | null {
  const known = findKnownSession(sessionId, sources.catalogs);
  if (known) return known.kind;
  if (isKnownBotSession(sessionId, sources)) return 'agent';
  if (sources.openSessionId?.() === sessionId) return 'agent';
  return null;
}

export function resolveSessionWindowTitle(options: {
  selectedSessionId: string | null;
  activeHandle: { readonly sessionId: string; title(): string | null } | null;
  sources: Omit<KnownSessionSources, 'openSessionId'>;
  labels: { readonly botTitle: string; readonly untitledTitle: string };
}): string | null {
  const id = options.selectedSessionId;
  if (id === null) return null;
  if (options.activeHandle?.sessionId === id) {
    const liveTitle = options.activeHandle.title();
    if (liveTitle !== null) return liveTitle;
  }
  const known = findKnownSession(id, options.sources.catalogs);
  if (known?.title) return known.title;
  if (isKnownBotSession(id, options.sources)) return options.labels.botTitle;
  return known ? options.labels.untitledTitle : null;
}
