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

import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { SyntaxKind } from 'typescript/ast';
import * as is from 'typescript/ast/is';
import { API, ScriptKind } from 'typescript/sync';

const root = fileURLToPath(new URL('../', import.meta.url));

const SCAN_DIRS = [
  'packages/maka-ui/src',
  'products/maka/workbench/app',
  'products/maka/web-nsh',
  'products/maka/mobile-core/app',
  'plugins',
];

const SKIP_DIRS = new Set(['node_modules', 'dist', 'target', 'tests', '__tests__']);
const TEST_FILE_RE = /\.(?:test|spec)\.tsx?$/u;

export const GUARDED_NSH_BASE_CONTROLS = new Set([
  'Dialog',
  'Switch',
  'Select',
  'Tabs',
  'Tooltip',
  'Popover',
  'Menu',
]);

/** Canonical Layer 3 wrappers in @maka-agent/ui allowed to bind their corresponding nsh/base primitive. */
const MAKA_UI_BASE_WRAPPERS = new Map([
  ['packages/maka-ui/src/components/ModalDialog.tsx', new Set(['Dialog'])],
  ['packages/maka-ui/src/components/Overlays.tsx', new Set(['Menu', 'Popover'])],
  ['packages/maka-ui/src/components/Selection.tsx', new Set(['Select', 'Switch', 'Tabs'])],
  ['packages/maka-ui/src/components/Tooltip.tsx', new Set(['Tooltip'])],
]);

/** Authoritative token files allowed to define raw cubic-bezier(...) curves. */
const MOTION_TOKEN_FILES = new Set([
  'packages/maka-ui/src/tokens/theme.ts',
  'products/maka/mobile-core/app/theme/tokens.ts',
]);

/**
 * File-level ratchet for plugins/** and mobile-core/app/** files still importing workbench/app/*.
 * Shrink-only: adding a new file fails CI; removing an import requires deleting the entry here.
 */
