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

import type { UiRuntimeOverlays } from '@maka-agent/ui';

import { errorText, message as uiMessage, renderText, UiError } from './text';
import type { SessionActionTarget } from './sessionLifecycleErrors.ts';
import { tr, type MessageKey } from './locale';
import type { AgentSession } from '../../../packages/plugin-sdk/src/index.js';
import type { ConversationSessionHandle } from '../../../packages/plugin-sdk/src/workbench-views.js';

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
        | 'homeRoom'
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
    homeRoom: session.homeRoom,
    workspace: { path: session.workspace.path },
    appliedRole: session.appliedRole ?? null,
    backend: session.backend ?? null,
    hasSystemPrompt: Boolean(session.hasSystemPrompt),
  };
}

export {
  SessionRevisionConflict,
  forkRejectionError,
  performSessionAction,
  type ForkFailureResult,
  type SessionAction,
  type SessionActionResult,
  type SessionActionTarget,
} from './sessionLifecycleErrors.ts';

// A prefix stays visible when the sidebar truncates the title, and forking a
// fork keeps a single prefix.
export const hasForkPrefix = (title: string) =>
  title.startsWith(tr('Fork · {title}', { title: '' }));
export const forkTitle = (title: string) => {
  const name = title || tr('Untitled conversation');
  return hasForkPrefix(name) ? name : tr('Fork · {title}', { title: name });
};

export function archiveFailure(title: string, reason: unknown): string {
  const detail = renderText(errorText(reason, 'Could not update the conversation.'));
  return tr('{message} {detail}', {
    message: title || tr('Untitled conversation'),
    detail: detail || tr('Could not update the conversation.'),
  });
}

export function showArchiveUndo<T extends SessionActionTarget>(
  archived: readonly T[],
  restore: (action: { kind: 'restore'; session: T }) => Promise<unknown>,
  failures: readonly string[],
  overlays: Pick<UiRuntimeOverlays, 'toast'>,
) {
  const count = archived.length;
  const total = count + failures.length;
  if (!total) return;
  if (total === 1 && !count) {
    overlays.toast({ tone: 'danger', message: failures[0]! });
    return;
  }
  const undo = async () => {
    const errors: string[] = [];
    await Promise.all(
      archived.map(async (session) => {
        try {
          await restore({ kind: 'restore', session });
        } catch (reason) {
          errors.push(archiveFailure(session.title, reason));
        }
      }),
    );
    if (errors.length)
      overlays.toast({
        tone: 'danger',
        message:
          errors.length === 1
            ? errors[0]!
            : tr('Restored {count} of {total} conversations', {
                count: count - errors.length,
                total: count,
              }),
        details: errors.length > 1 ? { text: errors.join('\n') } : undefined,
      });
  };
  overlays.toast({
    tone: !count ? 'danger' : failures.length ? 'warning' : 'info',
    title: total === 1 ? archived[0]!.title : undefined,
    message: failures.length
      ? tr('Archived {count} of {total} conversations', { count, total })
      : count === 1
        ? tr('Conversation is archived')
        : tr('Archived {count} conversations', { count }),
    details: failures.length ? { text: failures.join('\n') } : undefined,
    actions: count ? [{ label: tr('Undo'), onPress: () => void undo() }] : [],
  });
}

const SESSION_CONTROL_LABELS: Readonly<Partial<Record<string, MessageKey>>> = {
  changeSession: 'Update conversation',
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
