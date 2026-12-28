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

export interface DiffViewCollapseHandle {
  collapseFile(path: string): void;
  expandFile(path: string): void;
  setScrollOffset(offset: { x: number; y: number }): void;
}

export interface DiffCollapseRow {
  readonly diffPath: string;
  readonly shouldCollapse: boolean;
}

export interface DiffLayoutKeyInput {
  readonly scopeKey: string;
  readonly singleFileMode: boolean;
  readonly visiblePaths: readonly string[];
  readonly patchLength: number;
}

/**
 * Coordinates DiffView collapse and scroll restoration across DiffView
 * mount/unmount cycles (for example, zero-match filter empty states) and
 * in-place patch updates that drop and restore files from the mounted view.
 */
export function createDiffLayoutSync() {
  let currentRef: DiffViewCollapseHandle | undefined;
  let instanceId = 0;
  let appliedLayoutKey = '';
  let lastObservedKey = '';
  let restoredScrollKey = '';

  const buildKey = (input: DiffLayoutKeyInput): string =>
    `${instanceId}::${input.scopeKey}::${input.singleFileMode ? 'single' : 'multi'}::${input.visiblePaths.join('\0')}::${input.patchLength}`;

  return {
    bind(ref: DiffViewCollapseHandle | undefined): boolean {
      if (ref === currentRef) return false;
      currentRef = ref;
      instanceId += 1;
      appliedLayoutKey = '';
      lastObservedKey = '';
      restoredScrollKey = '';
      return true;
    },
    reset(): void {
      if (
        currentRef !== undefined ||
        appliedLayoutKey !== '' ||
        lastObservedKey !== '' ||
        restoredScrollKey !== ''
      ) {
        currentRef = undefined;
        instanceId += 1;
        appliedLayoutKey = '';
        lastObservedKey = '';
        restoredScrollKey = '';
      }
    },
    observe(input: DiffLayoutKeyInput): boolean {
      if (!currentRef || input.patchLength === 0 || input.visiblePaths.length === 0) return false;
      const key = buildKey(input);
      if (key === lastObservedKey && appliedLayoutKey === key) return false;
      lastObservedKey = key;
      appliedLayoutKey = '';
      return true;
    },
    apply(input: {
      readonly scopeKey: string;
      readonly singleFileMode: boolean;
      readonly rows: readonly DiffCollapseRow[];
      readonly patchLength: number;
      readonly scrollOffset: number;
    }): boolean {
      if (!currentRef || input.patchLength === 0 || input.rows.length === 0) return false;
      const key = buildKey({
        scopeKey: input.scopeKey,
        singleFileMode: input.singleFileMode,
        visiblePaths: input.rows.map((r) => r.diffPath),
        patchLength: input.patchLength,
      });
      let applied = false;
      if (appliedLayoutKey !== key) {
        appliedLayoutKey = key;
        lastObservedKey = key;
        applied = true;
        for (const row of input.rows) {
          if (row.shouldCollapse) currentRef.collapseFile(row.diffPath);
          else currentRef.expandFile(row.diffPath);
        }
      }
      const scrollKey = `${instanceId}::${input.scopeKey}::${input.singleFileMode ? 'single' : 'multi'}`;
      if (restoredScrollKey !== scrollKey) {
        restoredScrollKey = scrollKey;
        if (input.scrollOffset > 0 && !input.singleFileMode) {
          currentRef.setScrollOffset({ x: 0, y: input.scrollOffset });
        }
      }
      return applied;
    },
  };
}
