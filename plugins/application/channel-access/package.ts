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

import type { Contract, Import } from '../../../packages/plugin-sdk/src/index.js';
import { empty, localizePackage, required } from '../../shared/package.js';
import { channelAccess } from './contract.js';
import { FEISHU_CONTROL_CONTRACT } from '../channel-feishu/contract.js';
import { SLACK_CONTROL_CONTRACT } from '../channel-slack/contract.js';
import { DINGTALK_CONTROL_CONTRACT } from '../channel-dingtalk/contract.js';
import { DISCORD_CONTROL_CONTRACT } from '../channel-discord/contract.js';
import { TELEGRAM_CONTROL_CONTRACT } from '../channel-telegram/contract.js';

import { WECHAT_CONTROL_CONTRACT } from '../channel-wechat/contract.js';
function optional(contract: Contract, method: string): Import {
  const { interface: service } = contract;
  if (service.kind !== 'service' || !service.methods[method])
    throw new Error('Missing channel method: ' + method);
  return {
    contract: {
      ...contract,
      interface: { kind: 'service', methods: { [method]: service.methods[method] } },
    },
    cardinality: { kind: 'optional' },
  };
}
export default localizePackage({
  schemaVersion: 1,
  id: 'maka.agent.channel-access',
  displayName: 'Channel access',
  icon: 'link',
  description: 'Test saved channel accounts and sign in to WeChat.',
  application: {
    host: {
      implementation: { kind: 'javascript', module: 'host.js', realm: 'shared' },
      configuration: empty,
      imports: {
        wechat: optional(WECHAT_CONTROL_CONTRACT, 'wechatLogin'),
        feishu: optional(FEISHU_CONTROL_CONTRACT, 'testConnection'),
        slack: optional(SLACK_CONTROL_CONTRACT, 'testConnection'),
        dingtalk: optional(DINGTALK_CONTROL_CONTRACT, 'testConnection'),
        discord: optional(DISCORD_CONTROL_CONTRACT, 'testConnection'),
        telegram: optional(TELEGRAM_CONTROL_CONTRACT, 'verifyAccount'),
      },
      exports: { access: required(channelAccess) },
    },
  },
});
