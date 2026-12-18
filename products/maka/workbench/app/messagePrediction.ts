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
const INFLIGHT = Symbol.for('maka.prediction-preferences-inflight');
const shared = globalThis as {
  [OWNER]?: Map<string, PreferencesOwner>;
  [INFLIGHT]?: Map<string, Promise<SettingsAssistantPreferences>>;
};
const owners = (shared[OWNER] ??= new Map<string, PreferencesOwner>());
const inflightReads = (shared[INFLIGHT] ??= new Map<
  string,
  Promise<SettingsAssistantPreferences>
>());

function rootKey(rootId?: string | null): string {
  return typeof rootId === 'string' && rootId.length > 0 ? rootId : DEFAULT_ROOT_KEY;
}

function preferencesFor(rootId?: string | null): PreferencesOwner {
  const key = rootKey(rootId);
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
  inflightReads.delete(rootKey(rootId));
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

/** Deduplicate concurrent assistantPreferences reads per root across surfaces and controllers. */
export function ensurePredictionPreferences(
  read: () => Promise<SettingsAssistantPreferences>,
  rootId?: string | null,
): Promise<SettingsAssistantPreferences> {
  const key = rootKey(rootId);
  const existing = inflightReads.get(key);
  if (existing) return existing;
  const task = read()
    .then((value) => {
      if (value?.predictions) preferencesFor(rootId).observe(value);
      return value;
    })
    .finally(() => {
      if (inflightReads.get(key) === task) inflightReads.delete(key);
    });
  inflightReads.set(key, task);
  return task;
}

/** One resident conversation retains only its current source and its original request. */
export function createMessagePrediction(
  options: Omit<PredictionOptions, 'generate'> & {
    rootId?: string | null;
    begin(input: Parameters<PredictionOptions['generate']>[0]): Promise<OriginalMutation>;
  },
) {
  return createPredictionController(
    {
      ...options,
      preferences: () => ensurePredictionPreferences(options.preferences, options.rootId),
      async generate(input, onCancel) {
        const original = await options.begin(input);
        onCancel(() => original.cancel());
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
          return receipt.outcome.result.value as Awaited<ReturnType<PredictionOptions['generate']>>;
        }
      },
    },
    preferencesFor(options.rootId),
  );
}
