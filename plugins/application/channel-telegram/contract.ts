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

import type { Contract } from '../../../packages/plugin-sdk/src/index.js';

export const TELEGRAM_PACKAGE_ID = 'maka.channel.telegram' as const;
export const TELEGRAM_CHANNEL_KIND = 'telegram' as const;
export const DEFAULT_TELEGRAM_API_BASE_URL = 'https://api.telegram.org' as const;
export const TELEGRAM_CONTROL_CONTRACT_NAME = 'maka.channel.telegram.Control' as const;

export type TelegramChatScope = 'private' | 'private_and_mentions';

export interface TestConnectionInput {
  botToken: string;
  apiBaseUrl?: string | null;
}

export interface VerifyAccountInput {
  accountId: string;
  generation: number;
}

export interface TelegramBotProbeOutput {
  ok: boolean;
  botId?: string;
  username?: string;
  firstName?: string;
  errorCode?: string;
}

export interface ReconcileNowOutput {
  activeAccounts: number;
}

export interface TelegramAccountProfile {
  accountId: string;
  botId: string;
  username?: string;
  firstName?: string;
}

export interface TelegramAccountProfilesOutput {
  profiles: TelegramAccountProfile[];
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

const botProbeOutputSchema = {
  type: 'object',
  properties: {
    ok: { type: 'boolean' },
    botId: { type: 'string' },
    username: { type: 'string' },
    firstName: { type: 'string' },
    errorCode: { type: 'string' },
  },
  required: ['ok'],
  additionalProperties: false,
};

export const TELEGRAM_CONTROL_CONTRACT: Contract = {
  name: TELEGRAM_CONTROL_CONTRACT_NAME,
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      testConnection: {
        mode: 'query',
        input: {
          type: 'object',
          properties: {
            botToken: { type: 'string', minLength: 1, maxLength: 512 },
            apiBaseUrl: { type: ['string', 'null'], maxLength: 2048 },
          },
          required: ['botToken'],
          additionalProperties: false,
        },
        output: botProbeOutputSchema,
        resources: {},
      },
      verifyAccount: {
        mode: 'query',
        input: {
          type: 'object',
          properties: {
            accountId: { type: 'string', format: 'uuid' },
            generation: { type: 'integer', minimum: 1 },
          },
          required: ['accountId', 'generation'],
          additionalProperties: false,
        },
        output: botProbeOutputSchema,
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
                  username: { type: 'string' },
                  firstName: { type: 'string' },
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
