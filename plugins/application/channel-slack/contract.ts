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

export const SLACK_PACKAGE_ID = 'maka.channel.slack' as const;
export const SLACK_CHANNEL_KIND = 'slack' as const;
export const SLACK_DEFAULT_API_BASE_URL = 'https://slack.com/api' as const;
export const SLACK_CONTROL_CONTRACT_NAME = 'maka.channel.slack.Control' as const;

export type SlackChatScope = 'dm' | 'dm_and_mentions';

export interface TestConnectionInput {
  accountId?: string | null;
  generation?: number | null;
  botToken?: string | null;
  appToken?: string | null;
  apiBaseUrl?: string | null;
}

export interface TestConnectionOutput {
  ok: boolean;
  botName?: string;
  botUserId?: string;
  teamName?: string;
  teamId?: string;
  apiBaseUrl?: string;
  errorCode?: string;
  message?: string;
}

export interface ReconcileNowOutput {
  activeAccounts: number;
}

export interface SlackAccountProfile {
  accountId: string;
  botName?: string;
  botUserId?: string;
  teamName?: string;
  teamId?: string;
}

export interface AccountProfilesOutput {
  profiles: SlackAccountProfile[];
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

export const SLACK_CONTROL_CONTRACT: Contract = {
  name: SLACK_CONTROL_CONTRACT_NAME,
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
            accountId: { type: ['string', 'null'] },
            generation: { type: ['integer', 'null'], minimum: 1 },
            botToken: { type: ['string', 'null'] },
            appToken: { type: ['string', 'null'] },
            apiBaseUrl: { type: ['string', 'null'] },
          },
          required: [],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            ok: { type: 'boolean' },
            botName: { type: 'string' },
            botUserId: { type: 'string' },
            teamName: { type: 'string' },
            teamId: { type: 'string' },
            apiBaseUrl: { type: 'string' },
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
                  botName: { type: 'string' },
                  botUserId: { type: 'string' },
                  teamName: { type: 'string' },
                  teamId: { type: 'string' },
                },
                required: ['accountId'],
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
