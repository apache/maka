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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  resolveConversationHeaderWorkspace,
  resolveSessionWorkspaceCommands,
  shouldShowCurrentWorkspaceScope,
} from '../../../../plugins/agent/conversations/ui/botWorkspaceUi.ts';
import { sendReceiptFailure } from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import {
  canOpenTerminalSection,
  canOpenWorkspaceResource,
  canShowWorkspaceChangesCommand,
  filterLaunchpadStages,
  isCurrentTerminalInventory,
  isHumanOnlyTerminalScope,
  isLaunchpadWorkspaceAllowed,
  isPersonalTerminalForScope,
  pruneTerminalInventories,
  terminalInventoryKey,
  isWorkspaceStageContribution,
  parseStageUriTarget,
  resolveTerminalBackingSession,
  shouldDispatchFileToExtensionStage,
  WORKSPACE_FILES_PACKAGE_ID,
} from '../app/stage/launchpadCore.ts';

test('Bot header hides workspace label and files button/menu while keeping desktop stage toggle', () => {
  const openFiles = () => {};
  const opener = () => {};
  const stage = { open: false, toggle: () => {} };

  assert.deepEqual(
    resolveConversationHeaderWorkspace({
      isBotHeader: true,
      isTerminal: false,
      empty: false,
      workspace: '/Users/alice',
      files: openFiles,
      filesOpener: opener,
      stage,
    }),
    {
      workspace: undefined,
      files: undefined,
      filesOpener: undefined,
      stage,
    },
  );

  // Bot is a permanent session; keep desktop Stage toggle available even when empty.
  assert.deepEqual(
    resolveConversationHeaderWorkspace({
      isBotHeader: true,
      isTerminal: false,
      empty: true,
      workspace: '/Users/alice',
      files: openFiles,
      filesOpener: opener,
      stage,
    }),
    {
      workspace: undefined,
      files: undefined,
      filesOpener: undefined,
      stage,
    },
  );

  // Terminal TUI still hides Stage toggle for Bot.
  assert.deepEqual(
    resolveConversationHeaderWorkspace({
      isBotHeader: true,
      isTerminal: true,
      empty: false,
      workspace: '/Users/alice',
      files: openFiles,
      filesOpener: opener,
      stage,
    }),
    {
      workspace: undefined,
      files: undefined,
      filesOpener: undefined,
      stage: undefined,
    },
  );

  assert.deepEqual(
    resolveConversationHeaderWorkspace({
      isBotHeader: false,
      isTerminal: false,
      empty: false,
      workspace: '/Users/alice/project',
      files: openFiles,
      filesOpener: opener,
      stage,
    }),
    {
      workspace: '/Users/alice/project',
      files: openFiles,
      filesOpener: opener,
      stage,
    },
  );

  assert.equal(
    resolveConversationHeaderWorkspace({
      isBotHeader: false,
      isTerminal: true,
      empty: false,
      workspace: '/Users/alice/project',
      files: openFiles,
      filesOpener: opener,
      stage,
    }).stage,
    undefined,
  );
});

test('Bot session hides composer workspace picker, unavailable banner, and workspace/files commands', () => {
  assert.deepEqual(
    resolveSessionWorkspaceCommands({
      isBotSession: true,
      hasHandle: true,
      hasWorkspace: true,
      workspaceUnavailable: true,
    }),
    {
      hideComposerWorkspace: true,
      showWorkspaceUnavailableBanner: false,
      allowWorkspaceCommand: false,
      allowFilesCommand: false,
    },
  );

  assert.deepEqual(
    resolveSessionWorkspaceCommands({
      isBotSession: false,
      hasHandle: true,
      hasWorkspace: true,
      workspaceUnavailable: true,
    }),
    {
      hideComposerWorkspace: false,
      showWorkspaceUnavailableBanner: true,
      allowWorkspaceCommand: true,
      allowFilesCommand: true,
    },
  );
});

