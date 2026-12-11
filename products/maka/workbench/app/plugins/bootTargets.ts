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

export type BootPhase = 'booting' | 'ready' | 'error';
export type PluginBootStatus = 'idle' | 'loading' | 'loaded' | 'active' | 'failed';

export type BootCatalogInstance = {
  readonly instance: readonly string[];
  readonly path: readonly string[];
  readonly configuration?: unknown;
  readonly contributions: Readonly<Record<string, unknown>>;
};

export type BootCatalog = {
  readonly ui?: { readonly instance: readonly string[]; readonly id: string } | null;
  readonly instances: readonly BootCatalogInstance[];
};

const STARTUP_TARGET_SLOTS = ['navigation', 'session', 'preview', 'composer'] as const;

type TargetRef = { readonly path: readonly string[]; readonly id: string };

function isTargetRef(value: unknown): value is TargetRef {
  if (!value || typeof value !== 'object') return false;
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.id === 'string' &&
    candidate.id.length > 0 &&
    Array.isArray(candidate.path) &&
    candidate.path.length > 0 &&
    candidate.path.every((segment) => typeof segment === 'string')
  );
}

function targetKey(path: readonly string[], id: string): string {
  return JSON.stringify([path, id]);
}

function instanceIdentity(instance: readonly string[]): string {
  return JSON.stringify(instance);
}

export function collectStartupPluginIdentities(catalog: BootCatalog | null): string[] {
  if (!catalog?.ui) return [];
  const byIdentity = new Map<string, BootCatalogInstance>();
  const byTarget = new Map<string, BootCatalogInstance>();
  for (const instance of catalog.instances) {
    byIdentity.set(instanceIdentity(instance.instance), instance);
    for (const id of Object.keys(instance.contributions)) {
      byTarget.set(targetKey(instance.path, id), instance);
    }
  }
  const rootIdentity = instanceIdentity(catalog.ui.instance);
  const root = byIdentity.get(rootIdentity);
  if (!root) return [];

  const seen = new Set<string>();
  const ordered: string[] = [];
  const queue: BootCatalogInstance[] = [root];
  while (queue.length > 0) {
    const current = queue.shift()!;
    const identity = instanceIdentity(current.instance);
    if (seen.has(identity)) continue;
    seen.add(identity);
    ordered.push(identity);

    if (!current.configuration || typeof current.configuration !== 'object') continue;
    const config = current.configuration as Record<string, unknown>;
    for (const slot of STARTUP_TARGET_SLOTS) {
      const ref = config[slot];
      if (!isTargetRef(ref)) continue;
      const target = byTarget.get(targetKey(ref.path, ref.id));
      if (target && !seen.has(instanceIdentity(target.instance))) {
        queue.push(target);
      }
    }
  }
  return ordered;
}

export function resolveBootPhase(input: {
  hasRoot: boolean;
  catalogReady: boolean;
  hasUpdateError: boolean;
  preferencesReady: boolean;
  startupStatuses: readonly PluginBootStatus[];
}): BootPhase {
  if (!input.hasRoot) {
    return input.hasUpdateError || input.catalogReady ? 'error' : 'booting';
  }
  if (!input.preferencesReady) return 'booting';
  for (const status of input.startupStatuses) {
    if (status !== 'active' && status !== 'failed') return 'booting';
  }
  return 'ready';
}
