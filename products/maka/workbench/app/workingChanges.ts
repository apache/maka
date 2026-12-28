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
import type { GitStatus } from '../../../../packages/plugin-sdk/src/index.js';

type GitStatusEntry = GitStatus['entries'][number];

export function workingFileEntries(entries: readonly GitStatusEntry[]): GitStatusEntry[] {
  const rows = new Map<string, GitStatusEntry>();
  for (const entry of entries) {
    const row = rows.get(entry.path.bytesBase64);
    rows.set(
      entry.path.bytesBase64,
      row ? { ...row, digest: `${row.digest}+${entry.digest}` } : entry,
    );
  }
  return [...rows.values()];
}

/**
 * Merges a bulk collapse/expand action for the currently visible diff paths without
 * clobbering collapse states for hidden paths or wiping state when zero rows match.
 */
export function mergeCollapsedDiffPaths(
  existing: Readonly<Record<string, boolean>>,
  visibleDiffPaths: readonly string[],
  collapse: boolean,
): Record<string, boolean> | null {
  if (visibleDiffPaths.length === 0) return null;
  const next: Record<string, boolean> = { ...existing };
  for (const path of visibleDiffPaths) {
    next[path] = collapse;
  }
  return next;
}

export function canShowSingleFilePager(singleFileMode: boolean, filteredCount: number): boolean {
  return singleFileMode && filteredCount > 0;
}
