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
  let inFlight = false;
  let lastPending = false;

  const computePending = () => {
    if (!alive || sourceTurnId === null) return false;
    if (inFlight) return true;
    if (!eligibleState || composerState !== 'empty') return false;
    if (dismissedTurnId === sourceTurnId || skippedTurnId === sourceTurnId) return false;
    const prefs = owner.value();
    if (prefs && !prefs.predictions.enabled) return false;
    if (prefs && settledTurnId === sourceTurnId && settledRevision === prefs.revision) return false;
    return true;
  };

  const emitPending = () => {
    const next = computePending();
    if (next === lastPending) return;
    lastPending = next;
    options.statusChanged?.(next);
  };

  const unsubOwner = owner.subscribe(emitPending);

  const controller = createPredictionController(
    {
      ...options,
      changed(value) {
        if (value !== null && value.sourceTurnId === sourceTurnId) {
          settledTurnId = value.sourceTurnId;
          settledRevision = owner.value()?.revision ?? null;
        }
        options.changed(value);
        emitPending();
      },
      async generate(input, onCancel) {
        inFlight = true;
        emitPending();
        let cancelled = false;
        let resolvedSuggestion = false;
        const markSettled = () => {
          inFlight = false;
          if (!cancelled && sourceTurnId === input.expectedTurnId) {
            settledTurnId = input.expectedTurnId;
            settledRevision = owner.value()?.revision ?? null;
          }
          emitPending();
        };
        try {
          const original = await options.begin(input);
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
            resolvedSuggestion = value?.suggestion != null;
            return value;
          }
        } finally {
          if (resolvedSuggestion) {
            // Let the controller's await resume and publish the real suggestion before clearing pending.
            queueMicrotask(markSettled);
          } else {
            markSettled();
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
      }
      controller.source(turnId, trigger, contextKey);
      emitPending();
    },
    eligible(value: boolean, composer: 'restoring' | 'occupied' | 'empty') {
      eligibleState = value;
      composerState = composer;
      const revision = owner.value()?.revision ?? null;
      if (
        sourceTurnId !== null &&
        composer === 'occupied' &&
        !inFlight &&
        (settledTurnId !== sourceTurnId || settledRevision !== revision)
      ) {
        skippedTurnId = sourceTurnId;
      }
      controller.eligible(value, composer);
      emitPending();
    },
    dispose() {
      if (!alive) return;
      alive = false;
      unsubOwner();
      controller.dispose();
      emitPending();
    },
  };
}
