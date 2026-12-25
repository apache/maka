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
import { managementCommands } from '../../../../plugins/agent/conversations/managementCommands';
import * as conversationsUi from '../../../../plugins/agent/conversations/ui/index';
import * as composerUi from '../../../../plugins/agent/composer/ui/index';
import * as workspaceFilesUi from '../../../../plugins/workspace/workspace-files/ui/index';
import * as notesUi from '../../../../plugins/application/notes/ui/index';
import { localizedTitle } from '../../../../plugins/shared/manifest-i18n';
import * as settingsUi from '../../../../plugins/settings/settings/ui';
import { webHostRuntime } from './webHost';

const text = (fallback: string) => ({ fallback });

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
      {
        instance: ['workbench-ui'],
        path: ['workbench-ui'],
        package: { id: 'maka.workbench', revision: 'sha256-web-workbench' },
        presentation: {
          displayName: 'Maka',
          icon: 'maka',
          description: 'Compose the Maka workbench layout from UI contributions.',
        },
        configuration: {
          navigation: { path: ['conversations-ui'], id: 'navigation' },
          session: { path: ['conversations-ui'], id: 'session' },
          preview: { path: ['conversations-ui'], id: 'preview' },
          rooms: { path: ['conversations-ui'], id: 'rooms' },
          settings: { path: ['settings-ui'], id: 'Settings' },
        },
        module: 'app/App.js',
        definitionBasis: 'web-workbench-v1',
        bindingBasis: 'web-workbench-v1',
        imports: {},
        contributions: {
          root: { kind: 'root' },
          quickTools: { kind: 'settings', title: text('Quick tools') },
        },
      },
      {
        instance: ['conversations-ui'],
        path: ['conversations-ui'],
        package: { id: 'maka.conversations', revision: 'sha256-web-conversations' },
        presentation: {
          displayName: 'Conversations',
          icon: 'maka',
          description: 'Browse conversations, inspect history and coordinate session tasks.',
        },
        configuration: {
          composer: { path: ['composer-ui'], id: 'composer' },
          workspace: { path: ['workspace-files-ui'], id: 'workspace' },
          settings: { path: ['settings-ui'], id: 'Settings' },
        },
        module: 'ui/index.js',
        definitionBasis: 'web-conversations-v1',
        bindingBasis: 'web-conversations-v1',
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
        contributions: {
          rooms: { kind: 'view', contract: 'maka.conversations.rooms' },
          navigation: { kind: 'view', contract: 'maka.conversations.navigation' },
          session: { kind: 'view', contract: 'maka.conversations.session' },
          preview: { kind: 'view', contract: 'maka.conversations.preview' },
          commands: { kind: 'command', title: text('Commands') },
          browse: { kind: 'command', title: text('Browse sessions') },
          sessions: {
            kind: 'command',
            title: text('Sessions'),
            description: text('Resume a conversation'),
            order: 10,
            shortcut: 'mod+o',
            trigger: 'resume',
          },
          find: {
            kind: 'command',
            title: text('Find in conversation'),
            description: text('Search the messages in this conversation'),
            order: 15,
            trigger: 'find',
          },
          new: {
            kind: 'command',
            title: text('New conversation'),
            description: text('A fresh start in your workspace'),
            order: 20,
            shortcut: 'mod+n',
            trigger: 'new',
          },
          bot: {
            kind: 'command',
            title: text('Open Baka'),
            description: text('Your persistent Baka conversation, created on first use'),
            order: 25,
            trigger: 'bot',
          },
          workspace: {
            kind: 'command',
            title: text('Choose workspace'),
            description: text('Start a conversation in another folder'),
            order: 30,
            trigger: 'workspace',
          },
          models: {
            kind: 'command',
            title: text('Models'),
            description: text('Choose the model for this conversation'),
            order: 40,
            shortcut: 'mod+g',
            trigger: 'model',
          },
          settings: {
            kind: 'command',
            title: text('Connections & models'),
            description: text('Add connections, API keys and models'),
            order: 50,
            trigger: 'settings',
          },
          ...managementCommands,
          files: {
            kind: 'command',
            title: text('Files'),
            description: text('Browse workspace files and current changes'),
            order: 60,
            trigger: 'files',
          },
          goal: {
            kind: 'command',
            title: text('Goal'),
            description: text('Manage a Goal, or start one with /goal followed by an objective'),
            order: 65,
            trigger: 'goal',
            takesArgument: true,
          },
          compact: {
            kind: 'command',
            title: text('Compact conversation'),
            description: text('Summarize context for the next request'),
            order: 70,
            trigger: 'compact',
            takesArgument: true,
          },
          copy: {
            kind: 'command',
            title: localizedTitle('Copy reply'),
            description: localizedTitle('Copy the latest reply or use /copy N to count back'),
            order: 75,
            trigger: 'copy',
            takesArgument: true,
          },
          latest: {
            kind: 'command',
            title: text('Jump to latest'),
            description: text('Return to the newest messages'),
            order: 80,
            shortcut: 'mod+l',
            trigger: 'latest',
          },
          'history-focus': {
            kind: 'command',
            title: text('Focus conversation'),
            description: text('Scroll the whole conversation'),
            order: 90,
            shortcut: 'alt+up',
            trigger: 'history',
          },
          'activity-focus': {
            kind: 'command',
            title: text('Focus activity'),
            description: text('Read this turn’s independent activity panel'),
            order: 100,
            shortcut: 'alt+down',
            trigger: 'activity',
          },
          queue: {
            kind: 'command',
            title: text('Add to queue'),
            description: text('Send the current draft after this turn'),
            order: 105,
          },
          stop: {
            kind: 'command',
            title: text('Stop'),
            description: text('Cancel the current run'),
            order: 110,
            hint: { fallback: 'Esc' },
            trigger: 'stop',
          },
        },
      },
      {
        instance: ['composer-ui'],
        path: ['composer-ui'],
        package: { id: 'maka.composer', revision: 'sha256-web-composer' },
        presentation: {
          displayName: 'Composer',
          icon: 'edit',
          description: 'Compose messages with skills, files, images and session controls.',
        },
        configuration: {},
        module: 'ui/index.js',
        definitionBasis: 'web-composer-v1',
        bindingBasis: 'web-composer-v1',
        imports: {},
        contributions: {
          composer: { kind: 'view', contract: 'maka.composer' },
        },
      },
      {
        instance: ['workspace-files-ui'],
        path: ['workspace-files-ui'],
        package: { id: 'maka.agent.workspace-files', revision: 'sha256-web-workspace-files' },
        presentation: {
          displayName: 'Workspace files',
          icon: 'folder',
          description: 'Read and modify files within granted workspace access.',
        },
        configuration: {},
        module: 'ui/index.js',
        definitionBasis: 'web-workspace-files-v1',
        bindingBasis: 'web-workspace-files-v1',
        imports: {
          agent: 1,
          terminal: 1,
        },
        contributions: {
          workspace: { kind: 'view', contract: 'maka.workspace.preview' },
          terminals: {
            kind: 'stage',
            title: text('Terminal'),
            icon: 'terminal',
            order: 20,
            singleton: true,
            launchpad: true,
          },
          'agent-terminals': {
            kind: 'stage',
            title: text('Agent commands'),
            icon: 'app',
            order: 30,
            singleton: true,
            launchpad: true,
          },
          changes: {
            kind: 'stage',
            title: text('Changes'),
            icon: 'diff',
            order: 40,
            singleton: true,
            launchpad: true,
          },
          files: {
            kind: 'stage',
            title: text('Files'),
            icon: 'folder',
            order: 50,
            singleton: true,
            launchpad: true,
          },
          'show-changes': {
            kind: 'command',
            title: text('Changes'),
            description: text('Show the files changed in this workspace'),
          },
          glob: { kind: 'tool_renderer', presentation: 'maka.workspace.Files@1/glob' },
          grep: { kind: 'tool_renderer', presentation: 'maka.workspace.Files@1/grep' },
        },
      },
      {
        instance: ['notes-ui'],
        path: ['notes-ui'],
        package: { id: 'maka.notes', revision: 'sha256-web-notes' },
        presentation: {
          displayName: 'Notes',
          icon: 'note',
          description:
            'Agent-native live documents with rich media, interactive blocks, and workspace Markdown unification.',
        },
        configuration: {},
        module: 'ui/index.js',
        definitionBasis: 'web-notes-v1',
        bindingBasis: 'web-notes-v1',
        imports: {
          agent: 1,
          notes: 1,
        },
        contributions: {
          notes: {
            kind: 'stage',
            title: text('Notes'),
            icon: 'note',
            shortcut: 'shift+mod+n',
            order: 15,
            singleton: false,
            launchpad: true,
            schemes: ['note'],
            extensions: ['.md', '.markdown'],
          },
          'open-notes': {
            kind: 'command',
            title: text('Notes'),
            description: text('Open live notes in the right stage'),
          },
          storage: {
            kind: 'view',
            contract: 'maka.storage.plugin',
          },
          'note-list': {
            kind: 'tool_renderer',
            presentation: 'maka.notes.Notes@1/list',
            title: localizedTitle('List notes'),
            icon: 'note',
          },
          'note-search': {
            kind: 'tool_renderer',
            presentation: 'maka.notes.Notes@1/search',
            title: localizedTitle('List notes'),
            icon: 'search',
          },
          'note-read': {
            kind: 'tool_renderer',
            presentation: 'maka.notes.Notes@1/read',
            title: localizedTitle('Read note'),
            icon: 'note',
          },
          'note-write': {
            kind: 'tool_renderer',
            presentation: 'maka.notes.Notes@1/write',
            title: localizedTitle('Write note'),
            icon: 'note',
          },
          'note-patch': {
            kind: 'tool_renderer',
            presentation: 'maka.notes.Notes@1/applyPatch',
            title: localizedTitle('Write note'),
            icon: 'note',
          },
        },
      },
      {
        instance: ['settings-ui'],
        path: ['settings-ui'],
        package: { id: 'maka.agent.settings', revision: 'sha256-web-settings' },
        presentation: {
          displayName: 'Settings',
          icon: 'settings',
          description: 'Configure connections, models, preferences and installed UI.',
        },
        configuration: {},
        module: 'ui.js',
        definitionBasis: 'web-settings-v1',
        bindingBasis: 'web-settings-v1',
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
        contributions: {
          Settings: { kind: 'view', contract: 'maka.settings' },
          general: { kind: 'settings', title: text('General') },
          dictation: { kind: 'settings', title: localizedTitle('Dictation') },
          connections: { kind: 'settings', title: text('Models') },
          memory: { kind: 'settings', title: text('Memory') },
          roles: { kind: 'settings', title: text('Roles') },
          skills: { kind: 'settings', title: text('Skills') },
          mcp: { kind: 'settings', title: text('MCP servers') },
          'web-search': { kind: 'settings', title: text('Web search') },
          channels: { kind: 'settings', title: text('Channels') },
          network: { kind: 'settings', title: text('Network') },
          storage: { kind: 'settings', title: text('Storage') },
          imports: { kind: 'settings', title: localizedTitle('Import') },
          'system-permissions': { kind: 'settings', title: text('System permissions') },
          'remote-access': { kind: 'settings', title: text('Remote Access') },
          plugins: { kind: 'settings', title: text('Plugins') },
          appearanceTextSize: { kind: 'command', title: text('Change text size') },
          uiScaleReset: {
            kind: 'command',
            title: text('Reset interface scale to 100%'),
            description: text('Interface scale'),
            order: 0,
            shortcut: 'mod+alt+0',
            trigger: 'reset-scale',
          },
        },
      },
    ],
  };
}

let installed = false;

export function installWebWorkbenchModules() {
  if (installed) return;
  installed = true;
  webHostRuntime.registerUiModule('maka.workbench', async () => workbenchUi);
  webHostRuntime.registerUiModule('maka.conversations', async () => conversationsUi);
  webHostRuntime.registerUiModule('maka.composer', async () => composerUi);
  webHostRuntime.registerUiModule('maka.agent.workspace-files', async () => workspaceFilesUi);
  webHostRuntime.registerUiModule('maka.notes', async () => notesUi);
  webHostRuntime.registerUiModule('maka.agent.settings', async () => settingsUi);
  webHostRuntime.setUiCatalogProvider(buildWebUiCatalog);
}
