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
  ImageGenerationPolicy,
  SettingsAssistantPreferences,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { MenuOption } from '../modelMenu';

type ImagePreferences = Pick<
  SettingsAssistantPreferences,
  'imageGeneration' | 'imageGenerationChoices' | 'imageGenerationResolved'
>;

function policyId(policy: ImageGenerationPolicy) {
  return policy.mode === 'target'
    ? JSON.stringify([policy.hostRootId ?? null, policy.connectionId, policy.modelId])
    : policy.mode;
}

export function imageGenerationMenu(
  {
    imageGeneration: policy,
    imageGenerationChoices: choices,
    imageGenerationResolved: resolved,
  }: ImagePreferences,
  labels: { automatic: string; off: string; unavailable: string },
) {
  const selected = policyId(policy);
  const options: (MenuOption & { policy: ImageGenerationPolicy })[] = [
    {
      id: 'auto',
      policy: { mode: 'auto' },
      label:
        policy.mode === 'auto' && resolved
          ? `${labels.automatic} · ${resolved.label} (${resolved.connectionName})`
          : labels.automatic,
    },
    { id: 'disabled', policy: { mode: 'disabled' }, label: labels.off },
  ];
  for (const { connectionId, connectionName, modelId, label } of choices) {
    const target = { mode: 'target', connectionId, modelId } as const;
    options.push({
      id: policyId(target),
      policy: target,
      label: `${label} · ${connectionName}`,
      source: { key: connectionId, name: connectionName, label, modelId },
    });
  }
  if (policy.mode === 'target' && !options.some((option) => option.id === selected)) {
    options.push({ id: selected, policy, label: `${policy.modelId} · ${labels.unavailable}` });
  }
  return { selected, options };
}
