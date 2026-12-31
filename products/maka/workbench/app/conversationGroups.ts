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
  AgentProject,
  AgentWorkspaceSelection,
} from '../../../../packages/plugin-sdk/src/index.js';
import { descendsFrom, hiddenInConversations, visibleAncestor } from './sessionNesting.ts';

type Groupable = {
  id: string;
  parentSessionId: string | null;
  pinned: boolean;
  groupId?: string | null;
  updatedAt?: number;
  workspace: { projectId?: string | null; path: string };
};
type Listable = { reference: { id: string }; archived: boolean };
export type CustomGroupItem = { id: string; name: string };

/** A child conversation eligible to bubble temporarily under its visible parent row. */
export type BubbledChild = {
  id: string;
  parentSessionId: string | null;
  ancestorIds?: readonly string[];
  pinned: boolean;
  archived: boolean;
};

/** Conversations listed together in the desktop's session browser. */
export type ConversationGroup<Project> = {
  key: string;
  pinned: boolean;
  project: Project | null;
  customGroup: CustomGroupItem | null;
  /** The workspace of a group outside any project. */
  path: string | null;
  sessions: string[];
  /** Ephemeral bubbled child rows shown one level under their visible parent. */
  nested: ReadonlySet<string>;
};

const PROJECT_SESSION_LIMIT = 5;
/** A fold that hides fewer than four rows costs more than it saves. */
const PROJECT_UNFOLDED_MAX = 8;

/** Pinned conversations, registered projects in catalog order, then other workspaces. */
export function groupConversations<Project extends Listable>(
  sessions: readonly Groupable[],
  projects: readonly Project[],
  withEmpty: boolean,
): ConversationGroup<Project>[] {
  const byProject = new Map(projects.map((project) => [project.reference.id, project]));
  const groups = new Map<string, ConversationGroup<Project>>();
  const add = (key: string, pinned: boolean, project: Project | null, path: string | null) => {
    const group: ConversationGroup<Project> = {
      key,
      pinned,
      project,
      customGroup: null,
      path,
      sessions: [],
      nested: new Set<string>(),
    };
    groups.set(key, group);
    return group;
  };
  for (const session of sessions) {
    const projectId = session.workspace.projectId;
    const key = session.pinned
      ? 'pinned'
      : projectId
        ? `project:${projectId}`
        : `path:${session.workspace.path}`;
    const project = (!session.pinned && projectId && byProject.get(projectId)) || null;
    const group =
      groups.get(key) ??
      add(key, session.pinned, project, session.pinned || project ? null : session.workspace.path);
    group.sessions.push(session.id);
  }
  if (withEmpty)
    for (const project of byProject.values())
      if (!project.archived && !groups.has(`project:${project.reference.id}`))
        add(`project:${project.reference.id}`, false, project, null);
  const ordered: ConversationGroup<Project>[] = [];
  const pinned = groups.get('pinned');
  if (pinned) ordered.push(pinned);
  for (const project of byProject.values()) {
    const group = groups.get(`project:${project.reference.id}`);
    if (group) ordered.push(group);
  }
  for (const group of groups.values()) {
    if (!group.pinned && !group.project) ordered.push(group);
  }
  return ordered;
}

/**
 * Attach waiting (or currently viewed sticky) child conversations one level under
 * their nearest visible ancestor row. Already-listed or pinned children are never
 * duplicated, and orphans whose ancestor is not visible are omitted.
 */
