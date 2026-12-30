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

import { cleanup, signal } from 'nsh';
import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/index.js';
import type { Control } from '../../../../plugins/agent/conversations/ui/Conversation';
import type { Host } from './host';
import { createTransientText, createText, errorText, message } from './text';

type AgentMcpView = ServiceMethods['agent']['projectMcp']['output'];
type AgentMcpTrustResult = ServiceMethods['agent']['trustProjectMcp']['output'];
type AgentMcpDeclineResult = ServiceMethods['agent']['declineProjectMcp']['output'];

type Configuration = Extract<AgentMcpView, { kind: 'configuration' }>;
export type ProjectMcp = ReturnType<typeof createProjectMcp>;
export function createProjectMcp(
  host: Host,
  sessionId: string,
  control: Control,
  options?: { resuming?: () => boolean },
) {
  const proposal = signal<Configuration | null>(null);
  const pendingAction = signal<'trust' | 'decline' | null>(null);
  const pending = () => pendingAction() !== null;
  const resuming = () => Boolean(options?.resuming?.());
  const error = createText();
  const notice = createTransientText();
  let alive = true;
  let serial = 0;
  let latestCheck: Promise<boolean> | null = null;
  cleanup(() => {
    alive = false;
  });
  const check = (): Promise<boolean> => {
    const token = ++serial;
    const run = (async () => {
      const view = await host.query('agent', 'projectMcp', { sessionId });
      if (!alive) return false;
      if (token !== serial) {
        // Superseded by a newer check: follow the latest authoritative result instead of
        // falsely reporting approval_required. If superseded by dismiss/trust/decline
        // (no newer check), allow when no consent banner remains active.
        return latestCheck ? latestCheck : proposal() === null;
      }
      error.set('');
      const required = view.kind === 'configuration' && !view.trusted && !view.declined;
      if (required) notice.set('');
      proposal.set(required ? view : null);
      return !required;
    })();
    latestCheck = run;
    return run;
  };
  const trust = async (revision: string) => {
    if (!alive || pending() || proposal()?.revision !== revision) return;
    const wasResuming = resuming();
    pendingAction.set('trust');
    error.set('');
    try {
      const result: AgentMcpTrustResult = await control('trustProjectMcp', { sessionId, revision });
      if (!alive) return;
      if (result.kind === 'changed') {
        await check();
        if (alive)
          error.set(message('The MCP configuration changed. Review it again before trusting it.'));
      } else {
        ++serial;
        latestCheck = null;
        proposal.set(null);
        notice.set(wasResuming ? '' : message('Project MCP configuration trusted.'));
      }
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not load project MCP servers.'));
    } finally {
      if (alive) pendingAction.set(null);
    }
  };
  const decline = async (revision: string) => {
    if (!alive || pending() || proposal()?.revision !== revision) return;
    const wasResuming = resuming();
    pendingAction.set('decline');
    error.set('');
    try {
      const result: AgentMcpDeclineResult = await control('declineProjectMcp', {
        sessionId,
        revision,
      });
      if (!alive) return;
      if (result.kind === 'changed') {
        await check();
        if (alive)
          error.set(message('The MCP configuration changed. Review it again before trusting it.'));
      } else {
        ++serial;
        latestCheck = null;
        proposal.set(null);
        notice.set(
          wasResuming ? '' : message('Project MCP configuration skipped for this workspace.'),
        );
      }
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not load project MCP servers.'));
    } finally {
      if (alive) pendingAction.set(null);
    }
  };
  return {
    proposal,
    pending,
    pendingAction,
    resuming,
    error,
    notice,
    check,
    trust,
    decline,
    dismiss() {
      if (!pending()) {
        ++serial;
        latestCheck = null;
        proposal.set(null);
        error.set('');
      }
    },
  };
}
