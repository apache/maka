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

import type { Signal } from 'nsh';
import type { BakaWorkbench } from '../../../../products/maka/workbench/app/bakaWorkbench';
import type { OriginalMutation } from '../../../../products/maka/workbench/app/host';
import type {
  AgentCreate,
  AgentCreated,
  AgentDirectory,
  AgentDirectoryPage,
  OperationReply,
  AgentSession,
  AgentWorkspaceAccess,
  AgentWorkspaceSelection,
  HostCapabilities,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { RoleSummary } from '../../../../products/maka/workbench/app/roleSettingsState';

export function clipAccessByRole(
  access: AgentWorkspaceAccess | null,
  role: RoleSummary | null,
): AgentWorkspaceAccess | null {
  if (!role || role.permissions === 'inherit') return access;
  if (role.permissions === 'read_only') return 'read_only';
  return access === 'danger_full_access' ? 'workspace_write' : access;
}

export function draftHostPermissions(
  access: AgentWorkspaceAccess | null,
  role: RoleSummary | null,
  selected: HostCapabilities,
) {
  const hostCapabilityCeiling =
    clipAccessByRole(access, role) === 'read_only'
      ? { desktop: false, browser: false }
      : (role?.hostCapabilityCeiling ?? null);
  return {
    hostCapabilityCeiling,
    hostCapabilities: {
      desktop: selected.desktop !== false && hostCapabilityCeiling?.desktop !== false,
      browser: selected.browser !== false && hostCapabilityCeiling?.browser !== false,
    },
  };
}

export type DraftTarget =
  | { kind: 'creating'; operationId: string; managerRootId?: string }
  | { kind: 'session'; sessionId: string; managerRootId?: string }
  | null;

type DraftWithTarget = { target: DraftTarget; revision: number };

export function setDraftTarget<T extends DraftWithTarget>(
  slot: Signal<T | null>,
  target: DraftTarget,
) {
  const draft = slot();
  if (draft) slot.set({ ...draft, target, revision: draft.revision + 1 });
}

export function recordDraftReceipt<T extends DraftWithTarget>(
  slot: Signal<T | null>,
  { receipt }: OperationReply,
) {
  if (receipt.kind !== 'recorded' || receipt.outcome.kind === 'unresolved') return;
  const outcome = receipt.outcome;
  const returned = outcome.kind === 'returned' ? outcome.result : null;
  const result = returned?.kind === 'success' ? (returned.value as AgentCreated) : null;
  const managerRootId = slot()?.target?.managerRootId;
  setDraftTarget(
    slot,
    result?.kind === 'created'
      ? {
          kind: 'session',
          sessionId: result.session.id,
          ...(managerRootId && { managerRootId }),
        }
      : null,
  );
}

export async function trackDraftCreation<T extends DraftWithTarget>(
  slot: Signal<T | null>,
  original: OriginalMutation,
  managerRootId?: string,
) {
  setDraftTarget(slot, {
    kind: 'creating',
    operationId: original.operationId,
    ...(managerRootId && { managerRootId }),
  });
  for (;;) {
    const event = await original.next();
    if (event?.kind === 'progress') continue;
    if (event?.kind === 'not_dispatched') setDraftTarget(slot, null);
    if (event?.kind === 'finished') recordDraftReceipt(slot, event.reply);
    return event;
  }
}

export function draftCreation(
  title: string,
  workspace: AgentCreate['workspace'],
  role: RoleSummary | null,
  backend: AgentCreate['backend'],
  hostCapabilities: Required<HostCapabilities>,
  directTask = false,
): AgentCreate {
  return {
    title,
    automaticTitle: true,
    ...(directTask ? { bakaWorkMode: 'direct' } : {}),
    labels: [],
    workspace:
      role?.workspace === 'worktree' &&
      (workspace.kind === 'directory' || workspace.kind === 'project')
        ? { kind: 'isolated_git', path: workspace.path }
        : workspace,
    backend,
    hostCapabilities,
    ...(role ? { role: role.slug, roleLocation: role.location } : {}),
  };
}

export async function prepareDraftSession(
  rootId: string,
  existing: string | null,
  task: Pick<BakaWorkbench, 'managerRootId' | 'bindDirect'> | null,
  create: (direct: boolean) => Promise<string>,
): Promise<string> {
  if (!task) return existing ?? create(false);
  const manager = task.managerRootId();
  const sessionId = existing ?? (await create(manager === rootId));
  if (manager !== rootId) await task.bindDirect(manager, { rootId, sessionId, kind: 'agent' });
  return sessionId;
}

export function draftPermissionChange(
  session: AgentSession,
  access: AgentWorkspaceAccess | null,
  requests: boolean | null,
  hostCapabilities: Required<HostCapabilities>,
) {
  const settings = {
    access: access ?? session.permissions.access,
    requestPermissions: requests ?? session.permissions.requestPermissions,
  };
  const sandboxChanged =
    settings.access !== session.permissions.access ||
    settings.requestPermissions !== session.permissions.requestPermissions;
  const hostChanged =
    hostCapabilities.desktop !== (session.hostCapabilities?.desktop ?? true) ||
    hostCapabilities.browser !== (session.hostCapabilities?.browser ?? true);
  if (!sandboxChanged && !hostChanged) return null;
  return {
    sessionId: session.id,
    expectedRevision: session.revision,
    title: session.title,
    labels: session.labels,
    ...(sandboxChanged ? { permissions: { settings, revokeGrants: false } } : {}),
    ...(hostChanged ? { hostCapabilities } : {}),
  };
}

export function sameDraftWorkspace(
  a: AgentWorkspaceSelection | null,
  b: AgentWorkspaceSelection,
): boolean {
  if (!a || a.kind !== b.kind) return false;
  switch (a.kind) {
    case 'directory':
      return b.kind === 'directory' && a.path === b.path;
    case 'isolated_git':
      return b.kind === 'isolated_git' && a.path === b.path;
    case 'project':
      return b.kind === 'project' && a.projectId === b.projectId && a.path === b.path;
    case 'session':
      return b.kind === 'session' && a.sessionId === b.sessionId;
  }
}

export type PendingWorkspaceTransition =
  | { readonly kind: 'keep' }
  | { readonly kind: 'update-workspace'; readonly clearRole: boolean }
  | { readonly kind: 'replace' };

/**
 * Decides how opening a new-conversation draft with nextWorkspace updates an
 * existing pending draft. Explicit workspace picks (project "+", WorkspacePicker,
 * RecentWorkspaces, or cross-root openDraft) switch the draft's workspace and
 * clear project-scoped roles that do not belong to the new workspace; implicit
 * session triggers from an open conversation preserve an unfinished draft.
 */
export function resolvePendingWorkspaceTransition(input: {
  currentWorkspace: AgentWorkspaceSelection | null;
  nextWorkspace: AgentWorkspaceSelection;
  fromDraftScreen: boolean;
  hasEdits: boolean;
  currentRoleScope: 'user' | 'project' | null;
}): PendingWorkspaceTransition {
  const { currentWorkspace, nextWorkspace, fromDraftScreen, hasEdits, currentRoleScope } = input;
  if (!currentWorkspace) return { kind: 'replace' };
  const explicitWorkspace = fromDraftScreen || nextWorkspace.kind !== 'session';
  if (sameDraftWorkspace(currentWorkspace, nextWorkspace)) {
    return hasEdits || fromDraftScreen ? { kind: 'keep' } : { kind: 'replace' };
  }
  if (explicitWorkspace) {
    return hasEdits || fromDraftScreen
      ? { kind: 'update-workspace', clearRole: currentRoleScope === 'project' }
      : { kind: 'replace' };
  }
  return hasEdits ? { kind: 'keep' } : { kind: 'replace' };
}

export async function changePendingWorkspace<
  T extends StashablePendingDraft &
    DraftWithTarget & {
      workspace: AgentWorkspaceSelection;
      workspaceLabel: string;
      role: RoleSummary | null;
    },
>(input: {
  intent: 'new-chat' | 'current';
  sessionId: string | null;
  workspace: AgentWorkspaceSelection;
  workspaceLabel: string;
  openSession(id: null): Promise<boolean>;
  currentSlot(): Signal<T | null> | null;
  readPendingSession(slot: Signal<T | null>): Promise<unknown>;
}) {
  const { sessionId, workspace, workspaceLabel, currentSlot } = input;
  if ((input.intent === 'new-chat' || sessionId !== null) && !(await input.openSession(null)))
    return null;
  const slot = currentSlot();
  if (!slot) return null;
  let draft = slot();
  if (!draft) return { kind: 'replace', slot } as const;
  const transition = resolvePendingWorkspaceTransition({
    currentWorkspace: draft.workspace,
    nextWorkspace: workspace,
    fromDraftScreen: sessionId === null,
    hasEdits: hasPendingDraftEdits(draft),
    currentRoleScope: draft.role?.scope ?? null,
  });
  if (transition.kind !== 'update-workspace') return { kind: transition.kind, slot };
  if (draft.target?.kind === 'session') {
    await input.readPendingSession(slot);
    if (currentSlot() !== slot) return null;
    draft = slot();
    if (!draft) return null;
  }
  if (draft.target?.kind === 'creating') return null;
  if (draft.target) return { kind: 'created', slot } as const;
  slot.set({
    ...draft,
    workspace,
    workspaceLabel,
    role: transition.clearRole ? null : draft.role,
    revision: draft.revision + 1,
  });
  return { kind: transition.kind, slot };
}

export function pickHomeDirectoryPath(roots: readonly AgentDirectory[]): string | null {
  const home = roots.find((entry) => entry.name === '~' && entry.path.length > 0);
  return home?.path ?? null;
}

export async function resolveHostHomeDirectory(
  query: (
    endpoint: 'agent',
    method: 'directories',
    input: { kind: 'roots' },
  ) => Promise<AgentDirectoryPage>,
): Promise<string | null> {
  const page = await query('agent', 'directories', { kind: 'roots' });
  if (page.kind !== 'roots') return null;
  return pickHomeDirectoryPath(page.roots);
}

export type NewConversationStart =
  | { readonly kind: 'resume-pending' }
  | { readonly kind: 'focus-pending' }
  | { readonly kind: 'directory'; readonly path: string }
  | { readonly kind: 'pick-workspace' };

export function resolveNewConversationStart(input: {
  sessionId: string | null;
  fromDraft?: boolean;
  hasPendingWorkspace: boolean;
  hasPendingEdits?: boolean;
  homeWorkspacePath: string | null;
}): NewConversationStart {
  const {
    sessionId,
    fromDraft = sessionId === null,
    hasPendingWorkspace,
    hasPendingEdits = false,
    homeWorkspacePath,
  } = input;
  if (hasPendingWorkspace && fromDraft) {
    return { kind: 'focus-pending' };
  }
  if (hasPendingWorkspace && hasPendingEdits) {
    return { kind: 'resume-pending' };
  }
  if (homeWorkspacePath) {
    return { kind: 'directory', path: homeWorkspacePath };
  }
  return { kind: 'pick-workspace' };
}

export function createNewConversationGate(deps: {
  isActive(): boolean;
  selected(): string | null;
  currentDraft(): StashablePendingDraft | null;
  resolvedHome(): { resolved: boolean; path: string | null };
  ensureHome(): Promise<string | null>;
  apply(action: NewConversationStart, sessionId: string | null): Promise<void> | void;
}) {
  let serial = 0;
  const cancel = () => {
    serial += 1;
  };
  const start = async (
    sessionId: string | null,
    options?: { fromDraft?: boolean },
  ): Promise<void> => {
    const token = ++serial;
    const fromDraft = options?.fromDraft ?? sessionId === null;
    const finish = async (homeWorkspacePath: string | null): Promise<void> => {
      if (!deps.isActive() || deps.selected() !== sessionId || token !== serial) return;
      const latestDraft = deps.currentDraft();
      const action = resolveNewConversationStart({
        sessionId,
        fromDraft,
        hasPendingWorkspace: latestDraft !== null,
        hasPendingEdits: hasPendingDraftEdits(latestDraft),
        homeWorkspacePath,
      });
      await deps.apply(action, sessionId);
    };
    const latestDraft = deps.currentDraft();
    const home = deps.resolvedHome();
    if (
      home.resolved ||
      (latestDraft !== null && (fromDraft || hasPendingDraftEdits(latestDraft)))
    ) {
      await finish(home.path);
      return;
    }
    const homePath = await deps.ensureHome();
    await finish(homePath);
  };
  return { start, cancel };
}

export type DisposablePendingFile = { readonly file: { dispose(): void } };

export type StashablePendingDraft = {
  readonly text: string;
  readonly files: readonly DisposablePendingFile[];
  readonly target: unknown;
  readonly role: unknown;
  readonly access: unknown;
  readonly requests: unknown;
  readonly hostCapabilities?: { readonly desktop?: boolean; readonly browser?: boolean };
  readonly modelChosen: boolean;
};

export function hasPendingDraftEdits(draft: StashablePendingDraft | null): boolean {
  if (!draft) return false;
  return Boolean(
    draft.text ||
      draft.files.length ||
      draft.target !== null ||
      draft.role !== null ||
      draft.access !== null ||
      draft.requests !== null ||
      draft.hostCapabilities?.desktop === false ||
      draft.hostCapabilities?.browser === false ||
      draft.modelChosen,
  );
}

function disposePendingDraftFiles(draft: StashablePendingDraft) {
  for (const entry of draft.files) entry.file.dispose();
}

export function createPendingDraftStash<T extends StashablePendingDraft>() {
  const entries = new Map<string, T>();
  let scopeCount = 0;

  const disposeAll = () => {
    for (const draft of entries.values()) disposePendingDraftFiles(draft);
    entries.clear();
  };

  return {
    openScope() {
      scopeCount += 1;
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        scopeCount = Math.max(0, scopeCount - 1);
        if (scopeCount === 0) disposeAll();
      };
    },
    stash(rootId: string, draft: T) {
      if (scopeCount === 0 || !hasPendingDraftEdits(draft)) {
        disposePendingDraftFiles(draft);
        return false;
      }
      const previous = entries.get(rootId);
      if (previous && previous !== draft) disposePendingDraftFiles(previous);
      entries.set(rootId, draft);
      return true;
    },
    take(rootId: string): T | null {
      const draft = entries.get(rootId) ?? null;
      if (draft !== null) entries.delete(rootId);
      return draft;
    },
    has(rootId: string): boolean {
      return entries.has(rootId);
    },
    prune(liveRootIds: ReadonlySet<string>) {
      for (const [rootId, draft] of entries) {
        if (!liveRootIds.has(rootId)) {
          entries.delete(rootId);
          disposePendingDraftFiles(draft);
        }
      }
    },
    disposeAll,
  };
}

