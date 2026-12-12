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

import type { SettingsAssistantPreferences } from '../../../../packages/plugin-sdk/src/index.js';
import {
  createPredictionController,
  createPreferencesOwner,
  type PredictionOptions,
} from '../../../../packages/plugin-sdk/src/message-prediction.ts';
export { predictionTrigger } from '../../../../packages/plugin-sdk/src/message-prediction.ts';
import type { OriginalMutation } from './host';

const DEFAULT_ROOT_KEY = '__default__';

type PreferencesOwner = ReturnType<typeof createPreferencesOwner>;

// Settings and conversations are separate bundles in the same window VM.
const OWNER = Symbol.for('maka.prediction-preferences');
const shared = globalThis as {
  [OWNER]?: Map<string, PreferencesOwner>;
};
const owners = (shared[OWNER] ??= new Map<string, PreferencesOwner>());

function preferencesFor(rootId?: string | null): PreferencesOwner {
  const key = typeof rootId === 'string' && rootId.length > 0 ? rootId : DEFAULT_ROOT_KEY;
  let owner = owners.get(key);
  if (!owner) {
    owner = createPreferencesOwner();
    owners.set(key, owner);
  }
  return owner;
}

/** Share observed settings, so a saved change immediately retires old suggestions. */
export function observePredictionPreferences(
  value: SettingsAssistantPreferences,
  rootId?: string | null,
): void {
  preferencesFor(rootId).observe(value);
}

export function invalidatePredictionPreferences(revision: number, rootId?: string | null): void {
  preferencesFor(rootId).invalidate(revision);
}

export function predictionPreferences(rootId?: string | null): SettingsAssistantPreferences | null {
  return preferencesFor(rootId).value();
}

export function subscribePredictionPreferences(
  listener: () => void,
  rootId?: string | null,
): () => void {
  return preferencesFor(rootId).subscribe(listener);
}

