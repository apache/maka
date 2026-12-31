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
  DisclosureChevron,
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  presetLooks,
  resolveFocusRingStyle,
  resolveTheme,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { ComposerProjectMcp } from '../../../../../packages/plugin-sdk/src/composer-view.js';
import type {
  InteractionRecord,
  SessionApprovalAnswer,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import type {
  UiContext,
  UiHost,
  UiToolkit,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import {
  createInitialBrowserState,
  type BrowserState,
} from '../../../../../plugins/application/stage-browser/tabState';
import { BrowserStageView } from '../../../../../plugins/application/stage-browser/ui/BrowserStageView';
import { createBrowserTranslator } from '../../../../../plugins/application/stage-browser/ui/i18n';
import { FormRequest } from '../../app/FormRequest';
import { Icon, isIconName } from '../../app/Icon';
import type { FormDraft, FormRequest as FormReq } from '../../app/interaction-form';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from '../../app/ModalDialog';
import { PairingCode } from '../../app/PairingCode';
import { createAppUpdater } from '../../app/appUpdater';
import { ProjectMcp } from '../../app/ProjectMcpConsent';
import { isSessionApprovalReady, SessionApprovalRequest } from '../../app/SessionApprovalRequest';
import { SidebarUpdateButton } from '../../app/SidebarUpdateButton';
import { MiniWindow } from '../../app/ThemeSpecimen';
import { UsageLimitsList, type UsageLimit } from '../../app/UsageLimits';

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
      highContrast: () => resolved().highContrast,
      reducedMotion: () => true,
      uiScale: () => 1,
      isTouchIdiom: () => platform.idiom === 'phone' || platform.idiom === 'pad',
    },
  };
  return { ui, resolved };
}

function makeDemoQrGrid(size = 15): Uint8Array[] {
  return Array.from({ length: size }, (_, y) => {
    const row = new Uint8Array(size);
    for (let x = 0; x < size; x += 1) {
      const finder =
        (x < 5 && y < 5 && (x === 0 || x === 4 || y === 0 || y === 4 || (x === 2 && y === 2))) ||
        (x >= size - 5 &&
          y < 5 &&
          (x === size - 5 ||
            x === size - 1 ||
            y === 0 ||
            y === 4 ||
            (x === size - 3 && y === 2))) ||
        (x < 5 &&
          y >= size - 5 &&
          (x === 0 || x === 4 || y === size - 5 || y === size - 1 || (x === 2 && y === size - 3)));
      row[x] = finder || (x * 7 + y * 13) % 5 === 0 ? 1 : 0;
    }
    return row;
  });
}

const SAMPLE_PROPOSAL: NonNullable<ReturnType<ComposerProjectMcp['proposal']>> = {
  kind: 'configuration',
  trusted: false,
  revision: 'rev-wave3-1',
  path: '/workspace/.maka/mcp.json',
  servers: [
    {
      name: 'workspace-tools',
      launch: 'node ./scripts/mcp-server.mjs',
      environment: ['NODE_ENV'],
      headers: [],
      readOnlyTools: ['search_docs', 'inspect_schema'],
      preapproved: false,
    },
    {
      name: 'issue-tracker',
      launch: 'https://mcp.example.com/v1',
      environment: [],
      headers: ['Authorization'],
      readOnlyTools: [],
      preapproved: false,
    },
  ],
  disabled: ['legacy-runner'],
};

const SAMPLE_LIMITS: UsageLimit[] = [
  { kind: 'balance', label: 'Workspace credits', amount: 42.5, unit: 'USD' },
  {
    kind: 'window',
    label: '5-hour window',
    period: { kind: 'duration', seconds: 5 * 3600 },
    usedPercent: 36,
    resetsAt: null,
  },
  {
    kind: 'window',
    label: 'Weekly quota',
    period: { kind: 'duration', seconds: 7 * 86400 },
    usedPercent: 84,
    resetsAt: null,
  },
  {
    kind: 'window',
    label: 'Burst allowance',
    period: { kind: 'duration', seconds: 3600 },
    usedPercent: 96,
    resetsAt: null,
  },
];

