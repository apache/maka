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

import { SettingsAnchor } from './SettingsAnchor';
import { BrandIcon } from './BrandIcon';
import { computed, inputAction, platform, signal, View } from 'nsh';
import type { DecisionModelSettingsOwner } from './decisionModelSettingsState';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import {
  imageGenerationChoiceKey,
  imageGenerationPolicyValue,
  type ImageGenerationSettingsOwner,
} from './imageGenerationSettingsState';
import { settingsModelKey, type ModelSettingsOwner } from './settings';
import { ConnectionAdvanced, ConnectionForm } from './ConnectionForm';
import { DecisionModelEditor, DecisionModelSection } from './DecisionModelSettings';
import {
  CustomAcpAgentEditor,
  ExternalAgentConfirmation,
  ExternalAgentRemoval,
  ExternalAgentSection,
} from './ExternalAgentSettings';
import { CatalogProviderRow, ProviderPicker } from './ProviderPicker';
import { ConnectionModel } from './ConnectionModel';
import { SettingsSkeleton } from './Loading';
import { currentLocale, tr } from './locale';
import { popularCatalogEntries, subscriptionRiskDetail } from './providerCatalog';
import { UsageLimits } from './UsageLimits';
import { ModelShareDialogs, SharedByMeSection, SharedSourceRow } from './ModelShareViews';
import type { ModelShareSettingsOwner } from './modelShareState';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsConsentCheck,
  SettingsDiscard,
  SettingsLede,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSelect,
} from './SettingsPage';
import { sameValue } from '../../../../plugins/shared/value';
import { BuiltinLocalModelsSection } from './BuiltinLocalModelsSection';
import { isBuiltinLocalConnectionEntry } from './builtinLocalModelsCore';
import type { DictationPolishPolicy, VoiceAssetsController } from './dictationSettingsCore';
import type { RealtimeBackendId } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { SettingsOperations } from './settingsOperations';

export function ConnectionSettings(props: {
  owner: ModelSettingsOwner;
  operations?: SettingsOperations;
  voiceAssets?: VoiceAssetsController;
  polishPolicy?: () => DictationPolishPolicy | null;
  onSelectDictationPolish?: (connectionId: string, modelId: string) => Promise<void>;
  externalAgents?: ExternalAgentSettingsOwner;
  decisionModel?: DecisionModelSettingsOwner;
  imageGeneration?: ImageGenerationSettingsOwner;
  modelShares?: ModelShareSettingsOwner;
  realtimeBackend?: () => RealtimeBackendId | null;
}) {
  const owner = props.owner;
  const editingDecision = () => !!props.decisionModel?.editing();
  const editingAcp = () => !!props.externalAgents?.editor();
  const subEditor = () => editingDecision() || editingAcp();
  return (
    <>
      <If when={editingDecision()}>
        <DecisionModelEditor owner={props.decisionModel!} />
      </If>
      <If when={!editingDecision() && editingAcp()}>
        <CustomAcpAgentEditor owner={props.externalAgents!} />
      </If>
      <If when={!subEditor() && owner.page() === 'connections'}>
        <ConnectionList
          owner={owner}
          operations={props.operations}
          voiceAssets={props.voiceAssets}
          polishPolicy={props.polishPolicy}
          onSelectDictationPolish={props.onSelectDictationPolish}
          externalAgents={props.externalAgents}
          decisionModel={props.decisionModel}
          imageGeneration={props.imageGeneration}
          modelShares={props.modelShares}
        />
      </If>
      <If when={!subEditor() && owner.page() === 'providers'}>
        <ProviderPicker
          owner={owner}
          externalAgents={props.externalAgents}
          modelShares={props.modelShares}
          realtimeBackend={props.realtimeBackend}
        />
      </If>
      <If when={!subEditor() && owner.page() === 'connection' && owner.editor()}>
        <ConnectionForm settings={owner} externalAgents={props.externalAgents} />
      </If>
      <If when={!subEditor() && owner.page() === 'advanced' && owner.editor()}>
        <ConnectionAdvanced settings={owner} />
      </If>
      <If when={!subEditor() && owner.page() === 'model' && owner.editor() && owner.model()}>
        <ConnectionModel settings={owner} />
      </If>
      <If when={props.externalAgents?.confirmation() && !owner.discardTarget()}>
        <ExternalAgentConfirmation owner={props.externalAgents!} />
      </If>
      <If when={props.externalAgents?.removeTarget() && !owner.discardTarget()}>
        <ExternalAgentRemoval owner={props.externalAgents!} />
      </If>
      <If when={owner.signInConfirmation() && !owner.discardTarget()}>
        <SignInRiskConfirmation owner={owner} />
      </If>
      <If when={owner.confirmation() && !owner.discardTarget()}>
        <Removal owner={owner} />
      </If>
      <If when={owner.discardTarget()}>
        <Discard owner={owner} />
      </If>
      <If when={props.modelShares}>
        <ModelShareDialogs
          owner={owner}
          shares={props.modelShares!}
          externalAgents={props.externalAgents}
        />
      </If>
    </>
  );
}

