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

import { host as shell, signal } from 'nsh';
import type {
  AgentProject,
  AgentProjectChange,
  AgentProjectLocation,
  AgentProjectResult,
  AgentSession,
  AgentSessionListScope,
  AgentSessionPosition,
  ServiceMethods,
} from '../../../../packages/plugin-sdk/src/index.js';
import { indexWorkMembers } from './bakaWorkbenchCore';
import type { Host } from './host';
import { tr } from './locale';
import type { SessionActionTarget } from './sessionLifecycle';
import { hiddenBakaWorker, hiddenInConversations } from './sessionNesting';
import { errorMessage, errorText, message as uiMessage, renderText, UiError } from './text';

export type ProjectControlHost = Pick<
  Host,
  'control' | 'pendingControls' | 'recoverControl' | 'dismissControl'
>;
export type ProjectRegistrationHost = Pick<Host, 'query'> & ProjectControlHost;

export type ProjectRegistrationOutcome =
  | { kind: 'registered'; project: AgentProject }
  | { kind: 'already_active'; project: AgentProject }
  | { kind: 'archived'; location: AgentProjectLocation; project: AgentProject };

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

const UNCONFIRMED = 'The original result is unconfirmed. Check its receipt.' as const;
const ENDED_BEFORE_DISPATCH = 'client operation ended before dispatch';
const PROJECT_ERRORS = {
  changed: 'Projects changed. Refresh and review before trying again.',
  busy: 'Projects are busy. Try again in a moment.',
  invalid: 'This folder cannot be added as a project.',
  unavailable: 'This folder is unavailable or cannot be opened. Choose another location or retry.',
} as const;

function recordedOutcome(reply: unknown): Record<string, unknown> {
  const receipt = record(reply) && record(reply.receipt) ? reply.receipt : null;
  if (receipt?.kind === 'unavailable' && typeof receipt.diagnostic === 'string')
    throw new Error(receipt.diagnostic);
  if (receipt?.kind !== 'recorded' || !record(receipt.outcome)) throw new UiError(UNCONFIRMED);
  return receipt.outcome;
}

/** Reconciles unsettled `'project'` controls before dispatching a new project mutation. */
export async function reconcilePendingProjectControls(host: ProjectControlHost): Promise<void> {
  const originals = (await host.pendingControls()).filter((op) => op.method === 'project');
  for (const original of originals) {
    let reply: unknown;
    try {
      reply = await host.recoverControl(original.id);
    } catch (reason) {
      if (errorMessage(reason) === ENDED_BEFORE_DISPATCH) continue;
      throw reason;
    }
    const outcome = recordedOutcome(reply);
    if (outcome.kind === 'unresolved') throw new UiError(UNCONFIRMED);
    if (outcome.kind === 'unknown') await host.dismissControl(original.id);
  }
}

async function mutateProject(
  host: ProjectControlHost,
  change: AgentProjectChange,
): Promise<AgentProjectResult> {
  await reconcilePendingProjectControls(host);
  const { operationId, reply } = await host.control('project', change);
  const outcome = recordedOutcome(reply);
  if (outcome.kind === 'unknown' && typeof operationId === 'string')
    await host.dismissControl(operationId).catch(() => {});
  if (outcome.kind === 'not_executed')
    throw new UiError('{action} did not run. Try again.', { action: uiMessage('Update project') });
  if (outcome.kind !== 'returned' || !record(outcome.result)) throw new UiError(UNCONFIRMED);
  const { result } = outcome;
  if (result.kind === 'failure' && typeof result.diagnostic === 'string')
    throw new Error(result.diagnostic);
  if (result.kind !== 'success' || !record(result.value)) throw new UiError(UNCONFIRMED);
  return result.value as AgentProjectResult;
}