const SAMPLE_FORM: FormReq = {
  kind: 'form',
  toolUseId: 'tool-wave3-1',
  requester: { name: 'Release Assistant', source: 'maka.release' },
  message: 'Confirm release target options before packaging.',
  fields: [
    {
      name: 'target',
      kind: 'single_select',
      label: 'Release channel',
      required: true,
      options: [
        { value: 'stable', label: 'Stable' },
        { value: 'nightly', label: 'Nightly' },
      ],
    },
    {
      name: 'dryRun',
      kind: 'boolean',
      label: 'Dry run only',
      required: false,
    },
  ],
};

const SAMPLE_OPEN_CHILD_RECORD: InteractionRecord = {
  id: 'int-child-wave3',
  execution: {
    sessionId: 'sess-wave3-child',
    turnId: 'turn-1',
    runId: 'run-1',
  },
  request: {
    kind: 'client_capability',
    target: {
      providerId: 'maka_workspace_computer',
      contractId: 'maka_workspace_computer_v1',
      serverId: 'maka_workspace_computer',
      toolName: 'Browser',
      capability: 'browser',
      scope: { kind: 'browser_origin', origin: 'https://docs.example.com' },
    },
    basis: {
      boundaryRevision: 3,
      binding: {
        id: '12345678-1234-1234-1234-123456789abc',
        permissionEpoch: 1,
      },
    },
  },
  createdAt: '2026-12-31T00:00:00Z',
} as unknown as InteractionRecord;

const SAMPLE_CLOSED_CHILD_RECORD: InteractionRecord = {
  ...SAMPLE_OPEN_CHILD_RECORD,
  outcome: {
    kind: 'cancelled',
    reason: 'superseded',
  },
} as unknown as InteractionRecord;

const SAMPLE_CHILD_ANSWER: SessionApprovalAnswer = {
  kind: 'client_capability',
  decision: 'allow',
};

