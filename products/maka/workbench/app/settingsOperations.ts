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

import { cleanup, signal, untracked, type Signal } from 'nsh';
import type { Host, Method, Input, Output } from './host';
import { sameValue } from '../../../../plugins/shared/value';
import { createPendingRecovery } from './pendingRecovery';
import { createTransientText, createText, errorText, message, UiError } from './text';
import type {
  ClientOperation,
  CredentialStatus,
  CredentialVersionBasis,
  DeploymentRef,
  ManagedInstance,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);
export function settingsValue(reply: unknown): unknown {
  const receipt = record(reply) && record(reply.receipt) ? reply.receipt : null;
  if (receipt?.kind === 'unavailable' && typeof receipt.diagnostic === 'string')
    throw new Error(receipt.diagnostic);
  const outcome = receipt?.kind === 'recorded' && record(receipt.outcome) ? receipt.outcome : null;
  if (outcome?.kind === 'unknown' && typeof outcome.diagnostic === 'string')
    throw new Error(outcome.diagnostic);
  if (outcome?.kind !== 'returned')
    throw new Error(
      `No returned result for settings operation (${outcome?.kind ?? receipt?.kind ?? 'missing receipt'})`,
    );
  const result = outcome.result;
  if (!record(result)) throw new Error('Invalid settings operation result');
  if (result.kind === 'failure' && typeof result.diagnostic === 'string')
    throw new Error(result.diagnostic);
  if (result.kind !== 'success') throw new Error(`Invalid settings result kind: ${result.kind}`);
  return result.value;
}

export const credentialBasis = (status: CredentialStatus | null): CredentialVersionBasis | null =>
  status?.configured && status.credentialId !== null && status.revision !== null
    ? { locator: status.locator, credentialId: status.credentialId, revision: status.revision }
    : null;
export function settingsRejection(value: any): UiError {
  if (
    value?.kind === 'connection_stale' ||
    value?.kind === 'revision_conflict' ||
    value?.kind === 'superseded' ||
    value?.kind === 'credential_stale' ||
    value?.reason === 'credential_changed' ||
    value?.reason === 'connection_changed'
  )
    return new UiError('These settings changed elsewhere. Reload before saving again.');
  if (value?.kind === 'connection_exists')
    return new UiError('That connection ID is already in use. Choose another ID.');
  if (value?.kind === 'invalid_default_target')
    return new UiError('Enable the connection and model before making it the default.');
  return new UiError('The Host rejected this action ({reason}).', {
    reason: value?.reason ?? value?.kind ?? message('unknown result'),
  });
}
export function readManagedInstances(
  host: Pick<Host, 'query'>,
): Promise<{ source: DeploymentRef; instances: ManagedInstance[] }>;
export function readManagedInstances(
  host: Pick<Host, 'query'>,
  isCurrent: () => boolean,
): Promise<{ source: DeploymentRef; instances: ManagedInstance[] } | null>;
export async function readManagedInstances(
  host: Pick<Host, 'query'>,
  isCurrent: () => boolean = () => true,
): Promise<{ source: DeploymentRef; instances: ManagedInstance[] } | null> {
  const first = await host.query('management', 'instances', { kind: 'start' });
  if (!isCurrent()) return null;
  const instances = [...first.instances];
  let after = first.next ?? null;
  while (after !== null) {
    const next = await host.query('management', 'instances', {
      kind: 'continue',
      source: first.source,
      after,
    });
    if (!isCurrent()) return null;
    if (!sameValue(next.source, first.source))
      throw new UiError('Plugin inventory changed its source while reading.');
    if (sameValue(next.next, after)) throw new UiError('Plugin inventory paging did not advance.');
    instances.push(...next.instances);
    after = next.next ?? null;
  }
  return { source: first.source, instances };
}

type RecoveryListener = (original: ClientOperation, value: unknown) => void | Promise<void>;
type RecoveryErrorListener = (reason: unknown, original?: ClientOperation) => void;
type RecoveryOwner = Record<string, never>;

type SharedJournal = {
  task: Signal<Promise<void> | null>;
  backgroundTask: Signal<Promise<void> | null>;
  pending: Signal<ClientOperation[]>;
  pendingKnown: Signal<boolean>;
  afterRecovered: Set<RecoveryListener>;
  errorListeners: Set<RecoveryErrorListener>;
  recoveryOwners: RecoveryOwner[];
  recoveryLeader: Signal<RecoveryOwner | null>;
  initialPending: Promise<void> | null;
};

// App (QuickTools) and Settings run in separate JS bundles inside one QuickJS isolate;
// coordinate their presentation of the shared native settings journal via Symbol.for.
const SETTINGS_JOURNAL_KEY = Symbol.for('maka.workbench.settingsJournal');

type JournalRegistry = {
  byRoot: Map<string, SharedJournal>;
  byHost: WeakMap<object, SharedJournal>;
};

