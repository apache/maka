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
import type {
  AgentMetadata,
  AgentMetadataResult,
  AgentSession,
  AgentWorkspacePermissions,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ComposerPermissions } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { Control } from '../../../../plugins/agent/conversations/ui/Conversation';
import type { Host } from './host';
import { createText, errorText, UiError } from './text';

type PermissionSelection = Parameters<ComposerPermissions['select']>[0];
export type SessionPermissions = ReturnType<typeof createSessionPermissions>;

export function createSessionPermissions(host: Host, sessionId: string, control: Control) {
  const snapshot = signal<AgentSession | null>(null);
  const pending = signal(false);
  const error = createText();
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const observe = (session: AgentSession) => {
    // A read started before a committed mutation cannot restore its old policy.
    if (alive && session.revision >= (snapshot()?.revision ?? -1)) snapshot.set(session);
  };
  const select = async ({ session, settings, capability }: PermissionSelection) => {
    if (!alive || pending() || session.id !== sessionId) return;
    const current = snapshot() ?? session;
    const merged: AgentWorkspacePermissions = {
      access:
        settings.access !== session.permissions.access
          ? settings.access
          : current.permissions.access,
      requestPermissions:
        settings.requestPermissions !== session.permissions.requestPermissions
          ? settings.requestPermissions
          : current.permissions.requestPermissions,
    };
    error.set('');
    if (
      capability
        ? (current.hostCapabilities?.[capability.name] ?? false) === capability.value
        : merged.access === current.permissions.access &&
          merged.requestPermissions === current.permissions.requestPermissions
    )
      return;
    const input: AgentMetadata = {
      sessionId,
      expectedRevision: current.revision,
      title: current.title,
      labels: [...current.labels],
      ...(capability
        ? {
            hostCapabilities: {
              desktop: current.hostCapabilities?.desktop ?? false,
              browser: current.hostCapabilities?.browser ?? false,
              [capability.name]: capability.value,
            },
          }
        : { permissions: { settings: merged, revokeGrants: false } }),
    };
    pending.set(true);
    try {
      // Keep the existing durable control journal and its unknown-outcome guard.
      const result: AgentMetadataResult = await control('metadata', input);
      if (!alive) return;
      if (result.kind === 'committed') {
        observe(result.session);
        return;
      }
      if (result.kind === 'rejected')
        throw new UiError('Sandbox settings rejected: {reason}', { reason: result.reason });
      const changed = new UiError(
        'This conversation changed. Review its current sandbox settings, then choose again.',
      );
      try {
        const current = await host.query('agent', 'observe', { sessionId });
        if (alive) observe(current.session);
      } catch (reason) {
        throw new UiError('{message} {detail}', {
          message: changed.message,
          detail: errorText(reason, 'Could not update permissions.'),
        });
      }
      throw changed;
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update permissions.'));
    } finally {
      if (alive) pending.set(false);
    }
  };
  return { sessionId, snapshot, pending, error, observe, select };
}