mount(() => {
  const mode = signal<ThemePresetId>('light');
  const { ui, resolved } = makeRuntime(mode);

  const disclosureOpen = signal(false);
  const mcpAction = signal<'idle' | 'trusted' | 'declined'>('idle');
  const modalOpen = signal(false);
  const childPending = signal(false);
  const approvalSubmitted = signal(0);
  const approvalCancelled = signal(0);
  const activeChild = () =>
    childPending() ? SAMPLE_OPEN_CHILD_RECORD : SAMPLE_CLOSED_CHILD_RECORD;
  const approvalReady = () => isSessionApprovalReady(activeChild());
  const cancelApprovalModal = () => {
    approvalCancelled.set(approvalCancelled() + 1);
    modalOpen.set(false);
  };
  const submitApprovalModal = () => {
    if (!approvalReady()) return;
    approvalSubmitted.set(approvalSubmitted() + 1);
    modalOpen.set(false);
  };

  const demoUpdater = createAppUpdater(
    {
      call: async (method) => {
        if (method === 'updater.state') {
          return {
            status: 'ready',
            channel: 'release',
            currentVersion: '0.4.0',
            canInstall: true,
            available: {
              version: '0.4.1',
              url: 'https://github.com/apache/maka/releases/tag/v0.4.1',
              notes: 'Improved contrast and shared UI recipes.',
              releaseUrl: 'https://github.com/apache/maka/releases',
            },
            error: null,
          };
        }
        return null;
      },
      on: () => () => {},
      openUrl: async () => {},
    },
    platform.idiom !== 'terminal',
  );
  const formDrafts = signal<FormDraft[]>([
    { included: true, value: 'stable', hidden: false },
    { included: true, value: true, hidden: false },
  ]);
  const browserState = signal<BrowserState>(createInitialBrowserState());
  const qrGrid = makeDemoQrGrid(15);

  const mcpOwner: ComposerProjectMcp = {
    proposal: () => SAMPLE_PROPOSAL,
    pending: () => false,
    pendingAction: () => null,
    resuming: () => false,
    error: () => '',
    notice: () => '',
    trust: async () => {
      mcpAction.set('trusted');
    },
    decline: async () => {
      mcpAction.set('declined');
    },
    dismiss: () => {},
  };

  const browserContext = {
    host: {} as UiHost,
    ui,
  } as unknown as UiContext<UiHost, JSX.Element>;

  const browserTranslator = createBrowserTranslator(() => 'en');

  const stopHostMode = host.on('pr7.setMode', (payload) => {
    const data = payload as {
      mode?: string;
      seq?: number;
      interactiveOverlay?: boolean;
      showDisclosure?: boolean;
      approvalReady?: boolean;
    } | null;
    const next = data?.mode;
    if (next === 'light' || next === 'dark' || next === 'paper-mixed' || next === 'high-contrast') {
      mode.set(next);
    }
    if (typeof data?.showDisclosure === 'boolean') {
      disclosureOpen.set(data.showDisclosure);
    }
    if (typeof data?.approvalReady === 'boolean') {
      childPending.set(data.approvalReady);
    }
    modalOpen.set(Boolean(data?.interactiveOverlay));
    if (typeof data?.seq === 'number') {
      setTimeout(() => {
        void host.call('pr7.rendered', { seq: data.seq }).catch(() => {});
      }, 60);
    }
  });
  cleanup(stopHostMode);
  setTimeout(() => {
    void host.call('pr7.ready', {}).catch(() => {});
  }, 80);

  const content = (
    <ErrorBoundary
      fallback={(err) => (
        <View style={{ padding: 16 }}>
          <Text testID="pr7-error">{String(err)}</Text>
        </View>
      )}
    >
      <MakaUiProvider runtime={ui}>
        <View
          testID="pr7-migration-root"
          style={{
            flex: 1,
            backgroundColor: resolved().surfaces.panel.background,
            padding: 16,
            gap: 12,
          }}
        >
          {/* Theme switcher + probe bar */}
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              flexWrap: 'wrap',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Button
                testID="theme-light"
                size="sm"
                label="Light"
                emphasis={mode() === 'light' ? 'primary' : 'default'}
                onPress={() => mode.set('light')}
              />
              <Button
                testID="theme-dark"
                size="sm"
                label="Dark"
                emphasis={mode() === 'dark' ? 'primary' : 'default'}
                onPress={() => mode.set('dark')}
              />
              <Button
                testID="theme-paper-mixed"
                size="sm"
                label="Paper Dark Sidebar"
                emphasis={mode() === 'paper-mixed' ? 'primary' : 'default'}
                onPress={() => mode.set('paper-mixed')}
              />
              <Button
                testID="theme-high-contrast"
                size="sm"
                label="High Contrast"
                emphasis={mode() === 'high-contrast' ? 'primary' : 'default'}
                onPress={() => mode.set('high-contrast')}
              />
              <Button
                testID="open-approval-modal"
                size="sm"
                label="Open Approval Modal"
                emphasis="default"
                onPress={() => modalOpen.set(true)}
              />
              <View
                testID="sidebar-canvas-preview"
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: resolved().terminal ? 0 : 8,
                  backgroundColor: resolved().surfaces.canvas.background,
                  borderWidth: resolved().geometry.lineWidth,
                  borderColor: resolved().colors.lineSoft,
                }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    color: resolved().surfaces.canvas.foregrounds.secondary,
                  }}
                >
                  Sidebar
                </Text>
                <SidebarUpdateButton updater={demoUpdater} />
              </View>
            </View>
            <Text
              testID="pr7-theme-probe"
              style={{
                fontSize: FONT_SIZES.small,
                color: resolved().surfaces.panel.foregrounds.muted,
              }}
            >
              {`theme:${mode()}|dark:${resolved().dark ? 1 : 0}|hc:${resolved().highContrast ? 1 : 0}|term:${resolved().terminal ? 1 : 0}`}
            </Text>
            <Text
              testID="pr7-state-probe"
              style={{
                fontSize: FONT_SIZES.small,
                color: resolved().surfaces.panel.foregrounds.muted,
              }}
            >
              {`disc:${disclosureOpen() ? 1 : 0}|mcp:${mcpAction()}|chan:${String(formDrafts()[0]?.value)}|modal:${modalOpen() ? 1 : 0}|ready:${approvalReady() ? 1 : 0}|app:${approvalSubmitted()}|can:${approvalCancelled()}|tabs:${browserState().tabs.length}`}
            </Text>
          </View>

          <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
            <View style={{ flexDirection: 'row', gap: 14, alignItems: 'flex-start' }}>
              {/* Left column: ProjectMcp + UsageLimits + FormRequest + DisclosureChevron + PairingCode */}
              <View style={{ flex: 1, minWidth: 0, gap: 12 }}>
                <ProjectMcp owner={mcpOwner} />

                <Surface level="group" bordered radius={12} style={{ padding: 12, gap: 10 }}>
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: resolved().surfaces.group.foregrounds.text,
                      }}
                    >
                      Usage limits & DisclosureChevron
                    </Text>
                    <Button
                      testID="toggle-disclosure"
                      emphasis="quiet"
                      size="sm"
                      focusStyle={resolveFocusRingStyle(resolved())}
                      onPress={() => disclosureOpen.set(!disclosureOpen())}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <DisclosureChevron open={disclosureOpen()} />
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            color: resolved().surfaces.group.foregrounds.secondary,
                          }}
                        >
                          {disclosureOpen() ? 'Hide pairing QR' : 'Show pairing QR'}
                        </Text>
                      </View>
                    </Button>
                  </View>
                  <UsageLimitsList limits={() => SAMPLE_LIMITS} />
                  <If when={disclosureOpen()}>
                    <View style={{ flexDirection: 'row', gap: 12, paddingTop: 4 }}>
                      <PairingCode grid={qrGrid} size={112} centered={false} />
                      <PairingCode
                        grid={qrGrid}
                        size={112}
                        centered={false}
                        expired
                        expiredLabel="Code expired"
                        regenerateLabel="Refresh"
                        onRegenerate={() => {}}
                      />
                    </View>
                  </If>
                </Surface>

                <Surface level="sheet" bordered radius={12} style={{ padding: 12 }}>
                  <FormRequest
                    request={SAMPLE_FORM}
                    drafts={formDrafts()}
                    problems={[null, 'Dry run skips publishing artifacts.']}
                    blocked={false}
                    action={(index, change) => () => {
                      formDrafts.set(
                        formDrafts().map((item, i) =>
                          i === index ? { ...item, ...change } : item,
                        ),
                      );
                    }}
                    edit={(index, _orig, value) => {
                      formDrafts.set(
                        formDrafts().map((item, i) => (i === index ? { ...item, value } : item)),
                      );
                    }}
                  />
                </Surface>
              </View>

              {/* Right column: ThemeSpecimen MiniWindow + BrowserStageView */}
              <View style={{ flex: 1, minWidth: 0, gap: 12 }}>
                <Surface level="sheet" bordered radius={12} style={{ overflow: 'hidden' }}>
                  <MiniWindow look={() => presetLooks.paper} dark={resolved().dark} />
                </Surface>

                <Surface
                  level="panel"
                  bordered
                  radius={12}
                  style={{ height: 320, overflow: 'hidden' }}
                >
                  <BrowserStageView
                    stageProps={
                      {
                        sessionId: 'sess-wave3',
                        itemId: 'stage-browser-1',
                        params: () => ({}),
                        active: true,
                        close: () => {},
                        stage: {
                          publishActiveContext: () => {},
                          setTabMeta: () => {},
                          prompt: () => true,
                        },
                      } as unknown as Parameters<typeof BrowserStageView>[0]['stageProps']
                    }
                    context={browserContext}
                    state={browserState}
                    setState={(next) => browserState.set(next)}
                    consumeRouteParams={() => ({ applied: false, ok: true })}
                    t={browserTranslator}
                  />
                </Surface>
              </View>
            </View>
          </Scroll>

          <If when={modalOpen()}>
            <ModalDialog
              size="form"
              accessibilityLabel="Child session approval"
              onCancel={cancelApprovalModal}
            >
              <DialogHeader
                title="Review child session capability"
                detail="Approve or inspect the requested browser origin permission."
                trailing={<DialogClose onPress={cancelApprovalModal} />}
              />
              <SessionApprovalRequest
                child={activeChild()}
                answer={SAMPLE_CHILD_ANSWER}
                surface="modal"
              />
              <DialogFooter>
                <If when={!approvalReady()}>
                  <Button
                    testID="refresh-child-request"
                    emphasis="default"
                    label="Refresh child request"
                    onPress={() => childPending.set(true)}
                  />
                </If>
                <Button emphasis="quiet" label="Cancel" onPress={cancelApprovalModal} />
                <Button
                  testID="approve-child-decision"
                  emphasis="primary"
                  label="Approve child decision"
                  disabled={!approvalReady()}
                  onPress={submitApprovalModal}
                />
              </DialogFooter>
            </ModalDialog>
          </If>
        </View>
      </MakaUiProvider>
    </ErrorBoundary>
  );

  if (platform.idiom === 'terminal') return content;
  return (
    <Window id="main" title="Maka UI PR 7 Wave 3 Migration">
      {content}
    </Window>
  );
});
