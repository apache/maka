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

import type { ComposerEditor } from './ComposerEditor';

export async function dictateIntoDraft(
  editor: ComposerEditor,
  expectedText: string,
  selection: { start: number; end: number },
  record: () => Promise<string | null>,
  current: () => boolean,
) {
  const range = { ...selection };
  const text = await record();
  if (text === null || !current()) return;
  if (!text.trim()) return { kind: 'empty' } as const;
  editor.focus();
  if (!(await editor.replaceRange({ ...range, expectedSelection: range, expectedText, text })))
    return { kind: 'changed', text } as const;
}

/**
 * Replaces a previously inserted raw dictation span with its polished version
 * as a separate editor operation so Cmd+Z cleanly reverts to the raw transcript.
 * Never overwrites if the user has already edited or moved the cursor.
 */
/**
 * Tracks monotonically increasing per-composer dictation generations so stale
 * async post-processing responses cannot write back after a newer recording
 * starts, cancels, or detaches (even if the session controller is recreated).
 */
export const MAX_TRACKED_POLISH_EPOCHS = 256;

/**
 * Direct-send ("Transcribe & Send") keeps the raw transcript verbatim so the
 * user never sends uninspected LLM rewrites. Polish is reserved for editable
 * draft paths where the user can inspect and Cmd+Z revert.
 */
/**
 * Post-processing only runs on editable-draft paths whose editor preserves
 * isolated single-step undo back to rawText. Direct send and plain controlled
 * inputs keep rawText intact.
 */
export function shouldPolishDictationOnFinish(
  sendOnFinish: boolean,
  undoableReplace = false,
): boolean {
  return !sendOnFinish && undoableReplace;
}

export function createPolishEpochTracker(maxEntries = MAX_TRACKED_POLISH_EPOCHS) {
  const epochs = new Map<string, number>();
  let sequence = 0;
  return {
    bump(id: string): number {
      const next = ++sequence;
      if (epochs.has(id)) epochs.delete(id);
      epochs.set(id, next);
      while (epochs.size > maxEntries) {
        const oldest = epochs.keys().next().value;
        if (oldest === undefined) break;
        epochs.delete(oldest);
      }
      return next;
    },
    isCurrent(id: string, epoch: number): boolean {
      return epochs.get(id) === epoch;
    },
    clear(id: string): void {
      epochs.delete(id);
    },
    size(): number {
      return epochs.size;
    },
  };
}

export async function applyPolishedSpan(
  editor: ComposerEditor,
  expectedBefore: string,
  range: { start: number; end: number },
  rawText: string,
  polishedText: string,
  current: () => boolean,
): Promise<boolean> {
  if (!current()) return false;
  if (!polishedText.trim() || polishedText === rawText) return false;
  const withRaw = expectedBefore.slice(0, range.start) + rawText + expectedBefore.slice(range.end);
  const rawEnd = range.start + rawText.length;
  return editor.replaceRange({
    start: range.start,
    end: rawEnd,
    expectedText: withRaw,
    expectedSelection: { start: rawEnd, end: rawEnd },
    text: polishedText,
  });
}

/** The native meter maps -55…0 dB to 0…1. Ignore short clicks before the first phrase. */
export function speechEndpoint(started: number) {
  let voiceSince: number | undefined;
  let lastVoice: number | undefined;
  return (now: number, level: number): 'finish' | 'cancel' | undefined => {
    if (level < 0) return lastVoice === undefined ? 'cancel' : 'finish';
    if (level >= 0.22) {
      voiceSince ??= now;
      if (lastVoice !== undefined || now - voiceSince >= 160) lastVoice = now;
    } else {
      voiceSince = undefined;
    }
    if (lastVoice !== undefined && now - lastVoice >= 1200) return 'finish';
    if (lastVoice === undefined && now - started >= 12000) return 'cancel';
  };
}