export const WORKBENCH_APP_IMPORT_RATCHET = new Set([
  'plugins/agent/composer/ui/Composer.tsx',
  'plugins/agent/composer/ui/ComposerCompletion.tsx',
  'plugins/agent/composer/ui/DraftQuotes.tsx',
  'plugins/agent/composer/ui/index.tsx',
  'plugins/agent/composer/ui/sendBlockNotice.ts',
  'plugins/agent/conversations/ui/CompactComposer.tsx',
  'plugins/agent/conversations/ui/ComputerStage.tsx',
  'plugins/agent/conversations/ui/ComputerStageView.tsx',
  'plugins/agent/conversations/ui/Conversation.tsx',
  'plugins/agent/conversations/ui/ForwardMessagesDialog.tsx',
  'plugins/agent/conversations/ui/RoomView.tsx',
  'plugins/agent/conversations/ui/SessionSurface.tsx',
  'plugins/agent/conversations/ui/forwardMessages.ts',
  'plugins/agent/conversations/ui/historyEnd.ts',
  'plugins/agent/conversations/ui/index.tsx',
  'plugins/agent/conversations/ui/sendReceipt.ts',
  'plugins/agent/conversations/ui/trajectoryRequests.ts',
  'plugins/application/applications/ui.tsx',
  'plugins/application/calculator/exchangeRates.ts',
  'plugins/application/calculator/ui.tsx',
  'plugins/application/channel-dingtalk/ui/Settings.tsx',
  'plugins/application/channel-dingtalk/ui/state.ts',
  'plugins/application/channel-discord/ui/Settings.tsx',
  'plugins/application/channel-discord/ui/state.ts',
  'plugins/application/channel-feishu/ui/Settings.tsx',
  'plugins/application/channel-feishu/ui/state.ts',
  'plugins/application/channel-slack/ui/Settings.tsx',
  'plugins/application/channel-slack/ui/state.ts',
  'plugins/application/channel-telegram/ui/Settings.tsx',
  'plugins/application/channel-telegram/ui/state.ts',
  'plugins/application/channel-wechat/ui/Settings.tsx',
  'plugins/application/channel-wechat/ui/state.ts',
  'plugins/application/clipboard-history/settings.tsx',
  'plugins/application/clipboard-history/ui.tsx',
  'plugins/application/dictation/ui.tsx',
  'plugins/application/file-search/settings.tsx',
  'plugins/application/file-search/ui.tsx',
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
  'plugins/application/notes/ui/editorExtensions.ts',
  'plugins/application/notes/ui/index.tsx',
  'plugins/application/notes/ui/store.ts',
  'plugins/application/quick-chat/ui/index.tsx',
  'plugins/application/quick-library/settings.tsx',
  'plugins/application/quick-library/ui.tsx',
  'plugins/application/quick-notes/ui/capturePanel.tsx',
  'plugins/application/quick-notes/ui/index.tsx',
  'plugins/application/quick-notes/ui/todos.tsx',
  'plugins/application/quick-qa/ui/index.tsx',
  'plugins/application/quick-qa/ui/panel.tsx',
  'plugins/application/quick-qa/ui/settings.tsx',
  'plugins/application/quick-qa/ui/store.ts',
  'plugins/application/screenshot/settings.tsx',
  'plugins/application/screenshot/ui.tsx',
  'plugins/application/stage-browser/ui/BrowserStageView.tsx',
  'plugins/application/symbols/ui.tsx',
  'plugins/settings/settings/ui.tsx',
  'plugins/shared/ChannelSettingsKit.tsx',
  'plugins/workspace/workspace-files/ui/SearchCapture.tsx',
  'plugins/workspace/workspace-files/ui/index.tsx',
  'products/maka/mobile-core/app/screens/AutomationEditor.tsx',
  'products/maka/mobile-core/app/screens/AutomationsScreen.tsx',
  'products/maka/mobile-core/app/screens/chats/BakaAvatar.tsx',
  'products/maka/mobile-core/app/screens/chats/BakaPrompts.tsx',
  'products/maka/mobile-core/app/screens/chats/ChatDetails.tsx',
  'products/maka/mobile-core/app/screens/chats/ChatQuotes.tsx',
  'products/maka/mobile-core/app/screens/chats/ChatScreen.tsx',
  'products/maka/mobile-core/app/screens/chats/ComposerSuggestions.tsx',
  'products/maka/mobile-core/app/screens/chats/JoinedRoomScreen.tsx',
  'products/maka/mobile-core/app/screens/chats/PredictionRow.tsx',
  'products/maka/mobile-core/app/screens/chats/RoomInfoSheet.tsx',
  'products/maka/mobile-core/app/screens/chats/RoomMessage.tsx',
  'products/maka/mobile-core/app/screens/chats/RoomSpaceStage.tsx',
  'products/maka/mobile-core/app/screens/chats/SwipeReply.tsx',
  'products/maka/mobile-core/app/screens/chats/bakaActivity.ts',
  'products/maka/mobile-core/app/screens/chats/chatPreview.ts',
  'products/maka/mobile-core/app/screens/chats/chatUsage.ts',
  'products/maka/mobile-core/app/screens/chats/composerCandidates.ts',
  'products/maka/mobile-core/app/screens/chats/inlineCitations.ts',
  'products/maka/mobile-core/app/screens/chats/messageSelection.ts',
  'products/maka/mobile-core/app/screens/chats/roomSpaceLayout.ts',
  'products/maka/mobile-core/app/screens/settings/MemorySettingsScreen.tsx',
  'products/maka/mobile-core/app/screens/settings/PromptTemplatesSettingsScreen.tsx',
  'products/maka/mobile-core/app/screens/settings/RolesSettingsScreen.tsx',
  'products/maka/mobile-core/app/spec/SpecView.tsx',
  'products/maka/mobile-core/app/spec/charts.tsx',
  'products/maka/mobile-core/app/spec/data.tsx',
  'products/maka/mobile-core/app/spec/forms.tsx',
  'products/maka/mobile-core/app/spec/overlays.tsx',
  'products/maka/mobile-core/app/state/bakaChoices.ts',
  'products/maka/mobile-core/app/state/chat.ts',
  'products/maka/mobile-core/app/state/chatProjects.ts',
  'products/maka/mobile-core/app/state/historyTurns.ts',
  'products/maka/mobile-core/app/state/modelSelection.ts',
  'products/maka/mobile-core/app/state/replyAttachment.ts',
  'products/maka/mobile-core/app/state/roomAvatar.ts',
  'products/maka/mobile-core/app/state/roomDraft.ts',
  'products/maka/mobile-core/app/state/roomVisit.ts',
  'products/maka/mobile-core/app/state/sessionCatalogCore.ts',
  'products/maka/mobile-core/app/state/settings/memory.ts',
  'products/maka/mobile-core/app/state/settings/promptTemplates.ts',
  'products/maka/mobile-core/app/ui/BakaChoiceCard.tsx',
  'products/maka/mobile-core/app/ui/ThinkingMark.tsx',
]);

