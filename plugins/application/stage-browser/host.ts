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

import {
  type BrowserWatchInput,
  STAGE_BROWSER_CONTROL_CONTRACT,
  STAGE_BROWSER_TOOL_PROVIDER_CONTRACT,
} from './contract.ts';
import {
  type CallToolInput,
  createStageBrowserHostController,
  type StageBrowserRequestContext,
} from './hostService.ts';

type StageBrowserHostController = ReturnType<typeof createStageBrowserHostController>;

let activeController: StageBrowserHostController | null = null;

function requireActiveController(): StageBrowserHostController {
  if (!activeController) {
    throw new Error('stage_browser_not_active');
  }
  return activeController;
}

export async function activate() {
  const previous = activeController;
  activeController = null;
  previous?.close();
  activeController = createStageBrowserHostController();
  return {
    tools: {
      contract: STAGE_BROWSER_TOOL_PROVIDER_CONTRACT,
      service: ['toolsService'],
    },
    control: {
      contract: STAGE_BROWSER_CONTROL_CONTRACT,
      service: ['controlService'],
    },
  };
}

export async function deactivate(): Promise<void> {
  const current = activeController;
  activeController = null;
  current?.close();
}

export async function close(): Promise<void> {
  await deactivate();
}

export const toolsService = {
  listTools() {
    return requireActiveController().toolsService.listTools();
  },
  callTool(input: CallToolInput) {
    return requireActiveController().toolsService.callTool(input);
  },
};

export const controlService = {
  snapshot() {
    return requireActiveController().controlService.snapshot();
  },
  watchOpenRequests(
    input: BrowserWatchInput | undefined,
    observation?: unknown,
    context?: StageBrowserRequestContext,
  ) {
    return requireActiveController().controlService.watchOpenRequests(input, observation, context);
  },
};
