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

import type { AgentModelChoice } from '../../../../packages/plugin-sdk/src/generated/runtime';

export type ModelSourceGroup = {
  readonly key: string;
  readonly title: string;
  readonly shortTitle: string;
  readonly hostName: string | null;
  readonly sample: AgentModelChoice;
  readonly choices: AgentModelChoice[];
};

export const sourceGroupKey = (choice: AgentModelChoice): string =>
  choice.selection.kind === 'model'
    ? `model:${choice.hostRootId ?? ''}:${choice.selection.connectionId}`
    : `executor:${choice.hostRootId ?? ''}:${(choice.selection.selection.settings.runtime ?? choice.selection.selection.executor).toLowerCase()}`;

export function groupModelChoices(choices: readonly AgentModelChoice[]): ModelSourceGroup[] {
  const byKey = new Map<
    string,
    {
      key: string;
      sourceName: string;
      hostName: string | null;
      sample: AgentModelChoice;
      choices: AgentModelChoice[];
    }
  >();
  for (const choice of choices) {
    const key = sourceGroupKey(choice);
    const existing = byKey.get(key);
    if (existing) {
      existing.choices.push(choice);
    } else {
      byKey.set(key, {
        key,
        sourceName: choice.sourceName,
        hostName: choice.hostName ?? null,
        sample: choice,
        choices: [choice],
      });
    }
  }
  return [...byKey.values()].map((group) => ({
    key: group.key,
    title: group.hostName ? `${group.hostName} · ${group.sourceName}` : group.sourceName,
    shortTitle: group.sourceName,
    hostName: group.hostName,
    sample: group.sample,
    choices: group.choices,
  }));
}
