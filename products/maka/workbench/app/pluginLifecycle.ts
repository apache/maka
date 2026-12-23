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
  CompositionChange,
  ManagedInstance,
  PackageEntries,
  PackageRef,
  PackageUse,
  Target,
} from '../../../../packages/plugin-sdk/src/index.js';
import { allocateGroupBase, entryUseKey, type PluginEntryGroup } from './pluginGrouping.ts';

export type CommunityRepoMetadata = {
  name: string;
  id?: string | null;
  installable: boolean;
  version?: string | null;
};

type ParsedSemver = {
  major: number;
  minor: number;
  patch: number;
  prerelease: string[];
};

const SEMVER_RE =
  /^[vV]?(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

const DIGITS_RE = /^\d+$/;

function parseSemver(raw: string | null | undefined): ParsedSemver | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const match = SEMVER_RE.exec(trimmed);
  if (!match) return null;
  const major = Number(match[1]);
  const minor = match[2] !== undefined ? Number(match[2]) : 0;
  const patch = match[3] !== undefined ? Number(match[3]) : 0;
  if (
    !Number.isSafeInteger(major) ||
    !Number.isSafeInteger(minor) ||
    !Number.isSafeInteger(patch)
  ) {
    return null;
  }
  const prerelease = match[4] ? match[4].split('.') : [];
  return { major, minor, patch, prerelease };
}

export function normalizeVersion(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if ((trimmed[0] === 'v' || trimmed[0] === 'V') && /^\d/.test(trimmed.slice(1))) {
    return trimmed.slice(1);
  }
  return trimmed;
}

export function formatVersionLabel(raw: string | null | undefined): string | null {
  const normalized = normalizeVersion(raw);
  if (!normalized) return null;
  return /^\d/.test(normalized) ? `v${normalized}` : normalized;
}

export function compareVersions(
  a: string | null | undefined,
  b: string | null | undefined,
): -1 | 0 | 1 | null {
  const left = parseSemver(a);
  const right = parseSemver(b);
  if (!left || !right) return null;
  if (left.major !== right.major) return left.major < right.major ? -1 : 1;
  if (left.minor !== right.minor) return left.minor < right.minor ? -1 : 1;
  if (left.patch !== right.patch) return left.patch < right.patch ? -1 : 1;

  const leftHasPre = left.prerelease.length > 0;
  const rightHasPre = right.prerelease.length > 0;
  if (!leftHasPre && !rightHasPre) return 0;
  if (leftHasPre && !rightHasPre) return -1;
  if (!leftHasPre && rightHasPre) return 1;

  const len = Math.max(left.prerelease.length, right.prerelease.length);
  for (let i = 0; i < len; i++) {
    const l = left.prerelease[i];
    const r = right.prerelease[i];
    if (l === undefined) return -1;
    if (r === undefined) return 1;
    if (l === r) continue;
    const lNum = DIGITS_RE.test(l);
    const rNum = DIGITS_RE.test(r);
    if (lNum && rNum) {
      const diff = Number(l) - Number(r);
      if (diff !== 0) return diff < 0 ? -1 : 1;
    } else if (lNum !== rNum) {
      // SemVer 2.0: numeric identifiers always have lower precedence than non-numeric.
      return lNum ? -1 : 1;
    } else {
      return l < r ? -1 : 1;
    }
  }
  return 0;
}

export function preferLaterInstall(
  current: string | null | undefined,
  candidate: string | null | undefined,
): boolean {
  const order = compareVersions(current, candidate);
  return order === null ? parseSemver(current) === null : order <= 0;
}

export function isNewerVersion(
  installed: string | null | undefined,
  remote: string | null | undefined,
): boolean {
  return compareVersions(installed, remote) === -1;
}

export function groupInstalledVersion(
  group: Pick<PluginEntryGroup, 'primary' | 'members'>,
): string | null {
  const primary = normalizeVersion(group.primary.version);
  if (primary) return primary;
  for (const member of group.members) {
    const candidate = normalizeVersion(member.version);
    if (candidate) return candidate;
  }
  return null;
}

