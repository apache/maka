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

import { cleanup, keymap, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  AgentBackendPreference,
  ComposerSession,
  ComposerViewInput,
} from '../../../../../packages/plugin-sdk/src/composer-view.js';
import type { UiCatalog, UiModule } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { Composer } from '../../../../../plugins/agent/composer/ui/Composer';
import { createAttachmentDraft } from '../../app/attachmentDraft';
import type { ScopedHost } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances } from '../../app/plugins/RuntimeView';
import { Button } from '@maka-agent/ui';

type Deferred = { promise: Promise<void>; resolve(): void };
const deferred = (): Deferred => {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => {
    resolve = r;
  });
  return { promise, resolve };
};
const noop = () => {};
const unused = (): never => {
  throw new Error('Unexpected action');
};
const neverWatch = async () => ({ next: () => new Promise<null>(noop), async close() {} });
const backend: AgentBackendPreference = {
  kind: 'model',
  connectionId: 'conn',
  modelId: 'model',
  thinkingLevel: null,
};
const modelDetails = () => ({
  kind: 'ready' as const,
  choice: { selection: backend, sourceName: 'Fixture', label: 'Fixture', thinkingLevels: [] },
});
const stageApi = {
  setTabMeta: noop,
  open: () => false,
  openRawFile: () => false,
  close: noop,
  prompt: () => false,
  openOverlay: () => noop,
  publishActiveContext: noop,
};
const ctl = (label: string, text: string, onPress: () => void) => (
  <Button accessibilityLabel={label} onPress={onPress}>
    <Text>{text}</Text>
  </Button>
);

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const mode = signal<'composer' | 'stage' | 'stage-retry'>('composer');
  const stageGate = deferred();
  const retryGate = deferred();
  let retryAttempts = 0;

  const loading = signal(false);
  const recovering = signal(false);
  const continuing = signal(false);
  const usePending = signal(false);
  const pendingSending = signal(false);
  const draft = signal('hello');
  const pendingDraft = signal('pending hello');

  const attachments = createAttachmentDraft({
    sessionId: 's1',
    client: {
      findUpload: async () => null,
      watchUploads: () => {
        let sent = false;
        return {
          next: () => (!sent ? ((sent = true), Promise.resolve([])) : new Promise(noop)),
          close: noop,
        };
      },
    } as unknown as ScopedHost,
    changed: noop,
    focus: noop,
  });

  const session = {
    sessionId: 's1',
    quotes: () => [],
    removeQuote: noop,
    setQuoteNote: () => true,
    connected: () => true,
    draft,
    changeDraft: (t: string) => draft.set(t),
    editable: () => !loading(),
    loading,
    empty: () => false,
    workspace: () => '/work/alpha',
    sendBlock: () => null,
    error: () => '',
    dismissError: noop,
    notice: () => '',
    metrics: () => '',
    recovering,
    sends: () => [],
    run: () => null,
    execution: () => null,
    prediction: { current: () => null, dismiss: noop },
    stopping: () => false,
    continuation: () => null,
    continuing,
    backend: () => backend,
    modelDetails,
    submit: noop,
    sendRendered: noop,
    permissions: { sessionId: 's1', snapshot: () => null, pending: () => false, error: () => '' },
    queue: {
      sessionId: 's1',
      snapshot: () => ({ revision: 1, entries: [] }),
      running: () => false,
    },
    projectMcp: { proposal: () => null, pending: () => false, error: () => '', notice: () => '' },
    checklist: { read: unused, watch: neverWatch },
    completion: { files: null, sessions: async () => [], skills: async () => ({ items: [] }) },
    attachments: {
      ...attachments,
      sessionId: 's1',
      imageUri: () => '',
      renderPicker: () => <View />,
      intake: noop,
    },
  } as unknown as ComposerSession<JSX.Element>;

  const pending: NonNullable<ReturnType<NonNullable<ComposerViewInput['pending']>>> = {
    id: 'p1',
    workspace: () => '/work/alpha',
    backend: () => backend,
    modelDetails,
    permissions: {
      id: 'p1',
      host: () => ({
        hostCapabilities: { desktop: false, browser: false },
        hostCapabilityCeiling: null,
      }),
      access: () => null,
      requestPermissions: () => null,
      pending: () => false,
      host: () => ({}),
      selectAccess: unused,
      selectRequests: unused,
      selectHost: unused,
    },
    draft: pendingDraft,
    changeDraft: (t: string) => pendingDraft.set(t),
    confirmation: () => 'fixture',
    sending: pendingSending,
    ready: () => true,
    files: () => [],
    picking: () => false,
    intake: unused,
    reportError: unused,
    removeFile: unused,
    openPicker: unused,
    submit: unused,
    completion: {
      files: null,
      sessions: async () => [],
      pathLabel: unused,
      skills: async () => ({ skills: [] }),
    },
  };

  const makeInst = (slug: string, title: string) => ({
    instance: [`${slug}-inst`],
    path: [`${slug}-plugin`],
    package: { id: `maka.${slug}`, version: '1.0.0', revision: `sha256-${slug}` },
    definitionBasis: `def-${slug}`,
    bindingBasis: `bind-${slug}`,
    configuration: {},
    contributions: { panel: { kind: 'stage' as const, title } },
  });
  const catalog: UiCatalog = {
    source: { deployment: 'dep-stage', revision: 1 },
    ui: null,
    instances: [makeInst('stage-demo', 'Demo Stage'), makeInst('stage-retry', 'Retry Stage')],
  };
  const stageMod = (text: string): UiModule<JSX.Element> => ({
    activate: () => ({ exports: { panel: { kind: 'stage', render: () => <Text>{text}</Text> } } }),
  });
  const stageApp = {
    restored: null,
    refresh: async () => {},
    readUi: async () => catalog,
    subscribe: neverWatch,
    async loadUiModule(moduleId: string): Promise<UiModule<JSX.Element>> {
      if (moduleId === 'maka-ui-stage-retry.js') {
        if (++retryAttempts === 1) throw new Error('Transient stage plugin failure');
        await retryGate.promise;
        return stageMod('Retry stage recovered');
      }
      await stageGate.promise;
      return stageMod('Stage content ready');
    },
    bindUi: async () => ({
      imports: {},
      application: () => stageApp,
      pending: async () => [],
      recover: async () => null,
      abandon: async () => {},
      query: async () => null,
      subscribe: neverWatch,
      mutation: async () => null,
      beginMutation: async () => null,
      close: async () => {},
    }),
    beginUiReload: async () => {},
    cancelUiReload: noop,
    reloadUi: noop,
  };
  const stagePlugins = createPlugins(
    stageApp as unknown as Parameters<typeof createPlugins>[0],
    false,
  );
  const renderStage = (pkgId: string, tabKey: string) => (
    <View style={{ width: 320, height: 220 }}>
      <Each
        of={stagePlugins.runtime.stages().filter((r) => r.instance.package.id === pkgId)}
        key={(r) => r.key}
      >
        {(ref) =>
          stagePlugins.runtime.renderStage(ref(), {
            sessionId: 's1',
            workspaceDirectory: () => '/work/alpha',
            tabKey,
            params: {},
            active: () => true,
            docked: () => true,
            fullscreen: () => false,
            stage: stageApi,
          })
        }
      </Each>
    </View>
  );

  cleanup(keymap.bind({}));
  return (
    <View style={{ width: '100%', height: '100%', padding: 12, gap: 8 }}>
      <PluginInstances plugins={stagePlugins} />
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        {ctl('Start Composer Loading', 'L+', () => loading.set(true))}
        {ctl('Stop Composer Loading', 'L-', () => loading.set(false))}
        {ctl('Start Composer Recovering', 'R+', () => recovering.set(true))}
        {ctl('Stop Composer Recovering', 'R-', () => recovering.set(false))}
        {ctl('Start Composer Continuing', 'C+', () => continuing.set(true))}
        {ctl('Stop Composer Continuing', 'C-', () => continuing.set(false))}
        {ctl('Use Pending Composer', 'P', () => usePending.set(true))}
        {ctl('Start Pending Sending', 'S+', () => pendingSending.set(true))}
        {ctl('Stop Pending Sending', 'S-', () => pendingSending.set(false))}
        {ctl('Mode Stage', 'Stage', () => mode.set('stage'))}
        {ctl('Resolve Stage', 'Stage OK', () => stageGate.resolve())}
        {ctl('Mode Stage Retry', 'Retry', () => mode.set('stage-retry'))}
        {ctl('Resolve Retry Stage', 'Retry OK', () => retryGate.resolve())}
      </View>
      <If when={mode() === 'composer'}>
        <Composer
          session={() => (usePending() ? null : session)}
          pending={() => (usePending() ? pending : null)}
          active={() => true}
          stopAction={() => noop}
          attach={noop}
          commands={() => []}
          models={<View />}
          settings={noop}
          chooseWorkspace={noop}
        />
      </If>
      <If when={mode() === 'stage'}>{renderStage('maka.stage-demo', 'demo')}</If>
      <If when={mode() === 'stage-retry'}>{renderStage('maka.stage-retry', 'retry')}</If>
    </View>
  );
}

mount(() => <Fixture />);
