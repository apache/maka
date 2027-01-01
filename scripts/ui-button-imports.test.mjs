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
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import {
  findLegacyUiViolations,
  findStaleLegacyAllowlistEntries,
  findViolations,
  hasBareButtonImport,
  hasLegacyWorkbenchUiImport,
  isLegacyUiGuardedFile,
  LEGACY_SETTINGS_UI_ALLOWED,
} from './ui-button-imports.mjs';

test('ignores comments, strings, templates, JSX text, and type-only imports while catching real value imports', () => {
  assert.equal(hasBareButtonImport("// import { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("/* import { Button } from 'nsh/base'; */"), false);
  assert.equal(hasBareButtonImport('const sample = "import { Button } from \'nsh/base\'";'), false);
  assert.equal(
    hasBareButtonImport("const sample = `\nimport { Button } from 'nsh/base';\n`;"),
    false,
  );
  assert.equal(
    hasBareButtonImport(
      'export const X = () => <Text>\nimport { Button } from "nsh/base";\n</Text>;',
    ),
    false,
  );
  assert.equal(hasBareButtonImport("import type { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { type Button, Input } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { Input, Select } from 'nsh/base';"), false);

  assert.equal(hasBareButtonImport("import { /* press */ Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("import { Input, Button as RawBtn } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("import Base, { Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("const re = /'/;\nimport { Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("const re = /`/;\nimport { Button } from 'nsh/base';"), true);

  // Real repo file containing a regex literal with a backtick (skillMessageCore.ts).
  const skillMsg = readFileSync(
    fileURLToPath(new URL('../products/maka/workbench/app/skillMessageCore.ts', import.meta.url)),
    'utf8',
  );
  assert.equal(hasBareButtonImport(skillMsg), false);
  assert.equal(hasBareButtonImport(skillMsg + "\nimport { Button } from 'nsh/base';\n"), true);
});

test('allows packages/maka-ui/src/components/Button.tsx while flagging bare Button imports elsewhere in packages/maka-ui/src', () => {
  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-button-imports-'));
  try {
    mkdirSync(join(dir, 'packages/maka-ui/src/components'), { recursive: true });
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/Button.tsx'),
      "import { Button as BaseButton } from 'nsh/base';\nexport const X = BaseButton;\n",
    );
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/Bad.tsx'),
      "import { Button } from 'nsh/base';\nexport const Y = Button;\n",
    );
    assert.deepEqual(findViolations(dir), ['packages/maka-ui/src/components/Bad.tsx']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('detects legacy workbench/app/ui.tsx imports in guarded Settings and plugin settings domains', () => {
  assert.equal(isLegacyUiGuardedFile('plugins/application/channel-slack/ui/Settings.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/screenshot/settings.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/demo/ui/ExtraSettingsCard.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/demo/ui/settings/Row.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/settings/settings/ui.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/shared/ChannelSettingsKit.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/NewFeatureSettings.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/SettingsPreset.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/SettingsPage.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/ConnectionForm.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/CommunityPlugins.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/screenshot/ui.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/quick-qa/ui/panel.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('plugins/application/quick-notes/ui/capturePanel.tsx'), true);
  assert.equal(
    isLegacyUiGuardedFile('plugins/workspace/workspace-files/ui/SearchCapture.tsx'),
    true,
  );
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/App.tsx'), true);
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/ui.tsx'), false);
  assert.equal(
    isLegacyUiGuardedFile('products/maka/workbench/tests/fixtures/whats-new.tsx'),
    false,
  );

  assert.equal(
    hasLegacyWorkbenchUiImport(
      "import { C } from './ui';\nexport const x = C;",
      'products/maka/workbench/app/NewFeatureSettings.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      "import { Button } from '../../../../products/maka/workbench/app/ui.tsx';\nexport const x = Button;",
      'plugins/application/channel-slack/ui/Settings.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      "export * from './ui';",
      'products/maka/workbench/app/NewFeatureSettings.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      "export { Button } from '../../../../products/maka/workbench/app/ui.tsx';",
      'plugins/application/demo/ui/ExtraSettingsCard.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      "export const loadUi = () => import('./ui');",
      'products/maka/workbench/app/NewFeatureSettings.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      'export const loadUi = () => import(`../../../../../products/maka/workbench/app/ui.tsx`);',
      'plugins/application/demo/ui/settings/Row.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      "export {\n  Button,\n  C,\n} from './ui';",
      'products/maka/workbench/app/NewFeatureSettings.tsx',
    ),
    true,
  );
  assert.equal(
    hasLegacyWorkbenchUiImport(
      [
        "// import { C } from './ui';",
        "// export * from './ui';",
        'const sample1 = "import(\'./ui\')";',
        'const sample2 = "export * from \'./ui\'";',
        'export const X = () => <Text>import("./ui")</Text>;',
        "import { useResolvedTheme } from '@maka-agent/ui';",
        'export const x = useResolvedTheme;',
      ].join('\n'),
      'products/maka/workbench/app/NewFeatureSettings.tsx',
    ),
    false,
  );

  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-legacy-ratchet-'));
  try {
    mkdirSync(join(dir, 'plugins/application/demo'), { recursive: true });
    mkdirSync(join(dir, 'products/maka/workbench/app'), { recursive: true });
    writeFileSync(
      join(dir, 'plugins/application/demo/settings.tsx'),
      "import { C } from '../../../products/maka/workbench/app/ui';\nexport const X = C;\n",
    );
    writeFileSync(
      join(dir, 'products/maka/workbench/app/FreshSettings.tsx'),
      "import { Button } from './ui';\nexport const Y = Button;\n",
    );
    writeFileSync(
      join(dir, 'products/maka/workbench/app/CleanSettings.tsx'),
      "import { Button } from '@maka-agent/ui';\nexport const Z = Button;\n",
    );
    assert.deepEqual(findLegacyUiViolations(dir).sort(), [
      'plugins/application/demo/settings.tsx',
      'products/maka/workbench/app/FreshSettings.tsx',
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Wave 3 ratchet guards stage-browser and all migrated Dialog/Prompt/Theme/Account/Update modules', () => {
  for (const guarded of [
    'plugins/application/stage-browser/ui/BrowserStageView.tsx',
    'plugins/application/stage-browser/ui/BrowserToolCard.tsx',
    'products/maka/workbench/app/ModalDialog.tsx',
    'products/maka/workbench/app/GoalDialog.tsx',
    'products/maka/workbench/app/DesktopLeaseDialog.tsx',
    'products/maka/workbench/app/ProjectMcpConsent.tsx',
    'products/maka/workbench/app/FormRequest.tsx',
    'products/maka/workbench/app/ThemeEditor.tsx',
    'products/maka/workbench/app/ThemeSpecimen.tsx',
    'products/maka/workbench/app/UsageLimits.tsx',
    'products/maka/workbench/app/WhatsNew.tsx',
    'products/maka/workbench/app/SidebarUpdateButton.tsx',
    'products/maka/workbench/app/UpdateCountdownBanner.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 4 ratchet guards viewers/**, floating/**, and all migrated Media/Terminal/Find/Startup modules', () => {
  for (const guarded of [
    'products/maka/workbench/app/viewers/CsvTableView.tsx',
    'products/maka/workbench/app/viewers/DocxDocumentView.tsx',
    'products/maka/workbench/app/viewers/MediaViewer.tsx',
    'products/maka/workbench/app/viewers/PdfSelectionAsk.tsx',
    'products/maka/workbench/app/viewers/PdfViewer.tsx',
    'products/maka/workbench/app/viewers/PreviewTable.tsx',
    'products/maka/workbench/app/viewers/SelectionAsk.tsx',
    'products/maka/workbench/app/viewers/SpreadsheetView.tsx',
    'products/maka/workbench/app/viewers/TableAsk.tsx',
    'products/maka/workbench/app/viewers/FutureViewer.tsx',
    'products/maka/workbench/app/floating/BakaCapsuleWindow.tsx',
    'products/maka/workbench/app/floating/FloatingOutbox.tsx',
    'products/maka/workbench/app/floating/RelayBar.tsx',
    'products/maka/workbench/app/floating/FutureOverlay.tsx',
    'products/maka/workbench/app/Bootstrap.tsx',
    'products/maka/workbench/app/StartupProgressEntry.tsx',
    'products/maka/workbench/app/TokenCount.tsx',
    'products/maka/workbench/app/SidebarFoldRow.tsx',
    'products/maka/workbench/app/CompactionDivider.tsx',
    'products/maka/workbench/app/FileDropHint.tsx',
    'products/maka/workbench/app/ImageThumbnail.tsx',
    'products/maka/workbench/app/ImageViewer.tsx',
    'products/maka/workbench/app/MarkdownImage.tsx',
    'products/maka/workbench/app/MermaidView.tsx',
    'products/maka/workbench/app/MirrorBrowser.tsx',
    'products/maka/workbench/app/ToolImage.tsx',
    'products/maka/workbench/app/VideoViewCard.tsx',
    'products/maka/workbench/app/SelectionToolbar.tsx',
    'products/maka/workbench/app/ConversationFindBar.tsx',
    'products/maka/workbench/app/TerminalFindBar.tsx',
    'products/maka/workbench/app/TerminalInterrupt.tsx',
    'products/maka/workbench/app/Terminal.tsx',
    'products/maka/workbench/app/Terminals.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 5 ratchet guards complete notes/**, web-nsh/**, and migrated Workbench leaf primitives', () => {
  for (const guarded of [
    'plugins/application/notes/ui/editorTheme.ts',
    'plugins/application/notes/ui/NotesBubbleMenu.tsx',
    'plugins/application/notes/ui/NotesOutlinePanel.tsx',
    'plugins/application/notes/ui/NotesReviewBar.tsx',
    'plugins/application/notes/ui/NotesSidebar.tsx',
    'plugins/application/notes/ui/NotesStageView.tsx',
    'plugins/application/notes/ui/NotesStorageView.tsx',
    'plugins/application/notes/ui/NotesTasksView.tsx',
    'plugins/application/notes/ui/NotesToolCard.tsx',
    'plugins/application/notes/ui/blocks/CalloutBlockView.tsx',
    'plugins/application/notes/ui/blocks/CanvasBlockView.tsx',
    'plugins/application/notes/ui/blocks/CodeRefBlockView.tsx',
    'plugins/application/notes/ui/blocks/MathBlockView.tsx',
    'plugins/application/notes/ui/blocks/MermaidBlockView.tsx',
    'plugins/application/notes/ui/blocks/SpecBlockView.tsx',
    'plugins/application/notes/ui/blocks/VideoBlockView.tsx',
    'plugins/application/notes/ui/blocks/WebEmbedBlockView.tsx',
    'plugins/application/notes/ui/FutureNotesView.tsx',
    'products/maka/web-nsh/App.tsx',
    'products/maka/web-nsh/src/webComponents.tsx',
    'products/maka/web-nsh/src/views/FleetView.tsx',
    'products/maka/web-nsh/src/views/SignInView.tsx',
    'products/maka/web-nsh/src/views/FutureConsoleView.tsx',
    'products/maka/workbench/app/BrandIcon.tsx',
    'products/maka/workbench/app/PluginIcon.tsx',
    'products/maka/workbench/app/ProfileAvatar.tsx',
    'products/maka/workbench/app/SourceText.tsx',
    'products/maka/workbench/app/codeBlockLook.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 6 ratchet guards migrated Message/Reply, Tool Card/Indicator, Markdown & ForwardMessagesDialog modules', () => {
  for (const guarded of [
    'plugins/agent/conversations/ui/ForwardMessagesDialog.tsx',
    'products/maka/workbench/app/AnswerSources.tsx',
    'products/maka/workbench/app/Checklist.tsx',
    'products/maka/workbench/app/ChoiceIndicator.tsx',
    'products/maka/workbench/app/CompactReplyFooter.tsx',
    'products/maka/workbench/app/FinalActions.tsx',
    'products/maka/workbench/app/ForwardedMessages.tsx',
    'products/maka/workbench/app/MarkdownBody.tsx',
    'products/maka/workbench/app/MarkdownToc.tsx',
    'products/maka/workbench/app/MemoryToolCard.tsx',
    'products/maka/workbench/app/MessageCopy.tsx',
    'products/maka/workbench/app/MessageEdit.tsx',
    'products/maka/workbench/app/MessageExportMenu.tsx',
    'products/maka/workbench/app/MessageQuote.tsx',
    'products/maka/workbench/app/MessageQuotes.tsx',
    'products/maka/workbench/app/MessageSelectionBar.tsx',
    'products/maka/workbench/app/PendingMessage.tsx',
    'products/maka/workbench/app/ProviderSearchCard.tsx',
    'products/maka/workbench/app/RuntimeSnapshotToolCard.tsx',
    'products/maka/workbench/app/SideQuestionCard.tsx',
    'products/maka/workbench/app/SkillMessage.tsx',
    'products/maka/workbench/app/StreamText.tsx',
    'products/maka/workbench/app/TimelineDividers.tsx',
    'products/maka/workbench/app/ToolSource.tsx',
    'products/maka/workbench/app/TurnUsage.tsx',
    'products/maka/workbench/app/UserMessageBody.tsx',
    'products/maka/workbench/app/VoiceCallCard.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 7 ratchet guards complete stage/**, Baka companion, Session/Workspace/Composer & Stage overlay modules', () => {
  for (const guarded of [
    'products/maka/workbench/app/BakaCapsule.tsx',
    'products/maka/workbench/app/BakaComposerActions.tsx',
    'products/maka/workbench/app/BakaReply.tsx',
    'products/maka/workbench/app/BakaSidebarAvatar.tsx',
    'products/maka/workbench/app/BakaTaskBoard.tsx',
    'products/maka/workbench/app/BakaWorkerPills.tsx',
    'products/maka/workbench/app/CollapsedBakaNeedsYou.tsx',
    'products/maka/workbench/app/ComposerDetails.tsx',
    'products/maka/workbench/app/ComposerUsageLimits.tsx',
    'products/maka/workbench/app/ContextGauge.tsx',
    'products/maka/workbench/app/ProjectActions.tsx',
    'products/maka/workbench/app/RoleSelect.tsx',
    'products/maka/workbench/app/SessionActions.tsx',
    'products/maka/workbench/app/SessionFamily.tsx',
    'products/maka/workbench/app/SessionPermissionsSelect.tsx',
    'products/maka/workbench/app/SessionSystemPrompt.tsx',
    'products/maka/workbench/app/SessionTree.tsx',
    'products/maka/workbench/app/SidebarStatusMark.tsx',
    'products/maka/workbench/app/StageFloatingComposer.tsx',
    'products/maka/workbench/app/StageLaunchpad.tsx',
    'products/maka/workbench/app/WorkspacePicker.tsx',
    'products/maka/workbench/app/WorktreePicker.tsx',
    'products/maka/workbench/app/bakaNavigation.ts',
    'products/maka/workbench/app/composerSession.tsx',
    'products/maka/workbench/app/stage/CompactStageHeader.tsx',
    'products/maka/workbench/app/stage/ResourcePane.tsx',
    'products/maka/workbench/app/stage/FutureStagePane.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 8 ratchet guards remaining Baka, Computer, File/Workspace/Session menu, Room onboarding/schedules, and Palette/Quick modules', () => {
  for (const guarded of [
    'plugins/agent/conversations/ui/ComputerStage.tsx',
    'products/maka/workbench/app/BakaAppearancePanel.tsx',
    'products/maka/workbench/app/BakaChoiceCard.tsx',
    'products/maka/workbench/app/BakaPanel.tsx',
    'products/maka/workbench/app/BakaRestart.tsx',
    'products/maka/workbench/app/BakaTaskHeader.tsx',
    'products/maka/workbench/app/ComputerFilterPopover.tsx',
    'products/maka/workbench/app/ComputerModals.tsx',
    'products/maka/workbench/app/ComputerPermissionSetup.tsx',
    'products/maka/workbench/app/FileActionMenu.tsx',
    'products/maka/workbench/app/LinkContextMenu.tsx',
    'products/maka/workbench/app/NativeFileTree.tsx',
    'products/maka/workbench/app/Palette.tsx',
    'products/maka/workbench/app/QuickBar.tsx',
    'products/maka/workbench/app/QuickCommands.tsx',
    'products/maka/workbench/app/RecentWorkspaces.tsx',
    'products/maka/workbench/app/RoomAgentLabels.tsx',
    'products/maka/workbench/app/RoomAvatar.tsx',
    'products/maka/workbench/app/RoomInviteCard.tsx',
    'products/maka/workbench/app/RoomInvites.tsx',
    'products/maka/workbench/app/RoomJoin.tsx',
    'products/maka/workbench/app/RoomPlanChecks.tsx',
    'products/maka/workbench/app/RoomPluginSurface.tsx',
    'products/maka/workbench/app/RoomSchedules.tsx',
    'products/maka/workbench/app/SessionGroupActions.tsx',
    'products/maka/workbench/app/SessionMenu.tsx',
    'products/maka/workbench/app/WorkspaceFiles.tsx',
    'products/maka/workbench/app/roomMotion.ts',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 9 ratchet guards complete Room*, composer/**, spec/**, trajectory/**, WorkbenchHeader, and leaf modules', () => {
  for (const guarded of [
    'plugins/agent/composer/ui/Composer.tsx',
    'plugins/agent/composer/ui/ComposerCompletion.tsx',
    'plugins/agent/composer/ui/DraftQuotes.tsx',
    'plugins/agent/composer/ui/FutureComposerHelper.tsx',
    'plugins/agent/conversations/ui/CompactComposer.tsx',
    'plugins/agent/conversations/ui/index.tsx',
    'products/maka/workbench/app/Attachments.tsx',
    'products/maka/workbench/app/DiscoveryToolPicker.tsx',
    'products/maka/workbench/app/Loading.tsx',
    'products/maka/workbench/app/MessagesDock.tsx',
    'products/maka/workbench/app/ModelSelect.tsx',
    'products/maka/workbench/app/ReviewComposer.tsx',
    'products/maka/workbench/app/RichInput.tsx',
    'products/maka/workbench/app/RoomComposer.tsx',
    'products/maka/workbench/app/RoomMessageRow.tsx',
    'products/maka/workbench/app/RoomPanels.tsx',
    'products/maka/workbench/app/RoomReactions.tsx',
    'products/maka/workbench/app/RoomSpacePicker.tsx',
    'products/maka/workbench/app/RoomWorkspace.tsx',
    'products/maka/workbench/app/SpecView.tsx',
    'products/maka/workbench/app/ToolReader.tsx',
    'products/maka/workbench/app/TrajectoryLedger.tsx',
    'products/maka/workbench/app/TurnNavigation.tsx',
    'products/maka/workbench/app/WorkbenchHeader.tsx',
    'products/maka/workbench/app/dragDrop.tsx',
    'products/maka/workbench/app/uiRuntime.ts',
    'products/maka/workbench/app/spec/SpecProblem.tsx',
    'products/maka/workbench/app/spec/components.tsx',
    'products/maka/workbench/app/spec/FutureSpecCard.tsx',
    'products/maka/workbench/app/trajectory/RequestContextView.tsx',
    'products/maka/workbench/app/trajectory/FutureTrajectoryPane.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 10 ratchet guards Code/Diff/PR, Quick/Discovery/Automations/Search, and Dictation/Feedback/Share modules', () => {
  for (const guarded of [
    'products/maka/workbench/app/Automations.tsx',
    'products/maka/workbench/app/ChangesStudio.tsx',
    'products/maka/workbench/app/CurrentDiff.tsx',
    'products/maka/workbench/app/CurrentFile.tsx',
    'products/maka/workbench/app/DiscoveryPanel.tsx',
    'products/maka/workbench/app/Feedback.tsx',
    'products/maka/workbench/app/InlineDictation.tsx',
    'products/maka/workbench/app/ModelShareViews.tsx',
    'products/maka/workbench/app/PullRequestTab.tsx',
    'products/maka/workbench/app/QuickLauncher.tsx',
    'products/maka/workbench/app/QuickTools.tsx',
    'products/maka/workbench/app/RecallSearch.tsx',
    'products/maka/workbench/app/holdDictation.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
});

test('Wave 11 final ratchet locks 100% of all non-test production directories including core shell and chat engine', () => {
  for (const guarded of [
    'plugins/agent/conversations/ui/Conversation.tsx',
    'plugins/agent/conversations/ui/SessionSurface.tsx',
    'products/maka/workbench/app/App.tsx',
    'products/maka/workbench/app/Workbench.tsx',
    'products/maka/workbench/app/WorkspaceBrowser.tsx',
    'products/maka/workbench/app/MessageRow.tsx',
    'products/maka/workbench/app/ToolCard.tsx',
    'products/maka/workbench/app/TurnPanel.tsx',
    'products/maka/workbench/app/SessionInspector.tsx',
    'products/maka/workbench/app/InteractionComposer.tsx',
    'products/maka/workbench/app/Disclosure.tsx',
    'products/maka/workbench/app/ViewSegment.tsx',
    'products/maka/workbench/app/BrandNewUnlistedFile.tsx',
    'plugins/brand-new/FutureSurface.tsx',
    'products/maka/mobile-core/app/FutureScreen.tsx',
    'packages/maka-ui/src/components/FutureControl.tsx',
  ]) {
    assert.equal(isLegacyUiGuardedFile(guarded), true, guarded);
  }
  assert.equal(isLegacyUiGuardedFile('products/maka/workbench/app/ui.tsx'), false);
  assert.equal(
    isLegacyUiGuardedFile('products/maka/workbench/tests/fixtures/prompt-dialogs.tsx'),
    false,
  );
  assert.equal(
    isLegacyUiGuardedFile('products/maka/terminal-shell/tests/real_host/permission_preview.tsx'),
    false,
  );
});

test('repository contains no unapproved bare nsh/base Button or ratcheted legacy ui.tsx imports', () => {
  assert.equal(LEGACY_SETTINGS_UI_ALLOWED.size, 0);
  assert.deepEqual(findViolations(), []);
  assert.deepEqual(findLegacyUiViolations(), []);
  assert.deepEqual(findStaleLegacyAllowlistEntries(), []);
});