/** Inspects `path` project identity and registers active/new directories. */
export async function registerProjectDirectory(
  host: ProjectRegistrationHost,
  path: string,
): Promise<ProjectRegistrationOutcome> {
  await reconcilePendingProjectControls(host);

  for (let attempt = 0; attempt < 2; attempt++) {
    const page = await host.query('agent', 'projects', { kind: 'directory', path });
    if (page.kind === 'unavailable') throw new UiError(PROJECT_ERRORS.unavailable);
    if (page.kind === 'changed') {
      if (attempt === 0) continue;
      throw new UiError(PROJECT_ERRORS.changed);
    }
    if (page.kind !== 'directory') throw new UiError('Projects are unavailable.');

    const { location } = page;
    const existing = location.project;
    if (existing?.archived) return { kind: 'archived', location, project: existing };
    if (existing && existing.available && existing.path === location.path)
      return { kind: 'already_active', project: existing };

    const result = await mutateProject(host, {
      kind: 'register',
      path: location.path,
      expected: existing ? existing.reference : null,
    });
    if (result.kind === 'committed')
      return { kind: existing ? 'already_active' : 'registered', project: result.project };
    if (result.kind === 'changed' && attempt === 0) continue;
    throw new UiError(PROJECT_ERRORS[result.kind]);
  }
  throw new UiError(PROJECT_ERRORS.changed);
}

/** Restores an archived project and binds `path` if the restored project points elsewhere. */
export async function restoreArchivedProject(
  host: Pick<Host, 'query'> & ProjectControlHost,
  project: AgentProject,
  path: string,
): Promise<AgentProject> {
  const restored = await retryProjectStep(
    host,
    project,
    path,
    (target) => ({ kind: 'restore', project: target.reference }),
    (current) => !current.archived,
  );
  if (restored.available && restored.path === path) return restored;
  return retryProjectStep(
    host,
    restored,
    path,
    (target) => ({ kind: 'register', path, expected: target.reference }),
    (current) => current.available && current.path === path,
  );
}

async function retryProjectStep(
  host: Pick<Host, 'query'> & ProjectControlHost,
  initial: AgentProject,
  path: string,
  buildChange: (target: AgentProject) => AgentProjectChange,
  satisfied: (current: AgentProject) => boolean,
): Promise<AgentProject> {
  let target = initial;
  for (let attempt = 0; attempt < 2; attempt++) {
    const result = await mutateProject(host, buildChange(target));
    if (result.kind === 'committed') return result.project;
    if (result.kind === 'changed' && attempt === 0) {
      const refreshed = await host.query('agent', 'projects', { kind: 'directory', path });
      if (
        refreshed.kind === 'directory' &&
        refreshed.location.project?.reference.id === initial.reference.id
      ) {
        if (satisfied(refreshed.location.project)) return refreshed.location.project;
        target = refreshed.location.project;
        continue;
      }
    }
    throw new UiError(PROJECT_ERRORS[result.kind]);
  }
  throw new UiError(PROJECT_ERRORS.changed);
}

export type SidebarProjectRemoveTarget =
  | {
      kind: 'project';
      key: string;
      name: string;
      project: AgentProject;
      knownSessionCount: number;
      maybeMore: boolean;
    }
  | {
      kind: 'path';
      key: string;
      name: string;
      path: string;
      seedSessionId: string;
      knownSessionCount: number;
      maybeMore: boolean;
    };

/** Renames a registered project using its captured CAS revision. */
export async function renameProject(
  host: ProjectControlHost,
  project: AgentProject,
  name: string,
): Promise<AgentProject> {
  const trimmed = name.trim();
  if (!trimmed) throw new UiError('Project name cannot be empty.');
  const result = await mutateProject(host, {
    kind: 'rename',
    project: project.reference,
    name: trimmed,
  });
  if (result.kind === 'committed') return result.project;
  if (result.kind === 'invalid') throw new UiError('Project name is invalid.');
  throw new UiError(PROJECT_ERRORS[result.kind]);
}

/** Archives a registered project using its captured CAS revision. */
export async function archiveProject(
  host: ProjectControlHost,
  project: AgentProject,
): Promise<AgentProject> {
  const result = await mutateProject(host, {
    kind: 'archive',
    project: project.reference,
  });
  if (result.kind === 'committed') return result.project;
  if (result.kind === 'invalid') throw new UiError('This project cannot be removed.');
  throw new UiError(PROJECT_ERRORS[result.kind]);
}

