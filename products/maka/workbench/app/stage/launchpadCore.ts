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
  AgentFileCandidates,
  AgentFileEntry,
  UiSubscription,
} from '../../../../../packages/plugin-sdk/src/index.js';

export async function readLaunchpadFiles(
  stream: Pick<UiSubscription<AgentFileCandidates>, 'next'>,
  current: () => boolean,
): Promise<AgentFileEntry[]> {
  const files: AgentFileEntry[] = [];
  while (current()) {
    const batch = await stream.next();
    if (!batch) break;
    for (const entry of batch.entries) {
      if (entry.kind !== 'file') continue;
      files.push(entry);
      if (files.length === 8) return files;
    }
  }
  return files;
}

export const WORKSPACE_FILES_PACKAGE_ID = 'maka.agent.workspace-files';

export interface LaunchpadStageContributionLike {
  readonly id?: string;
  readonly declaration: {
    readonly kind: string;
    readonly launchpad?: boolean;
    readonly order?: number | null;
  };
  readonly instance: {
    readonly package?: {
      readonly id?: string;
    };
  };
}

export function isLaunchpadWorkspaceAllowed(
  sessionId: string | null,
  hideWorkspaceTools?: boolean,
): boolean {
  return sessionId !== null && !hideWorkspaceTools;
}

export function filterLaunchpadStages<T extends LaunchpadStageContributionLike>(
  stages: readonly T[],
  workspaceAllowed: boolean,
  options?: { readonly allowInteractiveTerminal?: boolean },
): T[] {
  const allowInteractiveTerminal = options?.allowInteractiveTerminal ?? true;
  return stages
    .filter(
      (item) =>
        item.declaration.kind === 'stage' &&
        item.declaration.launchpad &&
        (workspaceAllowed || item.instance.package?.id !== WORKSPACE_FILES_PACKAGE_ID) &&
        (allowInteractiveTerminal ||
          item.instance.package?.id !== WORKSPACE_FILES_PACKAGE_ID ||
          item.id !== 'terminals'),
    )
    .slice()
    .sort((a, b) => {
      const ao = a.declaration.kind === 'stage' ? (a.declaration.order ?? 100) : 100;
      const bo = b.declaration.kind === 'stage' ? (b.declaration.order ?? 100) : 100;
      return ao - bo;
    });
}

export function isWorkspaceStageContribution(
  contribution: Pick<LaunchpadStageContributionLike, 'instance'>,
): boolean {
  return contribution.instance.package?.id === WORKSPACE_FILES_PACKAGE_ID;
}

export function canOpenWorkspaceResource(
  sessionId: string | null,
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return sessionId !== null && !(hideWorkspaceTools?.(sessionId) ?? false);
}

export function isHumanOnlyTerminalScope(
  sessionId: string | null,
  hideWorkspaceTools?: boolean,
): boolean {
  return sessionId === null || Boolean(hideWorkspaceTools);
}

export function resolveTerminalBackingSession(
  sessionId: string | null,
  sessions: readonly string[],
  hideWorkspaceTools?: (sessionId: string) => boolean,
  bakaSessionId?: string | null,
): string | null {
  if (sessionId !== null) return sessionId;
  if (bakaSessionId) return bakaSessionId;
  // Root scope only backs its human-only quick terminal with the hidden-workspace Baka
  // session ($HOME); never borrow a regular workspace session.
  return sessions.find((id) => hideWorkspaceTools?.(id) ?? false) ?? null;
}

export function canOpenTerminalSection(
  sessionId: string | null,
  backingSessionId: string | null,
  options?: { hideWorkspaceTools?: boolean; localHost?: boolean },
): boolean {
  const humanOnly = isHumanOnlyTerminalScope(sessionId, options?.hideWorkspaceTools);
  if (humanOnly && options?.localHost === false) return false;
  return sessionId !== null || (backingSessionId !== null && backingSessionId !== '');
}

export function isPersonalTerminalForScope(
  entry: {
    initiator: 'user' | 'agent';
    ownership: { kind: string };
    visibility: 'user' | 'model';
    result: { mode: string };
  },
  humanOnly: boolean,
): boolean {
  if (
    entry.initiator !== 'user' ||
    entry.ownership.kind !== 'local' ||
    entry.result.mode !== 'pty'
  ) {
    return false;
  }
  return humanOnly ? entry.visibility === 'user' : entry.visibility === 'model';
}

export function terminalInventoryKey(sessionId: string, humanOnly: boolean): string {
  return `${sessionId}:${humanOnly ? 'human' : 'workspace'}`;
}

export function isCurrentTerminalInventory<T>(
  inventories: ReadonlyMap<string, T>,
  sessionId: string,
  humanOnly: boolean,
  list: T,
): boolean {
  return inventories.get(terminalInventoryKey(sessionId, humanOnly)) === list;
}

export function pruneTerminalInventories<T extends { sessionId: string }>(
  inventories: Map<string, T>,
  activeSessionIds: ReadonlySet<string>,
): void {
  for (const [key, entry] of inventories) {
    if (!activeSessionIds.has(entry.sessionId)) inventories.delete(key);
  }
}