const PENDING_DRAFT_STASH = Symbol.for('maka.agent.pendingDraftStash');
type PendingDraftStashStore = ReturnType<typeof createPendingDraftStash<StashablePendingDraft>>;
const globalDraftStash = globalThis as typeof globalThis & {
  [PENDING_DRAFT_STASH]?: Record<'chat' | 'task', PendingDraftStashStore>;
};
const sharedPendingDraftStash =
  globalDraftStash[PENDING_DRAFT_STASH] ??
  (globalDraftStash[PENDING_DRAFT_STASH] = {
    chat: createPendingDraftStash<StashablePendingDraft>(),
    task: createPendingDraftStash<StashablePendingDraft>(),
  });

export function openPendingDraftStashScope() {
  const chat = sharedPendingDraftStash.chat.openScope();
  const task = sharedPendingDraftStash.task.openScope();
  return () => {
    chat();
    task();
  };
}

export function stashPendingDraft<T extends StashablePendingDraft>(
  rootId: string,
  draft: T,
  kind: 'chat' | 'task' = 'chat',
) {
  return sharedPendingDraftStash[kind].stash(rootId, draft);
}

export function takePendingDraft<T extends StashablePendingDraft>(
  rootId: string,
  kind: 'chat' | 'task' = 'chat',
): T | null {
  return sharedPendingDraftStash[kind].take(rootId) as T | null;
}

export function hasStashedPendingDraft(rootId: string): boolean {
  return sharedPendingDraftStash.chat.has(rootId);
}

export function prunePendingDrafts(liveRootIds: ReadonlySet<string>) {
  sharedPendingDraftStash.chat.prune(liveRootIds);
  sharedPendingDraftStash.task.prune(liveRootIds);
}