test('Sidebar scope picker omits Current workspace when Bot is selected', () => {
  assert.equal(shouldShowCurrentWorkspaceScope('bot-1', true), false);
  assert.equal(shouldShowCurrentWorkspaceScope(null, false), false);
  assert.equal(shouldShowCurrentWorkspaceScope('session-1', false), true);
});

test('workspace_unavailable send failure instructs Bot users to check home or restart Bot', () => {
  const receipt = {
    kind: 'recorded',
    outcome: {
      kind: 'returned',
      result: {
        kind: 'success',
        value: { kind: 'rejected', reason: 'workspace_unavailable' },
      },
    },
  };
  const botFailure = sendReceiptFailure(receipt, { isBot: true });
  assert.equal(botFailure?.retryable, true);
  assert.equal(
    botFailure?.detail.key,
    'Baka workspace is unavailable. Check your home folder or restart Baka, then retry.',
  );

  const regularFailure = sendReceiptFailure(receipt, { isBot: false });
  assert.equal(regularFailure?.retryable, true);
  assert.equal(regularFailure?.detail.key, 'Not sent. Choose a workspace, then retry.');
});

test('StageLaunchpad hides workspace/files/changes/terminals for Bot sessions while preserving plugin Stages', () => {
  assert.equal(isLaunchpadWorkspaceAllowed('bot-session-1', true), false);
  assert.equal(isLaunchpadWorkspaceAllowed(null, false), false);
  assert.equal(isLaunchpadWorkspaceAllowed('regular-session-1', false), true);
  assert.equal(isLaunchpadWorkspaceAllowed('regular-session-1'), true);

  const stages = [
    {
      id: 'files',
      declaration: { kind: 'stage', launchpad: true, order: 10 },
      instance: { package: { id: WORKSPACE_FILES_PACKAGE_ID } },
    },
    {
      id: 'changes',
      declaration: { kind: 'stage', launchpad: true, order: 20 },
      instance: { package: { id: WORKSPACE_FILES_PACKAGE_ID } },
    },
    {
      id: 'terminals',
      declaration: { kind: 'stage', launchpad: true, order: 30 },
      instance: { package: { id: WORKSPACE_FILES_PACKAGE_ID } },
    },
    {
      id: 'notes',
      declaration: { kind: 'stage', launchpad: true, order: 15 },
      instance: { package: { id: 'maka.notes' } },
    },
    {
      id: 'studio',
      declaration: { kind: 'stage', launchpad: true, order: 40 },
      instance: { package: { id: 'community.product-studio' } },
    },
    {
      id: 'artifacts',
      declaration: { kind: 'stage', launchpad: true, order: 50 },
      instance: { package: { id: 'community.open-artifacts' } },
    },
    {
      id: 'hidden-non-launchpad',
      declaration: { kind: 'stage', launchpad: false, order: 5 },
      instance: { package: { id: 'community.hidden' } },
    },
  ];

  // Bot session (hideWorkspaceTools = true) sees only plugin Stages, never workspace-files stages.
  const botStages = filterLaunchpadStages(
    stages,
    isLaunchpadWorkspaceAllowed('bot-session-1', true),
  );
  assert.deepEqual(
    botStages.map((s) => s.id),
    ['notes', 'studio', 'artifacts'],
  );

  // Regular session sees workspace-files stages + plugin Stages sorted by order.
  const regularStages = filterLaunchpadStages(
    stages,
    isLaunchpadWorkspaceAllowed('regular-session-1', false),
  );
  assert.deepEqual(
    regularStages.map((s) => s.id),
    ['files', 'notes', 'changes', 'terminals', 'studio', 'artifacts'],
  );
});

