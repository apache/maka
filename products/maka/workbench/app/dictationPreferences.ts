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

import { host } from 'maka/host';
import { platform, signal, Storage } from 'nsh';
import type { SettingsPreferencesUpdated } from '../../../../packages/plugin-sdk/src/index.js';
import {
  createDictationPreferences,
  type DiscreteCommitOutcome,
  type TextSaveOutcome,
} from './dictationSettingsCore';
import { tr } from './locale';
import { settingsValue } from './settingsOperations';

export type { DiscreteCommitOutcome, TextSaveOutcome };

export const supportsDictation = () =>
  (platform.os === 'macos' || platform.os === 'windows') && platform.idiom !== 'terminal';

const symbol = Symbol.for('maka.dictation.preferences');

const createProductionPreferences = () =>
  createDictationPreferences({
    host,
    storage: Storage,
    signal,
    tr,
    extractMutationValue: (reply) => settingsValue(reply) as SettingsPreferencesUpdated,
  });

const globals = globalThis as Record<
  symbol,
  ReturnType<typeof createProductionPreferences> | undefined
>;
export const dictationPreferences = (globals[symbol] ??= createProductionPreferences());