export function formatVersionTransition(
  installed: string | null | undefined,
  remote: string | null | undefined,
): string | null {
  const from = formatVersionLabel(installed);
  const to = formatVersionLabel(remote);
  if (from && to) return `${from} → ${to}`;
  return to ?? from;
}

export function hasAvailableUpdate(
  group: Pick<PluginEntryGroup, 'primary' | 'members'>,
  repo: Pick<CommunityRepoMetadata, 'installable' | 'version'> | null | undefined,
): boolean {
  if (!repo?.installable) return false;
  return isNewerVersion(groupInstalledVersion(group), repo.version);
}

const COMMUNITY_BASE_PREFIX_RE = /^community(?:[2-9]|[1-9]\d+)?-(.+)$/;

// GitHub usernames cannot contain "--", so splitting on the first "--" isolates owner from repo.
export function inferCommunityRepoFromBaseName(baseName: string): string | null {
  const match = COMMUNITY_BASE_PREFIX_RE.exec(baseName);
  if (!match) return null;
  const rest = match[1];
  const sep = rest.indexOf('--');
  if (sep <= 0) return null;
  const owner = rest.slice(0, sep);
  const repo = rest.slice(sep + 2);
  if (!/^[\w.-]+$/.test(owner) || owner.includes('--')) return null;
  if (!/^[\w.-]+$/.test(repo) || repo === '.' || repo === '..') return null;
  return `${owner}/${repo}`;
}

function recordedCommunityReposForPackage(
  packageId: string,
  installedCommunityIds: Readonly<Record<string, string>>,
): string[] {
  const repos: string[] = [];
  for (const [repoName, recordedId] of Object.entries(installedCommunityIds)) {
    if (recordedId === packageId) repos.push(repoName);
  }
  return repos;
}

function knownCommunityReposForGroup(
  group: Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
  installedCommunityIds: Readonly<Record<string, string>>,
): string[] {
  if (!isRemovablePluginGroup(group)) return [];
  const inferred = inferCommunityRepoFromBaseName(group.baseName);
  if (inferred) return [inferred];
  return recordedCommunityReposForPackage(group.primary.package.id, installedCommunityIds);
}

export function isGroupFromCommunityRepo(
  group: Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
  repo: string,
  installedCommunityIds: Readonly<Record<string, string>> = {},
): boolean {
  const lower = repo.toLowerCase();
  return knownCommunityReposForGroup(group, installedCommunityIds).some(
    (origin) => origin.toLowerCase() === lower,
  );
}

export function findCommunityGroup<
  G extends Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
>(
  groups: readonly G[],
  repo: string,
  packageId?: string | null,
  installedCommunityIds: Readonly<Record<string, string>> = {},
): G | undefined {
  const removableGroups = groups.filter((group) => isRemovablePluginGroup(group));
  const lower = repo.toLowerCase();
  const byRepo = removableGroups.find(
    (group) =>
      inferCommunityRepoFromBaseName(group.baseName)?.toLowerCase() === lower &&
      (!packageId || group.primary.package.id === packageId),
  );
  if (byRepo) return byRepo;
  const recordedIdForRepo = Object.entries(installedCommunityIds).find(
    ([repoName]) => repoName.toLowerCase() === lower,
  )?.[1];
  const resolvedId = packageId || recordedIdForRepo;
  if (!resolvedId) return undefined;
  return removableGroups.find(
    (group) =>
      group.primary.package.id === resolvedId &&
      isGroupFromCommunityRepo(group, repo, installedCommunityIds),
  );
}

export function findInstalledGroupForCommunityRepo<
  G extends Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
>(
  groups: readonly G[],
  repo: string,
  packageId?: string | null,
  installedCommunityIds: Readonly<Record<string, string>> = {},
): G | undefined {
  const knownOrigin = findCommunityGroup(groups, repo, packageId, installedCommunityIds);
  if (knownOrigin) return knownOrigin;
  if (!packageId) return undefined;
  return groups.find(
    (group) =>
      isRemovablePluginGroup(group) &&
      group.primary.package.id === packageId &&
      knownCommunityReposForGroup(group, installedCommunityIds).length === 0,
  );
}

