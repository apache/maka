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

import { host as shell, platform, signal } from 'nsh';
import type {
  AgentDirectory,
  AgentDirectoryPage,
  AgentProject,
  AgentProjectChange,
  AgentProjectLocation,
  AgentProjectResult,
  AgentSession,
  AgentSessionListScope,
  AgentSessionPosition,
  DirectoryRootSpec,
  ServiceMethods,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host } from './host';
import { tr } from './locale';
import type { SessionActionTarget } from './sessionLifecycle';
import { workspaceSessions } from './sessionNesting';
import { settingsValue } from './settingsOperations';
import { errorMessage, errorText, message as uiMessage, renderText, UiError } from './text';

export type WorkspaceAdmissionHost = Pick<
  Host,
  'refresh' | 'query' | 'pendingSettings' | 'settingsMutation'
>;
export type ProjectControlHost = Pick<
  Host,
  'control' | 'pendingControls' | 'recoverControl' | 'dismissControl'
>;
export type ProjectRegistrationHost = WorkspaceAdmissionHost & ProjectControlHost;
export type WorkspaceAdmissionOptions = {
  pause?: (ms: number) => Promise<void>;
  maxAttempts?: number;
  os?: string;
};

export type ProjectRegistrationOutcome =
  | { kind: 'registered'; project: AgentProject }
  | { kind: 'already_active'; project: AgentProject }
  | { kind: 'archived'; location: AgentProjectLocation; project: AgentProject };

const defaultPause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

export function pathNames(path: string, os: string = platform.os): string[] {
  return path.split(os === 'windows' ? /[\\/]/ : /\//).filter(Boolean);
}

/** The names from `root` down to `path`, or null when `path` is not in it. */
export function below(root: string, path: string, os: string = platform.os): string[] | null {
  const [base, names] = [pathNames(root, os), pathNames(path, os)];
  const same = (a: string, b: string) =>
    os === 'windows' ? a.toLowerCase() === b.toLowerCase() : a === b;
  return base.length <= names.length && base.every((name, i) => same(name, names[i]!))
    ? names.slice(base.length)
    : null;
}

/** The innermost Host location containing a path, and the names below it. */
export function locateWorkspaceDirectory(
  rows: readonly AgentDirectory[],
  path: string,
  os: string = platform.os,
): { root: AgentDirectory; names: string[] } | null {
  return (
    rows
      .map((root) => ({ root, names: root.path ? below(root.path, path, os) : null }))
      .filter((found): found is { root: AgentDirectory; names: string[] } => found.names !== null)
      .sort((a, b) => a.names.length - b.names.length)[0] ?? null
  );
}

/** Ensures `path` is covered by an admitted Host workspace location, adding and polling if needed. */
export async function admitWorkspaceLocation(
  host: WorkspaceAdmissionHost,
  path: string,
  options?: WorkspaceAdmissionOptions,
): Promise<string> {
  const wait = options?.pause ?? defaultPause;
  const maxAttempts = options?.maxAttempts ?? 20;
  const os = options?.os ?? platform.os;

  const probeAdmitted = async (): Promise<string | null> => {
    await host.refresh();
    const page: AgentDirectoryPage = await host.query('agent', 'directories', { kind: 'roots' });
    if (page.kind !== 'roots')
      throw new UiError('The Host returned a different directory view. Reopen the folder.');
    if (locateWorkspaceDirectory(page.roots, path, os)) return path;
    try {
      const probe: AgentDirectoryPage = await host.query('agent', 'directories', {
        kind: 'children',
        path,
        after: null,
      });
      if (probe.kind === 'children' && probe.directory.path) return probe.directory.path;
    } catch (reason) {
      if (!errorMessage(reason).includes('agent_directory_unavailable')) throw reason;
    }
    return null;
  };

  const existing = await probeAdmitted();
  if (existing) return existing;

  const current = await host.query('settings', 'workspaceLocations', {});
  if (!current) throw new UiError('This Host does not manage workspace locations.');
  if (!current.roots.some((root: DirectoryRootSpec) => below(root.path, path, os) !== null)) {
    if ((await host.pendingSettings()).length)
      throw new UiError('Recover the unfinished settings action in Manage locations first.');
    const name =
      (pathNames(path, os).at(-1) ?? path).replace(/[\u0000-\u001f\u007f]/g, ' ').trim() ||
      tr('Workspace');
    const labels = new Set(current.roots.map((root: DirectoryRootSpec) => root.label));
    let label = name;
    for (let suffix = 2; labels.has(label); suffix++) label = `${name} (${suffix})`;
    const value: any = settingsValue(
      (
        await host.settingsMutation('settings', 'updateWorkspaceLocations', {
          source: current.source,
          roots: [...current.roots, { label, path }],
        })
      ).reply,
    );
    if (value?.status === 'conflict')
      throw new UiError('Workspace locations changed elsewhere. Reload before saving again.');
    if (value?.status !== 'committed')
      throw new UiError('The Host rejected these workspace locations.');
  }

  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    const resolved = await probeAdmitted();
    if (resolved) return resolved;
    if (attempt + 1 < maxAttempts) await wait(500);
  }
  throw new UiError('Locations saved. Waiting for the Host to apply them…');
}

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