/** One resident conversation retains only its current source and its original request. */
export function createMessagePrediction(
  options: Omit<PredictionOptions, 'generate'> & {
    rootId?: string | null;
    begin(input: Parameters<PredictionOptions['generate']>[0]): Promise<OriginalMutation>;
    statusChanged?(pending: boolean): void;
  },
) {
  const owner = preferencesFor(options.rootId);
  let alive = true;
  let sourceTurnId: string | null = null;
  let sourceContextKey = '';
  let eligibleState = false;
  let composerState: 'restoring' | 'occupied' | 'empty' = 'restoring';
  let settledTurnId: string | null = null;
  let settledRevision: number | null = null;
  let dismissedTurnId: string | null = null;
  let skippedTurnId: string | null = null;
  let settingsReady = false;
  let prefsReadSeq = 0;
  let activePrefsSeq: number | null = null;
  let prefsFailedTurnId: string | null = null;
  let requestSeq = 0;
  let activeRequestSeq: number | null = null;
  let lastPending = false;

  const markSkippedIfOccupied = () => {
    if (
      sourceTurnId !== null &&
      composerState === 'occupied' &&
      activeRequestSeq === null &&
      (settledTurnId !== sourceTurnId ||
        (owner.revision() !== null && settledRevision !== owner.revision()))
    ) {
      skippedTurnId = sourceTurnId;
    }
  };

  const computePending = () => {
    if (!alive || sourceTurnId === null) return false;
    const prefs = owner.value();
    if (prefs && !prefs.predictions.enabled) return false;
    if (activeRequestSeq !== null || activePrefsSeq !== null) return true;
    if (!eligibleState || composerState !== 'empty') return false;
    if (
      dismissedTurnId === sourceTurnId ||
      skippedTurnId === sourceTurnId ||
      prefsFailedTurnId === sourceTurnId
    )
      return false;
    if (!settingsReady || !prefs) return true;
    if (settledTurnId === sourceTurnId && settledRevision === prefs.revision) return false;
    return true;
  };

  const emitPending = () => {
    const next = computePending();
    if (next === lastPending) return;
    lastPending = next;
    options.statusChanged?.(next);
  };

  const unsubOwner = owner.subscribe(() => {
    if (sourceTurnId !== null && owner.value() === null) {
      settingsReady = false;
    }
    markSkippedIfOccupied();
    emitPending();
  });

  const controller = createPredictionController(
    {
      ...options,
      async preferences() {
        const mySeq = ++prefsReadSeq;
        const myTurn = sourceTurnId;
        activePrefsSeq = mySeq;
        prefsFailedTurnId = null;
        emitPending();
        try {
          const value = await options.preferences();
          // Defer releasing activePrefsSeq until after createPredictionController's
          // .then() handler re-publishes any cached suggestion or starts generate().
          queueMicrotask(() => {
            queueMicrotask(() => {
              if (!alive || activePrefsSeq !== mySeq) return;
              activePrefsSeq = null;
              if (sourceTurnId === myTurn) {
                const revision = owner.revision();
                settingsReady = revision === null || value.revision >= revision;
              }
              emitPending();
            });
          });
          return value;
        } catch (error) {
          if (alive && activePrefsSeq === mySeq) {
            activePrefsSeq = null;
            if (sourceTurnId === myTurn) prefsFailedTurnId = myTurn;
            emitPending();
          }
          throw error;
        }
      },
      changed(value) {
        if (value !== null && value.sourceTurnId === sourceTurnId) {
          const revision = owner.revision();
          settledTurnId = value.sourceTurnId;
          settledRevision = revision;
          settingsReady = true;
          activeRequestSeq = null;
        }
        options.changed(value);
        emitPending();
      },
      async generate(input, onCancel) {
        const mySeq = ++requestSeq;
        activeRequestSeq = mySeq;
        const startedRevision = owner.revision();
        let cancelled = false;
        let freshSuggestion = false;
        onCancel(() => {
          cancelled = true;
        });
        emitPending();
        const finish = () => {
          if (activeRequestSeq !== mySeq) return;
          activeRequestSeq = null;
          if (!cancelled && sourceTurnId === input.expectedTurnId) {
            settledTurnId = input.expectedTurnId;
            settledRevision = startedRevision ?? owner.revision();
          }
          emitPending();
        };
        try {
          const original = await options.begin(input);
          if (cancelled) {
            original.cancel();
            return null;
          }
          onCancel(() => {
            cancelled = true;
            original.cancel();
          });
          for (;;) {
            const event = await original.next();
            if (event === null) throw new Error('Message prediction ended before its receipt.');
            if (event.kind === 'not_dispatched') return null;
            if (event.kind !== 'finished') continue;
            if (event.cleanupError) options.report(new Error(event.cleanupError));
            const receipt = event.reply.receipt;
            if (receipt.kind !== 'recorded' || receipt.outcome.kind !== 'returned')
              throw new Error('Message prediction did not return a result.');
            if (receipt.outcome.result.kind === 'failure')
              throw new Error(receipt.outcome.result.diagnostic);
            const value = receipt.outcome.result.value as Awaited<
              ReturnType<PredictionOptions['generate']>
            >;
            freshSuggestion =
              !cancelled &&
              value?.suggestion != null &&
              value.sourceTurnId === input.expectedTurnId &&
              startedRevision !== null &&
              value.policyRevision === startedRevision &&
              owner.revision() === startedRevision;
            return value;
          }
        } finally {
          if (freshSuggestion) {
            // Let createPredictionController's await resume and publish the real suggestion
            // before clearing activeRequestSeq.
            queueMicrotask(() => {
              queueMicrotask(finish);
            });
          } else {
            finish();
          }
        }
      },
    },
    owner,
  );

  return {
    presentation: {
      current: controller.presentation.current,
      dismiss(turnId: string) {
        if (sourceTurnId === turnId) dismissedTurnId = turnId;
        controller.presentation.dismiss(turnId);
        emitPending();
      },
    },
    source(turnId: string | null, trigger: 'live' | 'catch_up', contextKey = '') {
      if (turnId !== sourceTurnId || (turnId !== null && contextKey !== sourceContextKey)) {
        sourceTurnId = turnId;
        sourceContextKey = contextKey;
        settledTurnId = null;
        settledRevision = null;
        dismissedTurnId = null;
        skippedTurnId = null;
        settingsReady = false;
        prefsFailedTurnId = null;
      }
      markSkippedIfOccupied();
      controller.source(turnId, trigger, contextKey);
      emitPending();
    },
    eligible(value: boolean, composer: 'restoring' | 'occupied' | 'empty') {
      eligibleState = value;
      composerState = composer;
      if (!value) {
        settingsReady = false;
        prefsFailedTurnId = null;
      }
      markSkippedIfOccupied();
      controller.eligible(value, composer);
      emitPending();
    },
    dispose() {
      if (!alive) return;
      alive = false;
      activePrefsSeq = null;
      activeRequestSeq = null;
      unsubOwner();
      controller.dispose();
      emitPending();
    },
  };
}