function underActiveNativeWorker(
  session: Pick<AgentSession, 'id' | 'parentSessionId' | 'ancestorIds'>,
  activeNativeWorkers: ReadonlySet<string>,
  activeSessions: ReadonlySet<string>,
  parents: ReadonlyMap<string, string | null>,
): boolean {
  if (activeNativeWorkers.has(session.id)) return true;
  if (session.ancestorIds?.length) {
    for (const ancestor of session.ancestorIds) {
      if (activeNativeWorkers.has(ancestor)) return true;
      if (!activeSessions.has(ancestor)) return false;
    }
    return false;
  }
  const seen = new Set<string>([session.id]);
  let at = parents.get(session.id) ?? null;
  while (at !== null) {
    if (activeNativeWorkers.has(at)) return true;
    if (!activeSessions.has(at) || seen.has(at)) return false;
    seen.add(at);
    at = parents.get(at) ?? null;
  }
  return false;
}

/**
 * Lists active, unpinned sidebar-visible conversations under a project or workspace path group.
 * Queries the Host for authoritative Baka and work-item state after collecting the session snapshot
 * so Baka and active native workers (including their unbroken active descendants) are never swept.
 */
export async function listActiveGroupSessions(
  host: Pick<Host, 'query' | 'rootId'> & Partial<Pick<Host, 'hasMethod'>>,
  target:
    | { kind: 'project'; project: Pick<AgentProject, 'reference'> }
    | { kind: 'path'; path: string; seedSessionId: string },
  nativeWorkers?: ReadonlySet<string>,
): Promise<AgentSession[]> {
  const scope: AgentSessionListScope =
    target.kind === 'project'
      ? { kind: 'project', projectId: target.project.reference.id }
      : { kind: 'workspace', sessionId: target.seedSessionId };

  type SessionPage = ServiceMethods['agent']['list']['output'];
  let position: AgentSessionPosition = { kind: 'start' };
  let revision: string | null = null;
  const byId = new Map<string, AgentSession>();

  for (;;) {
    let page: SessionPage;
    try {
      page = await host.query('agent', 'list', {
        kind: 'agent',
        filter: 'all',
        rootsOnly: false,
        scope,
        position,
      });
    } catch (reason) {
      if (errorMessage(reason).includes('agent_catalog_changed')) {
        throw new UiError('Conversations changed while reading. Refresh to try again.');
      }
      throw reason;
    }
    if (revision !== null && page.revision !== revision) {
      throw new UiError('Conversations changed while reading. Refresh to try again.');
    }
    revision = page.revision;
    for (const session of page.sessions) {
      byId.set(session.id, session);
    }
    if (!page.after) break;
    if (position.kind === 'after' && position.cursor === page.after)
      throw new UiError('Conversation paging did not advance. Refresh to continue.');
    position = { kind: 'after', revision, cursor: page.after };
  }
  if (byId.size === 0) return [];
  const outbox = await host.query('agent', 'bakaOutbox', { limit: 0 });
  const resolvedBakaId = outbox.sessionId ?? null;
  const activeNativeWorkers = new Set<string>(nativeWorkers);
  if (outbox.enabled && (await host.hasMethod?.('agent', 'bakaWorkItems'))) {
    const work = await host.query('agent', 'bakaWorkItems', {});
    for (const id of indexWorkMembers(work).native.get(host.rootId) ?? []) {
      activeNativeWorkers.add(id);
    }
  }
  const sessions = [...byId.values()];
  const candidates = sessions.filter((session) => {
    if (session.archived || session.pinned) return false;
    if (session.id === resolvedBakaId || hiddenBakaWorker(session, resolvedBakaId)) return false;
    if (hiddenInConversations(session)) return false;
    // Workspace scope matches every conversation at the same path; keep unregistered path
    // removal scoped strictly to conversations outside any registered project.
    if (
      target.kind === 'path' &&
      (session.workspace.projectId || session.workspace.path !== target.path)
    ) {
      return false;
    }
    return true;
  });
  if (activeNativeWorkers.size === 0 || candidates.length === 0) return candidates;

  const activeSessions = new Set<string>();
  for (const session of sessions) {
    if (!session.archived) activeSessions.add(session.id);
  }
  const unknownAncestors = new Set<string>();
  for (const session of candidates) {
    if (activeNativeWorkers.has(session.id) || !session.ancestorIds?.length) continue;
    const hit = session.ancestorIds.findIndex((id) => activeNativeWorkers.has(id));
    if (hit <= 0) continue;
    for (let i = 0; i < hit; i++) {
      const ancestorId = session.ancestorIds[i];
      if (!activeSessions.has(ancestorId)) unknownAncestors.add(ancestorId);
    }
  }
  // ancestorIds crosses archived parents, while sidebar roots_only promotes children of archived
  // parents into top-level rows; resolve out-of-scope intermediates so only unbroken active chains
  // under an active native worker stay protected.
  if (unknownAncestors.size > 0) {
    const ids = [...unknownAncestors];
    for (let i = 0; i < ids.length; i += 128) {
      const page = await host.query('agent', 'sessionMetadata', {
        sessionIds: ids.slice(i, i + 128),
      });
      for (const meta of page.sessions) {
        if (!meta.archived) activeSessions.add(meta.id);
      }
    }
  }
  const parents = new Map(sessions.map((session) => [session.id, session.parentSessionId]));
  return candidates.filter(
    (session) => !underActiveNativeWorker(session, activeNativeWorkers, activeSessions, parents),
  );
}