test('workspace resource boundary and show-changes command guard block hidden-workspace sessions', () => {
  const hideForBot = (sid) => sid === 'bot-session-1';
  const sessions = ['bot-session-1', 'regular-session-1'];

  // createResources boundary helpers: Bot session is blocked, regular session is allowed.
  assert.equal(canOpenWorkspaceResource('bot-session-1', hideForBot), false);
  assert.equal(canOpenWorkspaceResource(null, hideForBot), false);
  assert.equal(canOpenWorkspaceResource('regular-session-1', hideForBot), true);
  assert.equal(canOpenWorkspaceResource('regular-session-1'), true);

  // Command palette show-changes enabled guard blocks Bot, null, and unadmitted sessions.
  assert.equal(canShowWorkspaceChangesCommand('bot-session-1', sessions, hideForBot), false);
  assert.equal(canShowWorkspaceChangesCommand(null, sessions, hideForBot), false);
  assert.equal(canShowWorkspaceChangesCommand('unknown-session', sessions, hideForBot), false);
  assert.equal(canShowWorkspaceChangesCommand('regular-session-1', sessions, hideForBot), true);

  // Workspace-owned Stage identification blocks workspace-files contributions only.
  assert.equal(
    isWorkspaceStageContribution({ instance: { package: { id: WORKSPACE_FILES_PACKAGE_ID } } }),
    true,
  );
  assert.equal(
    isWorkspaceStageContribution({ instance: { package: { id: 'maka.notes' } } }),
    false,
  );

  // Baka .md file links and Markdown attachments must bypass stageForExtension and open via openFileRaw.
  assert.equal(shouldDispatchFileToExtensionStage(false, 'bot-session-1', hideForBot), false);
  assert.equal(shouldDispatchFileToExtensionStage(false, null, hideForBot), false);
  // Explicit line anchors always use the raw code viewer even for regular workspace sessions.
  assert.equal(shouldDispatchFileToExtensionStage(true, 'regular-session-1', hideForBot), false);
  // Regular workspace sessions without anchors continue dispatching .md files to extension stages.
  assert.equal(shouldDispatchFileToExtensionStage(false, 'regular-session-1', hideForBot), true);
});

test('parseStageUriTarget trims whitespace and lowercases URI scheme while preserving path and query case', () => {
  assert.deepEqual(parseStageUriTarget('  product-studio://project/alpha  '), {
    uri: 'product-studio://project/alpha',
    scheme: 'product-studio',
  });
  assert.deepEqual(parseStageUriTarget('\tNOTE://daily/2026-12-19\n'), {
    uri: 'note://daily/2026-12-19',
    scheme: 'note',
  });
  assert.deepEqual(parseStageUriTarget('  NOTE://Daily/MyNote-2026-12-19?Tab=Preview#SectionA  '), {
    uri: 'note://Daily/MyNote-2026-12-19?Tab=Preview#SectionA',
    scheme: 'note',
  });
  assert.deepEqual(parseStageUriTarget('artifact://canvas/123'), {
    uri: 'artifact://canvas/123',
    scheme: 'artifact',
  });
  assert.equal(parseStageUriTarget('   '), null);
  assert.equal(parseStageUriTarget('/Users/alice/report.md'), null);
  assert.equal(parseStageUriTarget('123:invalid-scheme'), null);
});

