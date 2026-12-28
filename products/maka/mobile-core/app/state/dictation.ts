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

import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods';
import { type DictationBasis, hostQuery } from '../bridge';
import { tr } from '../locale';
import { activeHostInfo } from './hostPool';

type Connections = ServiceMethods['settings']['dictationConnections']['output'];
export function choiceId(basis: DictationBasis | null) {
  return basis ? JSON.stringify([basis.connectionId, basis.revision]) : 'local';
}

export function connections(rootId: string, generation: number) {
  return hostQuery<Connections>('settings', 'dictationConnections', {}, rootId, generation);
}

export async function dictationSource(rootId: string, generation: number) {
  const saved = activeHostInfo(rootId)?.dictation;
  if (!saved) return null;
  const options = await connections(rootId, generation);
  const match = options.find((option) => choiceId(option.basis) === choiceId(saved));
  const active = activeHostInfo(rootId);
  if (
    !match ||
    active?.generation !== generation ||
    !active.dictation ||
    choiceId(active.dictation) !== choiceId(saved)
  )
    throw new Error(tr('Connection is unavailable'));
  return match.basis;
}