export function matchCommunityRepo<T extends CommunityRepoMetadata>(
  group: Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
  repos: readonly T[],
  installedCommunityIds: Readonly<Record<string, string>> = {},
): T | null {
  const origins = knownCommunityReposForGroup(group, installedCommunityIds);
  if (origins.length === 0) return null;
  const packageId = group.primary.package.id;
  const needles = new Set(origins.map((origin) => origin.toLowerCase()));
  return (
    repos.find(
      (repo) => needles.has(repo.name.toLowerCase()) && (!repo.id || repo.id === packageId),
    ) ?? null
  );
}

export function resolveCommunityRepoSlug(
  group: Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>,
  repos: readonly CommunityRepoMetadata[],
  installedCommunityIds: Readonly<Record<string, string>> = {},
): string | null {
  const origins = knownCommunityReposForGroup(group, installedCommunityIds);
  if (origins.length === 0) return null;
  const matched = matchCommunityRepo(group, repos, installedCommunityIds);
  return matched ? matched.name : origins[0];
}

export function isRemovablePluginGroup(
  group: Pick<PluginEntryGroup, 'members'> | null | undefined,
): boolean {
  if (!group || group.members.length === 0) return false;
  return group.members.every((member) => member.path.length === 1 && member.removable === true);
}

function sameTarget(a: Target, b: Target): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

export function targetReferencesAnyRoot(target: Target, names: ReadonlySet<string>): boolean {
  return target.kind === 'instance' && target.path.length === 1 && names.has(target.path[0]);
}

export function buildRemovePluginEdits(
  group: Pick<PluginEntryGroup, 'members'>,
  agentToolProviders?: readonly Target[] | null,
): CompositionChange[] {
  if (!isRemovablePluginGroup(group)) {
    throw new Error('Built-in or non-removable plugins cannot be removed.');
  }
  const removedNames = new Set(group.members.map((member) => member.path[0]));
  const edits: CompositionChange[] = [];

  if (agentToolProviders && agentToolProviders.length > 0) {
    const remaining = agentToolProviders.filter(
      (target) => !targetReferencesAnyRoot(target, removedNames),
    );
    if (remaining.length !== agentToolProviders.length) {
      edits.push({
        kind: 'update',
        name: 'agent',
        configuration: {},
        bindings: { toolProviders: remaining },
      });
    }
  }

  for (const member of group.members) {
    edits.push({ kind: 'remove', name: member.path[0] });
  }
  return edits;
}

export function hostEntryKey(usePackage: PackageUse | null | undefined): string | null | undefined {
  if (usePackage === 'ui' || usePackage === 'composition') return undefined;
  if (usePackage && typeof usePackage === 'object' && 'hostEntry' in usePackage) {
    return usePackage.hostEntry;
  }
  return null;
}

export function desiredEntriesFromPackage(entries?: PackageEntries | null): PackageUse[] {
  if (entries?.composition) return ['composition'];
  const result: PackageUse[] = [];
  if (entries?.host) result.push('host');
  for (const hostEntry of entries?.hosts ?? []) {
    result.push({ hostEntry });
  }
  if (entries ? Boolean(entries.ui) : true) {
    result.push('ui');
  }
  return result;
}

export function isGroupAtRevision(
  group: Pick<PluginEntryGroup, 'members'>,
  pkg: PackageRef,
  entries?: PackageEntries | null,
): boolean {
  if (group.members.length === 0) return false;
  if (
    !group.members.every(
      (member) => member.package.id === pkg.id && member.package.revision === pkg.revision,
    )
  ) {
    return false;
  }
  if (!entries) return true;
  const desired = new Set(desiredEntriesFromPackage(entries).map((use) => entryUseKey(use)));
  const current = new Set(group.members.map((member) => entryUseKey(member.usePackage)));
  if (desired.size !== current.size) return false;
  for (const key of desired) {
    if (!current.has(key)) return false;
  }
  return true;
}

export type PlannedUpgradeUpdate = {
  name: string;
  member: ManagedInstance;
  usePackage: PackageUse;
  hostKey: string | null | undefined;
};

