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

import workbenchPackage from '../../workbench/package';
import conversationsPackage from '../../../../plugins/agent/conversations/package';
import composerPackage from '../../../../plugins/agent/composer/package';
import workspaceFilesPackage from '../../../../plugins/workspace/workspace-files/package';
import notesPackage from '../../../../plugins/application/notes/package';
import settingsPackage from '../../../../plugins/settings/settings/package';

interface UiPackageManifestLike {
  readonly id: string;
  readonly displayName: string;
  readonly icon: string;
  readonly description: string;
  readonly application?: {
    readonly ui?: {
      readonly module: string;
      readonly contributions?: Readonly<Record<string, unknown>>;
    };
  };
}

export const WEB_UI_PACKAGES = {
  workbench: workbenchPackage,
  conversations: conversationsPackage,
  composer: composerPackage,
  workspaceFiles: workspaceFilesPackage,
  notes: notesPackage,
  settings: settingsPackage,
} as const satisfies Record<string, UiPackageManifestLike>;

export type WebUiPackageKey = keyof typeof WEB_UI_PACKAGES;

function webUiInstance(options: {
  readonly id: string;
  readonly revision: string;
  readonly basis: string;
  readonly pkg: UiPackageManifestLike;
  readonly configuration: Record<string, unknown>;
  readonly imports: Record<string, number>;
}) {
  const ui = options.pkg.application?.ui;
  if (!ui) {
    throw new Error(`Web catalog package ${options.pkg.id} is missing application.ui declaration.`);
  }
  return {
    instance: [options.id],
    path: [options.id],
    package: { id: options.pkg.id, revision: options.revision },
    presentation: {
      displayName: options.pkg.displayName,
      icon: options.pkg.icon,
      description: options.pkg.description,
    },
    configuration: options.configuration,
    module: ui.module,
    definitionBasis: options.basis,
    bindingBasis: options.basis,
    imports: options.imports,
    contributions: ui.contributions ?? {},
  };
}

export function buildWebUiCatalog() {
  const source = {
    stateDomain: 'web',
    deployment: 'web-workbench',
    revision: 1,
  };
  return {
    source,
    ui: {
      instance: ['workbench-ui'],
      id: 'root',
    },
    instances: [
      webUiInstance({
        id: 'workbench-ui',
        revision: 'sha256-web-workbench',
        basis: 'web-workbench-v1',
        pkg: WEB_UI_PACKAGES.workbench,
        configuration: {
          navigation: { path: ['conversations-ui'], id: 'navigation' },
          session: { path: ['conversations-ui'], id: 'session' },
          preview: { path: ['conversations-ui'], id: 'preview' },
          rooms: { path: ['conversations-ui'], id: 'rooms' },
          settings: { path: ['settings-ui'], id: 'Settings' },
        },
        imports: {},
      }),
      webUiInstance({
        id: 'conversations-ui',
        revision: 'sha256-web-conversations',
        basis: 'web-conversations-v1',
        pkg: WEB_UI_PACKAGES.conversations,
        configuration: {
          composer: { path: ['composer-ui'], id: 'composer' },
          workspace: { path: ['workspace-files-ui'], id: 'workspace' },
          settings: { path: ['settings-ui'], id: 'Settings' },
        },
        imports: {
          agent: 1,
          settings: 1,
          authentication: 1,
          setup: 1,
          skills: 1,
          web: 1,
          terminal: 1,
          management: 1,
          receipts: 1,
        },
      }),
      webUiInstance({
        id: 'composer-ui',
        revision: 'sha256-web-composer',
        basis: 'web-composer-v1',
        pkg: WEB_UI_PACKAGES.composer,
        configuration: {},
        imports: {},
      }),
      webUiInstance({
        id: 'workspace-files-ui',
        revision: 'sha256-web-workspace-files',
        basis: 'web-workspace-files-v1',
        pkg: WEB_UI_PACKAGES.workspaceFiles,
        configuration: {},
        imports: {
          agent: 1,
          terminal: 1,
        },
      }),
      webUiInstance({
        id: 'notes-ui',
        revision: 'sha256-web-notes',
        basis: 'web-notes-v1',
        pkg: WEB_UI_PACKAGES.notes,
        configuration: {},
        imports: {
          agent: 1,
          notes: 1,
        },
      }),
      webUiInstance({
        id: 'settings-ui',
        revision: 'sha256-web-settings',
        basis: 'web-settings-v1',
        pkg: WEB_UI_PACKAGES.settings,
        configuration: {},
        imports: {
          settings: 1,
          authentication: 1,
          setup: 1,
          agent: 1,
          skills: 1,
          web: 1,
          management: 1,
          receipts: 1,
        },
      }),
    ],
  };
}
