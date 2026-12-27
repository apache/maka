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
  ClientDraftAttachment,
  ClientDraftEdit,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import type {
  ComposerIntake,
  QuickBakaDraftInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';

export interface NavigationLease {
  readonly generation: number;
  isCurrent(): boolean;
  release(): void;
}

export interface NavigationGuard {
  /** Advances the open/close generation so stale tasks never block or hijack new cycles. */
  bump(): number;
  /** Claims exclusive navigation for the current generation, or returns null when busy. */
  acquire(): NavigationLease | null;
}

export function createNavigationGuard(): NavigationGuard {
  let generation = 0;
  let activeGeneration: number | null = null;
  return {
    bump() {
      generation += 1;
      return generation;
    },
    acquire() {
      if (activeGeneration === generation) return null;
      const claimed = generation;
      activeGeneration = claimed;
      let released = false;
      return {
        generation: claimed,
        isCurrent: () => claimed === generation,
        release() {
          if (released) return;
          released = true;
          if (activeGeneration === claimed) activeGeneration = null;
        },
      };
    },
  };
}

export interface BakaIntakeStream {
  next(): Promise<unknown>;
  close(): void;
}

export interface BakaIntakeFailure {
  readonly name?: string | undefined;
  readonly error: string;
}

interface BakaIntakeSummary {
  readonly succeeded: number;
  readonly failed: readonly BakaIntakeFailure[];
  readonly textFallback?: string | undefined;
}

export interface BakaDraftSnapshot {
  readonly revision: number;
  readonly text: string;
  readonly attachments: ClientDraftAttachment[];
  readonly quotes?: QuoteRef[] | undefined;
}

export interface StageBakaDraftDeps {
  isActive(): boolean;
  openBakaSession(): Promise<string>;
  vacate(sessionId: string): Promise<boolean>;
  loadDraft(sessionId: string): Promise<BakaDraftSnapshot>;
  saveDraft(sessionId: string, revision: number, edit: ClientDraftEdit): Promise<unknown>;
  beginIntake(sessionId: string, input: ComposerIntake): BakaIntakeStream;
  open(sessionId: string): boolean;
  onPartialFailure?(failed: readonly BakaIntakeFailure[]): void;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/**
 * Drains an entire intake stream to completion so partial multi-file uploads settle cleanly
 * without leaving unobserved background uploads in the session journal.
 */
async function drainBakaIntake(stream: BakaIntakeStream): Promise<BakaIntakeSummary> {
  let succeeded = 0;
  const failed: BakaIntakeFailure[] = [];
  let textFallback: string | undefined;
  try {
    while (true) {
      const update = await stream.next();
      if (update === null) break;
      const record = asRecord(update);
      if (!record) continue;
      if (record.kind === 'complete') {
        succeeded += 1;
      } else if (record.kind === 'text' && typeof record.text === 'string') {
        if (record.text.trim().length > 0) textFallback = record.text;
      } else if (record.kind === 'failed' || record.kind === 'notice') {
        const name =
          typeof record.name === 'string' && record.name.trim().length > 0
            ? record.name.trim()
            : undefined;
        const error =
          typeof record.error === 'string' && record.error.trim().length > 0
            ? record.error
            : 'Could not attach the file.';
        failed.push({ ...(name ? { name } : {}), error });
      }
    }
    return { succeeded, failed, ...(textFallback !== undefined ? { textFallback } : {}) };
  } finally {
    stream.close();
  }
}

async function appendDraftText(
  sessionId: string,
  text: string,
  deps: Pick<StageBakaDraftDeps, 'isActive' | 'loadDraft' | 'saveDraft'>,
): Promise<boolean> {
  const saved = await deps.loadDraft(sessionId);
  if (!deps.isActive()) return false;
  await deps.saveDraft(sessionId, saved.revision, {
    text: saved.text.trim() ? `${saved.text}\n\n${text}` : text,
    attachments: saved.attachments,
    quotes: saved.quotes,
  });
  return deps.isActive();
}

function formatIntakeFailures(failed: readonly BakaIntakeFailure[]): string {
  return failed.map((item) => (item.name ? `${item.name}: ${item.error}` : item.error)).join('; ');
}

/**
 * Stages text, files, or binary attachments into Maka Baka's composer draft using the
 * root Host and opens Maka Baka in QuickLauncher without auto-sending to the LLM.
 */
export async function stageBakaDraft(
  draft: QuickBakaDraftInput,
  deps: StageBakaDraftDeps,
): Promise<boolean> {
  if (draft.kind === 'text' && draft.text.trim().length === 0) return false;
  if (!deps.isActive()) return false;

  const sessionId = await deps.openBakaSession();
  if (!deps.isActive()) return false;
  if (!(await deps.vacate(sessionId))) return false;
  if (!deps.isActive()) return false;

  if (draft.kind === 'text') {
    if (!(await appendDraftText(sessionId, draft.text, deps))) return false;
    return deps.open(sessionId);
  }

  const intake: ComposerIntake =
    draft.kind === 'files'
      ? { kind: 'paste', uris: [...draft.paths], files: [] }
      : {
          kind: 'paste',
          uris: [],
          files: [{ name: draft.name, mime: draft.mime, data: draft.data }],
        };
  const summary = await drainBakaIntake(deps.beginIntake(sessionId, intake));
  if (!deps.isActive()) return false;

  if (summary.textFallback !== undefined) {
    if (!(await appendDraftText(sessionId, summary.textFallback, deps))) return false;
  }

  if (summary.succeeded === 0 && summary.textFallback === undefined && summary.failed.length > 0) {
    throw new Error(formatIntakeFailures(summary.failed));
  }

  if (summary.failed.length > 0) {
    deps.onPartialFailure?.(summary.failed);
  }

  return deps.open(sessionId);
}