test('root-scoped human quick terminal enables isolated terminal in Bot and root scopes without exposing workspace tools', () => {
  const hideForBot = (sid) => sid === 'bot-session-1';
  const sessions = ['regular-session-1', 'bot-session-1'];

  assert.equal(isHumanOnlyTerminalScope('bot-session-1', true), true);
  assert.equal(isHumanOnlyTerminalScope(null, false), true);
  assert.equal(isHumanOnlyTerminalScope('regular-session-1', false), false);

  assert.equal(resolveTerminalBackingSession(null, sessions, hideForBot), 'bot-session-1');
  // Production Root scope has sessions() = [] and resolves backing from explicit botSession.
  assert.equal(
    resolveTerminalBackingSession(null, [], hideForBot, 'bot-session-1'),
    'bot-session-1',
  );
  // Root scope must never borrow a regular workspace session when no Bot session exists.
  assert.equal(resolveTerminalBackingSession(null, ['regular-session-1'], hideForBot), null);
  assert.equal(resolveTerminalBackingSession(null, [], hideForBot), null);
  // Remote roots hide human-only Quick terminal while keeping regular workspace terminals available.
  assert.equal(canOpenTerminalSection(null, 'bot-session-1', { localHost: false }), false);
  assert.equal(
    canOpenTerminalSection('bot-session-1', 'bot-session-1', {
      hideWorkspaceTools: true,
      localHost: false,
    }),
    false,
  );
  assert.equal(
    canOpenTerminalSection('regular-session-1', 'regular-session-1', {
      hideWorkspaceTools: false,
      localHost: false,
    }),
    true,
  );
  assert.equal(
    resolveTerminalBackingSession('bot-session-1', sessions, hideForBot),
    'bot-session-1',
  );
  assert.equal(
    resolveTerminalBackingSession('regular-session-1', sessions, hideForBot),
    'regular-session-1',
  );

  assert.equal(canOpenTerminalSection('bot-session-1', 'bot-session-1'), true);
  assert.equal(canOpenTerminalSection(null, 'bot-session-1'), true);
  assert.equal(canOpenTerminalSection(null, null), false);
  assert.equal(canOpenTerminalSection(null, ''), false);

  assert.equal(canOpenWorkspaceResource('bot-session-1', hideForBot), false);
  assert.equal(canOpenWorkspaceResource(null, hideForBot), false);

  const userOnlyPty = {
    initiator: 'user',
    ownership: { kind: 'local' },
    visibility: 'user',
    result: { mode: 'pty' },
  };
  const workspacePty = {
    initiator: 'user',
    ownership: { kind: 'local' },
    visibility: 'model',
    result: { mode: 'pty' },
  };
  const agentPty = {
    initiator: 'agent',
    ownership: { kind: 'local' },
    visibility: 'model',
    result: { mode: 'pty' },
  };

  assert.equal(isPersonalTerminalForScope(userOnlyPty, true), true);
  assert.equal(isPersonalTerminalForScope(workspacePty, true), false);
  assert.equal(isPersonalTerminalForScope(agentPty, true), false);

  assert.equal(isPersonalTerminalForScope(workspacePty, false), true);
  assert.equal(isPersonalTerminalForScope(userOnlyPty, false), false);
  assert.equal(isPersonalTerminalForScope(agentPty, false), false);
});

test('terminal inventories preserve human-only and workspace entries across session refreshes and match changed() lookup', () => {
  const inventories = new Map();
  const botHuman = { sessionId: 'bot-session-1', tag: 'bot-human' };
  const botWorkspace = { sessionId: 'bot-session-1', tag: 'bot-workspace' };
  const regularWorkspace = { sessionId: 'regular-session-1', tag: 'regular-workspace' };
  const removedWorkspace = { sessionId: 'deleted-session', tag: 'deleted-workspace' };

  inventories.set(terminalInventoryKey('bot-session-1', true), botHuman);
  inventories.set(terminalInventoryKey('bot-session-1', false), botWorkspace);
  inventories.set(terminalInventoryKey('regular-session-1', false), regularWorkspace);
  inventories.set(terminalInventoryKey('deleted-session', false), removedWorkspace);

  assert.equal(isCurrentTerminalInventory(inventories, 'bot-session-1', true, botHuman), true);
  assert.equal(isCurrentTerminalInventory(inventories, 'bot-session-1', true, botWorkspace), false);
  assert.equal(isCurrentTerminalInventory(inventories, 'bot-session-1', false, botWorkspace), true);

  pruneTerminalInventories(inventories, new Set(['bot-session-1', 'regular-session-1']));
  assert.equal(inventories.has(terminalInventoryKey('bot-session-1', true)), true);
  assert.equal(inventories.has(terminalInventoryKey('bot-session-1', false)), true);
  assert.equal(inventories.has(terminalInventoryKey('regular-session-1', false)), true);
  assert.equal(inventories.has(terminalInventoryKey('deleted-session', false)), false);
  assert.equal(isCurrentTerminalInventory(inventories, 'bot-session-1', true, botHuman), true);
});
