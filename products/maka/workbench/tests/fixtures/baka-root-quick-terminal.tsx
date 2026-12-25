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

import { host as nativeHost } from 'maka/host';
import { mount, signal, Text, View, type JSX } from 'nsh';
import { Button } from 'nsh/base';
import type { UiContributionRef, UiRuntime } from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { currentLocale, tr } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createReviewStore } from '../../app/reviewState';
import { StageLaunchpad } from '../../app/StageLaunchpad';
import {
  canOpenTerminalSection,
  isHumanOnlyTerminalScope,
  isPersonalTerminalForScope,
  resolveTerminalBackingSession,
  WORKSPACE_FILES_PACKAGE_ID,
} from '../../app/stage/launchpadCore';
import { C, captionTextStyle, fontWeights, layered, radius, sheetStyle } from '../../app/ui';

type Mode = 'baka' | 'root' | 'root-no-bot' | 'regular';

const SAMPLE_TERMINALS = [
  {
    id: 'user-pty',
    initiator: 'user' as const,
    ownership: { kind: 'local' },
    visibility: 'user' as const,
    result: { mode: 'pty' },
  },
  {
    id: 'workspace-pty',
    initiator: 'user' as const,
    ownership: { kind: 'local' },
    visibility: 'model' as const,
    result: { mode: 'pty' },
  },
];

function makeStage(
  pkgId: string,
  id: string,
  title: string,
  icon: string,
  order: number,
): UiContributionRef {
  return {
    key: `${pkgId}:${id}`,
    id,
    declaration: {
      kind: 'stage',
      title: { fallback: title },
      icon,
      order,
      singleton: true,
      launchpad: true,
    },
    instance: {
      instance: pkgId,
      path: pkgId,
      package: { id: pkgId },
    },
  } as unknown as UiContributionRef;
}

