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

import type { HostService } from '../../../packages/plugin-sdk/src/index.js';
import { channelAccess, providers, type SavedAccount } from './contract.js';
export function activate() {
  return { access: { contract: channelAccess, service: ['service'] } };
}
export const service = {
  async wechatLogin(input, _observation, context) {
    const { accountId, generation } = input as SavedAccount;
    const { subscriptionId } = await context.invoke({
      operation: 'subscribe',
      import: 'wechat',
      method: 'wechatLogin',
      input: { accountId, generation },
    });
    try {
      for (;;) {
        const step = await context.invoke({ operation: 'subscriptionNext', subscriptionId });
        if (step.done) return null;
        await context.invoke({ operation: 'emit', value: step.value });
      }
    } finally {
      await context.invoke({ operation: 'subscriptionClose', subscriptionId });
    }
  },
  async testSaved(input, _observation, context) {
    const { provider, accountId, generation } = input as SavedAccount & {
      provider: (typeof providers)[number];
    };
    if (!providers.includes(provider)) throw new Error('Unknown channel');
    const result = (await context.invoke({
      operation: 'call',
      import: provider,
      method: provider === 'telegram' ? 'verifyAccount' : 'testConnection',
      input: { accountId, generation },
    })) as { ok: boolean };
    return { ok: result.ok };
  },
} satisfies HostService;
