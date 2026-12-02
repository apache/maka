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

import { batch, cleanup, signal } from 'nsh';
import type {
  AgentExternalAgents,
  AgentExternalRuntime,
  DeploymentRef,
  SettingChange,
  ManagementResultForDeploymentRef,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { Host } from './host';
import {
  invalidateExternalUsageLimits,
  invalidateUsageLimits,
  isExternalUsageRuntime,
} from './usageLimitsReading';
import type { SettingsOperations } from './settingsOperations';
import { errorMessage, UiError } from './text';
import { tr } from './locale';
import { sameValue } from '../../../../plugins/shared/value';

type Target = {
  instance: AgentExternalAgents['target'];
  configured: boolean;
  runtimes: AgentExternalAgents['runtimes'];
};
type Basis = { source: DeploymentRef; target: Target };
type Binding = { kind: 'current' | 'refreshing' } | { kind: 'failed'; message: string };
class BasisMismatchError extends UiError {}
export type ExternalAgentAction = { view: number };
export function createExternalAgentSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  onEnabled?: (runtime: string) => void,
) {
  const configuration = signal<{ basis: Basis; current: boolean } | null>(null);
  const basis = () => {
    const observed = configuration();
    return observed?.current ? observed.basis : null;
  };
  const catalog = signal<AgentExternalAgents | null>(null);
  const confirmation = signal<{
    basis: Basis;
    runtime: string;
    name: string;
    acknowledged: boolean;
  } | null>(null);
  const binding = signal<Binding>({ kind: 'current' });
  const readFailure = signal<string | null>(null);
  const reading = signal(false);
  const failure = () => {
    const state = binding();
    return state.kind === 'failed' ? state.message : readFailure();
  };
  const loading = () => reading() || binding().kind === 'refreshing';
  const checking = signal(false);
  let alive = true;
  const view = signal(0);
  let read = 0;
  cleanup(() => {
    alive = false;
    read += 1;
  });
  const action = (): ExternalAgentAction => ({ view: view() });
  const current = (request: ExternalAgentAction) => alive && active() && request.view === view();
  const busy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;
  const disabled = () => !basis() || busy();
  const source = async () => (await host.query('management', 'read', {})).source.reference;
  const observeBasis = async (): Promise<Basis> => {
    const before = await source();
    const status = (await host.query('agent', 'externalAgents', {
      inspect: true,
    })) as AgentExternalAgents;
    const after = await source();
    if (!sameValue(before, after)) {
      throw new BasisMismatchError('These settings changed elsewhere. Reload before saving again.');
    }
    if (
      status.target.source.stateDomain !== after.stateDomain ||
      status.target.source.deployment !== after.deployment
    ) {
      throw new BasisMismatchError(
        'This agent belongs to another deployment and cannot be configured here.',
      );
    }
    return {
      source: after,
      target: {
        instance: status.target,
        configured: status.configured,
        runtimes: status.runtimes,
      },
    };
  };
  const clearView = () => {
    view.set(view() + 1);
    const observed = configuration();
    if (observed?.current) configuration.set({ basis: observed.basis, current: false });
    confirmation.set(null);
    catalog.set(null);
  };
  const invalidate = () => {
    read += 1;
    reading.set(false);
    checking.set(false);
    clearView();
  };
  const load = async (forceRefresh = false, retried = false): Promise<boolean> => {
    if (!alive || !active() || binding().kind !== 'current') return false;
    if (!forceRefresh && !retried && (loading() || checking())) return false;
    const generation = ++read;
    const hasBasis = basis() !== null;
    if (!hasBasis) {
      reading.set(true);
      view.set(view() + 1);
    }
    readFailure.set(null);
    confirmation.set(null);
    try {
      const next = await observeBasis();
      if (!alive || !active() || generation !== read) return false;
      const hasEnabled = next.target.runtimes.some((runtime) => runtime.enabled);
      batch(() => {
        const previous = basis();
        configuration.set({ basis: next, current: true });
        if (!previous || !sameValue(previous.source, next.source)) catalog.set(null);
        reading.set(false);
        if (!hasEnabled) {
          catalog.set(null);
          checking.set(false);
        } else {
          checking.set(true);
        }
      });
      if (!hasEnabled) return true;
      const status = await host.query(
        'agent',
        'externalAgents',
        forceRefresh ? { refresh: true } : {},
      );
      if (!alive || !active() || generation !== read) return false;
      const latest = await source();
      if (!alive || !active() || generation !== read) return false;
      if (!sameValue(next.source, latest)) {
        if (!retried) {
          checking.set(false);
          return await load(forceRefresh, true);
        }
        throw new BasisMismatchError(
          'These settings changed elsewhere. Reload before saving again.',
        );
      }
      catalog.set(status);
      return true;
    } catch (error) {
      if (alive && active() && generation === read) {
        if (error instanceof BasisMismatchError) clearView();
        readFailure.set(errorMessage(error));
      }
      return false;
    } finally {
      if (alive && generation === read) {
        reading.set(false);
        checking.set(false);
      }
    }
  };
  let refreshLoop: Promise<boolean> | null = null;
  let refreshQueued = false;
  let queuedEnabledRuntime: string | undefined;
  let refreshToken = 0;

  // The journal owns the write. Rebinding and probing observe its result; neither
  // is part of settling the original mutation or depends on a mounted page.
  const refreshDeployment = (enabledRuntime?: string): Promise<boolean> => {
    if (!alive) return Promise.resolve(false);
    if (enabledRuntime) queuedEnabledRuntime = enabledRuntime;
    if (refreshLoop) {
      refreshQueued = true;
      return refreshLoop;
    }
    const loop = (async (): Promise<boolean> => {
      try {
        while (alive) {
          refreshQueued = false;
          const token = ++refreshToken;
          const enabledToCheck = queuedEnabledRuntime;
          queuedEnabledRuntime = undefined;
          batch(() => {
            binding.set({ kind: 'refreshing' });
            readFailure.set(null);
            invalidate();
          });
          try {
            await host.refresh();
          } catch (error) {
            if (!alive) return false;
            if (refreshQueued) continue;
            binding.set({ kind: 'failed', message: errorMessage(error) });
            return false;
          }
          if (!alive) return false;
          if (refreshQueued) continue;
          invalidateExternalUsageLimits(host);
          let loaded: Promise<boolean> | undefined;
          batch(() => {
            binding.set({ kind: 'current' });
            loaded = load();
          });
          if (enabledToCheck && loaded) {
            void loaded.then((ok) => {
              if (
                !ok ||
                !alive ||
                !active() ||
                token !== refreshToken ||
                binding().kind !== 'current'
              )
                return;
              const runtimeStatus = statuses().find((item) => item.id === enabledToCheck);
              if (runtimeStatus?.installation.kind === 'available') onEnabled?.(enabledToCheck);
            });
          }
          return true;
        }
        return false;
      } finally {
        if (refreshLoop === loop) refreshLoop = null;
      }
    })();
    refreshLoop = loop;
    return loop;
  };
  const failBasis = (error: BasisMismatchError) =>
    batch(() => {
      invalidate();
      readFailure.set(error.message);
    });
  const changed = () =>
    new BasisMismatchError('These settings changed elsewhere. Reload before saving again.');
  const verify = async (original: Basis, request: ExternalAgentAction) => {
    try {
      const observed = await observeBasis();
      if (!current(request)) return false;
      if (!sameValue(original, observed)) throw changed();
      return true;
    } catch (error) {
      if (!current(request)) return false;
      if (!(error instanceof BasisMismatchError)) throw error;
      failBasis(error);
      return false;
    }
  };
  const save = (request: ExternalAgentAction, runtime: string, enabled: boolean) => {
    if (!current(request) || disabled()) return;
    const original = enabled ? confirmation()?.basis : basis();
    if (
      !original ||
      !runtime ||
      (enabled && (!confirmation()?.acknowledged || confirmation()?.runtime !== runtime))
    )
      return;
    if (!original.target.runtimes.some((item) => item.id === runtime)) return;
    return operations.run(async () => {
      readFailure.set(null);
      if (!(await verify(original, request))) return;
      const { instance, configured } = original.target;
      const changes: SettingChange[] = [];
      if (!configured) changes.push({ path: instance.path as [string, ...string[]] });
      changes.push({
        path: instance.path.concat('runtimes', runtime) as [string, ...string[]],
        value: { kind: 'boolean', value: enabled },
      });
      // Remove consent before dispatch. Unknown receipts remain in the existing journal,
      // never in a second retryable enable request.
      confirmation.set(null);
      view.set(view() + 1);
      const result: ManagementResultForDeploymentRef = await operations.mutate(
        'management',
        'configureBatch',
        {
          expectedRevision: original.source.revision,
          edits: [{ instance: instance.source.namespace, changes }],
        },
      );
      if (result.status !== 'committed') {
        if (result.status === 'conflict') {
          failBasis(changed());
          return;
        }
        if (result.diagnostic) throw new UiError('Error: {detail}', { detail: result.diagnostic });
        throw new UiError('The Host rejected this service change. Reload and review it.');
      }
      void refreshDeployment(enabled ? runtime : undefined);
    });
  };
  const requestEnable = (request: ExternalAgentAction & { runtime: string }) => {
    if (!current(request) || disabled() || !basis()) return;
    const runtime = runtimes().find((item) => item.id === request.runtime);
    if (!runtime) return;
    view.set(view() + 1);
    confirmation.set({
      basis: basis()!,
      runtime: runtime.id,
      name: runtime.name,
      acknowledged: false,
    });
  };
  const acknowledge = (request: ExternalAgentAction & { value: boolean }) => {
    if (!current(request) || disabled() || !confirmation()) return;
    confirmation.set({ ...confirmation()!, acknowledged: request.value });
  };
  const cancel = (request: ExternalAgentAction) => {
    if (!current(request) || disabled() || !confirmation()) return;
    view.set(view() + 1);
    confirmation.set(null);
  };
  const runtimes = (): AgentExternalAgents['runtimes'] => basis()?.target.runtimes ?? [];
  // The editor can still switch methods while the last configuration is not writable.
  const runtimeOptions = () => configuration()?.basis.target.runtimes ?? [];
  const statuses = (): AgentExternalRuntime[] => {
    const state = catalog()?.state;
    return state?.kind === 'ready' ? state.runtimes : [];
  };
  const reload = (request: ExternalAgentAction) => {
    if (!current(request) || loading() || busy()) return;
    if (binding().kind === 'failed') {
      void refreshDeployment();
      return;
    }
    for (const runtime of runtimes()) {
      if (runtime.enabled && runtime.usageLimits && isExternalUsageRuntime(runtime.id)) {
        invalidateUsageLimits(host, { kind: 'external', runtime: runtime.id });
      }
    }
    void load(true);
  };
  const deactivate = () => {
    read += 1;
    reading.set(false);
    checking.set(false);
    confirmation.set(null);
    view.set(view() + 1);
  };
  const reset = () => {
    invalidate();
    if (binding().kind === 'failed') {
      if (active()) void refreshDeployment();
      return;
    }
    if (active()) void load(false);
  };
  return {
    basis,
    catalog,
    failure,
    status: (runtime: string) => statuses().find((item) => item.id === runtime),
    confirmation,
    loading,
    checking,
    disabled,
    writeBlocked: busy,
    action,
    runtimes,
    runtimeOptions,
    requestEnable,
    acknowledge,
    cancel,
    reload,
    refreshDeployment,
    refresh() {
      if (!confirmation() && !busy()) void load(false);
    },
    enable: (request: ExternalAgentAction) => save(request, confirmation()?.runtime ?? '', true),
    disable: (request: ExternalAgentAction & { runtime: string }) =>
      save(request, request.runtime, false),
    activate: () => {
      void load(false);
    },
    deactivate,
    reset,
    navigation: () => JSON.stringify(action()),
    back: () => {
      if (confirmation()) {
        cancel(action());
        return false;
      }
      return true;
    },
    title: () =>
      confirmation() ? tr('Enable {name}', { name: confirmation()!.name }) : tr('External agents'),
  };
}
export type ExternalAgentSettingsOwner = ReturnType<typeof createExternalAgentSettings>;
