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

import type {
  AgentForkPosition,
  AgentForkResult,
  AgentSession,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Control } from '../../../../plugins/agent/conversations/ui/Conversation';
import type { MessageKey } from './locale';
import { UiError } from './text-value.ts';

const SESSION_REVISION_CONFLICT_BRAND = Symbol.for('maka.ui.SessionRevisionConflict');

export class SessionRevisionConflict extends UiError {
  readonly [SESSION_REVISION_CONFLICT_BRAND] = true as const;
  constructor() {
    super('This conversation changed. Review its current details, then try the action again.');
  }
  static [Symbol.hasInstance](value: unknown): boolean {
    if (this !== SessionRevisionConflict) {
      return Boolean(Function.prototype[Symbol.hasInstance].call(this, value));
    }
    return (
      Boolean(Function.prototype[Symbol.hasInstance].call(this, value)) ||
      (value instanceof UiError &&
        (value as unknown as Record<symbol, unknown>)[SESSION_REVISION_CONFLICT_BRAND] === true)
    );
  }
}

export type ForkFailureResult = Exclude<AgentForkResult, { kind: 'forked' }>;

const FORK_REJECTION_MESSAGES: Readonly<Partial<Record<string, MessageKey>>> = {
  history_unavailable:
    'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
  busy: 'This conversation is working, has queued messages, or still needs your input. Finish it before changing its lifecycle.',
  closed: 'Maka is shutting down. Continue after it restarts.',
  workspace_unavailable: 'Workspace is unavailable',
  session_unavailable: 'Conversation is unavailable',
};

export function forkRejectionError(
  result: ForkFailureResult,
  fallbackKey:
    | 'Conversation action rejected: {reason}'
    | 'Conversation creation rejected: {reason}' = 'Conversation creation rejected: {reason}',
): UiError {
  if (result.kind === 'revision_conflict') return new SessionRevisionConflict();
  const reason = result.kind === 'rejected' ? result.reason : undefined;
  if (reason && Object.hasOwn(FORK_REJECTION_MESSAGES, reason)) {
    const mapped = FORK_REJECTION_MESSAGES[reason];
    if (mapped) return new UiError(mapped);
  }
  return new UiError(fallbackKey, { reason: reason ?? (result as { kind: string }).kind });
}

export type SessionActionTarget = Pick<
  AgentSession,
  'id' | 'revision' | 'title' | 'labels' | 'archived' | 'pinned'
> & {
  workspace: Pick<AgentSession['workspace'], 'path'>;
  groupId?: AgentSession['groupId'];
  homeRoom?: AgentSession['homeRoom'];
  appliedRole?: AgentSession['appliedRole'];
  backend?: AgentSession['backend'];
  hasSystemPrompt?: boolean;
};

export type SessionAction =
  | { kind: 'rename'; session: SessionActionTarget; title: string }
  | { kind: 'fork'; session: SessionActionTarget; title: string; position: AgentForkPosition }
  | { kind: 'compaction_prompt'; session: SessionActionTarget; prompt: string | null }
  | { kind: 'system_prompt'; session: SessionActionTarget; prompt: string | null }
  | {
      kind: 'archive' | 'restore' | 'remove' | 'pin' | 'unpin' | 'move_to_conversations';
      session: SessionActionTarget;
    };

export type SessionActionResult =
  | { kind: 'updated' | 'forked'; session: AgentSession }
  | { kind: 'removed'; sessionId: string };

// The captured Session is the user's original revision and labels. A conflict
// requires another explicit action; never silently replace its CAS identity.
export async function performSessionAction(
  control: Control,
  action: SessionAction,
): Promise<SessionActionResult> {
  const session = action.session;
  const identity = { sessionId: session.id, expectedRevision: session.revision };
  const result =
    action.kind === 'rename' ||
    action.kind === 'pin' ||
    action.kind === 'unpin' ||
    action.kind === 'move_to_conversations'
      ? await control('metadata', {
          ...identity,
          title: action.kind === 'rename' ? action.title : session.title,
          labels: [...session.labels],
          ...(action.kind === 'pin' || action.kind === 'unpin'
            ? { pinned: action.kind === 'pin' }
            : {}),
          ...(action.kind === 'move_to_conversations' ? { moveToConversations: true } : {}),
        })
      : action.kind === 'fork'
        ? await control('fork', {
            ...identity,
            position: action.position,
            title: action.title,
            labels: [...session.labels],
          })
        : action.kind === 'compaction_prompt'
          ? await control('setCompactionPrompt', { ...identity, prompt: action.prompt })
          : action.kind === 'system_prompt'
            ? await control('setSystemPrompt', { ...identity, prompt: action.prompt })
            : await control('changeSession', { ...identity, action: action.kind });
  if (result.kind === 'revision_conflict') throw new SessionRevisionConflict();
  if (result.kind === 'rejected') {
    if (action.kind === 'fork') {
      throw forkRejectionError(result, 'Conversation action rejected: {reason}');
    }
    throw result.reason === 'busy'
      ? new UiError(
          'This conversation is working, has queued messages, or still needs your input. Finish it before changing its lifecycle.',
        )
      : new UiError('Conversation action rejected: {reason}', { reason: result.reason });
  }
  if (result.kind === 'removed') return { kind: 'removed', sessionId: result.sessionId };
  if (result.kind === 'forked') return { kind: 'forked', session: result.session };
  if (result.kind === 'changed' || result.kind === 'committed')
    return { kind: 'updated', session: result.session };
  throw new UiError('Host returned an unexpected conversation action result.');
}