/**
 * Removes a project or workspace group from the sidebar by archiving its active unpinned
 * conversations first, then archiving the registered project (if any).
 */
export async function removeSidebarProject(input: {
  host: ProjectControlHost;
  target: { kind: 'project'; project: AgentProject } | { kind: 'path' };
  sessions: readonly SessionActionTarget[];
  archiveSession(session: SessionActionTarget): Promise<void>;
}): Promise<{ archivedSessions: string[]; archivedProject: AgentProject | null }> {
  const archivedSessions: string[] = [];
  for (const session of input.sessions) {
    await input.archiveSession(session);
    archivedSessions.push(session.id);
  }
  const archivedProject =
    input.target.kind === 'project' && !input.target.project.archived
      ? await archiveProject(input.host, input.target.project)
      : null;
  return { archivedSessions, archivedProject };
}

/** Owner-scoped sidebar project registration controller; avoids stacked dialogs across resizes. */
export function createProjectRegistrationController(input: {
  host: ProjectRegistrationHost & {
    readonly localFolderPicker?: boolean;
    readonly wslDistro?: string | null;
  };
  useNativeFolderPicker(): boolean;
  alive(): boolean;
  blocked?(): boolean;
  refresh(): Promise<void>;
  expandProject(projectId: string): void;
  openPicker(): void;
  openRestore(target: { project: AgentProject; location: AgentProjectLocation }): void;
  notifyError(message: string): void;
  onSettled?(): void;
}) {
  const adding = signal(false);

  const run = async (pickPath: () => Promise<string | null>) => {
    if (!input.alive() || adding() || input.blocked?.()) return;
    adding.set(true);
    try {
      const path = await pickPath();
      if (!path || !input.alive()) return;
      const outcome = await registerProjectDirectory(input.host, path);
      if (!input.alive()) return;
      if (outcome.kind === 'archived') {
        input.openRestore({ project: outcome.project, location: outcome.location });
        return;
      }
      await input.refresh();
      if (input.alive()) input.expandProject(outcome.project.reference.id);
    } catch (reason) {
      if (input.alive())
        input.notifyError(renderText(errorText(reason, 'Could not add the project.')));
    } finally {
      if (input.alive()) {
        adding.set(false);
        input.onSettled?.();
      }
    }
  };

  const addProject = () => {
    if (!input.alive() || adding() || input.blocked?.()) return;
    if (input.useNativeFolderPicker() && input.host.localFolderPicker !== false) {
      const folderParams = input.host.wslDistro ? { wslDistro: input.host.wslDistro } : {};
      void run(
        () =>
          shell.call('workspace.chooseFolder', folderParams, { timeout: 0 }) as Promise<
            string | null
          >,
      );
      return;
    }
    input.openPicker();
  };

  return { adding, addProject, registerPath: (path: string) => run(async () => path) };
}
