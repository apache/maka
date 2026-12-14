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

export const DISCORD_PACKAGE_ID = 'maka.channel.discord' as const;
export const DISCORD_CHANNEL_KIND = 'discord' as const;
export const DEFAULT_DISCORD_API_BASE_URL = 'https://discord.com/api/v10' as const;

export const DISCORD_CONTROL_CONTRACT_NAME = 'maka.channel.discord.Control' as const;

export type DiscordChatScope = 'dm' | 'dm_and_mentions';

export interface DiscordAccountConfig {
  label?: string;
  apiBaseUrl?: string;
  chatScope?: DiscordChatScope;
}

export interface TestConnectionInput {
  botToken?: string | null;
  accountId?: string | null;
  generation?: number | null;
  apiBaseUrl?: string | null;
}

export type TestConnectionOutput =
  | {
      ok: true;
      botId: string;
      username: string;
      globalName: string | null;
      discriminator: string | null;
    }
  | {
      ok: false;
      errorCode: string;
      message: string;
    };

export interface ReconcileNowOutput {
  activeAccounts: number;
}

export interface DiscordAccountProfile {
  accountId: string;
  botId: string;
  username: string;
}

export interface DiscordAccountProfilesOutput {
  profiles: DiscordAccountProfile[];
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

export const DISCORD_CONTROL_CONTRACT: Contract = {
  name: DISCORD_CONTROL_CONTRACT_NAME,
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
            botToken: { type: ['string', 'null'], maxLength: 512 },
            accountId: { type: ['string', 'null'], format: 'uuid' },
            generation: { type: ['integer', 'null'], minimum: 1 },
            apiBaseUrl: { type: ['string', 'null'], maxLength: 2048 },
          },
          required: [],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            ok: { type: 'boolean' },
            botId: { type: 'string' },
            username: { type: 'string' },
            globalName: { type: ['string', 'null'] },
            discriminator: { type: ['string', 'null'] },
            errorCode: { type: 'string' },
            message: { type: 'string' },
          },
          required: ['ok'],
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
                  username: { type: 'string' },
                },
                required: ['accountId', 'botId', 'username'],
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