export function shouldDispatchFileToExtensionStage(
  hasAnchor: boolean,
  displaySession: string | null,
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return !hasAnchor && canOpenWorkspaceResource(displaySession, hideWorkspaceTools);
}

export function canShowWorkspaceChangesCommand(
  sessionId: string | null,
  sessions: readonly string[],
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return (
    sessionId !== null &&
    sessions.includes(sessionId) &&
    canOpenWorkspaceResource(sessionId, hideWorkspaceTools)
  );
}

export function parseStageUriTarget(raw: string): { uri: string; scheme: string } | null {
  const trimmed = raw.trim();
  const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):(.*)$/s.exec(trimmed);
  if (!match) return null;
  const scheme = match[1].toLowerCase();
  return { uri: `${scheme}:${match[2]}`, scheme };
}

export type LaunchpadSearchEntry<StageItem, PullItem, WorktreeItem, FileItem> =
  | { readonly kind: 'stage'; readonly item: StageItem }
  | { readonly kind: 'direct-pr'; readonly number: number }
  | { readonly kind: 'pull'; readonly item: PullItem }
  | { readonly kind: 'worktree'; readonly item: WorktreeItem }
  | { readonly kind: 'file'; readonly item: FileItem };

export function parseLaunchpadPrNumber(query: string, workspaceAllowed: boolean): number | null {
  if (!workspaceAllowed) return null;
  const match = /^#?(\d+)$/.exec(query.trim());
  if (!match) return null;
  const num = Number(match[1]);
  return Number.isSafeInteger(num) && num > 0 ? num : null;
}

/**
 * True when the user entered an explicit `#<digits>` PR reference that is not
 * a valid positive PR number (for example `#0` or an out-of-range integer).
 */
export function isInvalidExplicitPrQuery(query: string): boolean {
  const trimmed = query.trim();
  if (!/^#\d+$/.test(trimmed)) return false;
  const num = Number(trimmed.slice(1));
  return !(Number.isSafeInteger(num) && num > 0);
}

/**
 * Filters cached recent pull requests for Launchpad instant search while
 * preventing invalid explicit PR queries like `#0` (or a bare `#`) from
 * matching unrelated PR numbers by substring.
 */
export function filterLaunchpadPulls<
  PullItem extends {
    readonly number: number;
    readonly title: string;
    readonly headRef: string;
  },
>(pulls: readonly PullItem[], rawQuery: string, limit = 5): PullItem[] {
  const q = rawQuery.trim().toLowerCase();
  if (!q || isInvalidExplicitPrQuery(q)) return [];
  const parsedPr = parseLaunchpadPrNumber(q, true);
  const numberQuery = parsedPr !== null ? String(parsedPr) : q.startsWith('#') ? q.slice(1) : q;
  return pulls
    .filter(
      (pr) =>
        (numberQuery.length > 0 && String(pr.number).includes(numberQuery)) ||
        pr.title.toLowerCase().includes(q) ||
        pr.headRef.toLowerCase().includes(q),
    )
    .slice(0, limit);
}

/**
 * Builds the single ordered list of Launchpad instant-search entries used by both
 * visual rendering and Enter submission. Async stage/file batches are included only
 * when their query matches the current trimmed query, preventing stale opens while
 * a newer search is in flight.
 */
export function buildLaunchpadSearchEntries<
  StageItem,
  PullItem extends { readonly number: number },
  WorktreeItem,
  FileItem,
>(input: {
  query: string;
  workspaceAllowed: boolean;
  stageResults: { readonly query: string; readonly items: readonly StageItem[] };
  pulls: readonly PullItem[];
  worktrees: readonly WorktreeItem[];
  fileResults: { readonly query: string; readonly items: readonly FileItem[] };
}): LaunchpadSearchEntry<StageItem, PullItem, WorktreeItem, FileItem>[] {
  const q = input.query.trim();
  if (!q) return [];
  if (input.workspaceAllowed && isInvalidExplicitPrQuery(q)) return [];
  const entries: LaunchpadSearchEntry<StageItem, PullItem, WorktreeItem, FileItem>[] = [];

  if (input.stageResults.query === q) {
    for (const item of input.stageResults.items) {
      entries.push({ kind: 'stage', item });
    }
  }

  if (!input.workspaceAllowed) {
    return entries;
  }

  const parsedPr = parseLaunchpadPrNumber(q, input.workspaceAllowed);
  if (parsedPr !== null) {
    const exactPull = input.pulls.find((p) => p.number === parsedPr);
    if (exactPull) {
      entries.push({ kind: 'pull', item: exactPull });
    } else {
      entries.push({ kind: 'direct-pr', number: parsedPr });
    }
    for (const item of input.pulls) {
      if (item.number !== parsedPr) entries.push({ kind: 'pull', item });
    }
  } else {
    for (const item of input.pulls) {
      entries.push({ kind: 'pull', item });
    }
  }

  for (const item of input.worktrees) {
    entries.push({ kind: 'worktree', item });
  }

  if (input.fileResults.query === q) {
    for (const item of input.fileResults.items) {
      entries.push({ kind: 'file', item });
    }
  }

  return entries;
}