/**
 * Per-file symbol ratchet for workbench/app/** and mobile-core/app/** importing bare nsh/base controls.
 * plugins/**, products/maka/web-nsh/**, and non-wrapper packages/maka-ui/src/** are zero-baseline hard blocks.
 */
export const NSH_BASE_CONTROL_RATCHET = {
  'products/maka/mobile-core/app/App.tsx': ['Dialog'],
  'products/maka/mobile-core/app/CodeBlockModal.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/AutomationEditor.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/AttachmentPreviewModal.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/BakaWorkSheet.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ChatFamily.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ChatListScreen.tsx': ['Dialog', 'Tabs'],
  'products/maka/mobile-core/app/screens/chats/ChatSheet.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ComposerPendingDock.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ComputerPreview.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ProjectFilter.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/PromptTemplateSheet.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/QuoteNoteEditor.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/ReplyImagePreview.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/chats/RunningChats.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/NotesScreen.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/onboarding/AdvancedConnectSheet.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/settings/RolesSettingsScreen.tsx': ['Dialog'],
  'products/maka/mobile-core/app/screens/settings/SettingsForm.tsx': ['Switch'],
  'products/maka/mobile-core/app/spec/forms.tsx': ['Select'],
  'products/maka/mobile-core/app/spec/overlays.tsx': ['Popover'],
  'products/maka/workbench/app/Automations.tsx': ['Popover'],
  'products/maka/workbench/app/BakaCapsule.tsx': ['Popover'],
  'products/maka/workbench/app/ChangesStudio.tsx': ['Popover'],
  'products/maka/workbench/app/ComposerUsageLimits.tsx': ['Popover'],
  'products/maka/workbench/app/ConnectionForm.tsx': ['Tabs'],
  'products/maka/workbench/app/ContextGauge.tsx': ['Popover'],
  'products/maka/workbench/app/CurrentFile.tsx': ['Popover'],
  'products/maka/workbench/app/DiscoveryPanel.tsx': ['Menu'],
  'products/maka/workbench/app/Feedback.tsx': ['Popover'],
  'products/maka/workbench/app/FinalActions.tsx': ['Menu'],
  'products/maka/workbench/app/GeneralSettings.tsx': ['Menu', 'Select'],
  'products/maka/workbench/app/ImportSettings.tsx': ['Popover'],
  'products/maka/workbench/app/MarkdownToc.tsx': ['Popover'],
  'products/maka/workbench/app/MessageExportMenu.tsx': ['Menu'],
  'products/maka/workbench/app/ModalDialog.tsx': ['Dialog'],
  'products/maka/workbench/app/PullRequestTab.tsx': ['Popover', 'Tabs'],
  'products/maka/workbench/app/QuickLauncher.tsx': ['Menu'],
  'products/maka/workbench/app/RecallSearch.tsx': ['Select'],
  'products/maka/workbench/app/RecentWorkspaces.tsx': ['Select'],
  'products/maka/workbench/app/RoleSelect.tsx': ['Popover'],
  'products/maka/workbench/app/RoleSettings.tsx': ['Popover'],
  'products/maka/workbench/app/RoomPanels.tsx': ['Tabs'],
  'products/maka/workbench/app/RoomPlanChecks.tsx': ['Popover'],
  'products/maka/workbench/app/SessionFamily.tsx': ['Menu', 'Popover'],
  'products/maka/workbench/app/SessionPermissionsSelect.tsx': ['Popover'],
  'products/maka/workbench/app/SessionTree.tsx': ['Menu'],
  'products/maka/workbench/app/SettingsPage.tsx': ['Select', 'Tabs'],
  'products/maka/workbench/app/spec/components.tsx': ['Popover', 'Select'],
  'products/maka/workbench/app/stage/CompactStageHeader.tsx': ['Menu', 'Popover'],
  'products/maka/workbench/app/stage/ResourcePane.tsx': ['Tabs'],
  'products/maka/workbench/app/ThemeEditor.tsx': ['Popover'],
  'products/maka/workbench/app/trajectory/RequestContextView.tsx': ['Menu'],
  'products/maka/workbench/app/TrajectoryLedger.tsx': ['Tabs'],
  'products/maka/workbench/app/TurnNavigation.tsx': ['Popover'],
  'products/maka/workbench/app/ui.tsx': ['Tooltip'],
  'products/maka/workbench/app/ViewSegment.tsx': ['Tabs'],
  'products/maka/workbench/app/Workbench.tsx': ['Menu', 'Popover'],
  'products/maka/workbench/app/WorkspaceBrowser.tsx': ['Select'],
  'products/maka/workbench/app/WorktreePicker.tsx': ['Popover'],
};