function ConnectionList(props: {
  owner: ModelSettingsOwner;
  operations?: SettingsOperations;
  voiceAssets?: VoiceAssetsController;
  polishPolicy?: () => DictationPolishPolicy | null;
  onSelectDictationPolish?: (connectionId: string, modelId: string) => Promise<void>;
  externalAgents?: ExternalAgentSettingsOwner;
  decisionModel?: DecisionModelSettingsOwner;
  imageGeneration?: ImageGenerationSettingsOwner;
  modelShares?: ModelShareSettingsOwner;
}) {
  const owner = props.owner;
  const unavailable = () =>
    owner.busy() ||
    !owner.pendingKnown() ||
    owner.pending().length > 0 ||
    owner.openingProvider() !== null;
  const current = () => {
    const model = owner.defaultModel();
    return model?.kind === 'ready'
      ? settingsModelKey(model.choice.selection)
      : model?.kind === 'unavailable'
        ? settingsModelKey(model.target)
        : '';
  };
  const choices = () => [
    { value: '', title: tr('None') },
    ...owner.modelChoices().map((choice) => ({
      value: settingsModelKey(choice.selection),
      title: choice.label,
      group: choice.connectionName,
    })),
  ];
  const providerByModel = computed(
    () =>
      new Map(
        owner
          .modelChoices()
          .map((choice) => [settingsModelKey(choice.selection), choice.providerId]),
      ),
  );
  const preview = (value: string) => (
    <If when={value}>
      <BrandIcon id={providerByModel().get(value) ?? ''} size={16} />
    </If>
  );
  const terminal = platform.idiom === 'terminal';
  const filteredSources = computed(() => {
    const sources = props.modelShares?.sources() ?? [];
    const query = owner.connectionQuery().trim().toLowerCase();
    if (!query) return sources;
    return sources.filter(
      (source) =>
        source.providerName.toLowerCase().includes(query) ||
        source.note.toLowerCase().includes(query),
    );
  });
  const editableConnections = computed(() =>
    owner.filteredConnections().filter((item) => !isBuiltinLocalConnectionEntry(item)),
  );
  const hasEditableConnections = () =>
    owner.connections().some((item) => !isBuiltinLocalConnectionEntry(item)) ||
    (props.modelShares?.sources().length ?? 0) > 0;
  const hasAnyConnections = () =>
    owner.connections().length > 0 || (props.modelShares?.sources().length ?? 0) > 0;
  const empty = () =>
    !owner.loading() &&
    !owner.connectionsFailed() &&
    !hasAnyConnections() &&
    !owner.connectionQuery().trim() &&
    !props.externalAgents?.loading() &&
    !props.externalAgents?.runtimes().some((r) => r.enabled || r.kind === 'acp');
  const popular = computed(() =>
    popularCatalogEntries(
      owner.providers(),
      currentLocale(),
      props.externalAgents?.runtimeOptions(),
    ),
  );
  return (
    <SettingsBody>
      <If when={empty()}>
        <SettingsLede>{tr('Add your first connection, then fetch or add a model.')}</SettingsLede>
        <If when={popular().length > 0}>
          <SettingsAnchor id="external-agents">
            <SettingsSection title={tr('Popular')}>
              <Each of={popular()} key={(e) => e.id}>
                {(e) => (
                  <CatalogProviderRow
                    e={e()}
                    opening={e().variants.some((v) =>
                      sameValue(v.identity, owner.openingProvider()),
                    )}
                    disabled={unavailable()}
                    onPress={inputAction(owner.chooseProvider, e().defaultProvider.identity)}
                  />
                )}
              </Each>
            </SettingsSection>
          </SettingsAnchor>
        </If>
      </If>
      <If when={owner.connections().length > 0}>
        <SettingsSection>
          <SettingsAnchor id="default-model">
            <SettingsSelect
              label={tr('Default model')}
              description={tr('Used for new conversations.')}
              value={current()}
              choices={choices()}
              choicePreview={preview}
              preview={preview(current())}
              disabled={unavailable() || owner.loading()}
              placeholder={
                owner.defaultModel()?.kind === 'unavailable' ? tr('Unavailable') : tr('None')
              }
              change={(value) => {
                const choice = owner
                  .modelChoices()
                  .find((item) => settingsModelKey(item.selection) === value);
                void owner.setDefault(choice?.selection ?? null);
              }}
            />
          </SettingsAnchor>
          <If when={props.imageGeneration && props.imageGeneration.loaded()}>
            <SettingsAnchor id="image-generation">
              <SettingsSelect
                label={tr('Image generation')}
                value={imageGenerationPolicyValue(props.imageGeneration!.policy())}
                choices={(() => {
                  const ig = props.imageGeneration!;
                  const currentPolicy = ig.policy();
                  const resolved = ig.resolved();
                  const autoTitle =
                    currentPolicy.mode === 'auto' && resolved
                      ? `${tr('Automatic')} · ${resolved.label} (${resolved.connectionName})`
                      : tr('Automatic');
                  const items = [
                    { value: 'auto', title: autoTitle },
                    { value: 'disabled', title: tr('Off') },
                    ...ig.choices().map((item) => ({
                      value: imageGenerationChoiceKey(item),
                      title: `${item.label} · ${item.connectionName}`,
                    })),
                  ];
                  if (currentPolicy.mode === 'target') {
                    const targetKey = imageGenerationChoiceKey(currentPolicy);
                    if (!items.some((item) => item.value === targetKey)) {
                      items.push({
                        value: targetKey,
                        title: `${currentPolicy.modelId} · ${tr('Unavailable')}`,
                      });
                    }
                  }
                  return items;
                })()}
                disabled={unavailable() || owner.loading() || props.imageGeneration!.disabled()}
                onOpen={() => void props.imageGeneration!.load()}
                change={(value) => void props.imageGeneration!.select(value)}
              />
            </SettingsAnchor>
          </If>
        </SettingsSection>
      </If>
      <If when={owner.connections().length > 8 || owner.connectionQuery().trim()}>
        <SettingsSearch
          label={tr('Search connections')}
          value={owner.connectionQuery()}
          change={owner.searchConnections}
        />
      </If>
      <If when={hasEditableConnections()}>
        <SettingsAnchor id="connections">
          <SettingsSection title={tr('Connections')}>
            <Each of={editableConnections()} key={(item) => item.basis.connectionId}>
              {(item) => (
                <If
                  when={props.modelShares}
                  else={
                    <SettingsRow
                      label={item().name}
                      accessibilityLabel={tr('Edit connection {name}', { name: item().name })}
                      tone={item().enabled ? undefined : 'muted'}
                      description={
                        !item().enabled
                          ? tr('Disabled')
                          : item().discovery !== false || item().enabledModelCount > 0
                            ? tr('{count} models', { count: item().enabledModelCount })
                            : undefined
                      }
                      status={
                        item().enabled &&
                        item().discovery !== false &&
                        item().enabledModelCount === 0
                          ? tr('No models')
                          : undefined
                      }
                      leading={<BrandIcon id={item().provider.name} muted={!item().enabled} />}
                      below={
                        <If when={item().enabled && item().usageLimits}>
                          <UsageLimits
                            target={() => ({
                              kind: 'connection',
                              connectionId: item().basis.connectionId,
                              basis: item().basis,
                              sourceName: item().name,
                            })}
                          />
                        </If>
                      }
                      opens
                      disabled={unavailable() || !item().editable}
                      onPress={inputAction(owner.openConnection, item().basis)}
                    />
                  }
                >
                  <View style={{ position: 'relative' }}>
                    <RowLine />
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                      <View style={{ flex: 1, minWidth: 0 }}>
                        <SettingsRow
                          line={false}
                          label={item().name}
                          accessibilityLabel={tr('Edit connection {name}', { name: item().name })}
                          tone={item().enabled ? undefined : 'muted'}
                          description={
                            !item().enabled
                              ? tr('Disabled')
                              : item().discovery !== false || item().enabledModelCount > 0
                                ? tr('{count} models', { count: item().enabledModelCount })
                                : undefined
                          }
                          status={
                            item().enabled &&
                            item().discovery !== false &&
                            item().enabledModelCount === 0
                              ? tr('No models')
                              : undefined
                          }
                          leading={<BrandIcon id={item().provider.name} muted={!item().enabled} />}
                          below={
                            <If when={item().enabled && item().usageLimits}>
                              <UsageLimits
                                target={() => ({
                                  kind: 'connection',
                                  connectionId: item().basis.connectionId,
                                  basis: item().basis,
                                  sourceName: item().name,
                                })}
                              />
                            </If>
                          }
                          opens
                          disabled={unavailable() || !item().editable}
                          onPress={inputAction(owner.openConnection, item().basis)}
                        />
                      </View>
                      <View style={{ paddingRight: terminal ? 0 : 12, flexShrink: 0 }}>
                        <SettingsButton
                          label={tr('Share')}
                          accessibilityLabel={tr('Share {name}', { name: item().name })}
                          tone="quiet"
                          disabled={unavailable()}
                          onPress={() =>
                            props.modelShares!.openCreate(
                              item().basis.connectionId,
                              owner.connections().length > 0,
                            )
                          }
                        />
                      </View>
                    </View>
                  </View>
                </If>
              )}
            </Each>
            <Each of={filteredSources()} key={(source) => source.sourceId}>
              {(source) => (
                <SharedSourceRow
                  source={source()}
                  disabled={unavailable()}
                  onUpdateLink={() => props.modelShares!.openConnect(source())}
                  onDisconnect={() =>
                    props.modelShares!.confirmRemove({ kind: 'remove-source', source: source() })
                  }
                />
              )}
            </Each>
            <If
              when={!editableConnections().length && !filteredSources().length && !owner.loading()}
            >
              <SettingsRow label={tr('No matching connections.')} tone="muted" />
            </If>
            <If when={owner.next() !== null && !owner.connectionsFailed()}>
              <SettingsRow
                label={tr('Show more')}
                tone="muted"
                disabled={owner.loading()}
                onPress={() => void owner.loadConnections(true)}
              />
            </If>
          </SettingsSection>
        </SettingsAnchor>
      </If>
      <If when={!owner.connectionQuery().trim()}>
        <BuiltinLocalModelsSection
          operations={props.operations}
          voiceAssets={props.voiceAssets}
          polishPolicy={props.polishPolicy}
          onSelectDictationPolish={props.onSelectDictationPolish}
          disabled={unavailable}
          onModelsChanged={() => void owner.loadConnections()}
        />
      </If>
      <If when={props.modelShares && !owner.connectionQuery().trim()}>
        <SharedByMeSection shares={props.modelShares!} disabled={unavailable()} />
      </If>
      <If when={props.decisionModel && !owner.connectionQuery().trim()}>
        <DecisionModelSection owner={props.decisionModel!} />
      </If>
      <If when={props.externalAgents}>
        <ExternalAgentSection owner={props.externalAgents!} query={owner.connectionQuery()} />
      </If>
      <Status owner={owner} retry={() => void owner.loadConnections()} />
    </SettingsBody>
  );
}

