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

/**
 * Minimum trailing space needed beside the sort tabs in the merged sort bar:
 * 8px tabs marginStart + 4px row gap + 4px spacer minWidth + 4px row gap + 28px Add Project button.
 */
export const MERGED_ADD_PROJECT_RESERVE = 48;

export function shouldMergeProjectsHeader(input: {
  showProjectsSection: boolean;
  hasPinnedGroup: boolean;
  draggingPinnedSession: boolean;
  canMarkAllRead: boolean;
  showComputerFilter: boolean;
  sortBarWidth: number;
  sortTabsWidth: number;
}): boolean {
  if (
    !input.showProjectsSection ||
    input.hasPinnedGroup ||
    input.draggingPinnedSession ||
    input.canMarkAllRead ||
    input.showComputerFilter
  ) {
    return false;
  }
  if (input.sortBarWidth <= 0 || input.sortTabsWidth <= 0) return false;
  return input.sortBarWidth >= input.sortTabsWidth + MERGED_ADD_PROJECT_RESERVE;
}

/** Parent folder name used to disambiguate duplicate sidebar project names. */
export function projectParentFolder(path: string | null): string | null {
  if (!path) return null;
  const parts = path.split(/[\\/]/).filter(Boolean);
  if (parts.length < 2) return null;
  const parent = parts[parts.length - 2]!;
  return parent.endsWith(':') ? null : parent;
}

/** Counts lowercase project names across non-pinned sidebar groups for duplicate disambiguation. */
export function duplicateProjectNameCounts(
  groups: readonly { name: string; pinned?: boolean }[],
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const group of groups) {
    if (group.pinned) continue;
    const key = group.name.toLowerCase();
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return counts;
}
