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

import { cleanup, computed, effect, signal, lifecycle, untracked } from 'nsh';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  CredentialStatus,
  CredentialVersionBasis,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { type MessageKey, tr } from '../../locale';
import { activeHostInfo } from '../hostPool';
import { hostMutate, hostQuery, type MutationProgress } from '../../bridge';

const service = {
  settingsAuthentication: 'authentication',
  settingsSetup: 'setup',
  deploymentManager: 'management',
  skillLibrary: 'skills',
  workspaceWeb: 'web',
} as const;
type Endpoint = keyof ServiceMethods;
type Method<E extends Endpoint, Mode extends string> = {
  [M in keyof ServiceMethods[E]]: ServiceMethods[E][M] extends { mode: Mode } ? M : never;
}[keyof ServiceMethods[E]] &
  string;
type Input<E extends Endpoint, M extends keyof ServiceMethods[E]> = ServiceMethods[E][M] extends {
  input: infer I;
}
  ? I
  : never;
type Output<E extends Endpoint, M extends keyof ServiceMethods[E]> = ServiceMethods[E][M] extends {
  output: infer O;
}
  ? O
  : never;

export function settingsRpc(
  rootId: string,
  writeGeneration?: () => number | undefined,
  readGeneration?: () => number | undefined,
) {
  const endpoint = (name: Endpoint) => service[name as keyof typeof service] ?? name;
  return {
    query<E extends Endpoint, M extends Method<E, 'query'>>(
      name: E,
      method: M,
      input: Input<E, M>,
    ) {
      const generation = readGeneration?.();
      if (readGeneration && generation === undefined) throw new Error(tr('Computer is offline'));
      return hostQuery<Output<E, M>>(
        endpoint(name),
        method,
        input as Record<string, unknown>,
        rootId,
        generation,
      );
    },
    mutate<E extends Endpoint, M extends Method<E, 'mutation'>>(
      name: E,
      method: M,
      input: Input<E, M>,
      options?: { secret?: string; onProgress?: (progress: MutationProgress) => void },
    ) {
      const generation = writeGeneration ? writeGeneration() : activeHostInfo(rootId)?.generation;
      if (generation === undefined) throw new Error(tr('Computer is offline'));
      return hostMutate<Output<E, M>>(endpoint(name), method, input as Record<string, unknown>, {
        rootId,
        generation,
        ...options,
      });
    },
  };
}

export type SettingsRpc = ReturnType<typeof settingsRpc>;

export function credentialBasis(status: CredentialStatus | null): CredentialVersionBasis | null {
  if (!status?.configured || status.credentialId === null || status.revision === null) return null;
  return { locator: status.locator, credentialId: status.credentialId, revision: status.revision };
}

export class LocalizedSettingsError extends Error {
  constructor(key: MessageKey, options?: ErrorOptions) {
    super(tr(key), options);
  }
}

export function settingsWork(rootId: string, active?: () => boolean) {
  const busy = signal(false);
  const error = signal('');
  let alive = true;
  let epoch = 0;
  let operation: (() => number | undefined) | undefined;
  const generation = computed(() => activeHostInfo(rootId)?.generation);
  effect(() => {
    active?.();
    generation();
    ++epoch;
  });
  const secret = (endpoint = 'settings', ...required: string[]) => {
    const value = signal('');
    const scope = computed(() => {
      if (lifecycle() !== 'active' || active?.() === false) return;
      const host = activeHostInfo(rootId);
      if (
        host?.endpoints.includes(endpoint) &&
        required.every((name) => host.endpoints.includes(name))
      )
        return host.generation;
    });
    effect(() => {
      scope();
      cleanup(() => {
        if (untracked(value)) ++epoch;
        value.set('');
      });
    });
    const read = () => value();
    read.set = (next: string) => value.set(alive && scope() !== undefined ? next : '');
    return read;
  };
  const fence = () => {
    const started = epoch;
    const connected = generation();
    return () => alive && (active?.() ?? true) && started === epoch && connected === generation();
  };
  cleanup(() => {
    alive = false;
  });

  async function run(work: () => Promise<void>, safeError?: string) {
    if (!alive || busy()) return;
    const current = fence();
    const connected = generation();
    operation = () => (connected !== undefined && current() ? connected : undefined);
    busy.set(true);
    error.set('');
    try {
      await work();
    } catch (cause) {
      if (current())
        error.set(
          cause instanceof LocalizedSettingsError
            ? cause.message
            : (safeError ?? (cause instanceof Error ? cause.message : String(cause))),
        );
    } finally {
      operation = undefined;
      if (alive) busy.set(false);
    }
  }

  return {
    busy,
    secret,
    error,
    run,
    fence,
    canWrite: () => operation?.() !== undefined,
    writeGeneration: () => operation?.(),
  };
}

export type SettingsWork = ReturnType<typeof settingsWork>;