export function Status(props: { owner: ModelSettingsOwner; retry(): void }) {
  return (
    <>
      <If when={props.owner.loading() && !props.owner.connections().length}>
        <SettingsSkeleton padded={false} rows={3} label={tr('Loading settings…')} />
      </If>
      <If when={!props.owner.loading() && props.owner.connectionsFailed()}>
        <SettingsProblem retry={props.retry} />
      </If>
    </>
  );
}

function Discard(props: { owner: ModelSettingsOwner }) {
  const owner = props.owner;
  return (
    <SettingsDiscard
      name={
        owner.discardTarget() === 'model'
          ? owner.model()?.label || owner.model()?.id
          : owner.editor()?.name
      }
      onDiscard={inputAction(owner.discardEdits, owner.action())}
      onKeep={owner.keepEditing}
    />
  );
}

function Removal(props: { owner: ModelSettingsOwner }) {
  const owner = props.owner;
  const kind = () => owner.confirmation();
  const name = () =>
    kind() === 'model'
      ? owner.model()?.label.trim() || owner.model()?.originalId || ''
      : owner.editor()?.name || '';
  const interactive = () =>
    owner.editor()?.provider.descriptor.authentication.some((method) => method.interactive);
  const label = () =>
    kind() === 'connection'
      ? tr('Delete connection')
      : kind() === 'key'
        ? interactive()
          ? tr('Sign out')
          : tr('Remove stored provider credential')
        : tr('Remove model');
  return (
    <SettingsConfirm
      title={tr('{action}: {name}', { action: label(), name: name() })}
      body={
        kind() === 'connection'
          ? tr(
              'Delete this connection, its stored provider credential and model settings? Existing conversations keep their saved selection.',
            )
          : kind() === 'key'
            ? tr('Remove the stored provider credential? This connection may stop working.')
            : tr('Remove this model from the connection?')
      }
      confirm={label()}
      error={owner.error()}
      destructive
      disabled={owner.busy() || owner.loading()}
      onConfirm={inputAction(owner.remove, owner.removalAction())}
      onCancel={inputAction(owner.cancelRemoval, owner.removalAction())}
    />
  );
}

function SignInRiskConfirmation(props: { owner: ModelSettingsOwner }) {
  const o = props.owner;
  const dis = () => o.busy() || o.loading() || !o.pendingKnown() || o.pending().length > 0;
  const ack = signal(false);
  const submit = () =>
    !o.editor()?.baseline || o.dirty() ? tr('Save and sign in') : tr('Sign in with ChatGPT');
  const provider = () => o.editor()?.provider.identity.name;
  return (
    <SettingsConfirm
      title={tr('ChatGPT sign-in')}
      titleIcon={provider() ? <BrandIcon id={provider()!} /> : undefined}
      body={subscriptionRiskDetail()}
      confirm={submit()}
      confirmDisabled={!ack()}
      disabled={dis()}
      onConfirm={inputAction(o.confirmSignIn, o.action())}
      onCancel={inputAction(o.cancelSignIn, o.action())}
    >
      <SettingsConsentCheck
        label={tr('I understand the account risk')}
        checked={ack()}
        disabled={dis()}
        onChange={() => !dis() && ack.set(!ack())}
      />
    </SettingsConfirm>
  );
}