/**
 * Per-file count ratchet for hardcoded fontSize < 12 numeric literals.
 * packages/maka-ui/src/** and products/maka/web-nsh/** are zero-baseline hard blocks.
 */
export const SMALL_FONT_SIZE_RATCHET = {
  'plugins/application/notes/ui/NotesSidebar.tsx': 2,
  'plugins/application/notes/ui/NotesStageView.tsx': 1,
  'plugins/application/notes/ui/NotesTasksView.tsx': 10,
  'plugins/application/stage-browser/ui/BrowserStageView.tsx': 1,
  'products/maka/mobile-core/app/screens/chats/BakaHome.tsx': 1,
  'products/maka/mobile-core/app/screens/chats/ChatListScreen.tsx': 1,
  'products/maka/workbench/app/BakaPanel.tsx': 1,
  'products/maka/workbench/app/RoomComposer.tsx': 3,
  'products/maka/workbench/app/RoomWorkspace.tsx': 1,
  'products/maka/workbench/app/trajectory/RequestContextView.tsx': 1,
};

/**
 * Per-file count ratchet for business-layer withAlpha(*.text, 0.0x) flat grey washes.
 * Prefer semantic Surface tiers / well / tile recipes instead of translucent ink washes.
 */
export const FLAT_TEXT_ALPHA_RATCHET = {
  'products/maka/workbench/app/BakaChoiceCard.tsx': 3,
  'products/maka/workbench/app/MarkdownBody.tsx': 1,
  'products/maka/workbench/app/spec/components.tsx': 1,
  'products/maka/workbench/app/viewers/PreviewTable.tsx': 2,
};

/**
 * Per-file count ratchet for raw cubic-bezier(...) strings outside motion token files.
 * packages/maka-ui/src/** (outside tokens/theme.ts), plugins/**, and web-nsh/** are zero-baseline hard blocks.
 */
export const RAW_CUBIC_BEZIER_RATCHET = {
  'products/maka/mobile-core/app/screens/chats/ChatScreen.tsx': 1,
  'products/maka/mobile-core/app/screens/settings/SettingsForm.tsx': 1,
  'products/maka/mobile-core/app/ui/SearchField.tsx': 1,
  'products/maka/workbench/app/Attachments.tsx': 2,
  'products/maka/workbench/app/BakaChoiceCard.tsx': 1,
  'products/maka/workbench/app/BakaReply.tsx': 2,
  'products/maka/workbench/app/Feedback.tsx': 1,
  'products/maka/workbench/app/FileDropHint.tsx': 1,
  'products/maka/workbench/app/MessageRow.tsx': 3,
  'products/maka/workbench/app/ModalDialog.tsx': 2,
  'products/maka/workbench/app/RoomComposer.tsx': 1,
  'products/maka/workbench/app/RoomReactions.tsx': 2,
  'products/maka/workbench/app/RoomWorkspace.tsx': 1,
  'products/maka/workbench/app/SettingsField.tsx': 1,
  'products/maka/workbench/app/SettingsPage.tsx': 1,
  'products/maka/workbench/app/TurnNavigation.tsx': 2,
  'products/maka/workbench/app/TurnPanel.tsx': 2,
  'products/maka/workbench/app/Workbench.tsx': 1,
  'products/maka/workbench/app/dragDrop.tsx': 1,
};