mount(() => {
  const rawLocale =
    typeof nativeHost?.systemLocale === 'string' && nativeHost.systemLocale.length > 0
      ? nativeHost.systemLocale
      : 'en';
  currentLocale.set(rawLocale);
  installWorkbenchLocaleCatalog();

  const mode = signal<Mode>('baka');
  const botReady = signal(true);
  const opened = signal('none');
  const guardResult = signal('guard:idle');

  const host = {
    query: async () => null,
    pathLabel: (p: { bytesBase64: string }) => p.bytesBase64,
  } as unknown as Host;

  const reviewStore = createReviewStore();

  const stages: readonly UiContributionRef[] = [
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'terminals', 'Terminal', 'terminal', 20),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'agent-terminals', 'Agent commands', 'app', 30),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'changes', 'Changes', 'diff', 40),
    makeStage(WORKSPACE_FILES_PACKAGE_ID, 'files', 'Files', 'folder', 50),
    makeStage('maka.notes', 'notes', 'Notes', 'note', 15),
    makeStage('community.product-studio', 'studio', 'Product Studio', 'globe', 60),
    makeStage('community.open-artifacts', 'artifacts', 'Open Artifacts', 'app', 70),
  ];

  const runtime = {
    stages: () => stages,
    searchStages: async () => [],
  } as unknown as UiRuntime<JSX.Element>;

  const sessions = () =>
    mode() === 'root-no-bot' ? ['regular-session-1'] : ['regular-session-1', 'bot-session-1'];
  const isHiddenSession = (sid: string) => botReady() && sid === 'bot-session-1';
  const sessionId = () =>
    mode() === 'baka' ? 'bot-session-1' : mode() === 'regular' ? 'regular-session-1' : null;
  const hideWorkspaceTools = () => {
    const sid = sessionId();
    return sid !== null && isHiddenSession(sid);
  };
  const backingSession = () =>
    resolveTerminalBackingSession(sessionId(), sessions(), isHiddenSession);
  const humanOnlyTerminal = () => isHumanOnlyTerminalScope(sessionId(), hideWorkspaceTools());
  const canOpenHumanQuickTerminal = () =>
    humanOnlyTerminal() && canOpenTerminalSection(sessionId(), backingSession());
  const visibleTerminals = () => {
    if (!canOpenTerminalSection(sessionId(), backingSession())) return 'visible:none';
    const ids = SAMPLE_TERMINALS.filter((entry) =>
      isPersonalTerminalForScope(entry, humanOnlyTerminal()),
    ).map((entry) => entry.id);
    return `visible:${ids.join(',') || 'none'}`;
  };

  const probeOpenFile = () => {
    if (humanOnlyTerminal() || sessionId() === null) {
      guardResult.set('openFile:blocked');
      return;
    }
    guardResult.set('openFile:allowed');
  };

  const probeAskAgent = () => {
    if (humanOnlyTerminal() || sessionId() === null) {
      guardResult.set('askAgent:blocked');
      return;
    }
    guardResult.set('askAgent:allowed');
  };

  return (
    <HostProvider value={host}>
      <View
        style={{
          flex: 1,
          backgroundColor: C.background,
          flexDirection: 'row',
        }}
      >
        {/* Left pane: Baka / Session context preview */}
        <View
          style={{
            width: 340,
            borderRightWidth: 1,
            borderRightColor: C.lineSoft,
            padding: 20,
            gap: 12,
            backgroundColor: C.background,
          }}
        >
          <Text style={{ fontSize: 15, fontWeight: fontWeights.semibold, color: C.text }}>
            {mode() === 'baka' ? 'Baka' : mode() === 'regular' ? 'Workspace' : 'Root'}
          </Text>
          <View style={{ ...sheetStyle(12), padding: 12, gap: 6 }}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {mode() === 'baka'
                ? currentLocale().startsWith('zh')
                  ? 'Baka 不直接接触本地文件与命令；右侧栏仅保留本机用户专用的快捷终端。'
                  : 'Baka never touches local files or commands; the Stage offers a local-only Quick terminal for you.'
                : tr('Terminal')}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', gap: 6, flexWrap: 'wrap' }}>
            <Button
              accessibilityLabel="mode:baka"
              onPress={() => mode.set('baka')}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: mode() === 'baka' ? layered(C.card, 'selected') : C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>Baka</Text>
            </Button>
            <Button
              accessibilityLabel="mode:root"
              onPress={() => mode.set('root')}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: mode() === 'root' ? layered(C.card, 'selected') : C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>Root</Text>
            </Button>
            <Button
              accessibilityLabel="mode:root-no-bot"
              onPress={() => mode.set('root-no-bot')}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: mode() === 'root-no-bot' ? layered(C.card, 'selected') : C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>Root (No Bot)</Text>
            </Button>
            <Button
              accessibilityLabel="mode:regular"
              onPress={() => mode.set('regular')}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: mode() === 'regular' ? layered(C.card, 'selected') : C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>Regular</Text>
            </Button>
            <Button
              accessibilityLabel="toggle:botReady"
              onPress={() => botReady.set(!botReady())}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>
                {botReady() ? 'Bot:ready' : 'Bot:pending'}
              </Text>
            </Button>
            <Button
              accessibilityLabel="probe:openFile"
              onPress={probeOpenFile}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>OpenFile</Text>
            </Button>
            <Button
              accessibilityLabel="probe:askAgent"
              onPress={probeAskAgent}
              style={{
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: C.card,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>AskAgent</Text>
            </Button>
          </View>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{opened()}</Text>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{visibleTerminals()}</Text>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{guardResult()}</Text>
        </View>

        {/* Right pane: Stage Launchpad */}
        <View style={{ flex: 1, minWidth: 0, backgroundColor: C.background }}>
          <View
            style={{
              height: 40,
              borderBottomWidth: 1,
              borderBottomColor: C.lineSoft,
              paddingHorizontal: 16,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('New tab')}
            </Text>
            <If when={humanOnlyTerminal()}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Local only')}</Text>
            </If>
          </View>
          <StageLaunchpad
            sessionId={sessionId()}
            hideWorkspaceTools={hideWorkspaceTools}
            canOpenHumanQuickTerminal={canOpenHumanQuickTerminal}
            reviewStore={reviewStore}
            runtime={runtime}
            openTerminals={() => opened.set(`opened:quick-terminal:${mode()}`)}
            openAgentTerminals={() => opened.set('opened:agent-terminals')}
            openChanges={() => opened.set('opened:changes')}
            openFiles={() => opened.set('opened:files')}
            openFile={() => {}}
            openPullRequest={() => {}}
            openPluginStage={(item) => opened.set(`opened:stage:${item.id}`)}
          />
        </View>
      </View>
    </HostProvider>
  );
});
