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
  DecisionsProtocol,
  DecisionsSettings,
  DecisionsApiUpdate,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { LocalizedSettingsError } from './rpc';
export interface DecisionProtocolPreset {
  protocol: DecisionsProtocol;
  label: string;
  defaultUrl: string;
  defaultModel: string;
}

export const DECISION_PROTOCOL_PRESETS: readonly DecisionProtocolPreset[] = [
  {
    protocol: 'jev',
    label: 'JEV',
    defaultUrl: 'https://api.typesafe.ai/v1/systemone',
    defaultModel: 'jev-latest',
  },
  {
    protocol: 'openai_decisions',
    label: 'OpenAI Decisions',
    defaultUrl: 'https://api.openai.com/v1/decisions',
    defaultModel: 'gpt-6-luna',
  },
  {
    protocol: 'gemini_decisions',
    label: 'Gemini Decisions',
    defaultUrl: 'https://generativelanguage.googleapis.com/v1beta/decisions',
    defaultModel: 'gemini-decision-2',
  },
];
export function selectProtocol(value: DecisionsSettings, protocol: DecisionsProtocol) {
  const preset = DECISION_PROTOCOL_PRESETS.find((p) => p.protocol === protocol)!;
  const useDefault = (field: 'defaultModel' | 'defaultUrl', text: string) =>
    !text.trim() || DECISION_PROTOCOL_PRESETS.some((p) => p[field] === text.trim());
  return {
    ...value,
    protocol,
    url: useDefault('defaultUrl', value.url) ? preset.defaultUrl : value.url,
    model: useDefault('defaultModel', value.model) ? preset.defaultModel : value.model,
  };
}
export function updatedDecision(reply: DecisionsApiUpdate) {
  if (reply.kind === 'updated') return reply.snapshot;
  throw new LocalizedSettingsError(
    reply.kind === 'changed'
      ? 'These settings changed elsewhere. Reload before saving again.'
      : 'Check the endpoint, model and timeout.',
  );
}
