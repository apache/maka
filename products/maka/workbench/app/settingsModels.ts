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
  ModelSelection,
  SettingsModelChoice,
  SettingsModelsPage,
  SettingsModelsRead,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host } from './host';
import { UiError } from './text-value.ts';

export const settingsModelKey = (selection: Pick<ModelSelection, 'connectionId' | 'modelId'>) =>
  JSON.stringify([selection.connectionId, selection.modelId]);

export async function readSettingsModels(host: Host, current: () => boolean) {
  let choices: SettingsModelChoice[] = [];
  let request: SettingsModelsRead = { kind: 'start' };
  for (let restarts = 0; ; ) {
    const result: SettingsModelsPage = await host.query('settings', 'models', request);
    if (!current()) return;
    if (result.kind === 'changed') {
      if (++restarts > 2)
        throw new UiError('The model catalog keeps changing. Retry to read the current choices.');
      choices = [];
      request = { kind: 'start' };
      continue;
    }
    choices = [...choices, ...result.choices];
    if (!result.next) {
      return { choices, defaultModel: result.defaultModel };
    }
    request = { kind: 'continue', revision: result.revision, cursor: result.next };
  }
}