export function attachBubbledChildren<Project>(
  groups: readonly ConversationGroup<Project>[],
  bubbles: readonly BubbledChild[],
): ConversationGroup<Project>[] {
  if (!bubbles.length) return [...groups];
  const visible = new Set<string>();
  for (const group of groups) for (const id of group.sessions) visible.add(id);
  const parents = new Map<string, string | null>();
  for (const bubble of bubbles) parents.set(bubble.id, bubble.parentSessionId);

  const byParent = new Map<string, string[]>();
  const added = new Set<string>();
  for (const bubble of bubbles) {
    if (bubble.archived || bubble.pinned || visible.has(bubble.id) || added.has(bubble.id))
      continue;
    const ancestor = visibleAncestor(bubble.id, visible, parents, bubble.ancestorIds);
    if (ancestor === null) continue;
    added.add(bubble.id);
    const list = byParent.get(ancestor);
    if (list) list.push(bubble.id);
    else byParent.set(ancestor, [bubble.id]);
  }
  if (!byParent.size) return [...groups];

  return groups.map((group) => {
    const nested = new Set(group.nested);
    const sessions: string[] = [];
    for (const id of group.sessions) {
      sessions.push(id);
      const children = byParent.get(id);
      if (children) {
        for (const childId of children) {
          sessions.push(childId);
          nested.add(childId);
        }
      }
    }
    return { ...group, sessions, nested };
  });
}

/**
 * Derive the active desktop bubble list from live waiting sessions plus an optional
 * currently-viewed sticky bubble. When a sticky bubble leaves `waiting`, its activity
 * clears to `idle` so an approved row stays anchored without showing a stale Waiting badge.
 */
export function selectBubbledChildren<
  T extends BubbledChild & { activity: 'idle' | 'working' | 'waiting' },
>(
  waiting: readonly T[],
  visible: readonly { id: string; parentSessionId: string | null }[],
  bakaSession: string | null,
  sticky: T | null,
  nativeWorkers?: ReadonlySet<string>,
): T[] {
  const merged = new Map<string, T>();
  for (const session of waiting) {
    if (session.parentSessionId !== null) merged.set(session.id, session);
  }
  if (sticky && sticky.parentSessionId !== null && !merged.has(sticky.id)) {
    merged.set(sticky.id, sticky.activity === 'waiting' ? { ...sticky, activity: 'idle' } : sticky);
  }
  const list = [...merged.values()];
  if (bakaSession === null) return list.filter((row) => !hiddenInConversations(row, nativeWorkers));
  const parents = new Map<string, string | null>([
    ...visible.map((session) => [session.id, session.parentSessionId] as const),
    ...list.map((session) => [session.id, session.parentSessionId] as const),
  ]);
  return list.filter(
    (session) =>
      session.id !== bakaSession &&
      !hiddenInConversations(session, nativeWorkers) &&
      !descendsFrom(session.id, bakaSession, parents, session.ancestorIds),
  );
}

/**
 * Build the desktop sidebar groups shared by both rendering and keyboard stepping
 * (`mod+shift+[` / `mod+shift+]`), including bubbled waiting child rows.
 */
export function desktopSidebarGroups<Project extends Listable>(
  visible: readonly Groupable[],
  projects: readonly Project[],
  bubbles: readonly BubbledChild[],
  options: {
    mode: 'project' | 'group' | 'time';
    withEmpty: boolean;
    attachBubbles: boolean;
    customGroups?: readonly CustomGroupItem[];
    showEmptyUngrouped?: boolean;
  },
): ConversationGroup<Project>[] {
  const base =
    options.mode === 'time'
      ? groupConversationsByTime<Project>(visible)
      : options.mode === 'group'
        ? groupConversationsByCustomGroup<Project>(
            visible,
            options.customGroups ?? [],
            options.withEmpty,
            options.showEmptyUngrouped,
          )
        : groupConversations(visible, projects, options.withEmpty);
  return options.attachBubbles ? attachBubbledChildren(base, bubbles) : base;
}

export function projectSessionLimit(group: ConversationGroup<unknown>): number {
  return (group.key.startsWith('project:') || group.key.startsWith('custom:')) &&
    topLevelCount(group) > PROJECT_UNFOLDED_MAX
    ? PROJECT_SESSION_LIMIT
    : group.sessions.length;
}

/** Top-level conversations in `group`; the limit counts only these. */
export function topLevelCount(group: ConversationGroup<unknown>): number {
  return group.sessions.length - group.nested.size;
}

type MergeableUnreadSession = {
  id: string;
  kind?: 'agent' | 'room';
  hasUnread?: boolean;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
  pinned?: boolean;
  groupId?: string | null;
  activity?: 'idle' | 'working' | 'waiting';
};

