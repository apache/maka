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

// Settings and conversations are separate bundles in the same window VM.
const OWNER = Symbol.for('maka.prediction-preferences');
const shared = globalThis as {
  [OWNER]?: ReturnType<typeof createPreferencesOwner>;
};
const preferences = (shared[OWNER] ??= createPreferencesOwner());

/** Share observed settings, so a saved change immediately retires old suggestions. */
export function observePredictionPreferences(value: SettingsAssistantPreferences): void {
  preferences.observe(value);
}

export function invalidatePredictionPreferences(revision: number): void {
  preferences.invalidate(revision);
}

/** One resident conversation retains only its current source and its original request. */
export function createMessagePrediction(
  options: Omit<PredictionOptions, 'generate'> & {
    begin(input: Parameters<PredictionOptions['generate']>[0]): Promise<OriginalMutation>;
  },
) {
  return createPredictionController(
    {
      ...options,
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
    preferences,
  );
}
