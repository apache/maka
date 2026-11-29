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
import type { AgentNativeRuntime } from '../../../../packages/plugin-sdk/src/generated/runtime';

type Mark = keyof typeof marks;
const providerAliases: Partial<Record<string, Mark>> = {
  chatgpt: 'openai',
  MiniMax: 'minimax',
  'MiniMax-cn': 'minimax',
  alibaba: 'alibabacloud',
  'alibaba-cn': 'alibabacloud',
  'alibaba-coding-plan': 'alibabacloud',
  'alibaba-coding-plan-cn': 'alibabacloud',
  'alibaba-token-plan': 'alibabacloud',
  'alibaba-token-plan-cn': 'alibabacloud',
  anthropic: 'claude',
  'anthropic-compatible': 'claude',
  'claude-subscription': 'claude',
  'cloudflare-workers-ai': 'cloudflare',
  'fireworks-ai': 'fireworks',
  'github-copilot': 'githubcopilot',
  google: 'gemini',
  'kimi-coding-plan': 'kimi',
  'lm-studio': 'lmstudio',
  'minimax-coding-plan': 'minimax',
  moonshot: 'kimi',
  'moonshot-global': 'kimi',
  'new-api': 'newapi',
  'ollama-cloud': 'ollama',
  'openai-codex': 'openai',
  'openai-compatible': 'openai',
  'openai-responses-compatible': 'openai',
  'opencode-free': 'opencode',
  'opencode-go': 'opencode',
  siliconflow: 'siliconcloud',
  'stepfun-ai': 'stepfun',
  'stepfun-ai-step-plan': 'stepfun',
  'stepfun-step-plan': 'stepfun',
  'tencent-coding-plan': 'tencentcloud',
  'tencent-token-plan': 'tencentcloud',
  'tencent-token-plan-enterprise': 'tencentcloud',
  'tencent-token-plan-enterprise-intl': 'tencentcloud',
  'tencent-tokenhub': 'hunyuan',
  togetherai: 'together',
  'volcengine-agent-plan': 'volcengine',
  'volcengine-ark': 'volcengine',
  'volcengine-coding-plan': 'volcengine',
  'xai-oauth': 'xai',
  xiaomi: 'xiaomimimo',
  'xiaomi-token-plan-ams': 'xiaomimimo',
  'xiaomi-token-plan-cn': 'xiaomimimo',
  'xiaomi-token-plan-sgp': 'xiaomimimo',
  'zai-coding-plan': 'zai',
  'zhipu-coding-plan': 'zhipu',
};
const runtimes = { codex: 'openai', claude: 'claude', antigravity: 'antigravity' } satisfies Record<
  AgentNativeRuntime,
  Mark
>;

export function brandMark(id: string, agent = false): Mark {
  if (agent) return Object.hasOwn(runtimes, id) ? runtimes[id as AgentNativeRuntime] : 'agent';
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