/**
 * Reconciles unread sessions from the app-wide unread summary into the loaded
 * sidebar list: upgrades stale already-loaded snapshots in-place, appends
 * off-page unread sessions without disturbing recency order, and defers
 * waiting-only child sessions to `attachBubbledChildren` only when a visible
 * ancestor will actually host them.
 */
export function mergeUnreadSessions<T extends MergeableUnreadSession>(
  loaded: readonly T[],
  unread: readonly T[],
  bubbles?: readonly BubbledChild[],
): readonly T[] {
  const conversations = unread.filter((session) => session.kind !== 'room');
  if (!conversations.length) return loaded;
  const indexById = new Map<string, number>();
  loaded.forEach((session, index) => indexById.set(session.id, index));

  let updatedLoaded: T[] | null = null;
  const missingPrimary: T[] = [];
  const missingWaitingChildren: T[] = [];
  const seenMissing = new Set<string>();

  for (const session of conversations) {
    const existingIndex = indexById.get(session.id);
    if (existingIndex !== undefined) {
      const existing = (updatedLoaded ?? loaded)[existingIndex]!;
      if (session.hasUnread && !existing.hasUnread) {
        if (!updatedLoaded) updatedLoaded = [...loaded];
        updatedLoaded[existingIndex] = session;
      }
      continue;
    }
    if (seenMissing.has(session.id)) continue;
    seenMissing.add(session.id);
    const isWaitingOnlyChild =
      session.parentSessionId != null &&
      session.pinned !== true &&
      session.groupId == null &&
      session.activity === 'waiting';
    if (isWaitingOnlyChild) missingWaitingChildren.push(session);
    else missingPrimary.push(session);
  }

  const base = updatedLoaded ?? loaded;
  if (!missingPrimary.length && !missingWaitingChildren.length) return base;

  const extra: T[] = [...missingPrimary];
  if (missingWaitingChildren.length) {
    const bubbleById = new Map<string, BubbledChild>();
    const bubbleParents = new Map<string, string | null>();
    for (const bubble of bubbles ?? []) {
      bubbleParents.set(bubble.id, bubble.parentSessionId);
      if (!bubble.archived && !bubble.pinned && !bubbleById.has(bubble.id)) {
        bubbleById.set(bubble.id, bubble);
      }
    }
    const present = new Set<string>(base.map((session) => session.id));
    for (const session of missingPrimary) present.add(session.id);

    const pendingBubble: Array<{ session: T; bubble: BubbledChild }> = [];
    for (const session of missingWaitingChildren) {
      const bubble = bubbleById.get(session.id);
      if (!bubble) {
        extra.push(session);
        present.add(session.id);
      } else {
        pendingBubble.push({ session, bubble });
      }
    }
    const waitingSet = new Set(pendingBubble.map(({ session }) => session.id));
    for (;;) {
      let promoted = false;
      for (const { session, bubble } of pendingBubble) {
        if (present.has(session.id)) continue;
        if (visibleAncestor(bubble.id, present, bubbleParents, bubble.ancestorIds) !== null)
          continue;
        if (visibleAncestor(bubble.id, waitingSet, bubbleParents, bubble.ancestorIds) === null) {
          extra.push(session);
          present.add(session.id);
          promoted = true;
        }
      }
      if (!promoted) break;
    }
    for (const { session, bubble } of pendingBubble) {
      if (
        !present.has(session.id) &&
        visibleAncestor(bubble.id, present, bubbleParents, bubble.ancestorIds) === null
      ) {
        extra.push(session);
        present.add(session.id);
      }
    }
  }

  return extra.length ? [...base, ...extra] : base;
}

