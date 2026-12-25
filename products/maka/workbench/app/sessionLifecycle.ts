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

import { ActionPending, message as uiMessage, UiError } from './text';
import { tr, type MessageKey } from './locale';
import type {
  AgentForkPosition,
  AgentForkResult,
  AgentSession,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ConversationSessionHandle } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { Control } from '../../../../plugins/agent/conversations/ui/Conversation';

export type SessionActionTarget = Pick<
  AgentSession,
  'id' | 'revision' | 'title' | 'labels' | 'archived' | 'pinned'
> & {
  workspace: Pick<AgentSession['workspace'], 'path'>;
  groupId?: AgentSession['groupId'];
  appliedRole?: AgentSession['appliedRole'];
  backend?: AgentSession['backend'];
  hasSystemPrompt?: boolean;
};
// Catalog activity is presentation data; it must not rebind a metadata action.
export function sessionActionTarget(
  session: Pick<AgentSession, 'id' | 'title' | 'pinned' | 'workspace'> &
    Partial<
      Pick<
        AgentSession,
        | 'revision'
        | 'labels'
        | 'archived'
        | 'groupId'
        | 'appliedRole'
        | 'backend'
        | 'hasSystemPrompt'
      >
    >,
): SessionActionTarget {
  return {
    id: session.id,
    revision: session.revision ?? 0,
    title: session.title,
    labels: [...(session.labels ?? [])],
    archived: Boolean(session.archived),
    pinned: session.pinned,
    groupId: session.groupId ?? null,
    workspace: { path: session.workspace.path },
    appliedRole: session.appliedRole ?? null,
    backend: session.backend ?? null,
    hasSystemPrompt: Boolean(session.hasSystemPrompt),
  };
}

export type SessionAction =
  | { kind: 'rename'; session: SessionActionTarget; title: string }
  | { kind: 'fork'; session: SessionActionTarget; title: string; position: AgentForkPosition }
  | { kind: 'compaction_prompt'; session: SessionActionTarget; prompt: string | null }
  | { kind: 'system_prompt'; session: SessionActionTarget; prompt: string | null }
  | { kind: 'archive' | 'restore' | 'remove' | 'pin' | 'unpin'; session: SessionActionTarget };
export type SessionActionResult =
  | { kind: 'updated' | 'forked'; session: AgentSession }
  | { kind: 'removed'; sessionId: string };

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

// A prefix stays visible when the sidebar truncates the title, and forking a
// fork keeps a single prefix.
export const hasForkPrefix = (title: string) =>
  title.startsWith(tr('Fork · {title}', { title: '' }));
export const forkTitle = (title: string) => {
  const name = title || tr('Untitled conversation');
  return hasForkPrefix(name) ? name : tr('Fork · {title}', { title: name });
};

const SESSION_CONTROL_LABELS: Readonly<Partial<Record<string, MessageKey>>> = {
  changeSession: 'Update conversation',
  changeSessionWorkspace: 'Choose workspace',
  fork: 'Fork conversation',
  metadata: 'Update conversation',
  setCompactionPrompt: 'Save compaction instructions',
  setSystemPrompt: 'Save session prompt',
};

/**
 * Unwraps a native Host `control()` OperationReply into its business result,
 * matching SessionSurface's receipt contract (never treating unknown/pending
 * receipts as confirmed success or inventing a raw mutate bypass).
 */
export function unwrapControlReceipt(method: string, reply: unknown): any {
  const receipt = (reply as { receipt?: any } | null | undefined)?.receipt;
  const label = SESSION_CONTROL_LABELS[method];
  if (receipt?.kind === 'recorded' && receipt.outcome?.kind === 'unknown') {
    if (label) {
      throw new UiError('Could not confirm the result of “{action}”.', {
        action: uiMessage(label),
      });
    }
    throw new Error(`Could not confirm conversation control ${method}`);
  }
  if (receipt?.kind === 'recorded' && receipt.outcome?.kind === 'not_executed') {
    if (label) {
      throw new UiError('{action} did not run. Try again.', { action: uiMessage(label) });
    }
    throw new Error(`Conversation control ${method} did not run`);
  }
  if (receipt?.kind !== 'recorded' || receipt.outcome?.kind !== 'returned') {
    throw new UiError('Confirmation is still unknown. Recover the original action below.');
  }
  const result = receipt.outcome.result;
  if (result?.kind === 'failure') {
    throw new Error(typeof result.diagnostic === 'string' ? result.diagnostic : `${method} failed`);
  }
  return result?.value;
}