/** Admits `path` if needed, inspects its project identity, and registers active/new directories. */
export async function registerProjectDirectory(
  host: ProjectRegistrationHost,
  path: string,
  options?: WorkspaceAdmissionOptions,
): Promise<ProjectRegistrationOutcome> {
  const admitted = await admitWorkspaceLocation(host, path, options);
  await reconcilePendingProjectControls(host);

  for (let attempt = 0; attempt < 2; attempt++) {
    const page = await host.query('agent', 'projects', { kind: 'directory', path: admitted });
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

/**
 * Lists all active, unpinned non-Bot conversations under a sidebar project or workspace path group.
 * When `botSessionId` is `undefined` (not yet resolved by the caller), queries `agent.botOutbox`
 * first so Bot workers belonging to the same project are never swept into project removal.
 */
export async function listActiveGroupSessions(
  host: Pick<Host, 'query'>,
  target:
    | { kind: 'project'; project: Pick<AgentProject, 'reference'> }
    | { kind: 'path'; path: string; seedSessionId: string },
  botSessionId?: string | null,
): Promise<AgentSession[]> {
  const resolvedBotId =
    botSessionId !== undefined
      ? botSessionId
      : ((await host.query('agent', 'botOutbox', { limit: 0 })).sessionId ?? null);
  const scope: AgentSessionListScope =
    target.kind === 'project'
      ? { kind: 'project', projectId: target.project.reference.id }
      : { kind: 'workspace', sessionId: target.seedSessionId };

  type SessionPage = ServiceMethods['agent']['list']['output'];
  for (let attempt = 0; attempt < 2; attempt++) {
    let position: AgentSessionPosition = { kind: 'start' };
    let revision: string | null = null;
    const byId = new Map<string, AgentSession>();
    let restart = false;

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
          if (attempt === 0) {
            restart = true;
            break;
          }
          throw new UiError('Conversations changed while reading. Refresh to try again.');
        }
        throw reason;
      }
      if (revision !== null && page.revision !== revision) {
        if (attempt === 0) {
          restart = true;
          break;
        }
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
    if (!restart) {
      // Reuse the sidebar's Bot-descendant exclusion over the full group before dropping
      // archived/pinned rows so multi-hop Bot chains still resolve when parents are filtered.
      const nonBot = workspaceSessions([...byId.values()], resolvedBotId, 'all', true);
      return nonBot.filter((session) => {
        if (session.archived || session.pinned) return false;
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
    }
  }
  throw new UiError('Conversations changed while reading. Refresh to try again.');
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
  host: ProjectRegistrationHost & { readonly localFolderPicker?: boolean };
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
      void run(
        () => shell.call('workspace.chooseFolder', {}, { timeout: 0 }) as Promise<string | null>,
      );
      return;
    }
    input.openPicker();
  };

  return { adding, addProject, registerPath: (path: string) => run(async () => path) };
}