export function mergeGroupedSessions<T extends { id: string; pinned: boolean; updatedAt?: number }>(
  loaded: readonly T[],
  grouped: readonly T[],
): readonly T[] {
  if (!grouped.length) return loaded;
  const seen = new Set(loaded.map((session) => session.id));
  const missing = grouped.filter((session) => !seen.has(session.id));
  if (!missing.length) return loaded;
  const merged: T[] = [];
  let i = 0;
  let j = 0;
  while (i < loaded.length && j < missing.length) {
    const a = loaded[i];
    const b = missing[j];
    const takeLoaded = a.pinned !== b.pinned ? a.pinned : (a.updatedAt ?? 0) >= (b.updatedAt ?? 0);
    if (takeLoaded) {
      merged.push(a);
      i += 1;
    } else {
      merged.push(b);
      j += 1;
    }
  }
  while (i < loaded.length) merged.push(loaded[i++]);
  while (j < missing.length) merged.push(missing[j++]);
  return merged;
}

/** The rows of an open group: a fold opens downward from its own row, below what is always shown. */
export function foldSessions(
  group: ConversationGroup<unknown>,
  sessions: readonly string[],
  open: boolean,
  keep: ReadonlySet<string>,
  current: string | null,
): { above: string[]; below: string[]; hidden: number } {
  const above = withinLimit(group, sessions, projectSessionLimit(group), keep);
  if (above.length === sessions.length) return { above, below: [], hidden: 0 };
  const shown = new Set(above);
  const rest = sessions.filter((id) => !shown.has(id));
  const below = open ? rest : current ? withinLimit(group, rest, 0, new Set([current])) : [];
  return { above, below, hidden: rest.length - below.length };
}

/** `current` in the order of `previous`, so that no row moves under the pointer. */
export function holdOrder(previous: readonly string[], current: readonly string[]): string[] {
  const present = new Set(current);
  const known = new Set(previous);
  const held = previous.filter((id) => present.has(id));
  current.forEach((id, index) => {
    if (!known.has(id)) held.splice(index, 0, id);
  });
  return held;
}

/**
 * The first `limit` top-level conversations plus any top-level conversation (or parent
 * of a nested child) in `keep`, each with those nested under it.
 */
export function withinLimit(
  group: ConversationGroup<unknown>,
  sessions: readonly string[],
  limit: number,
  keep?: ReadonlySet<string>,
): string[] {
  let top = 0;
  let open = false;
  return sessions.filter((id, index) => {
    if (!group.nested.has(id)) {
      let keepFamily = Boolean(keep?.has(id));
      if (!keepFamily && keep && keep.size > 0) {
        for (
          let next = index + 1;
          next < sessions.length && group.nested.has(sessions[next]!);
          next += 1
        ) {
          if (keep.has(sessions[next]!)) {
            keepFamily = true;
            break;
          }
        }
      }
      open = ++top <= limit || keepFamily;
    }
    return open;
  });
}

/**
 * Unread conversations owned by a project or path group, including pinned sessions
 * that render in the Pinned group rather than inside `group.sessions`.
 */
export function projectUnreadSessions<
  T extends {
    id: string;
    archived: boolean;
    hasUnread: boolean;
    groupId?: string | null;
    tailMessageId?: string | null;
    workspace: { projectId?: string | null; path: string };
  },
>(group: ConversationGroup<{ reference: { id: string } }>, candidates: readonly T[]): T[] {
  const customGroupId = group.customGroup?.id ?? null;
  const projectId = group.project?.reference.id ?? null;
  const path = group.key.startsWith('path:') ? group.path : null;
  if (customGroupId === null && projectId === null && path === null) return [];
  const seen = new Set<string>();
  const matched: T[] = [];
  for (const session of candidates) {
    if (seen.has(session.id) || session.archived || !session.hasUnread || !session.tailMessageId) {
      continue;
    }
    const belongs =
      (customGroupId !== null && session.groupId === customGroupId) ||
      (projectId !== null && session.workspace.projectId === projectId) ||
      (path !== null && !session.workspace.projectId && session.workspace.path === path);
    if (belongs) {
      seen.add(session.id);
      matched.push(session);
    }
  }
  return matched;
}

