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

import type { RootConnectionState } from './scopedRoots';

export type JoinHostCandidate = Readonly<{
  rootId: string;
  name: string;
  kind: 'local' | 'wsl' | 'remote';
  connected: boolean;
  state?: RootConnectionState;
}>;

export function isJoinHostAvailable(root: JoinHostCandidate): boolean {
  return root.kind === 'local' || root.connected;
}

export function shouldShowJoinHostPicker(roots: readonly JoinHostCandidate[]): boolean {
  return roots.length > 1;
}

export function defaultJoinRootId(
  roots: readonly JoinHostCandidate[],
  activeRootId: string,
  localRootId: string,
): string {
  const active = roots.find((root) => root.rootId === activeRootId);
  if (active && isJoinHostAvailable(active)) return active.rootId;
  const local = roots.find((root) => root.rootId === localRootId);
  if (local && isJoinHostAvailable(local)) return local.rootId;
  const firstOnline = roots.find(isJoinHostAvailable);
  return firstOnline?.rootId ?? local?.rootId ?? active?.rootId ?? roots[0]?.rootId ?? localRootId;
}

export function reconcileJoinRootId(
  roots: readonly JoinHostCandidate[],
  selectedRootId: string,
  localRootId: string,
): string {
  if (roots.length === 0) return localRootId;
  const selected = roots.find((root) => root.rootId === selectedRootId);
  if (selected) return selected.rootId;
  return defaultJoinRootId(roots, selectedRootId, localRootId);
}

export function joinHostStatusKey(
  root: JoinHostCandidate,
): 'Connecting…' | 'Reconnecting…' | 'Offline' | null {
  if (isJoinHostAvailable(root)) return null;
  if (root.state === 'reconnecting') return 'Reconnecting…';
  if (root.state === 'connecting') return 'Connecting…';
  return 'Offline';
}
