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

import type { ManagedInstance, PackageUse } from '../../../../packages/plugin-sdk/src/index.js';

export type PluginEntryGroup = {
  id: string;
  baseName: string;
  primary: ManagedInstance;
  members: ManagedInstance[];
};

export function entryUseKey(usePackage: PackageUse | null | undefined): string {
  if (usePackage === 'ui') return 'ui';
  if (usePackage === 'composition') return 'composition';
  if (usePackage && typeof usePackage === 'object' && 'hostEntry' in usePackage) {
    return `hostEntry:${usePackage.hostEntry}`;
  }
  return 'host';
}

export function entryLabel(instance: Pick<ManagedInstance, 'usePackage'>): string {
  const usePackage = instance.usePackage;
  if (usePackage === 'ui') return 'ui';
  if (usePackage === 'composition') return 'composition';
  if (usePackage && typeof usePackage === 'object' && 'hostEntry' in usePackage) {
    return usePackage.hostEntry;
  }
  return 'host';
}

function baseInstanceName(instance: ManagedInstance): string | null {
  if (instance.path.length !== 1) return null;
  const name = instance.path[0];
  const usePackage = instance.usePackage;
  if (usePackage === 'ui') {
    return name.endsWith('-ui') && name.length > 3 ? name.slice(0, -3) : name;
  }
  if (usePackage && typeof usePackage === 'object' && 'hostEntry' in usePackage) {
    const suffix = `-${usePackage.hostEntry}`;
    return name.endsWith(suffix) && name.length > suffix.length
      ? name.slice(0, -suffix.length)
      : name;
  }
  return name;
}

function memberRank(instance: ManagedInstance): number {
  const usePackage = instance.usePackage;
  if (usePackage === 'composition') return 0;
  if (usePackage === 'host' || !usePackage) return 1;
  if (typeof usePackage === 'object' && 'hostEntry' in usePackage) return 2;
  return 3;
}

function compareMembers(a: ManagedInstance, b: ManagedInstance): number {
  const rankDiff = memberRank(a) - memberRank(b);
  if (rankDiff !== 0) return rankDiff;
  return (
    entryLabel(a).localeCompare(entryLabel(b)) || a.path.join('/').localeCompare(b.path.join('/'))
  );
}

export function groupManagedInstances(instances: readonly ManagedInstance[]): PluginEntryGroup[] {
  // Collect exact base names per package so a companion default host named "<base>-host"
  // (allocated when "<base>" was already occupied by an existing UI instance) groups with
  // its siblings without splitting standalone repositories literally ending in "-host".
  const basesByPackage = new Map<string, Set<string>>();
  for (const instance of instances) {
    const baseName = baseInstanceName(instance);
    if (baseName === null) continue;
    let bases = basesByPackage.get(instance.package.id);
    if (!bases) {
      bases = new Set();
      basesByPackage.set(instance.package.id, bases);
    }
    bases.add(baseName);
  }

  const buckets = new Map<
    string,
    { baseName: string; members: ManagedInstance[]; uses: Set<string> }[]
  >();
  const ordered: { baseName: string; members: ManagedInstance[]; uses: Set<string> }[] = [];

  for (const instance of instances) {
    let baseName = baseInstanceName(instance);
    if (
      baseName !== null &&
      (instance.usePackage === 'host' || !instance.usePackage) &&
      baseName.endsWith('-host') &&
      baseName.length > 5
    ) {
      const stripped = baseName.slice(0, -5);
      const pkgBases = basesByPackage.get(instance.package.id);
      const hasCompanionAtExact = instances.some(
        (other) =>
          other !== instance &&
          other.package.id === instance.package.id &&
          baseInstanceName(other) === baseName,
      );
      if (!hasCompanionAtExact && pkgBases?.has(stripped)) {
        baseName = stripped;
      }
    }
    const useKey = entryUseKey(instance.usePackage);
    if (baseName === null) {
      ordered.push({
        baseName: instance.path.join(' / '),
        members: [instance],
        uses: new Set([useKey]),
      });
      continue;
    }
    const key = `${instance.package.id}\0${baseName}`;
    let candidates = buckets.get(key);
    if (!candidates) {
      candidates = [];
      buckets.set(key, candidates);
    }
    const target = candidates.find((bucket) => !bucket.uses.has(useKey));
    if (target) {
      target.members.push(instance);
      target.uses.add(useKey);
    } else {
      const created = { baseName, members: [instance], uses: new Set([useKey]) };
      candidates.push(created);
      ordered.push(created);
    }
  }

  return ordered.map(({ baseName, members }) => {
    const sorted = members.length > 1 ? [...members].sort(compareMembers) : members;
    const primary = sorted[0];
    return {
      id: JSON.stringify(primary.instance),
      baseName,
      primary,
      members: sorted,
    };
  });
}

const COMMUNITY_BASE_RE = /^community(?:([2-9]|[1-9]\d+))?-(.+--.+)$/;

// Place collision numbers on the community prefix rather than after the repo slug so
// repositories legitimately ending in "-2" round-trip without ambiguity.
export function allocateGroupBase(
  preferredBase: string,
  suffixes: readonly string[],
  taken: ReadonlySet<string>,
): string {
  const effective = suffixes.length > 0 ? suffixes : [''];
  let candidate = preferredBase;
  const communityMatch = COMMUNITY_BASE_RE.exec(preferredBase);
  let suffix = communityMatch?.[1] ? Number(communityMatch[1]) + 1 : 2;
  while (effective.some((part) => taken.has(`${candidate}${part}`))) {
    candidate = communityMatch
      ? `community${String(suffix++)}-${communityMatch[2]}`
      : `${preferredBase}-${String(suffix++)}`;
  }
  return candidate;
}

export function groupEnabledState(members: readonly ManagedInstance[]) {
  const allDisabled = members.every((member) => member.disabled);
  const allEnabled = members.every((member) => !member.disabled);
  const allParentDisabled = members.every((member) => member.parentDisabled);
  return {
    allDisabled,
    allEnabled,
    partial: !allDisabled && !allEnabled,
    allParentDisabled,
  };
}

export function visibleDetailFieldSections<I, P extends { readonly fields: readonly unknown[] }>(
  detail:
    | {
        readonly kind: 'group';
        readonly pages: readonly { readonly instance: I; readonly page: P }[];
      }
    | { readonly kind: 'nested'; readonly instance: I; readonly page: P }
    | null,
): { readonly instance: I; readonly page: P }[] {
  if (!detail) return [];
  if (detail.kind === 'nested') {
    return [{ instance: detail.instance, page: detail.page }];
  }
  return detail.pages.filter((entry) => entry.page.fields.length > 0);
}
