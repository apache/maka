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

import * as workbenchUi from '../../workbench/app/App';
import * as conversationsUi from '../../../../plugins/agent/conversations/ui/index';
import * as composerUi from '../../../../plugins/agent/composer/ui/index';
import * as workspaceFilesUi from '../../../../plugins/workspace/workspace-files/ui/index';
import * as notesUi from '../../../../plugins/application/notes/ui/index';
import * as settingsUi from '../../../../plugins/settings/settings/ui';
import { buildWebUiCatalog, WEB_UI_PACKAGES, type WebUiPackageKey } from './webCatalogManifest';
import { webHostRuntime } from './webHost';

export { buildWebUiCatalog };

const WEB_UI_MODULE_LOADERS: Record<WebUiPackageKey, () => Promise<unknown>> = {
  workbench: async () => workbenchUi,
  conversations: async () => conversationsUi,
  composer: async () => composerUi,
  workspaceFiles: async () => workspaceFilesUi,
  notes: async () => notesUi,
  settings: async () => settingsUi,
};

let installed = false;

export function installWebWorkbenchModules() {
  if (installed) return;
  installed = true;
  for (const key of Object.keys(WEB_UI_PACKAGES) as WebUiPackageKey[]) {
    webHostRuntime.registerUiModule(WEB_UI_PACKAGES[key].id, WEB_UI_MODULE_LOADERS[key]);
  }
  webHostRuntime.setUiCatalogProvider(buildWebUiCatalog);
}
