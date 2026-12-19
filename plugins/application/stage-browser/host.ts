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

import { STAGE_BROWSER_TOOL_PROVIDER_CONTRACT } from './contract.ts';
import { createStageBrowserHostController } from './hostService.ts';

let activeController: ReturnType<typeof createStageBrowserHostController> | null = null;

export async function activate() {
  activeController?.close();
  activeController = createStageBrowserHostController(STAGE_BROWSER_TOOL_PROVIDER_CONTRACT);
  return activeController.exports;
}

export async function close() {
  activeController?.close();
  activeController = null;
}
