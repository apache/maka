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
  cleanup,
  computed,
  ErrorBoundary,
  host,
  mount,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from 'nsh';
import { Window } from 'nsh/desktop';
import {
  Button,
  createUiThemeAdapter,
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  presetLooks,
  resolveTheme,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { CompactionDivider, NoteDivider } from '../../app/CompactionDivider';
import { ConversationFindBar } from '../../app/ConversationFindBar';
import { FileDropHint } from '../../app/FileDropHint';
import { Icon, isIconName } from '../../app/Icon';
import { MirrorBrowser } from '../../app/MirrorBrowser';
import { SidebarFoldRow, SidebarSectionChevron } from '../../app/SidebarFoldRow';
import { TerminalFindBar } from '../../app/TerminalFindBar';
import { TokenCount } from '../../app/TokenCount';
import { DocxDocumentView, type DocxFileView } from '../../app/viewers/DocxDocumentView';
import { MediaViewer } from '../../app/viewers/MediaViewer';
import {
  createSelectionQuestion,
  SelectionQuestionGuard,
  type SelectionAsk,
} from '../../app/viewers/SelectionAsk';
import { HostProvider, type Host } from '../../app/host';

type ThemePresetId = 'light' | 'dark' | 'paper-mixed' | 'high-contrast';

function paperMixedDarkSidebarLook(): Look {
  const base = presetLooks.paper;
  return {
    ...base,
    cssVars: {
      ...base.cssVars,
      light: {
        ...base.cssVars.light,
        card: '#101010',
      },
    },
  };
}

function presetConfig(id: ThemePresetId): {
  look: Look | null;
  scheme: 'light' | 'dark';
  highContrast: boolean;
} {
  switch (id) {
    case 'dark':
      return { look: presetLooks.default, scheme: 'dark', highContrast: false };
    case 'paper-mixed':
      return { look: paperMixedDarkSidebarLook(), scheme: 'light', highContrast: false };
    case 'high-contrast':
      return { look: presetLooks.contrast, scheme: 'light', highContrast: true };
    default:
      return { look: presetLooks.default, scheme: 'light', highContrast: false };
  }
}

function makeRuntime(mode: () => ThemePresetId): {
  ui: UiToolkit<JSX.Element>;
  resolved: () => ResolvedTheme;
} {
  const resolved = computed((): ResolvedTheme => {
    const cfg = presetConfig(mode());
    return resolveTheme({
      look: cfg.look,
      environment: {
        systemColorScheme: cfg.scheme,
        colorSchemePreference: cfg.scheme,
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: cfg.highContrast,
        reducedMotion: true,
      },
    });
  });
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  const ui: UiToolkit<JSX.Element> = {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon(name, props) {
      if (isIconName(name)) {
        const color = () => {
          const raw = props?.color;
          return typeof raw === 'function' ? raw() : raw;
        };
        return (
          <Icon name={name} size={props?.size ?? 14} color={color() ?? ''} filled={props?.filled} />
        );
      }
      return <Text style={{ fontSize: props?.size ?? 14 }}>•</Text>;
    },
    toast,
    overlays: {
      toast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
    },
  };
  return { ui, resolved };
}

const SAMPLE_DOCX: DocxFileView = {
  kind: 'docx',
  version: 'v1',
  rangeVersion: 'r1',
  bytes: 18420,
  title: 'Wave 4 Migration Architecture Notes',
  author: 'Maka Engineering',
  paragraphCount: 4,
  wordCount: 86,
  truncated: false,
  markdown: [
    'This document validates **real migrated** `DocxDocumentView` rendering across desktop and terminal idioms.',
    '',
    '## Key Guarantees',
    '',
    '| Surface | Foreground Token | Verified |',
    '| --- | --- | --- |',
    '| Canvas | surfaces.canvas.foregrounds | WCAG AA/AAA |',
    '| Floating | surfaces.floating.foregrounds | WCAG AA/AAA |',
  ].join('\n'),
};

const MOCK_HOST = {
  subscribe: () => ({ dispose() {} }),
  query: async () => ({}),
  assetUri: (value: string) => value,
} as unknown as Host;

function Pr8MigrationHarness() {
  const mode = signal<ThemePresetId>('light');
  const { ui, resolved } = makeRuntime(mode);

  const sidebarOpen = signal(true);
  const convQuery = signal('design');
  const convIndex = signal(1);
  const convClosed = signal(false);
  const termQuery = signal('error');
  const termMatches = signal(0);
  const termClosed = signal(false);
  const refreshCount = signal(0);
  const localClicked = signal(false);

  const selectionQuestion = createSelectionQuestion();
  selectionQuestion.text.set('Why does Paper Light flip sidebar foregrounds?');
  selectionQuestion.pending.set({
    discard: () => {},
  });

  const docxAsk: SelectionAsk = {
    source: 'architecture.docx',
    verify: async () => true,
    question: selectionQuestion,
    current: () => true,
  };

  const stopHostMode = host.on('pr8.setMode', (payload) => {
    const data = payload as {
      mode?: string;
      seq?: number;
      showDropHint?: boolean;
    } | null;
    const next = data?.mode;
    if (next === 'light' || next === 'dark' || next === 'paper-mixed' || next === 'high-contrast') {
      mode.set(next);
    }
    if (typeof data?.seq === 'number') {
      setTimeout(() => {
        void host.call('pr8.rendered', { seq: data.seq }).catch(() => {});
      }, 60);
    }
  });
  cleanup(stopHostMode);
  setTimeout(() => {
    void host.call('pr8.ready', {}).catch(() => {});
  }, 80);

  const content = (
    <ErrorBoundary
      fallback={(err) => (
        <View style={{ padding: 16 }}>
          <Text testID="pr8-error">{String(err)}</Text>
        </View>
      )}
    >
      <HostProvider value={MOCK_HOST}>
        <MakaUiProvider runtime={ui}>
          <View
            testID="pr8-migration-root"
            style={{
              flex: 1,
              flexDirection: 'row',
              backgroundColor: resolved().surfaces.panel.background,
            }}
          >
            {/* Left Canvas Sidebar: verifies SidebarFoldRow + SidebarSectionChevron on Paper Light #101010 */}
            <View
              testID="pr8-canvas-sidebar"
              style={{
                width: 248,
                backgroundColor: resolved().surfaces.canvas.background,
                borderRightWidth: resolved().geometry.lineWidth,
                borderRightColor: resolved().colors.line,
                padding: 12,
                gap: 8,
              }}
            >
              <View
                style={{ flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 8 }}
              >
                <SidebarSectionChevron open={sidebarOpen()} />
                <Text
                  style={{
                    fontSize: FONT_SIZES.small,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: resolved().surfaces.canvas.foregrounds.muted,
                  }}
                >
                  Workspaces
                </Text>
              </View>
              <SidebarFoldRow
                label="Maka Design System"
                accessibilityLabel="Toggle Maka Design System folder"
                open={sidebarOpen()}
                mark={() => (
                  <Icon
                    name="folder"
                    size={13}
                    color={resolved().surfaces.canvas.foregrounds.text}
                  />
                )}
                toggle={() => sidebarOpen.set(!sidebarOpen())}
              />
              <SidebarFoldRow
                label="Older sessions (12)"
                accessibilityLabel="Show older sessions"
                open={false}
                foldable={false}
                toggle={() => sidebarOpen.set(true)}
              />
              <View style={{ marginTop: 12, gap: 6, paddingHorizontal: 8 }}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.small,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: resolved().surfaces.canvas.foregrounds.muted,
                  }}
                >
                  Token Usage
                </Text>
                <View testID="pr8-token-wrap">
                  <TokenCount
                    value={124560}
                    label="Context tokens"
                    style={{ color: resolved().surfaces.canvas.foregrounds.text }}
                  />
                </View>
              </View>
              <View style={{ marginTop: 'auto', gap: 4 }}>
                <Text
                  testID="pr8-theme-probe"
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: resolved().surfaces.canvas.foregrounds.muted,
                  }}
                >
                  {`theme:${mode()}|dark:${resolved().dark ? 1 : 0}|hc:${resolved().highContrast ? 1 : 0}|term:${resolved().terminal ? 1 : 0}`}
                </Text>
                <Text
                  testID="pr8-state-probe"
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: resolved().surfaces.canvas.foregrounds.muted,
                  }}
                >
                  {`fold:${sidebarOpen() ? 1 : 0}|conv:${convIndex()}|convClosed:${convClosed() ? 1 : 0}|termClosed:${termClosed() ? 1 : 0}|refresh:${refreshCount()}|local:${localClicked() ? 1 : 0}|guard:${selectionQuestion.hasText() ? 1 : 0}`}
                </Text>
              </View>
            </View>

            {/* Right Panel Content: Real Migrated Wave 4 Production Components */}
            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ padding: 16, gap: 14 }}>
                {/* Theme switcher bar */}
                <View
                  style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}
                >
                  <Button
                    testID="theme-light"
                    emphasis={mode() === 'light' ? 'primary' : 'default'}
                    size="sm"
                    label="Light"
                    onPress={() => mode.set('light')}
                  />
                  <Button
                    testID="theme-dark"
                    emphasis={mode() === 'dark' ? 'primary' : 'default'}
                    size="sm"
                    label="Dark"
                    onPress={() => mode.set('dark')}
                  />
                  <Button
                    testID="theme-paper-mixed"
                    emphasis={mode() === 'paper-mixed' ? 'primary' : 'default'}
                    size="sm"
                    label="Paper Dark Sidebar"
                    onPress={() => mode.set('paper-mixed')}
                  />
                  <Button
                    testID="theme-high-contrast"
                    emphasis={mode() === 'high-contrast' ? 'primary' : 'default'}
                    size="sm"
                    label="High Contrast"
                    onPress={() => mode.set('high-contrast')}
                  />
                </View>

                {/* Row 1: CompactionDivider + NoteDivider */}
                <Surface level="panel" bordered style={{ padding: 12 }}>
                  <View style={{ gap: 4 }}>
                    <CompactionDivider state="completed" durationMs={() => 2400} />
                    <NoteDivider label="Wave 4 surface-aligned dividers" />
                  </View>
                </Surface>

                {/* Row 2: ConversationFindBar + TerminalFindBar + FileDropHint */}
                <View style={{ flexDirection: 'row', gap: 12, flexWrap: 'wrap' }}>
                  <Surface
                    level="sheet"
                    bordered
                    style={{ flex: 1, minWidth: 360, height: 112, padding: 12 }}
                  >
                    <View style={{ flex: 1, gap: 8 }}>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          fontWeight: FONT_WEIGHTS.medium,
                          color: resolved().surfaces.sheet.foregrounds.secondary,
                        }}
                      >
                        ConversationFindBar (Floating)
                      </Text>
                      <View style={{ flex: 1, position: 'relative' }}>
                        <If when={!convClosed()}>
                          <ConversationFindBar
                            active={() => true}
                            focusSeq={() => 0}
                            query={convQuery}
                            count={() => 5}
                            current={convIndex}
                            topOffset={() => 4}
                            rightOffset={() => 4}
                            onChange={convQuery.set}
                            onStep={(delta) => convIndex.set((convIndex() + delta + 5) % 5)}
                            onClose={() => convClosed.set(true)}
                            onSearchHistory={() => {}}
                          />
                        </If>
                      </View>
                    </View>
                  </Surface>

                  <Surface
                    level="sheet"
                    bordered
                    style={{ flex: 1, minWidth: 340, height: 112, padding: 12 }}
                  >
                    <View style={{ flex: 1, gap: 8 }}>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.secondary,
                          fontWeight: FONT_WEIGHTS.medium,
                          color: resolved().surfaces.sheet.foregrounds.secondary,
                        }}
                      >
                        TerminalFindBar (No results danger tone)
                      </Text>
                      <View style={{ flex: 1, position: 'relative' }}>
                        <If when={!termClosed()}>
                          <TerminalFindBar
                            active={() => true}
                            paneFocused={() => false}
                            focusSeq={() => 0}
                            query={termQuery}
                            count={termMatches}
                            current={() => 0}
                            onChange={termQuery.set}
                            onStep={() => {}}
                            onClose={() => termClosed.set(true)}
                          />
                        </If>
                      </View>
                    </View>
                  </Surface>

                  <View
                    style={{
                      width: 240,
                      height: 112,
                      position: 'relative',
                      borderRadius: 12,
                      overflow: 'hidden',
                    }}
                  >
                    <FileDropHint radius={12} visible />
                  </View>
                </View>

                {/* Row 3: Real Viewers — DocxDocumentView + SelectionQuestionGuard + MediaViewer + MirrorBrowser */}
                <View style={{ flexDirection: 'row', gap: 12, flexWrap: 'wrap' }}>
                  <Surface
                    level="panel"
                    bordered
                    style={{ flex: 1, minWidth: 420, height: 530, padding: 12 }}
                  >
                    <View style={{ flex: 1, minHeight: 0, gap: 8 }}>
                      <SelectionQuestionGuard question={selectionQuestion} textSelection />
                      <DocxDocumentView
                        ask={docxAsk}
                        view={() => SAMPLE_DOCX}
                        onRefresh={() => refreshCount.set(refreshCount() + 1)}
                      />
                    </View>
                  </Surface>

                  <View style={{ flex: 1, minWidth: 320, gap: 12 }}>
                    <Surface level="panel" bordered style={{ height: 224, overflow: 'hidden' }}>
                      <MediaViewer
                        request={{
                          kind: 'file',
                          sessionId: 's1',
                          path: { type: 'workspace', path: 'demo.mp4' } as never,
                        }}
                        name="architecture-walkthrough.mp4"
                        mimeType="video/mp4"
                        bytes={4_820_000}
                      />
                    </Surface>
                    <Surface level="panel" bordered style={{ height: 156, overflow: 'hidden' }}>
                      <MirrorBrowser
                        root={
                          {
                            rootId: 'remote-1',
                            name: 'Mac Studio (Remote)',
                            kind: 'remote',
                            mirrored: false,
                            serverConnectFailure: 'timedOut',
                          } as unknown as Parameters<typeof MirrorBrowser>[0]['root']
                        }
                        selection={() => null}
                        open={() => {}}
                        local={() => localClicked.set(true)}
                      />
                    </Surface>
                  </View>
                </View>
              </View>
            </Scroll>
          </View>
        </MakaUiProvider>
      </HostProvider>
    </ErrorBoundary>
  );

  if (platform.idiom === 'terminal') return content;

  return (
    <Window
      id="pr8-migration"
      title="Maka Design System PR 8 — Wave 4 Real Components"
      defaultSize={{ width: 1360, height: 900 }}
      backgroundColor={resolved().surfaces.panel.background}
    >
      {content}
    </Window>
  );
}

mount(() => <Pr8MigrationHarness />);
