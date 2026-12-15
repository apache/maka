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
  ComputerStageSnapshot,
  ComputerStageTarget,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';

type Live = {
  stage: ComputerStageSnapshot;
  target: ComputerStageTarget;
  mode: 'follow' | 'selected' | 'pinned';
};

export function nextPreviewTarget(
  prev: Live | null,
  stage: ComputerStageSnapshot,
): Live | undefined {
  const keep =
    prev &&
    (prev.mode === 'pinned' ||
      (prev.mode === 'selected' && prev.stage.activeTargetId === stage.activeTargetId));
  const retained = keep && stage.targets.find((target) => target.id === prev.target.id);
  const target = retained || stage.targets.find((target) => target.id === stage.activeTargetId);
  if (!target?.id || !Number.isSafeInteger(target.revision)) return;
  return { stage, target, mode: retained ? prev!.mode : 'follow' };
}
