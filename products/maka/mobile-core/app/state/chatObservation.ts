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

import type { AgentObservation } from '../bridge';

export function currentObservation(
  snapshot: { generation: number; value: AgentObservation } | null,
  generation: number | undefined,
  required?: { generation: number; through: number },
) {
  if (!snapshot || snapshot.generation !== generation) return null;
  if (required?.generation === generation && snapshot.value.through < required.through) return null;
  return snapshot.value;
}

export type TemplateSource = 'picker' | 'bakaPin';

export function canUsePinnedPrompts(observation: AgentObservation | null) {
  return !!observation && !observation.run && !observation.session.archived;
}

export function templateDelivery(source: TemplateSource, observation: AgentObservation | null) {
  if (source === 'picker') return 'steer';
  return canUsePinnedPrompts(observation) ? 'queue' : null;
}