export type PlannedUpgradeInsert = {
  name: string;
  usePackage: PackageUse;
  hostKey: string | null | undefined;
};

export type PlannedUpgradeRemove = {
  name: string;
  member: ManagedInstance;
};

export type InPlaceUpgradePlan = {
  package: PackageRef;
  updates: PlannedUpgradeUpdate[];
  insertions: PlannedUpgradeInsert[];
  removals: PlannedUpgradeRemove[];
  removedNames: Set<string>;
  localHosts: Map<string | null, string>;
};

function preferredSuffixForUse(
  usePackage: PackageUse,
  hasAnyHost: boolean,
  baseOccupied: boolean,
): string {
  if (usePackage === 'composition') return '';
  if (usePackage === 'host') return baseOccupied ? '-host' : '';
  if (typeof usePackage === 'object' && 'hostEntry' in usePackage) {
    return `-${usePackage.hostEntry}`;
  }
  return hasAnyHost ? '-ui' : '';
}

export function planInPlaceUpgrade(params: {
  group: Pick<PluginEntryGroup, 'baseName' | 'primary' | 'members'>;
  pkg: PackageRef;
  entries?: PackageEntries | null;
  takenNames: ReadonlySet<string>;
}): InPlaceUpgradePlan {
  const { group, pkg, entries, takenNames } = params;
  if (group.members.length === 0) {
    throw new Error('Cannot upgrade an empty plugin group.');
  }
  if (group.members.some((member) => member.path.length !== 1)) {
    throw new Error('Only top-level plugin instances can be upgraded in place.');
  }
  if (!isRemovablePluginGroup(group)) {
    throw new Error('Built-in or non-removable plugins cannot be upgraded in place.');
  }
  const currentPackageId = group.primary.package.id;
  if (pkg.id !== currentPackageId) {
    throw new Error(
      `Downloaded package id "${pkg.id}" does not match installed package "${currentPackageId}".`,
    );
  }

  const desiredUses = desiredEntriesFromPackage(entries);
  if (desiredUses.length === 0) {
    throw new Error('Plugin package declares no host, UI, or composition entry.');
  }

  const desiredByKey = new Map<string, PackageUse>();
  for (const usePackage of desiredUses) {
    desiredByKey.set(entryUseKey(usePackage), usePackage);
  }

  const updates: PlannedUpgradeUpdate[] = [];
  const removals: PlannedUpgradeRemove[] = [];
  const keptUseKeys = new Set<string>();
  const removedNames = new Set<string>();
  const localHosts = new Map<string | null, string>();

  for (const member of group.members) {
    const useKey = entryUseKey(member.usePackage);
    const matchingDesired = desiredByKey.get(useKey);
    if (matchingDesired && !keptUseKeys.has(useKey)) {
      keptUseKeys.add(useKey);
      const hostKey = hostEntryKey(matchingDesired);
      if (hostKey !== undefined) {
        localHosts.set(hostKey, member.path[0]);
      }
      updates.push({
        name: member.path[0],
        member,
        usePackage: matchingDesired,
        hostKey,
      });
    } else {
      removedNames.add(member.path[0]);
      removals.push({ name: member.path[0], member });
    }
  }

  const missingUses = desiredUses.filter((usePackage) => !keptUseKeys.has(entryUseKey(usePackage)));
  const insertions: PlannedUpgradeInsert[] = [];
  if (missingUses.length > 0) {
    const activeTaken = new Set(takenNames);
    for (const removed of removedNames) {
      activeTaken.delete(removed);
    }
    const hasAnyHost = desiredUses.some((usePackage) => hostEntryKey(usePackage) !== undefined);
    const orderedMissing = [
      ...missingUses.filter((usePackage) => hostEntryKey(usePackage) !== undefined),
      ...missingUses.filter((usePackage) => hostEntryKey(usePackage) === undefined),
    ];
    for (const usePackage of orderedMissing) {
      const suffix = preferredSuffixForUse(usePackage, hasAnyHost, activeTaken.has(group.baseName));
      const base = allocateGroupBase(group.baseName, [suffix], activeTaken);
      const instanceName = `${base}${suffix}`;
      activeTaken.add(instanceName);
      const hostKey = hostEntryKey(usePackage);
      if (hostKey !== undefined) {
        localHosts.set(hostKey, instanceName);
      }
      insertions.push({
        name: instanceName,
        usePackage,
        hostKey,
      });
    }
  }

  return {
    package: pkg,
    updates,
    insertions,
    removals,
    removedNames,
    localHosts,
  };
}

