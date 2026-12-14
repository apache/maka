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

import type { MessageKey } from './locale';

export type UiTextValues = Readonly<Record<string, UiText | number>>;
export type UiText = string | { readonly key: MessageKey; readonly values?: UiTextValues };

/** Authored interface text keeps its identity; external text remains opaque. */
export const message = (key: MessageKey, values?: UiTextValues): Exclude<UiText, string> => ({
  key,
  values,
});

export const errorMessage = (reason: unknown): string =>
  reason instanceof Error ? reason.message : String(reason);

export function isObservationCancelled(reason: unknown): boolean {
  const detail = errorMessage(reason);
  return (
    detail === 'client subscription cancelled' ||
    detail === 'original Host registration is no longer available' ||
    detail === 'agent_closed' ||
    detail.endsWith('_observation_cancelled') ||
    detail.endsWith('_observation_closed')
  );
}
