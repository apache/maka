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

export const STAGE_BROWSER_PACKAGE_ID = 'maka.stage-browser' as const;
export const STAGE_BROWSER_CONTROL_CONTRACT_NAME = 'maka.stage-browser.Control' as const;
export const STAGE_BROWSER_OPEN_TOOL_NAME = 'BrowserOpen' as const;
export const STAGE_BROWSER_OPEN_PRESENTATION = 'maka.stage-browser/open' as const;

export interface BrowserOpenRequest {
  readonly seq: number;
  readonly url: string;
  readonly title?: string;
  readonly newTab: boolean;
  readonly sessionId: string;
  readonly createdAtMs: number;
}

export interface BrowserOpenToolArgs {
  readonly url: string;
  readonly title?: string;
  readonly newTab?: boolean;
}

export interface BrowserOpenToolResult {
  readonly ok: boolean;
  readonly seq?: number;
  readonly url?: string;
  readonly title?: string;
  readonly newTab?: boolean;
  readonly openedInStage?: boolean;
  readonly queued?: boolean;
  readonly error?: string;
  readonly reason?: string;
}

export interface BrowserSnapshotOutput {
  readonly bootId: string;
  readonly seq: number;
  readonly requests: readonly BrowserOpenRequest[];
}

export interface BrowserPollInput {
  readonly afterSeq: number;
  readonly bootId?: string;
  readonly timeoutMs?: number;
}

export interface BrowserPollOutput {
  readonly bootId: string;
  readonly seq: number;
  readonly requests: readonly BrowserOpenRequest[];
}

const openRequestSchema = {
  type: 'object',
  properties: {
    seq: { type: 'integer', minimum: 1 },
    url: { type: 'string', minLength: 1, maxLength: 4096 },
    title: { type: 'string', maxLength: 256 },
    newTab: { type: 'boolean' },
    sessionId: { type: 'string', minLength: 1, maxLength: 256 },
    createdAtMs: { type: 'integer', minimum: 0 },
  },
  required: ['seq', 'url', 'newTab', 'sessionId', 'createdAtMs'],
  additionalProperties: false,
};

const snapshotOutputSchema = {
  type: 'object',
  properties: {
    bootId: { type: 'string', minLength: 1, maxLength: 128 },
    seq: { type: 'integer', minimum: 0 },
    requests: {
      type: 'array',
      items: openRequestSchema,
    },
  },
  required: ['bootId', 'seq', 'requests'],
  additionalProperties: false,
};

/**
 * Exact wire-compatible mirror of `sdk.contracts.toolProvider` (`maka.agent.ToolProvider@1`)
 * kept local so the bundled `host.js` does not pull in the full 3.7 MB SDK contracts catalog.
 */
export const STAGE_BROWSER_TOOL_PROVIDER_CONTRACT: Contract = {
  name: 'maka.agent.ToolProvider',
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      callTool: {
        mode: 'mutation',
        input: {
          $schema: 'https://json-schema.org/draft/2020-12/schema',
          title: 'AgentToolProviderCallInput',
          type: 'object',
          properties: {
            name: {
              type: 'string',
              minLength: 1,
            },
            arguments: true,
            sessionId: {
              type: 'string',
              minLength: 1,
            },
            workspacePath: {
              type: ['string', 'null'],
              default: null,
            },
          },
          additionalProperties: false,
          required: ['name', 'arguments', 'sessionId'],
        },
        output: {
          $schema: 'https://json-schema.org/draft/2020-12/schema',
          title: 'AgentToolProviderCallOutput',
          type: 'object',
          properties: {
            content: true,
            isError: {
              type: 'boolean',
              default: false,
            },
            images: {
              type: 'array',
              items: {
                $ref: '#/$defs/AgentToolProviderImage',
              },
            },
          },
          additionalProperties: false,
          required: ['content'],
          $defs: {
            AgentToolProviderImage: {
              type: 'object',
              properties: {
                data: {
                  type: 'string',
                  minLength: 1,
                },
                mimeType: {
                  type: 'string',
                  minLength: 1,
                },
                detail: {
                  anyOf: [
                    {
                      $ref: '#/$defs/ImageDetail',
                    },
                    {
                      type: 'null',
                    },
                  ],
                },
              },
              additionalProperties: false,
              required: ['data', 'mimeType'],
            },
            ImageDetail: {
              type: 'string',
              enum: ['auto', 'low', 'high', 'original'],
            },
          },
        },
        resources: {},
      },
      listTools: {
        mode: 'query',
        input: {
          $schema: 'https://json-schema.org/draft/2020-12/schema',
          title: 'AgentToolProviderListInput',
          type: 'object',
          additionalProperties: false,
        },
        output: {
          $schema: 'https://json-schema.org/draft/2020-12/schema',
          title: 'AgentToolProviderListOutput',
          type: 'object',
          properties: {
            tools: {
              type: 'array',
              items: {
                $ref: '#/$defs/AgentToolProviderTool',
              },
            },
          },
          additionalProperties: false,
          required: ['tools'],
          $defs: {
            AgentToolProviderTool: {
              type: 'object',
              properties: {
                name: {
                  type: 'string',
                  minLength: 1,
                },
                description: {
                  type: 'string',
                  minLength: 1,
                },
                inputSchema: true,
                nestable: {
                  type: 'boolean',
                  default: true,
                },
                parallel: {
                  type: 'boolean',
                  default: false,
                },
                presentation: {
                  type: ['string', 'null'],
                },
              },
              additionalProperties: false,
              required: ['name', 'description', 'inputSchema'],
            },
          },
        },
        resources: {},
      },
    },
  },
};

export const STAGE_BROWSER_CONTROL_CONTRACT: Contract = {
  name: STAGE_BROWSER_CONTROL_CONTRACT_NAME,
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      snapshot: {
        mode: 'query',
        input: {
          type: 'object',
          properties: {},
          required: [],
          additionalProperties: false,
        },
        output: snapshotOutputSchema,
        resources: {},
      },
      pollOpenRequests: {
        mode: 'query',
        input: {
          type: 'object',
          properties: {
            afterSeq: { type: 'integer', minimum: 0 },
            bootId: { type: 'string', minLength: 1, maxLength: 128 },
            timeoutMs: { type: 'integer', minimum: 0, maximum: 25000 },
          },
          required: ['afterSeq'],
          additionalProperties: false,
        },
        output: snapshotOutputSchema,
        resources: {},
      },
    },
  },
};