export function reconcileAgentToolProviders(params: {
  currentTargets: readonly Target[];
  managedHostNames: ReadonlySet<string>;
  matchedTargets: readonly Target[];
  maxTargets: number | null;
}): Target[] | null {
  const { currentTargets, managedHostNames, matchedTargets, maxTargets } = params;
  const next: Target[] = [];
  for (const target of currentTargets) {
    if (targetReferencesAnyRoot(target, managedHostNames)) {
      if (matchedTargets.some((candidate) => sameTarget(candidate, target))) {
        if (!next.some((existing) => sameTarget(existing, target))) {
          next.push(target);
        }
      }
      continue;
    }
    if (!next.some((existing) => sameTarget(existing, target))) {
      next.push(target);
    }
  }
  for (const target of matchedTargets) {
    if (maxTargets !== null && next.length >= maxTargets) break;
    if (!next.some((existing) => sameTarget(existing, target))) {
      next.push(target);
    }
  }
  if (
    next.length === currentTargets.length &&
    next.every((target, index) => sameTarget(target, currentTargets[index]))
  ) {
    return null;
  }
  return next;
}

export function reconcileExistingImportTargets(params: {
  currentTargets: readonly Target[];
  removedNames: ReadonlySet<string>;
  replacementTargets: readonly Target[];
  cardinality: { kind: 'one' } | { kind: 'optional' } | { kind: 'many'; max?: number | null };
}): Target[] | null {
  const { currentTargets, removedNames, replacementTargets, cardinality } = params;
  if (
    removedNames.size === 0 ||
    !currentTargets.some((target) => targetReferencesAnyRoot(target, removedNames))
  ) {
    return null;
  }
  const next: Target[] = [];
  for (const target of currentTargets) {
    if (targetReferencesAnyRoot(target, removedNames)) continue;
    if (!next.some((existing) => sameTarget(existing, target))) {
      next.push(target);
    }
  }
  const maxTargets = cardinality.kind === 'many' ? (cardinality.max ?? null) : 1;
  for (const target of replacementTargets) {
    if (maxTargets !== null && next.length >= maxTargets) break;
    if (targetReferencesAnyRoot(target, removedNames)) continue;
    if (!next.some((existing) => sameTarget(existing, target))) {
      next.push(target);
    }
  }
  return next;
}

// Emit removals before insertions so editComposition's per-step materialization accepts reused names.
export function buildUpgradeCompositionEdits(params: {
  plan: InPlaceUpgradePlan;
  updateBindings?: ReadonlyMap<string, Record<string, Target[]>>;
  insertBindings?: ReadonlyMap<string, Record<string, Target[]>>;
  nextAgentToolProviders?: Target[] | null;
}): CompositionChange[] {
  const { plan, updateBindings, insertBindings, nextAgentToolProviders } = params;
  const edits: CompositionChange[] = [];

  for (const removal of plan.removals) {
    edits.push({ kind: 'remove', name: removal.name });
  }

  for (const insert of plan.insertions) {
    edits.push({
      kind: 'insert',
      name: insert.name,
      package: plan.package,
      usePackage: insert.usePackage,
      settings: [],
      bindings: insertBindings?.get(insert.name) ?? {},
    });
  }

  for (const update of plan.updates) {
    edits.push({
      kind: 'update',
      name: update.name,
      package: plan.package,
      configuration: {},
      bindings: updateBindings?.get(update.name) ?? {},
    });
  }

  if (nextAgentToolProviders != null) {
    edits.push({
      kind: 'update',
      name: 'agent',
      configuration: {},
      bindings: { toolProviders: nextAgentToolProviders },
    });
  }

  return edits;
}
