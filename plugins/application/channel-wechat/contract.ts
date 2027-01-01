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

import { wechatLogin } from '../channel-access/contract.js';
import type { Contract } from '../../../packages/plugin-sdk/src/index.js';

export const WECHAT_PACKAGE_ID = 'maka.channel.wechat' as const;
export const WECHAT_CHANNEL_KIND = 'wechat.ilink' as const;
export const DEFAULT_ILINK_BASE_URL = 'https://ilinkai.weixin.qq.com' as const;
export const ILINK_CONTEXT_EXPIRED_DETAIL = 'ilink_context_expired' as const;

export const WECHAT_CONTROL_CONTRACT_NAME = 'maka.channel.wechat.Control' as const;

export interface StartQrLoginInput {
  accountId: string;
  generation: number;
  baseUrl?: string | null;
}

export interface StartQrLoginOutput {
  loginId: string;
  /** Either an HTTPS QR scan URL or a bounded data:image/png;base64 URI. Never the opaque poll token. */
  qrContent: string;
  expiresAt: number;
}

export interface PollQrLoginInput {
  loginId: string;
}

export type PollQrLoginOutput =
  | { status: 'waiting'; expiresAt: number }
  | { status: 'scanned'; expiresAt: number }
  | { status: 'expired' }
  | { status: 'not_found' }
  | { status: 'stale_generation' }
  | { status: 'revoked' }
  | {
      status: 'confirmed';
      accountId: string;
      generation: number;
      botId: string;
      userId: string;
      baseUrl: string;
    };

export interface CancelQrLoginInput {
  loginId: string;
}

export interface CancelQrLoginOutput {
  cancelled: boolean;
}

export interface ReconcileNowOutput {
  activeAccounts: number;
}

export interface AccountProfile {
  accountId: string;
  botId: string;
}

export interface AccountProfilesOutput {
  profiles: AccountProfile[];
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

export const WECHAT_CONTROL_CONTRACT: Contract = {
  name: WECHAT_CONTROL_CONTRACT_NAME,
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      wechatLogin,
      startQrLogin: {
        mode: 'mutation',
        input: {
          type: 'object',
          properties: {
            accountId: { type: 'string', format: 'uuid' },
            generation: { type: 'integer', minimum: 1 },
            baseUrl: { type: ['string', 'null'] },
          },
          required: ['accountId', 'generation'],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            loginId: { type: 'string' },
            qrContent: { type: 'string' },
            expiresAt: { type: 'integer', minimum: 0 },
          },
          required: ['loginId', 'qrContent', 'expiresAt'],
          additionalProperties: false,
        },
        resources: {},
      },
      pollQrLogin: {
        mode: 'mutation',
        input: {
          type: 'object',
          properties: {
            loginId: { type: 'string', minLength: 1, maxLength: 128 },
          },
          required: ['loginId'],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            status: {
              type: 'string',
              enum: [
                'waiting',
                'scanned',
                'expired',
                'not_found',
                'stale_generation',
                'revoked',
                'confirmed',
              ],
            },
            expiresAt: { type: 'integer', minimum: 0 },
            accountId: { type: 'string' },
            generation: { type: 'integer', minimum: 1 },
            botId: { type: 'string' },
            userId: { type: 'string' },
            baseUrl: { type: 'string' },
          },
          required: ['status'],
          additionalProperties: false,
        },
        resources: {},
      },
      cancelQrLogin: {
        mode: 'mutation',
        input: {
          type: 'object',
          properties: {
            loginId: { type: 'string', minLength: 1, maxLength: 128 },
          },
          required: ['loginId'],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            cancelled: { type: 'boolean' },
          },
          required: ['cancelled'],
          additionalProperties: false,
        },
        resources: {},
      },
      reconcileNow: {
        mode: 'mutation',
        input: emptyInputSchema,
        output: {
          type: 'object',
          properties: {
            activeAccounts: { type: 'integer', minimum: 0 },
          },
          required: ['activeAccounts'],
          additionalProperties: false,
        },
        resources: {},
      },
      accountProfiles: {
        mode: 'query',
        input: emptyInputSchema,
        output: {
          type: 'object',
          properties: {
            profiles: {
              type: 'array',
              items: {
                type: 'object',
                properties: {
                  accountId: { type: 'string' },
                  botId: { type: 'string' },
                },
                required: ['accountId', 'botId'],
                additionalProperties: false,
              },
            },
          },
          required: ['profiles'],
          additionalProperties: false,
        },
        resources: {},
      },
    },
  },
};