function sharedJournalFor(host: Host): SharedJournal {
  const globalStore = globalThis as { [SETTINGS_JOURNAL_KEY]?: JournalRegistry };
  const registry = (globalStore[SETTINGS_JOURNAL_KEY] ??= {
    byRoot: new Map(),
    byHost: new WeakMap(),
  });
  const rootId = typeof host.rootId === 'string' && host.rootId.length > 0 ? host.rootId : null;
  let journal = rootId ? registry.byRoot.get(rootId) : registry.byHost.get(host);
  if (!journal) {
    journal = {
      task: signal<Promise<void> | null>(null),
      backgroundTask: signal<Promise<void> | null>(null),
      pending: signal<ClientOperation[]>([]),
      pendingKnown: signal(false),
      afterRecovered: new Set(),
      errorListeners: new Set(),
      recoveryOwners: [],
      recoveryLeader: signal<RecoveryOwner | null>(null),
      initialPending: null,
    };
    if (rootId) registry.byRoot.set(rootId, journal);
    else registry.byHost.set(host, journal);
  }
  return journal;
}

// One presentation owner for the existing native journal. The Client's
// atomic reservation remains the write fence across pages and processes.
export function createSettingsOperations(host: Host) {
  const journal = sharedJournalFor(host);
  const { task, backgroundTask, pending, pendingKnown } = journal;
  const busy = () => task() !== null;
  const navigationBusy = () => busy() && task() !== backgroundTask();
  const whenIdle = () => task() ?? Promise.resolve();
  const error = createText();
  const notice = createTransientText();
  let alive = true;
  const report = (reason: unknown) => {
    if (alive) error.set(errorText(reason, 'Could not read or update settings.'));
  };
  const onOwnerRecoveryError: RecoveryErrorListener = (reason) => {
    report(reason);
  };
  journal.errorListeners.add(onOwnerRecoveryError);
  cleanup(() => {
    alive = false;
    journal.errorListeners.delete(onOwnerRecoveryError);
  });
  const refreshPending = async () => {
    try {
      const rows = await host.pendingSettings();
      pending.set(rows);
      pendingKnown.set(true);
    } catch (reason) {
      pendingKnown.set(false);
      throw reason;
    }
  };
  const onRecovered = (listener: RecoveryListener) => {
    journal.afterRecovered.add(listener);
    const remove = () => {
      journal.afterRecovered.delete(listener);
    };
    cleanup(remove);
    return remove;
  };
  const onRecoveryError = (listener: RecoveryErrorListener) => {
    journal.errorListeners.add(listener);
    const remove = () => {
      journal.errorListeners.delete(listener);
    };
    cleanup(remove);
    return remove;
  };
  const reportRecoveryError = (reason: unknown, original?: ClientOperation) => {
    if (journal.errorListeners.size === 0) {
      report(reason);
      return;
    }
    for (const listener of [...journal.errorListeners]) {
      try {
        listener(reason, original);
      } catch (err) {
        console.warn('Maka settings recovery error listener failed:', err);
      }
    }
  };
  const notifyRecovered = async (
    original: ClientOperation,
    value: unknown,
    direct?: RecoveryListener,
  ) => {
    if (direct) await direct(original, value);
    for (const listener of [...journal.afterRecovered]) {
      if (listener !== direct) await listener(original, value);
    }
  };
  function mutate<E extends 'agent' | 'skills', M extends Method<E, 'mutation'>>(
    endpoint: E,
    method: M,
    input: Input<E, M>,
  ): Promise<Output<E, M>>;
  function mutate(
    endpoint: 'settings' | 'setup' | 'authentication' | 'management' | 'web' | 'decisions_api',
    method: string,
    input: unknown,
    secret?: string | null,
  ): Promise<any>;
  async function mutate(
    endpoint:
      | 'settings'
      | 'setup'
      | 'authentication'
      | 'management'
      | 'web'
      | 'decisions_api'
      | 'agent'
      | 'skills',
    method: string,
    input: unknown,
    secret: string | null = null,
  ): Promise<unknown> {
    return settingsValue((await host.settingsMutation(endpoint, method, input, secret)).reply);
  }
  const run = (
    operation: () => Promise<void>,
    options?: { background?: boolean },
  ): Promise<void> => {
    if (!alive || busy() || !pendingKnown() || pending().length) return Promise.resolve();
    const completion = Promise.resolve()
      .then(async () => {
        error.set('');
        notice.set('');
        try {
          await operation();
        } catch (reason) {
          report(reason);
        } finally {
          await refreshPending().catch(report);
        }
      })
      .finally(() => {
        task.set(null);
        backgroundTask.set(null);
      });
    if (options?.background) backgroundTask.set(completion);
    task.set(completion);
    return completion;
  };
  const recover = (afterKnown?: RecoveryListener) => {
    if (!alive || busy()) return;
    const completion = Promise.resolve()
      .then(async () => {
        error.set('');
        try {
          for (const original of await host.pendingSettings()) {
            try {
              const reply = await host.recoverSetting(original.id);
              if (
                record(reply) &&
                record(reply.receipt) &&
                reply.receipt.kind === 'recorded' &&
                record(reply.receipt.outcome) &&
                reply.receipt.outcome.kind === 'unresolved'
              )
                continue;
              const value = settingsValue(reply);
              if (!alive && journal.errorListeners.size === 0) return;
              if (
                original.endpoint === 'skills' ||
                (original.endpoint === 'agent' &&
                  ['selectWorkspace', 'manageMcpServer', 'setProjectMcpDecision'].includes(
                    original.method,
                  ))
              ) {
                await notifyRecovered(original, value, afterKnown);
                if (record(value) && (value.kind === 'rejected' || value.kind === 'changed'))
                  throw settingsRejection(value);
                if (record(value) && Array.isArray(value.results)) {
                  const rejected = value.results.filter(
                    (result) => record(result) && result.kind === 'rejected',
                  );
                  if (rejected.length)
                    throw new Error(rejected.map((result) => result.reason).join('\n'));
                }
                continue;
              }
              if (
                original.endpoint === 'agent' &&
                ['updateGlobalInstructions', 'saveRole', 'deleteRole', 'changeMemory'].includes(
                  original.method,
                )
              ) {
                // Editors preserve their drafts when an original receipt reports a conflict.
                await notifyRecovered(original, value, afterKnown);
                continue;
              }
              if (
                original.endpoint === 'settings' &&
                [
                  'storageCleanup',
                  'createModelShareInvite',
                  'reissueModelShareInvite',
                  'updateModelShare',
                  'revokeModelShare',
                  'connectModelShare',
                  'removeModelShareSource',
                ].includes(original.method)
              ) {
                await notifyRecovered(original, value, afterKnown);
                continue;
              }
              if (original.endpoint === 'management') {
                if (!record(value) || value.status !== 'committed') {
                  if (record(value) && value.status === 'conflict')
                    throw new UiError(
                      'These settings changed elsewhere. Reload before saving again.',
                    );
                  if (record(value) && typeof value.diagnostic === 'string')
                    throw new Error(value.diagnostic);
                  throw new UiError('The Host rejected this service change. Reload and review it.');
                }
              } else {
                const outcome = record(value) && value.kind === 'applied' ? value.result : value;
                if (
                  !record(outcome) ||
                  !['committed', 'saved', 'ready'].some((kind) => kind === outcome.kind)
                )
                  throw settingsRejection(outcome);
              }
              await notifyRecovered(original, value, afterKnown);
            } catch (reason) {
              reportRecoveryError(reason, original);
            }
          }
        } catch (reason) {
          reportRecoveryError(reason);
        } finally {
          await refreshPending().catch((reason) => reportRecoveryError(reason));
        }
      })
      .finally(() => {
        task.set(null);
      });
    task.set(completion);
    return completion;
  };
  const startPendingRecovery = (options?: {
    blocked?: () => boolean;
    recover?: () => Promise<unknown> | void;
  }) => {
    if (!alive) return;
    const owner: RecoveryOwner = {};
    journal.recoveryOwners.push(owner);
    if (untracked(journal.recoveryLeader) === null) journal.recoveryLeader.set(owner);
    createPendingRecovery({
      pending: () =>
        journal.recoveryLeader() === owner && (!pendingKnown() || pending().length > 0),
      blocked: () => busy() || (options?.blocked?.() ?? false),
      recover: () => (options?.recover ? options.recover() : recover()),
    });
    cleanup(() => {
      const index = journal.recoveryOwners.indexOf(owner);
      if (index !== -1) journal.recoveryOwners.splice(index, 1);
      if (untracked(journal.recoveryLeader) === owner) {
        journal.recoveryLeader.set(journal.recoveryOwners[0] ?? null);
      }
    });
  };
  const probePending = () => {
    if (!journal.initialPending) {
      const check = refreshPending().finally(() => {
        if (journal.initialPending === check) journal.initialPending = null;
      });
      journal.initialPending = check;
    }
    return journal.initialPending.catch(report);
  };
  if (!untracked(pendingKnown) && !journal.initialPending) {
    void probePending();
  }
  const ready = async () => {
    if (!untracked(pendingKnown)) await probePending();
  };
  return {
    busy,
    whenIdle,
    navigationBusy,
    error,
    notice,
    pending,
    pendingKnown,
    ready,
    onRecovered,
    onRecoveryError,
    startPendingRecovery,
    report,
    mutate,
    run,
    recover,
  };
}
export type SettingsOperations = ReturnType<typeof createSettingsOperations>;
