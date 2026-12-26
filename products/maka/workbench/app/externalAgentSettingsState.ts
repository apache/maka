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
  AgentExternalAcpCandidate,
  AgentExternalAgents,
  AgentExternalRuntime,
  DeploymentRef,
  InstanceSettingsPage,
  SettingChange,
  SettingField,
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
import {
  canUseAcpCandidate,
  connectionTestFromOutcome,
  needsAcpExecutionConsent,
  needsAcpSaveConsent,
  shouldResetConnectionTest,
  type AcpConnectionTestState,
  type ExternalAcpTestOutcome,
} from './externalAgentCore';
import { settingsValue } from './settingsReply';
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

type CustomAcpSnapshot = {
  name: string;
  executable: string;
  args: string[];
  env: Record<string, string>;
  enabled: boolean;
};

export type CustomAcpEditorState = {
  mode: 'add' | 'edit';
  basis: Basis;
  id: string;
  name: string;
  executable: string;
  argsText: string;
  envText: string;
  original: CustomAcpSnapshot | null;
  envDirty: boolean;
  enabled: boolean;
  wasEnabled: boolean;
  acknowledged: boolean;
  error: string | null;
};

export type CustomAcpRemoveState = {
  basis: Basis;
  id: string;
  name: string;
};

export type AcpDiscoveryState = {
  loading: boolean;
  verifying: boolean;
  verified: boolean;
  candidates: AgentExternalAcpCandidate[];
  error: string | null;
  query: string;
};

const RESERVED_RUNTIME_IDS = new Set(['antigravity', 'codex', 'claude']);

export function parseCommandArgs(input: string): { args: string[]; error: string | null } {
  const args: string[] = [];
  let current = '';
  let inToken = false;
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i]!;
    if (quote === '"') {
      if (ch === '\\') {
        let count = 1;
        while (i + count < input.length && input[i + count] === '\\') count += 1;
        if (i + count < input.length && input[i + count] === '"') {
          current += '\\'.repeat(Math.floor(count / 2));
          if (count % 2 === 1) {
            current += '"';
          } else {
            quote = null;
          }
          i += count;
        } else {
          current += '\\'.repeat(count);
          i += count - 1;
        }
      } else if (ch === '"') {
        quote = null;
      } else {
        current += ch;
      }
      continue;
    }
    if (quote === "'") {
      if (ch === "'") {
        quote = null;
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      inToken = true;
      continue;
    }
    if (ch === '\\' && i + 1 < input.length && /[\s"']/.test(input[i + 1]!)) {
      current += input[i + 1]!;
      i += 1;
      inToken = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (inToken) {
        args.push(current);
        current = '';
        inToken = false;
      }
      continue;
    }
    current += ch;
    inToken = true;
  }
  if (quote) {
    return { args: [], error: tr('Unterminated quote in arguments.') };
  }
  if (inToken) args.push(current);
  return { args, error: null };
}