// The captured Session is the user's original revision and labels. A conflict
// requires another explicit action; never silently replace its CAS identity.
export async function performSessionAction(
  control: Control,
  action: SessionAction,
): Promise<SessionActionResult> {
  const session = action.session;
  const identity = { sessionId: session.id, expectedRevision: session.revision };
  const result =
    action.kind === 'rename' || action.kind === 'pin' || action.kind === 'unpin'
      ? await control('metadata', {
          ...identity,
          title: action.kind === 'rename' ? action.title : session.title,
          labels: [...session.labels],
          ...(action.kind === 'rename' ? {} : { pinned: action.kind === 'pin' }),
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

export type WorkspaceChangeControlResult =
  | { kind: 'changed' }
  | { kind: 'revision_conflict'; expected?: number; actual?: number }
  | { kind: 'rejected'; reason: string };

export function assertWorkspaceChangeResult(
  result: WorkspaceChangeControlResult,
  conflictError: () => Error = () => new SessionRevisionConflict(),
): void {
  if (result.kind === 'changed') return;
  if (result.kind === 'revision_conflict') throw conflictError();
  if (result.kind === 'rejected') {
    switch (result.reason) {
      case 'busy':
        throw new UiError(
          'Stop the current run and clear any queued messages before changing workspaces.',
        );
      case 'workspace_unavailable':
        throw new UiError('The selected workspace is unavailable. Choose another folder.');
      default:
        throw new UiError('Could not change the workspace. Reopen the conversation and try again.');
    }
  }
  throw new UiError('Could not change the workspace. Reopen the conversation and try again.');
}

export async function unpinMovedSession(
  control: Control,
  observe: () => Promise<Parameters<typeof sessionActionTarget>[0]>,
  isAlive: () => boolean,
): Promise<void> {
  try {
    const observed = await observe();
    if (!isAlive() || !observed.pinned) return;
    await performSessionAction(control, {
      kind: 'unpin',
      session: sessionActionTarget(observed),
    });
  } catch (reason) {
    if (reason instanceof UiError || reason instanceof ActionPending) throw reason;
    throw new UiError('Could not update the conversation.');
  }
}

export type SessionPaneSlot = {
  sessionId(): string | null;
  handle(): Pick<ConversationSessionHandle, 'flushDraft' | 'refreshSession'> | null;
  close(expectedSessionId: string): Promise<boolean>;
};

/**
 * Coordinates cross-pane draft flushing, deletion closing, and metadata refreshes by target
 * session ID so actions triggered from one pane keep every other open pane consistent.
 */
export function createPaneSessionCoordinator(panes: () => readonly SessionPaneSlot[]) {
  const matching = (id: string) => panes().filter((pane) => pane.sessionId() === id);
  return {
    async flushSessionDraft(id: string): Promise<boolean> {
      for (const pane of matching(id)) {
        const owner = pane.handle();
        if (owner?.flushDraft && !(await owner.flushDraft())) return false;
      }
      return true;
    },
    async sessionRemoved(id: string): Promise<boolean> {
      let ok = true;
      for (const pane of matching(id)) {
        if (!(await pane.close(id))) ok = false;
      }
      return ok;
    },
    async sessionChanged(id: string): Promise<void> {
      await Promise.all(
        matching(id).map((pane) => pane.handle()?.refreshSession?.(id) ?? Promise.resolve()),
      );
    },
  };
}