function walk(dir, out = []) {
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name)) continue;
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, out);
    } else if (
      /\.tsx?$/u.test(entry.name) &&
      !entry.name.endsWith('.d.ts') &&
      !TEST_FILE_RE.test(entry.name)
    ) {
      out.push(full);
    }
  }
  return out;
}

const isStringLiteralLike = (node) =>
  is.isStringLiteral(node) || is.isNoSubstitutionTemplateLiteral(node);

function unwrapExpr(expr) {
  let current = expr;
  while (
    is.isParenthesizedExpression(current) ||
    is.isAsExpression(current) ||
    is.isSatisfiesExpression(current)
  ) {
    current = current.expression;
  }
  return current;
}

function isLowAlphaLiteral(expr) {
  const current = unwrapExpr(expr);
  if (is.isNumericLiteral(current)) {
    const n = Number(current.text);
    return Number.isFinite(n) && n > 0 && n < 0.1;
  }
  if (is.isConditionalExpression(current)) {
    return isLowAlphaLiteral(current.whenTrue) || isLowAlphaLiteral(current.whenFalse);
  }
  return false;
}

function isSmallFontLiteral(expr) {
  const current = unwrapExpr(expr);
  if (!is.isNumericLiteral(current)) return false;
  const n = Number(current.text);
  return Number.isFinite(n) && n > 0 && n < 12;
}