export function formatCommandArgs(args: readonly string[]): string {
  return args
    .map((arg) => {
      if (arg.length > 0 && !/[\s"']/.test(arg)) return arg;
      const escaped = arg.replace(/(\\*)(")/g, '$1$1\\"').replace(/(\\+)$/, '$1$1');
      return `"${escaped}"`;
    })
    .join(' ');
}

export function parseEnvLines(input: string): {
  env: Record<string, string>;
  error: string | null;
} {
  const env: Record<string, string> = {};
  const lines = input.split(/\r?\n/);
  for (let index = 0; index < lines.length; index += 1) {
    const rawLine = lines[index]!;
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = rawLine.indexOf('=');
    if (eq <= 0) {
      return {
        env: {},
        error: tr('Environment variables must use KEY=VALUE format (line {line}).', {
          line: index + 1,
        }),
      };
    }
    const key = rawLine.slice(0, eq).trim();
    const value = rawLine.slice(eq + 1);
    if (!key || /[=\u0000-\u001f\u007f]/.test(key)) {
      return {
        env: {},
        error: tr('Invalid environment variable name on line {line}.', { line: index + 1 }),
      };
    }
    env[key] = value;
  }
  return { env, error: null };
}

export function formatEnvLines(env: Record<string, string | undefined> | undefined): string {
  if (!env) return '';
  return Object.keys(env)
    .filter((key) => env[key] !== undefined)
    .sort()
    .map((key) => `${key}=${env[key]!}`)
    .join('\n');
}

function deriveAcpId(name: string, executable: string, existingIds: ReadonlySet<string>): string {
  const source = name.trim() || executable.trim();
  const baseSlug = source
    .toLowerCase()
    .replace(/[^a-z0-9._:-]+/g, '-')
    .replace(/^[^a-z0-9]+/, '')
    .replace(/-+$/, '')
    .slice(0, 48);
  const base = baseSlug || 'acp-agent';
  if (!RESERVED_RUNTIME_IDS.has(base) && !existingIds.has(base)) return base;
  for (let suffix = 2; suffix < 1000; suffix += 1) {
    const candidate = `${base.slice(0, 56)}-${suffix}`;
    if (!RESERVED_RUNTIME_IDS.has(candidate) && !existingIds.has(candidate)) return candidate;
  }
  return `acp-${Date.now()}`;
}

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
  const editor = signal<CustomAcpEditorState | null>(null);
  const removeTarget = signal<CustomAcpRemoveState | null>(null);
  const connectionTest = signal<AcpConnectionTestState>({ kind: 'idle' });
  let testRead = 0;
  const discovery = signal<AcpDiscoveryState>({
    loading: false,
    verifying: false,
    verified: false,
    candidates: [],
    error: null,
    query: '',
  });
  let discoveryRead = 0;
  let editRead = 0;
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
    editRead += 1;
    testRead += 1;
  });
  const action = (): ExternalAgentAction => ({ view: view() });
  const current = (request: ExternalAgentAction) => alive && active() && request.view === view();
  const busy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;
  const disabled = () => !basis() || busy();
  const source = async () => (await host.query('management', 'read', {})).source.reference;
  const resetConnectionTest = () => {
    testRead += 1;
    connectionTest.set({ kind: 'idle' });
  };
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
  const resetDiscovery = () => {
    discoveryRead += 1;
    discovery.set({
      loading: false,
      verifying: false,
      verified: false,
      candidates: [],
      error: null,
      query: '',
    });
  };
  const clearView = () => {
    editRead += 1;
    view.set(view() + 1);
    const observed = configuration();
    if (observed?.current) configuration.set({ basis: observed.basis, current: false });
    confirmation.set(null);
    editor.set(null);
    removeTarget.set(null);
    catalog.set(null);
    resetDiscovery();
    resetConnectionTest();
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
    const runLoop = async (): Promise<boolean> => {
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
              !runtimes().some((item) => item.id === enabledToCheck && item.enabled)
            )
              return;
            const status = statuses().find((item) => item.id === enabledToCheck);
            if (
              !status ||
              status.installation.kind !== 'available' ||
              status.authentication.kind === 'unauthenticated' ||
              status.models.kind === 'unauthenticated' ||
              status.models.kind === 'error'
            )
              return;
            onEnabled?.(enabledToCheck);
          });
        }
        if (!refreshQueued) return true;
      }
      return false;
    };
    const running = runLoop().finally(() => {
      if (refreshLoop === running) refreshLoop = null;
    });
    refreshLoop = running;
    return running;
  };
  const failBasis = (error: BasisMismatchError) =>
    batch(() => {
      invalidate();
      readFailure.set(error.message);
    });
  const changed = () =>
    new BasisMismatchError('These settings changed elsewhere. Reload before saving again.');
  const verify = async (original: Basis, request: ExternalAgentAction): Promise<boolean> => {
    try {
      const latest = await observeBasis();
      if (!current(request)) return false;
      if (
        !sameValue(latest.source, original.source) ||
        !sameValue(latest.target, original.target)
      ) {
        failBasis(changed());
        return false;
      }
      return true;
    } catch (error) {
      if (!current(request)) return false;
      if (!(error instanceof BasisMismatchError)) throw error;
      failBasis(error);
      return false;
    }
  };
  const commitChanges = async (
    original: Basis,
    changes: SettingChange[],
    enabledRuntime?: string,
    preserveEditorOnConflict = false,
  ): Promise<'committed' | 'conflict'> => {
    const result: ManagementResultForDeploymentRef = await operations.mutate(
      'management',
      'configureBatch',
      {
        expectedRevision: original.source.revision,
        edits: [{ instance: original.target.instance.source.namespace, changes }],
      },
    );
    if (result.status !== 'committed') {
      if (result.status === 'conflict') {
        if (!preserveEditorOnConflict) failBasis(changed());
        return 'conflict';
      }
      if (result.diagnostic) throw new UiError('Error: {detail}', { detail: result.diagnostic });
      throw new UiError('The Host rejected this service change. Reload and review it.');
    }
    void refreshDeployment(enabledRuntime);
    return 'committed';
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
    const targetRuntime = original.target.runtimes.find((item) => item.id === runtime);
    if (!targetRuntime) return;
    return operations.run(async () => {
      readFailure.set(null);
      if (!(await verify(original, request))) return;
      const { instance, configured } = original.target;
      const changes: SettingChange[] = [];
      if (!configured) changes.push({ path: instance.path as [string, ...string[]] });
      const path =
        targetRuntime.kind === 'acp'
          ? (instance.path.concat('acpAgents', runtime, 'enabled') as [string, ...string[]])
          : (instance.path.concat('runtimes', runtime) as [string, ...string[]]);
      changes.push({
        path,
        value: { kind: 'boolean', value: enabled },
      });
      // Remove consent before dispatch. Unknown receipts remain in the existing journal,
      // never in a second retryable enable request.
      confirmation.set(null);
      view.set(view() + 1);
      await commitChanges(original, changes, enabled ? runtime : undefined);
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
  const readSettingsFields = async (original: Basis, path: string[]): Promise<SettingField[]> => {
    const all: SettingField[] = [];
    let after: string | null = null;
    for (;;) {
      const page: InstanceSettingsPage = await host.query('management', 'readSettings', {
        source: original.source,
        instance: original.target.instance.source.namespace,
        path,
        after,
      });
      all.push(...page.fields);
      if (!page.next) break;
      after = page.next;
    }
    return all;
  };
  const readAcpSnapshot = async (
    targetBasis: Basis,
    id: string,
    fallbackName: string,
    fallbackEnabled: boolean,
  ): Promise<CustomAcpSnapshot> => {
    const agentPath = targetBasis.target.instance.path.concat('acpAgents', id);
    const fields = await readSettingsFields(targetBasis, agentPath);
    const byKey = new Map(fields.map((field) => [field.key, field]));
    const readText = (key: string) => {
      const val = byKey.get(key)?.value;
      return val?.kind === 'text' ? val.text : '';
    };
    const enabledVal = byKey.get('enabled')?.value;
    const enabled = enabledVal?.kind === 'boolean' ? enabledVal.value : fallbackEnabled;
    const args: string[] = [];
    if (byKey.get('args')?.kind === 'array') {
      const argFields = await readSettingsFields(targetBasis, agentPath.concat('args'));
      for (const f of argFields) {
        if (f.value?.kind === 'text') args.push(f.value.text);
      }
    }
    const env: Record<string, string> = {};
    if (byKey.get('env')?.kind === 'object') {
      const envFields = await readSettingsFields(targetBasis, agentPath.concat('env'));
      for (const f of envFields) {
        if (f.value?.kind === 'text') env[f.key] = f.value.text;
      }
    }
    return {
      name: readText('name') || fallbackName,
      executable: readText('executable'),
      args,
      env,
      enabled,
    };
  };
  const loadCandidates = async (reset: boolean, probe: boolean) => {
    const token = ++discoveryRead;
    const previous = discovery();
    batch(() => {
      discovery.set({
        loading: true,
        verifying: probe,
        verified: reset ? false : previous.verified,
        candidates: reset ? [] : previous.candidates,
        error: null,
        query: reset ? '' : discovery().query,
      });
    });
    try {
      const result = await host.query('agent', 'externalAcpCandidates', { probe });
      if (!alive || !active() || token !== discoveryRead || editor()?.mode !== 'add') return;
      discovery.set({
        loading: false,
        verifying: false,
        verified: probe,
        candidates: result.candidates,
        error: null,
        query: discovery().query,
      });
    } catch (error) {
      if (!alive || !active() || token !== discoveryRead || editor()?.mode !== 'add') return;
      discovery.set({
        loading: false,
        verifying: false,
        verified: reset ? false : previous.verified,
        candidates: reset ? [] : previous.candidates,
        error: errorMessage(error),
        query: discovery().query,
      });
    }
  };
  const openAddAcp = (request: ExternalAgentAction) => {
    if (!current(request) || disabled() || !basis()) return;
    editRead += 1;
    view.set(view() + 1);
    resetConnectionTest();
    editor.set({
      mode: 'add',
      basis: basis()!,
      id: '',
      name: '',
      executable: '',
      argsText: '',
      envText: '',
      original: null,
      envDirty: false,
      enabled: true,
      wasEnabled: false,
      acknowledged: false,
      error: null,
    });
    void loadCandidates(true, false);
  };
  const openEditAcp = (request: ExternalAgentAction & { runtime: string }) => {
    const original = basis();
    if (!current(request) || disabled() || !original) return;
    const item = runtimes().find((r) => r.id === request.runtime && r.kind === 'acp');
    if (!item) return;
    const token = ++editRead;
    const initialEditor = editor();
    if (initialEditor?.mode === 'add') {
      if (initialEditor.error !== null) editor.set({ ...initialEditor, error: null });
    } else {
      readFailure.set(null);
    }
    void (async () => {
      try {
        const snapshot = await readAcpSnapshot(original, item.id, item.name, item.enabled);
        if (!current(request) || token !== editRead) return;
        batch(() => {
          resetDiscovery();
          resetConnectionTest();
          view.set(view() + 1);
          editor.set({
            mode: 'edit',
            basis: original,
            id: item.id,
            name: snapshot.name,
            executable: snapshot.executable,
            argsText: formatCommandArgs(snapshot.args),
            envText: formatEnvLines(snapshot.env),
            original: snapshot,
            envDirty: false,
            enabled: snapshot.enabled,
            wasEnabled: snapshot.enabled,
            acknowledged: snapshot.enabled,
            error: null,
          });
        });
      } catch (error) {
        if (!current(request) || token !== editRead) return;
        const message = errorMessage(error);
        const activeEditor = editor();
        if (activeEditor?.mode === 'add') {
          editor.set({ ...activeEditor, error: message });
        } else {
          readFailure.set(message);
        }
      }
    })();
  };
  const updateEditor = (
    patch: Partial<Omit<CustomAcpEditorState, 'mode' | 'basis' | 'id' | 'wasEnabled' | 'original'>>,
  ) => {
    const currentEditor = editor();
    if (!currentEditor || busy()) return;
    editRead += 1;
    const envDirty = patch.envText !== undefined ? true : currentEditor.envDirty;
    editor.set({ ...currentEditor, ...patch, envDirty, error: null });
    if (shouldResetConnectionTest(patch)) resetConnectionTest();
  };
  const closeEditor = () => {
    if (!editor() && !removeTarget()) return;
    editRead += 1;
    view.set(view() + 1);
    editor.set(null);
    removeTarget.set(null);
    resetDiscovery();
    resetConnectionTest();
  };
  const refreshAcpDiscovery = (request: ExternalAgentAction) => {
    if (!current(request) || disabled() || editor()?.mode !== 'add' || discovery().loading) return;
    void loadCandidates(false, false);
  };
  const verifyAcpDiscovery = (request: ExternalAgentAction) => {
    if (!current(request) || disabled() || editor()?.mode !== 'add' || discovery().loading) return;
    void loadCandidates(false, true);
  };
  const setAcpDiscoveryQuery = (request: ExternalAgentAction & { value: string }) => {
    if (!current(request) || editor()?.mode !== 'add') return;
    discovery.set({ ...discovery(), query: request.value });
  };
  const useAcpCandidate = (
    request: ExternalAgentAction & { candidate: AgentExternalAcpCandidate },
  ) => {
    if (!current(request) || disabled() || editor()?.mode !== 'add') return;
    if (!canUseAcpCandidate(request.candidate, runtimes())) return;
    const { name, executable, args } = request.candidate;
    updateEditor({
      name,
      executable,
      argsText: formatCommandArgs(args),
    });
  };
  const keepEditorOnConflict = async (draft: CustomAcpEditorState, latest?: Basis) => {
    try {
      const nextBasis = latest ?? (await observeBasis());
      let nextDraft: CustomAcpEditorState = {
        ...draft,
        basis: nextBasis,
        error: changed().message,
      };
      let downgraded = false;
      if (draft.mode === 'edit') {
        const currentItem = nextBasis.target.runtimes.find(
          (item) => item.id === draft.id && item.kind === 'acp',
        );
        if (currentItem) {
          const remote = await readAcpSnapshot(
            nextBasis,
            currentItem.id,
            currentItem.name,
            currentItem.enabled,
          );
          // Refresh untouched fields from the latest remote state while keeping edited draft inputs.
          const prev = draft.original;
          nextDraft = {
            ...nextDraft,
            original: remote,
            wasEnabled: remote.enabled,
            name: prev && draft.name.trim() === prev.name ? remote.name : draft.name,
            executable:
              prev && draft.executable.trim() === prev.executable
                ? remote.executable
                : draft.executable,
            argsText:
              prev && draft.argsText === formatCommandArgs(prev.args)
                ? formatCommandArgs(remote.args)
                : draft.argsText,
            envText: draft.envDirty ? draft.envText : formatEnvLines(remote.env),
            enabled: prev && draft.enabled === prev.enabled ? remote.enabled : draft.enabled,
          };
        } else {
          nextDraft = {
            ...nextDraft,
            mode: 'add',
            original: null,
            wasEnabled: false,
            acknowledged: false,
          };
          downgraded = true;
        }
      }
      batch(() => {
        configuration.set({ basis: nextBasis, current: true });
        view.set(view() + 1);
        editor.set(nextDraft);
        resetConnectionTest();
      });
      if (downgraded) {
        resetDiscovery();
        void loadCandidates(true, false);
      }
    } catch (refreshError) {
      failBasis(refreshError instanceof BasisMismatchError ? refreshError : changed());
    }
  };
  const saveAcp = (request: ExternalAgentAction) => {
    const draft = editor();
    if (!current(request) || !draft || busy()) return;
    editRead += 1;
    const name = draft.name.trim();
    const executable = draft.executable.trim();
    if (!name) {
      editor.set({ ...draft, error: tr('Enter a display name for the ACP agent.') });
      return;
    }
    if (!executable) {
      editor.set({ ...draft, error: tr('Enter the executable command or path.') });
      return;
    }
    const parsedArgs = parseCommandArgs(draft.argsText);
    if (parsedArgs.error) {
      editor.set({ ...draft, error: parsedArgs.error });
      return;
    }
    let env: Record<string, string>;
    if (draft.mode === 'edit' && !draft.envDirty && draft.original) {
      env = draft.original.env;
    } else {
      const parsedEnv = parseEnvLines(draft.envText);
      if (parsedEnv.error) {
        editor.set({ ...draft, error: parsedEnv.error });
        return;
      }
      env = parsedEnv.env;
    }
    if (needsAcpSaveConsent(draft)) {
      editor.set({
        ...draft,
        error: tr('Confirm the external agent permissions before enabling.'),
      });
      return;
    }
    const original = draft.basis;
    const existingIds = new Set(original.target.runtimes.map((item) => item.id));
    const id = draft.mode === 'edit' ? draft.id : deriveAcpId(name, executable, existingIds);
    return operations.run(async () => {
      readFailure.set(null);
      try {
        const latest = await observeBasis();
        if (!current(request)) return;
        if (
          !sameValue(latest.source, original.source) ||
          !sameValue(latest.target, original.target)
        ) {
          await keepEditorOnConflict(draft, latest);
          return;
        }
      } catch (error) {
        if (!current(request)) return;
        if (error instanceof BasisMismatchError) {
          await keepEditorOnConflict(draft);
          return;
        }
        throw error;
      }
      const { instance, configured } = original.target;
      const changes: SettingChange[] = [];
      if (draft.mode === 'edit' && draft.original) {
        const agentPath = instance.path.concat('acpAgents', id);
        if (name !== draft.original.name) {
          changes.push({
            path: agentPath.concat('name') as [string, ...string[]],
            value: { kind: 'text', text: name },
          });
        }
        if (executable !== draft.original.executable) {
          changes.push({
            path: agentPath.concat('executable') as [string, ...string[]],
            value: { kind: 'text', text: executable },
          });
        }
        if (!sameValue(parsedArgs.args, draft.original.args)) {
          changes.push({
            path: agentPath.concat('args') as [string, ...string[]],
            value: { kind: 'json', value: parsedArgs.args },
          });
        }
        if (draft.envDirty && !sameValue(env, draft.original.env)) {
          changes.push({
            path: agentPath.concat('env') as [string, ...string[]],
            value: { kind: 'json', value: env },
          });
        }
        if (draft.enabled !== draft.original.enabled) {
          changes.push({
            path: agentPath.concat('enabled') as [string, ...string[]],
            value: { kind: 'boolean', value: draft.enabled },
          });
        }
        if (changes.length === 0) {
          editor.set(null);
          resetConnectionTest();
          view.set(view() + 1);
          return;
        }
      } else {
        if (!configured) changes.push({ path: instance.path as [string, ...string[]] });
        changes.push({
          path: instance.path.concat('acpAgents', id) as [string, ...string[]],
          value: {
            kind: 'json',
            value: {
              name,
              enabled: draft.enabled,
              executable,
              args: parsedArgs.args,
              env,
            },
          },
        });
      }
      try {
        const outcome = await commitChanges(
          original,
          changes,
          draft.enabled ? id : undefined,
          true,
        );
        if (outcome === 'conflict') {
          await keepEditorOnConflict(draft);
          return;
        }
        editor.set(null);
        resetConnectionTest();
        view.set(view() + 1);
      } catch (error) {
        if (editor()) {
          editor.set({ ...editor()!, error: errorMessage(error) });
        }
        throw error;
      }
    });
  };
  const requestRemoveAcp = (request: ExternalAgentAction & { runtime: string }) => {
    if (!current(request) || disabled() || !basis()) return;
    const item = runtimes().find((r) => r.id === request.runtime && r.kind === 'acp');
    if (!item) return;
    view.set(view() + 1);
    removeTarget.set({
      basis: basis()!,
      id: item.id,
      name: item.name,
    });
  };
  const cancelRemoveAcp = (request: ExternalAgentAction) => {
    if (!current(request) || !removeTarget()) return;
    view.set(view() + 1);
    removeTarget.set(null);
  };
  const confirmRemoveAcp = (request: ExternalAgentAction) => {
    const target = removeTarget();
    if (!current(request) || !target || busy()) return;
    return operations.run(async () => {
      readFailure.set(null);
      if (!(await verify(target.basis, request))) return;
      const { instance } = target.basis.target;
      const changes: SettingChange[] = [
        {
          path: instance.path.concat('acpAgents', target.id) as [string, ...string[]],
          value: null,
        },
      ];
      removeTarget.set(null);
      editor.set(null);
      resetConnectionTest();
      view.set(view() + 1);
      await commitChanges(target.basis, changes);
    });
  };
  const testAcpConnection = (request: ExternalAgentAction) => {
    const draft = editor();
    if (!current(request) || !draft || busy() || connectionTest().kind === 'testing') return;
    if (needsAcpExecutionConsent(draft)) {
      connectionTest.set({
        kind: 'failed',
        reason: 'failed',
        detail: tr('Confirm the external agent permissions before testing.'),
      });
      return;
    }
    const executable = draft.executable.trim();
    if (!executable) {
      connectionTest.set({
        kind: 'failed',
        reason: 'failed',
        detail: tr('Enter the executable command or path.'),
      });
      return;
    }
    const parsedArgs = parseCommandArgs(draft.argsText);
    if (parsedArgs.error) {
      connectionTest.set({
        kind: 'failed',
        reason: 'failed',
        detail: parsedArgs.error,
      });
      return;
    }
    let env: Record<string, string>;
    if (draft.mode === 'edit' && !draft.envDirty && draft.original) {
      env = draft.original.env;
    } else {
      const parsedEnv = parseEnvLines(draft.envText);
      if (parsedEnv.error) {
        connectionTest.set({
          kind: 'failed',
          reason: 'failed',
          detail: parsedEnv.error,
        });
        return;
      }
      env = parsedEnv.env;
    }
    const token = ++testRead;
    connectionTest.set({ kind: 'testing' });
    void (async () => {
      try {
        const result = settingsValue(
          (
            await host.control('testExternalAcpAgent', {
              executable,
              args: parsedArgs.args,
              env,
            })
          ).reply,
        ) as ExternalAcpTestOutcome;
        if (!alive || !active() || token !== testRead || !editor()) return;
        connectionTest.set(connectionTestFromOutcome(result));
      } catch (error) {
        if (!alive || !active() || token !== testRead || !editor()) return;
        connectionTest.set({
          kind: 'failed',
          reason: 'failed',
          detail: errorMessage(error),
        });
      }
    })();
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
      const st = statuses().find((item) => item.id === runtime.id);
      if (
        runtime.enabled &&
        (runtime.usageLimits || st?.usageLimits) &&
        isExternalUsageRuntime(runtime.id)
      ) {
        invalidateUsageLimits(host, {
          kind: 'external',
          runtime: runtime.id,
          sourceName: runtime.name,
        });
      }
    }
    void load(true);
  };
  const deactivate = () => {
    read += 1;
    reading.set(false);
    checking.set(false);
    confirmation.set(null);
    editor.set(null);
    removeTarget.set(null);
    resetDiscovery();
    resetConnectionTest();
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
    editor,
    removeTarget,
    connectionTest,
    discovery,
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
    openAddAcp,
    openEditAcp,
    updateEditor,
    closeEditor,
    refreshAcpDiscovery,
    verifyAcpDiscovery,
    setAcpDiscoveryQuery,
    useAcpCandidate,
    saveAcp,
    testAcpConnection,
    requestRemoveAcp,
    cancelRemoveAcp,
    confirmRemoveAcp,
    reload,
    refreshDeployment,
    refresh() {
      if (!confirmation() && !editor() && !removeTarget() && !busy()) void load(false);
    },
    enable: (request: ExternalAgentAction) => save(request, confirmation()?.runtime ?? '', true),
    disable: (request: ExternalAgentAction & { runtime: string }) =>
      save(request, request.runtime, false),
    activate: () => {
      void load(false);
    },
    deactivate,
    reset,
    navigation: () => JSON.stringify([action(), editor()?.mode ?? null, !!removeTarget()]),
    back: () => {
      if (removeTarget()) {
        cancelRemoveAcp(action());
        return false;
      }
      if (confirmation()) {
        cancel(action());
        return false;
      }
      if (editor()) {
        closeEditor();
        return false;
      }
      return true;
    },
  };
}
export type ExternalAgentSettingsOwner = ReturnType<typeof createExternalAgentSettings>;
