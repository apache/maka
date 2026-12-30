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

import type { Output } from './host';

export type BakaAppearance = Output<'settings', 'assistantPreferences'>['bakaAppearance'];
export type BakaAvatar = BakaAppearance['avatar'];
export type BakaWorkerPillsMode = NonNullable<BakaAppearance['workerPillsMode']>;
export type BakaVisualState = 'idle' | 'working' | 'waiting' | 'error';

export function resolveBakaWorkerPillsMode(
  appearance?: Pick<BakaAppearance, 'workerPillsMode'> | null,
): BakaWorkerPillsMode {
  return appearance?.workerPillsMode ?? 'off';
}

export const defaultBakaAppearance: BakaAppearance = {
  displayName: null,
  showCapsuleAvatar: true,
  workerPillsMode: 'off',
  avatar: { kind: 'preset', shape: 'classic', color: 'sky' },
};
