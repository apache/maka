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
import { hostQuery } from '../bridge';
import { tr } from '../locale';
import { dictationStorageKey } from './dictationPreferences';
import { activeHostInfo, hostById } from './hostPool';
import { dictationPreferences } from './preferences';

type Connections = ServiceMethods['settings']['dictationConnections']['output'];
export function choiceId({ basis }: Connections[number]) {
  return JSON.stringify([basis.connectionId, basis.revision]);
}

export function preferenceKey(rootId: string) {
  const peer = hostById(rootId)?.peerId;
  return peer && activeHostInfo(rootId)?.transport === 'quic'
    ? dictationStorageKey(rootId, peer)
    : null;
}

export function connections(rootId: string, generation: number) {
  return hostQuery<Connections>('settings', 'dictationConnections', {}, rootId, generation);
}

export async function dictationSource(rootId: string, generation: number) {
  const key = preferenceKey(rootId);
  const saved = key && (await dictationPreferences.read(key));
  if (saved == null) return null;
  const options = await connections(rootId, generation);
  const match = options.find((option) => choiceId(option) === saved);
  if (!match || key !== preferenceKey(rootId) || activeHostInfo(rootId)?.generation !== generation)
    throw new Error(tr('Connection is unavailable'));
  return match.basis;
}
