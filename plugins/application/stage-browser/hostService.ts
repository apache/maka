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
import {
  type BrowserOpenToolArgs,
  type BrowserPollInput,
  STAGE_BROWSER_CONTROL_CONTRACT,
  STAGE_BROWSER_OPEN_PRESENTATION,
  STAGE_BROWSER_OPEN_TOOL_NAME,
} from './contract.ts';
import { BrowserOpenQueue, sanitizeSessionId } from './openQueue.ts';

export interface CallToolInput {
  readonly name: string;
  readonly arguments: unknown;
  readonly sessionId: string;
  readonly workspacePath?: string | null;
}

export const BROWSER_OPEN_INPUT_SCHEMA = {
  type: 'object',
  properties: {
    url: {
      type: 'string',
      minLength: 1,
      maxLength: 4096,
      description: "The http:// or https:// URL to open in Maka's built-in Stage Browser.",
    },
    title: {
      type: 'string',
      maxLength: 256,
      description: 'Optional display title for the browser tab.',
    },
    newTab: {
      type: 'boolean',
      description:
        'Set true to force opening in a new browser tab instead of reusing an existing match or blank tab.',
    },
  },
  required: ['url'],
  additionalProperties: false,
};

export function createStageBrowserHostController(
  toolProviderContract: Contract,
  options?: { readonly bootId?: string },
) {
  const queue = new BrowserOpenQueue(options);

  return {
    exports: {
      tools: {
        contract: toolProviderContract,
        service: {
          async listTools() {
            return {
              tools: [
                {
                  name: STAGE_BROWSER_OPEN_TOOL_NAME,
                  description:
                    "Open an http:// or https:// webpage (such as a local dev server or documentation page) in Maka's built-in Stage Browser pane.",
                  inputSchema: BROWSER_OPEN_INPUT_SCHEMA,
                  nestable: true,
                  parallel: false,
                  presentation: STAGE_BROWSER_OPEN_PRESENTATION,
                },
              ],
            };
          },
          async callTool(input: CallToolInput) {
            if (input.name !== STAGE_BROWSER_OPEN_TOOL_NAME) {
              return {
                content: {
                  ok: false,
                  error: `Unknown tool: ${input.name}`,
                },
                isError: true,
              };
            }

            const args =
              input.arguments && typeof input.arguments === 'object'
                ? (input.arguments as Partial<BrowserOpenToolArgs>)
                : {};
            const rawUrl = typeof args.url === 'string' ? args.url : '';
            const result = queue.enqueue({
              url: rawUrl,
              title: typeof args.title === 'string' ? args.title : undefined,
              newTab: Boolean(args.newTab),
              sessionId: sanitizeSessionId(input.sessionId),
            });

            if (!result.ok) {
              return {
                content: {
                  ok: false,
                  reason: result.reason,
                  error:
                    'Only explicit http:// or https:// URLs without embedded credentials or control characters are allowed.',
                },
                isError: true,
              };
            }

            return {
              content: {
                ok: true,
                seq: result.request.seq,
                url: result.request.url,
                ...(result.request.title ? { title: result.request.title } : {}),
                newTab: result.request.newTab,
                openedInStage: result.deliveredToActiveUi,
                ...(!result.deliveredToActiveUi ? { queued: true } : {}),
              },
              isError: false,
            };
          },
        },
      },
      control: {
        contract: STAGE_BROWSER_CONTROL_CONTRACT,
        service: {
          async snapshot() {
            return queue.snapshot();
          },
          async pollOpenRequests(input: BrowserPollInput) {
            return queue.poll(input.afterSeq, input.timeoutMs, input.bootId);
          },
        },
      },
    },
    close() {
      queue.close();
    },
  };
}