/** Step through the visible conversations, keeping a hidden current row as a starting point. */
export function browserOrder(
  groups: readonly ConversationGroup<unknown>[],
  collapsed: ReadonlySet<string>,
  current: string | null,
  expandedProjects?: ReadonlySet<string>,
  keep?: ReadonlySet<string>,
): string[] {
  return groups.flatMap((group) => {
    const sessions = group.sessions;
    if (collapsed.has(group.key)) return sessions.filter((id) => id === current);
    const open = !expandedProjects || expandedProjects.has(group.key);
    const { above, below } = foldSessions(group, sessions, open, keep ?? new Set(), current);
    return [...above, ...below];
  });
}

/** Pinned conversations, then a single Recent group of unpinned conversations in Host page order. */
export function groupConversationsByTime<Project>(
  sessions: readonly Groupable[],
): ConversationGroup<Project>[] {
  const pinned: string[] = [];
  const recent: string[] = [];
  for (const session of sessions) {
    if (session.pinned) pinned.push(session.id);
    else recent.push(session.id);
  }

  const empty = new Set<string>();
  const groups: ConversationGroup<Project>[] = [];
  if (pinned.length)
    groups.push({
      key: 'pinned',
      pinned: true,
      project: null,
      customGroup: null,
      path: null,
      sessions: pinned,
      nested: empty,
    });
  if (recent.length)
    groups.push({
      key: 'time:recent',
      pinned: false,
      project: null,
      customGroup: null,
      path: null,
      sessions: recent,
      nested: empty,
    });
  return groups;
}

/** Pinned conversations, user-defined groups in order, then ungrouped conversations. */
export function groupConversationsByCustomGroup<Project>(
  sessions: readonly Groupable[],
  customGroups: readonly CustomGroupItem[],
  withEmpty: boolean,
  showEmptyUngrouped = false,
): ConversationGroup<Project>[] {
  const byId = new Map(customGroups.map((group) => [group.id, group]));
  const pinned: string[] = [];
  const buckets = new Map<string, string[]>();
  const ungrouped: string[] = [];
  for (const session of sessions) {
    if (session.pinned) {
      pinned.push(session.id);
      continue;
    }
    const gid = session.groupId;
    if (gid && byId.has(gid)) {
      const list = buckets.get(gid);
      if (list) list.push(session.id);
      else buckets.set(gid, [session.id]);
    } else {
      ungrouped.push(session.id);
    }
  }

  const ordered: ConversationGroup<Project>[] = [];
  if (pinned.length) {
    ordered.push({
      key: 'pinned',
      pinned: true,
      project: null,
      customGroup: null,
      path: null,
      sessions: pinned,
      nested: new Set<string>(),
    });
  }
  for (const group of customGroups) {
    const members = buckets.get(group.id) ?? [];
    if (withEmpty || members.length > 0) {
      ordered.push({
        key: `custom:${group.id}`,
        pinned: false,
        project: null,
        customGroup: group,
        path: null,
        sessions: members,
        nested: new Set<string>(),
      });
    }
  }
  if (ungrouped.length > 0 || showEmptyUngrouped) {
    ordered.push({
      key: 'ungrouped',
      pinned: false,
      project: null,
      customGroup: null,
      path: null,
      sessions: ungrouped,
      nested: new Set<string>(),
    });
  }
  return ordered;
}

/** Resolve creation through an owned workspace, never a display path. */
export function groupWorkspace(
  group: ConversationGroup<Pick<AgentProject, 'reference' | 'archived' | 'available' | 'path'>>,
): AgentWorkspaceSelection | null {
  if (group.pinned || group.key.startsWith('time:')) return null;
  if (group.project) {
    if (group.project.archived || !group.project.available || !group.project.path) return null;
    return {
      kind: 'project',
      projectId: group.project.reference.id,
      path: group.project.path,
    };
  }
  const seed = group.sessions[0];
  return seed ? { kind: 'session', sessionId: seed } : null;
}

export function mergeBakaChildren<
  T extends { id: string; pinned: boolean; updatedAt?: number; archived?: boolean },
>(sessions: readonly T[], children: readonly T[], nativeWorkers: ReadonlySet<string>) {
  return mergeGroupedSessions(
    sessions.filter((row) => !hiddenInConversations(row, nativeWorkers)),
    children.filter((row) => !row.archived && !hiddenInConversations(row, nativeWorkers)),
  );
}
