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
  AgentBackendPreference,
  AgentGoalView,
  AgentGoalApproval,
  AgentGoalResult,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ComposerGoal } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { Control } from '../../../../plugins/agent/conversations/ui/Conversation';
import type { Subscription } from './history';
import type { Host } from './host';
import type { SessionPermissions } from './sessionPermissions';
import { appUpdater } from './appUpdater';
import { createText, errorText, isObservationCancelled, UiError } from './text';
import type { MessageKey } from './locale';

export function goalRejection(reason: string): Error {
  const reasons: Record<string, MessageKey> = {
    goal_current_unfinished: 'Finish or cancel the current Goal before starting another.',
    goal_disabled: 'Goals are unavailable in this Agent.',
    scheduler_authorization_changed: 'Conversation settings changed. Try again.',
    goal_status_tool_unavailable: 'Enable Goal tools for this conversation to start a Goal.',
  };

  const key = reasons[reason];
  return key === undefined ? new Error(`Goal request rejected: ${reason}`) : new UiError(key);
}

export function createSessionGoal(
  host: Host,
  sessionId: string,
  control: Control,
  permissions: SessionPermissions,
  backend: () => Promise<AgentBackendPreference | null>,
): ComposerGoal {
  const view = signal<AgentGoalView | null>(null);
  const pending = signal(false);
  const error = createText();
  const connectionError = createText();
  let alive = true;
  let stream: Subscription | null = null;
  let retry: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    alive = false;
    if (retry !== null) clearTimeout(retry);
    void stream?.close().catch(() => {});
  });
  // The stream and a change's own query arrive in either order, and a change
  // sent from an older revision conflicts. A session keeps one Goal record,
  // never removed, so its revision also orders a replaced Goal.
  const show = (next: AgentGoalView) => {
    const shown = view()?.current;
    if (shown && (next.current?.revision ?? 0) < shown.revision) return;
    view.set(next);
  };
  let immediateRetry = true;
  const watch = async () => {
    try {
      const opened = await host.subscribe('agent', 'watchGoal', { sessionId });
      if (!alive) {
        await opened.close();
        return;
      }
      stream = opened;
      try {
        while (alive) {
          const next: AgentGoalView | null = await opened.next();
          if (!alive) return;
          if (next === null)
            throw immediateRetry
              ? new Error('client subscription cancelled')
              : new UiError('Goal updates disconnected. Reconnecting…');
          immediateRetry = true;
          batch(() => {
            show(next);
            connectionError.set('');
          });
        }
      } finally {
        if (stream === opened) stream = null;
        await opened.close();
      }
    } catch (reason) {
      if (alive) {
        if (immediateRetry && isObservationCancelled(reason)) {
          immediateRetry = false;
          void watch();
          return;
        }
        connectionError.set(errorText(reason, 'Could not load the goal.'));
        retry = setTimeout(() => {
          retry = null;
          void watch();
        }, 1000);
      }
    }
  };
  void watch();
  const approval = async (): Promise<AgentGoalApproval | null> => {
    const chosen = await backend();
    if (!chosen) return null;
    const session = permissions.snapshot();
    if (!session) throw new UiError('Loading sandbox settings…');
    return {
      target: {
        sessionId,
        workspace: session.workspace,
        permissions: session.permissions,
        boundaryRevision: session.boundaryRevision,
        binding: session.binding,
      },
      backend: chosen,
    };
  };
  const change = async (input: () => Promise<object | null>) => {
    if (!alive || pending()) return false;
    pending.set(true);
    error.set('');
    try {
      const request = await input();
      if (!request || !alive) return false;
      const result: AgentGoalResult = await control('changeGoal', {
        sessionId,
        ...request,
      });
      if (!alive) return false;
      if (result.kind === 'conflict')
        throw new UiError('The Goal changed. Review it and try again.');
      if (result.kind === 'rejected') {
        throw goalRejection(result.reason);
      }
      const next: AgentGoalView = await host.query('agent', 'goal', { sessionId });
      if (!alive) return false;
      show(next);
      return true;
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update the goal.'));
      return false;
    } finally {
      if (alive) pending.set(false);
    }
  };
  return {
    view,
    pending,
    error: () => error() || (appUpdater.isInstalling() ? '' : connectionError()),
    create: (objective, tokenBudget) =>
      change(async () => {
        const granted = await approval();
        return granted
          ? {
              kind: 'create',
              objective,
              tokenBudget,
              start: true,
              approval: granted,
            }
          : null;
      }),
    edit: (expected, objective) =>
      change(async () => ({
        kind: 'edit',
        goalId: expected.id,
        revision: expected.revision,
        objective,
      })),
    change: (action, budget) =>
      change(async () => {
        const current = view()?.current;
        if (!current) return null;
        const granted = action === 'resume' && !current.pending ? await approval() : null;
        return {
          kind: 'control',
          goalId: current.id,
          revision: current.revision,
          action,
          ...(budget ? { budget } : {}),
          ...(granted ? { approval: granted } : {}),
        };
      }),
  };
}
