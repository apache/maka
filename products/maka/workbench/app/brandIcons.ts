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

import marks from './brandMarks.json' with { type: 'json' };

type Mark = keyof typeof marks;
const providerAliases: Partial<Record<string, Mark>> = {
  alibaba: 'alibabacloud',
  'alibaba-cn': 'alibabacloud',
  'alibaba-coding-plan': 'alibabacloud',
  'alibaba-coding-plan-cn': 'alibabacloud',
  'alibaba-token-plan': 'alibabacloud',
  'alibaba-token-plan-cn': 'alibabacloud',
  'fireworks-ai': 'fireworks',
  google: 'gemini',
  'kimi-coding-plan': 'kimi',
  moonshot: 'kimi',
  'moonshot-global': 'kimi',
  'new-api': 'newapi',
  'stepfun-ai': 'stepfun',
  'stepfun-ai-step-plan': 'stepfun',
  'stepfun-step-plan': 'stepfun',
  'xai-oauth': 'xai',
  xiaomi: 'xiaomimimo',
  'xiaomi-token-plan-ams': 'xiaomimimo',
  'xiaomi-token-plan-cn': 'xiaomimimo',
  'xiaomi-token-plan-sgp': 'xiaomimimo',
  'zhipu-coding-plan': 'zhipu',
};

export function brandMark(id: string, agent = false): Mark {
  if (agent) return 'agent';
  if (Object.hasOwn(providerAliases, id)) return providerAliases[id]!;
  return Object.hasOwn(marks, id) ? (id as Mark) : 'provider';
}

const sources = new Map<Mark, string>();
export function brandSource(mark: Mark) {
  let src = sources.get(mark);
  if (!src) {
    src = 'data:image/svg+xml,' + encodeURIComponent(marks[mark].svg);
    sources.set(mark, src);
  }
  return src;
}
export function brandTint(mark: Mark, foreground: string) {
  return marks[mark].template ? foreground : undefined;
}