function analyzeSourceFile(sf, relPath) {
  const fileDir = dirname(resolve('/', relPath));
  let hasWbImport = false;
  const bareControls = new Set();
  const baseNamespaces = new Set();
  let smallFontCount = 0;
  let flatAlphaCount = 0;
  let cubicBezierCount = 0;

  const checkWorkbenchSpecifier = (spec) => {
    if (!spec || !spec.startsWith('.')) return;
    const resolved = relative('/', resolve(fileDir, spec)).replace(/\\/gu, '/');
    if (resolved.startsWith('products/maka/workbench/app/')) {
      hasWbImport = true;
    }
  };

  for (const stmt of sf.statements) {
    if (is.isImportDeclaration(stmt) && is.isStringLiteral(stmt.moduleSpecifier)) {
      const clause = stmt.importClause;
      if (clause?.isTypeOnly) continue;
      const spec = stmt.moduleSpecifier.text;
      let hasRuntimeBinding = !clause;
      if (clause?.name) hasRuntimeBinding = true;
      if (clause?.namedBindings) {
        if (is.isNamespaceImport(clause.namedBindings)) {
          hasRuntimeBinding = true;
          if (spec === 'nsh/base') {
            baseNamespaces.add(clause.namedBindings.name.text);
          }
        } else if (is.isNamedImports(clause.namedBindings)) {
          for (const el of clause.namedBindings.elements) {
            if (el.isTypeOnly) continue;
            hasRuntimeBinding = true;
            if (spec === 'nsh/base') {
              const imported = (el.propertyName ?? el.name).text;
              if (GUARDED_NSH_BASE_CONTROLS.has(imported)) {
                bareControls.add(imported);
              }
            }
          }
        }
      }
      if (hasRuntimeBinding) checkWorkbenchSpecifier(spec);
    } else if (
      is.isExportDeclaration(stmt) &&
      stmt.moduleSpecifier &&
      is.isStringLiteral(stmt.moduleSpecifier)
    ) {
      if (stmt.isTypeOnly) continue;
      const spec = stmt.moduleSpecifier.text;
      let hasRuntimeExport = !stmt.exportClause || is.isNamespaceExport(stmt.exportClause);
      if (stmt.exportClause && is.isNamedExports(stmt.exportClause)) {
        for (const el of stmt.exportClause.elements) {
          if (el.isTypeOnly) continue;
          hasRuntimeExport = true;
          if (spec === 'nsh/base') {
            const exported = (el.propertyName ?? el.name).text;
            if (GUARDED_NSH_BASE_CONTROLS.has(exported)) {
              bareControls.add(exported);
            }
          }
        }
      }
      if (hasRuntimeExport) checkWorkbenchSpecifier(spec);
    }
  }

  const visit = (node) => {
    if (
      is.isCallExpression(node) &&
      node.expression.kind === SyntaxKind.ImportKeyword &&
      node.arguments.length >= 1 &&
      isStringLiteralLike(node.arguments[0])
    ) {
      checkWorkbenchSpecifier(node.arguments[0].text);
    }

    if (baseNamespaces.size > 0) {
      if (
        is.isPropertyAccessExpression(node) &&
        is.isIdentifier(node.expression) &&
        baseNamespaces.has(node.expression.text) &&
        GUARDED_NSH_BASE_CONTROLS.has(node.name.text)
      ) {
        bareControls.add(node.name.text);
      } else if (
        is.isElementAccessExpression(node) &&
        is.isIdentifier(node.expression) &&
        baseNamespaces.has(node.expression.text) &&
        node.argumentExpression &&
        isStringLiteralLike(node.argumentExpression) &&
        GUARDED_NSH_BASE_CONTROLS.has(node.argumentExpression.text)
      ) {
        bareControls.add(node.argumentExpression.text);
      } else if (
        is.isVariableDeclaration(node) &&
        is.isObjectBindingPattern(node.name) &&
        node.initializer &&
        is.isIdentifier(node.initializer) &&
        baseNamespaces.has(node.initializer.text)
      ) {
        for (const el of node.name.elements) {
          const prop = el.propertyName
            ? is.isIdentifier(el.propertyName) || is.isStringLiteral(el.propertyName)
              ? el.propertyName.text
              : null
            : is.isIdentifier(el.name)
              ? el.name.text
              : null;
          if (prop && GUARDED_NSH_BASE_CONTROLS.has(prop)) {
            bareControls.add(prop);
          }
        }
      }
    }

    if (is.isPropertyAssignment(node)) {
      const propName =
        is.isIdentifier(node.name) || is.isStringLiteral(node.name) ? node.name.text : null;
      if (propName === 'fontSize' && isSmallFontLiteral(node.initializer)) {
        smallFontCount += 1;
      }
    } else if (
      is.isJsxAttribute(node) &&
      is.isIdentifier(node.name) &&
      node.name.text === 'fontSize' &&
      node.initializer &&
      is.isJsxExpression(node.initializer) &&
      node.initializer.expression &&
      isSmallFontLiteral(node.initializer.expression)
    ) {
      smallFontCount += 1;
    }

    if (is.isCallExpression(node) && node.arguments.length >= 2) {
      const callee = node.expression;
      const isWithAlpha =
        (is.isIdentifier(callee) && callee.text === 'withAlpha') ||
        (is.isPropertyAccessExpression(callee) && callee.name.text === 'withAlpha');
      if (isWithAlpha) {
        const arg0 = unwrapExpr(node.arguments[0]);
        if (is.isPropertyAccessExpression(arg0) && arg0.name.text === 'text') {
          if (isLowAlphaLiteral(node.arguments[1])) {
            flatAlphaCount += 1;
          }
        }
      }
    }

    if (
      isStringLiteralLike(node) ||
      is.isTemplateHead(node) ||
      is.isTemplateMiddle(node) ||
      is.isTemplateTail(node)
    ) {
      const matches = node.text.match(/cubic-bezier\s*\(/giu);
      if (matches) cubicBezierCount += matches.length;
    }

    node.forEachChild(visit);
  };

  visit(sf);

  return {
    hasWbImport,
    bareControls: [...bareControls].sort(),
    smallFontCount,
    flatAlphaCount,
    cubicBezierCount,
  };
}

function analyzeSingleSource(source, relPath = 'input.tsx', loader = 'tsx') {
  const api = new API();
  try {
    const fileName =
      relPath.endsWith('.ts') || relPath.endsWith('.tsx') ? relPath : `${relPath}.${loader}`;
    const retained = api.createSourceFile(fileName, source, {
      scriptKind: loader === 'ts' ? ScriptKind.TS : ScriptKind.TSX,
    });
    try {
      return analyzeSourceFile(retained.sourceFile ?? retained, relPath);
    } finally {
      retained.dispose?.();
    }
  } finally {
    api.close();
  }
}

/** Returns true if source at relPath imports or dynamically imports products/maka/workbench/app/*. */
export function hasWorkbenchAppImport(source, relPath, loader = 'tsx') {
  return analyzeSingleSource(source, relPath, loader).hasWbImport;
}

/** Returns sorted guarded bare control symbols imported or accessed from nsh/base (value imports only). */
export function findBareNshBaseControls(source, loader = 'tsx') {
  return analyzeSingleSource(source, `input.${loader}`, loader).bareControls;
}

/** Counts hardcoded fontSize numeric literals strictly below 12 in AST PropertyAssignments. */
export function countSmallFontSizes(source, loader = 'tsx') {
  return analyzeSingleSource(source, `input.${loader}`, loader).smallFontCount;
}

/** Counts business-layer withAlpha(<expr>.text, <0.0x literal or ternary>) calls in AST. */
export function countFlatTextAlphaCalls(source, loader = 'tsx') {
  return analyzeSingleSource(source, `input.${loader}`, loader).flatAlphaCount;
}

/** Counts raw cubic-bezier(...) occurrences inside string and template literals in AST. */
export function countRawCubicBezier(source, loader = 'tsx') {
  return analyzeSingleSource(source, `input.${loader}`, loader).cubicBezierCount;
}

export function runDesignGuards(repoRoot = root, options = {}) {
  const checkStale = options.checkStale ?? true;
  const violations = {
    workbenchAppImports: [],
    nshBaseControls: [],
    smallFontSizes: [],
    flatTextAlpha: [],
    rawCubicBezier: [],
  };
  const stale = {
    workbenchAppImports: [],
    nshBaseControls: [],
    smallFontSizes: [],
    flatTextAlpha: [],
    rawCubicBezier: [],
  };

  const seenWorkbench = new Set();
  const seenNshBase = new Map();
  const seenSmallFont = new Map();
  const seenFlatAlpha = new Map();
  const seenCubicBezier = new Map();

  const api = new API();
  try {
    for (const dir of SCAN_DIRS) {
      for (const file of walk(join(repoRoot, dir))) {
        const rel = relative(repoRoot, file).replace(/\\/gu, '/');
        const source = readFileSync(file, 'utf8');
        const retained = api.createSourceFile(rel, source, {
          scriptKind: file.endsWith('.tsx') ? ScriptKind.TSX : ScriptKind.TS,
        });
        let analysis;
        try {
          analysis = analyzeSourceFile(retained.sourceFile ?? retained, rel);
        } finally {
          retained.dispose?.();
        }

        if (rel.startsWith('plugins/') || rel.startsWith('products/maka/mobile-core/app/')) {
          if (analysis.hasWbImport) {
            seenWorkbench.add(rel);
            if (!WORKBENCH_APP_IMPORT_RATCHET.has(rel)) {
              violations.workbenchAppImports.push(rel);
            }
          }
        }

        const bareControls = analysis.bareControls.filter(
          (sym) => !MAKA_UI_BASE_WRAPPERS.get(rel)?.has(sym),
        );
        if (bareControls.length > 0) {
          seenNshBase.set(rel, bareControls);
          const allowHardBlock =
            rel.startsWith('plugins/') ||
            rel.startsWith('products/maka/web-nsh/') ||
            rel.startsWith('packages/maka-ui/src/');
          const allowedSyms = allowHardBlock ? [] : (NSH_BASE_CONTROL_RATCHET[rel] ?? []);
          const extra = bareControls.filter((sym) => !allowedSyms.includes(sym));
          if (extra.length > 0) {
            violations.nshBaseControls.push(`${rel}: ${extra.join(', ')}`);
          }
        }

        if (analysis.smallFontCount > 0) {
          seenSmallFont.set(rel, analysis.smallFontCount);
          const maxAllowed = rel.startsWith('packages/maka-ui/src/')
            ? 0
            : (SMALL_FONT_SIZE_RATCHET[rel] ?? 0);
          if (analysis.smallFontCount > maxAllowed) {
            violations.smallFontSizes.push(
              `${rel} (${analysis.smallFontCount} > baseline ${maxAllowed})`,
            );
          }
        }

        if (!rel.startsWith('packages/maka-ui/src/') && analysis.flatAlphaCount > 0) {
          seenFlatAlpha.set(rel, analysis.flatAlphaCount);
          const maxAllowed = FLAT_TEXT_ALPHA_RATCHET[rel] ?? 0;
          if (analysis.flatAlphaCount > maxAllowed) {
            violations.flatTextAlpha.push(
              `${rel} (${analysis.flatAlphaCount} > baseline ${maxAllowed})`,
            );
          }
        }

        if (!MOTION_TOKEN_FILES.has(rel) && analysis.cubicBezierCount > 0) {
          seenCubicBezier.set(rel, analysis.cubicBezierCount);
          const maxAllowed = rel.startsWith('packages/maka-ui/src/')
            ? 0
            : (RAW_CUBIC_BEZIER_RATCHET[rel] ?? 0);
          if (analysis.cubicBezierCount > maxAllowed) {
            violations.rawCubicBezier.push(
              `${rel} (${analysis.cubicBezierCount} > baseline ${maxAllowed})`,
            );
          }
        }
      }
    }
  } finally {
    api.close();
  }

  if (checkStale) {
    for (const rel of WORKBENCH_APP_IMPORT_RATCHET) {
      if (!seenWorkbench.has(rel)) stale.workbenchAppImports.push(rel);
    }
    for (const [rel, expectedSyms] of Object.entries(NSH_BASE_CONTROL_RATCHET)) {
      const actual = seenNshBase.get(rel) ?? [];
      const removed = expectedSyms.filter((sym) => !actual.includes(sym));
      if (removed.length > 0) stale.nshBaseControls.push(`${rel}: ${removed.join(', ')}`);
    }
    for (const [rel, maxAllowed] of Object.entries(SMALL_FONT_SIZE_RATCHET)) {
      const actual = seenSmallFont.get(rel) ?? 0;
      if (actual < maxAllowed) {
        stale.smallFontSizes.push(`${rel} (${actual} < baseline ${maxAllowed})`);
      }
    }
    for (const [rel, maxAllowed] of Object.entries(FLAT_TEXT_ALPHA_RATCHET)) {
      const actual = seenFlatAlpha.get(rel) ?? 0;
      if (actual < maxAllowed) {
        stale.flatTextAlpha.push(`${rel} (${actual} < baseline ${maxAllowed})`);
      }
    }
    for (const [rel, maxAllowed] of Object.entries(RAW_CUBIC_BEZIER_RATCHET)) {
      const actual = seenCubicBezier.get(rel) ?? 0;
      if (actual < maxAllowed) {
        stale.rawCubicBezier.push(`${rel} (${actual} < baseline ${maxAllowed})`);
      }
    }
  }

  return { violations, stale };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { violations, stale } = runDesignGuards();
  const sections = [
    [
      'New plugins/** or mobile-core/app/** imports from products/maka/workbench/app/* are forbidden (use @maka-agent/ui or @maka-agent/plugin-sdk):',
      violations.workbenchAppImports,
    ],
    [
      'Direct nsh/base control imports (Dialog/Switch/Select/Tabs/Tooltip/Popover/Menu) are forbidden (import from @maka-agent/ui):',
      violations.nshBaseControls,
    ],
    [
      'New hardcoded fontSize < 12 literals are forbidden (use theme.typography.fontSizes / FONT_SIZES):',
      violations.smallFontSizes,
    ],
    [
      'New business-layer withAlpha(*.text, 0.0x) flat grey washes are forbidden (use Surface well/tile or theme.states):',
      violations.flatTextAlpha,
    ],
    [
      'New raw cubic-bezier(...) curves outside motion token files are forbidden (use MOTION_TOKENS / MOTION_TW):',
      violations.rawCubicBezier,
    ],
    [
      'Stale WORKBENCH_APP_IMPORT_RATCHET entries (remove to tighten ratchet):',
      stale.workbenchAppImports,
    ],
    ['Stale NSH_BASE_CONTROL_RATCHET entries (remove to tighten ratchet):', stale.nshBaseControls],
    [
      'Stale SMALL_FONT_SIZE_RATCHET entries (lower count or remove to tighten ratchet):',
      stale.smallFontSizes,
    ],
    [
      'Stale FLAT_TEXT_ALPHA_RATCHET entries (lower count or remove to tighten ratchet):',
      stale.flatTextAlpha,
    ],
    [
      'Stale RAW_CUBIC_BEZIER_RATCHET entries (lower count or remove to tighten ratchet):',
      stale.rawCubicBezier,
    ],
  ];

  let failed = false;
  for (const [header, entries] of sections) {
    if (entries.length > 0) {
      failed = true;
      console.error([header, ...entries.map((item) => `  - ${item}`)].join('\n'));
    }
  }
  if (failed) process.exit(1);
}
