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
  effect,
  type InputRef,
  inputAction,
  keymap,
  List,
  type ListRef,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
  windowSize,
} from 'nsh';
import { Tab, Tabs } from 'nsh/base';
import type { CredentialStatus } from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import type { ConnectionEditor, ConnectionModelTest, ModelSettingsOwner } from './settings';
import { ConnectionLogin } from './ConnectionLogin';
import { baseUrlPlaceholder } from './connectionEndpoint';
import { ExternalAgentSection } from './ExternalAgentSettings';
import { InlineCallout } from './Feedback';
import { useHost } from './host';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import {
  providerExternalRuntimeId,
  providerIdentityKey,
  providerIdentityKeyFromIdentity,
  providerVendorMode,
  providerVendorVariants,
  requiresSubscriptionRiskAck,
  subscriptionRiskDetail,
  variantOptionLabel,
} from './providerCatalog';
import {
  SettingsBody,
  SettingsButton,
  SettingsInput,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
  SettingsSwitchControl,
  SettingsTextArea,
  settingsInset,
} from './SettingsPage';
import {
  C,
  captionTextStyle,
  controlWellRadius,
  ink,
  menuDetailTextStyle,
  motion,
  PILL,
  quietFocusStyle,
  radius,
  segmentedThumbStyle,
  stateLayer,
  fontWeights,
} from './ui';

const terminal = platform.idiom === 'terminal';
const MODEL_FILTER_THRESHOLD = 8;
const modelViewportHeight = () =>
  Math.min(360, Math.max(200, Math.floor(windowSize().height * 0.45)));

const blocked = (o: ModelSettingsOwner) =>
  o.busy() || o.loading() || !!o.openingProvider() || !o.pendingKnown() || o.pending().length > 0;

const submitConnection = (owner: ModelSettingsOwner) => () => {
  const form = owner.editor();
  if (!form || blocked(owner) || (form.baseline && !owner.dirty())) return;
  void owner.saveConnection(owner.action());
};

function VariantMethodSwitch(p: {
  choices: Array<{ value: string; title: string }>;
  value: string;
  disabled: boolean;
  onChange: (key: string) => void;
}) {
  if (platform.idiom === 'terminal')
    return (
      <SettingsSelect
        label={tr('Connection method')}
        value={p.value}
        choices={p.choices}
        disabled={p.disabled}
        change={p.onChange}
      />
    );
  const pill = () => radius(PILL);
  const tabStyle = () =>
    ({
      minHeight: 24,
      paddingHorizontal: 10,
      borderRadius: pill(),
      justifyContent: 'center',
      transitionProperty: 'background-color',
    }) as const;
  return (
    <SettingsRow
      label={tr('Connection method')}
      trailing={
        <Tabs
          orientation="horizontal"
          accessibilityLabel={tr('Connection method')}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            padding: 2,
            gap: 2,
            borderRadius: controlWellRadius(pill(), 2),
            backgroundColor: ink(0.055),
            opacity: p.disabled ? 0.5 : 1,
          }}
          indicatorStyle={{
            top: 2,
            bottom: 2,
            ...segmentedThumbStyle(),
            borderRadius: pill(),
          }}
        >
          <Each of={p.choices} key={(c) => c.value}>
            {(c) => {
              const sel = () => p.value === c().value;
              const color = () => (sel() ? C.text : C.secondary);
              const txt = () => ({
                ...menuDetailTextStyle,
                fontWeight: fontWeights.medium,
                color: color(),
                numberOfLines: 1,
              });
              return (
                <Tab
                  selected={sel()}
                  disabled={p.disabled}
                  onPress={() => !p.disabled && !sel() && p.onChange(c().value)}
                  style={{ ...tabStyle(), transitionDuration: reduceMotion() ? 0 : motion.hoverIn }}
                  hoverStyle={{ backgroundColor: sel() ? 'transparent' : stateLayer('hover') }}
                  activeStyle={{
                    backgroundColor: sel() ? 'transparent' : stateLayer('press'),
                    opacity: 0.72,
                  }}
                  focusVisibleStyle={quietFocusStyle()}
                >
                  <Text style={txt()}>{c().title}</Text>
                </Tab>
              );
            }}
          </Each>
        </Tabs>
      }
    />
  );
}

export function ConnectionForm(props: {
  settings: ModelSettingsOwner;
  externalAgents?: ExternalAgentSettingsOwner;
}) {
  const [o, extOwner] = [props.settings, props.externalAgents];
  const form = () => o.editor()!;
  const auth = () => form().provider.descriptor.authentication;
  const interactive = () => auth().some((x) => x.interactive);
  const keyed = () => auth().some((x) => x.id === 'api-key' && !x.interactive);
  const loginOnly = () =>
    !form().baseline && interactive() && !keyed() && !form().provider.descriptor.anonymous;
  const variants = computed(() =>
    form().baseline ? [] : providerVendorVariants(form().provider.identity, o.providers()),
  );
  const ext = () => {
    const id = !form().baseline ? providerExternalRuntimeId(form().provider.identity) : null;
    if (!id) return null;
    return extOwner?.runtimeOptions().find((r) => r.id === id) ?? null;
  };
  const activeExt = () => (ext() && o.selectedExternal() === ext()!.id ? ext() : null);
  const mode = () => providerVendorMode(form().provider.identity);
  const choices = computed(() => {
    if (form().baseline) return [];
    const [e, key] = [ext(), providerIdentityKeyFromIdentity(form().provider.identity)];
    const base =
      mode() === 'method' && variants().length > 1
        ? variants().map((v) => ({ value: providerIdentityKey(v), title: variantOptionLabel(v) }))
        : e
          ? [{ value: key, title: tr('API key') }]
          : [];
    return e ? [...base, { value: `external:${e.id}`, title: e.name }] : base;
  });
  const variantSwitched = signal<number | null>(null);
  const select = (key: string) => {
    variantSwitched.set(form().instance);
    if (key.startsWith('external:')) return o.selectExternal(key.slice(9));
    o.selectExternal(null);
    const t = variants().find((item) => providerIdentityKey(item) === key);
    if (t) void o.chooseProviderVariant(t.identity);
  };
  const autoFocus = () => !form().baseline && variantSwitched() !== form().instance;
  const val = () =>
    activeExt()
      ? `external:${activeExt()!.id}`
      : providerIdentityKeyFromIdentity(form().provider.identity);
  const note = () =>
    form().baseline && o.connectionFieldsDirty()
      ? tr('Save or discard the connection changes before editing models.')
      : form().baseline && o.modelsDirty()
        ? tr('Unsaved model selection changes.')
        : undefined;
  const extDetail = tr(
    'This agent runs in its native full-access mode. It can read and write files, run commands and access the network outside the Maka sandbox.',
  );
  const std = (
    <ConnectionStandardForm
      settings={o}
      variants={variants}
      mode={mode}
      select={select}
      autoFocus={autoFocus}
    />
  );
  const switcher = (
    <VariantMethodSwitch
      choices={choices()}
      value={val()}
      disabled={blocked(o)}
      onChange={select}
    />
  );
  return (
    <SettingsBody
      footerShown={!activeExt() && !loginOnly() && (!form().baseline || o.dirty())}
      footer={<ConnectionFooter owner={o} note={note()} />}
    >
      <If when={choices().length > 1}>
        <SettingsSection>{switcher}</SettingsSection>
      </If>
      <If when={activeExt()} else={std}>
        <InlineCallout tone="warning" message={activeExt()!.name} detail={extDetail} />
        <ExternalAgentSection owner={extOwner!} query="" runtimeId={activeExt()!.id} />
      </If>
    </SettingsBody>
  );
}
function ConnectionStandardForm(props: {
  settings: ModelSettingsOwner;
  variants: () => ReturnType<typeof providerVendorVariants>;
  mode: () => ReturnType<typeof providerVendorMode>;
  select: (key: string) => void;
  autoFocus: () => boolean;
}) {
  const owner = props.settings;
  const searchInput = signal<InputRef | undefined>(undefined);
  const searchComposing = signal(false);
  const searchFocused = signal(false);
  let modelList: ListRef | undefined;
  const form = () => owner.editor()!;
  const disabled = () => blocked(owner);
  const auth = () => form().provider.descriptor.authentication;
  const interactive = () => auth().some((x) => x.interactive);
  const keyed = () => auth().some((x) => x.id === 'api-key' && !x.interactive);
  const usageAuthentication = () => form().provider.descriptor.usageAuthentication;
  const hasPlanSelect = () =>
    !form().baseline && props.variants().length > 1 && props.mode() === 'plan';
  const hasMainFields = () =>
    Boolean(
      hasPlanSelect() ||
        keyed() ||
        owner.offersDictation() ||
        form().provider.descriptor.customEndpoint ||
        form().baseline,
    );
  const submit = submitConnection(owner);
  const canDiscover = () =>
    !disabled() &&
    !owner.dirty() &&
    (form().provider.descriptor.anonymous || !!owner.credential()?.configured);
  const name = (id: string) => form().baseline?.editing?.modelOverrides?.[id]?.displayName ?? id;
  const isDefault = (id: string) =>
    owner.defaultTarget()?.connectionId === form().baseline?.target.connectionId &&
    owner.defaultTarget()?.modelId === id;
  const modelQueryTrimmed = () => owner.modelQuery().trim();
  const filtered = () => owner.filteredModels();
  const usesModelList = () => !terminal && filtered().length > MODEL_FILTER_THRESHOLD;
  const setModelQuery = (text: string) => {
    const keptList = usesModelList();
    owner.modelQuery.set(text);
    if (keptList && usesModelList()) modelList?.scrollToIndex({ index: 0, animated: false });
  };
  const showsModelFilter = () =>
    owner.modelCount() > MODEL_FILTER_THRESHOLD || !!modelQueryTrimmed();
  effect(() => {
    const node = searchInput();
    if (
      !node ||
      !searchFocused() ||
      !showsModelFilter() ||
      searchComposing() ||
      hasOpenModalSurface()
    )
      return;
    cleanup(
      keymap.bind(
        'escape',
        () => {
          if (owner.modelQuery()) setModelQuery('');
          else node.blur();
        },
        { when: 'always' },
      ),
    );
  });
  const visibleEnabledCount = computed(() => {
    const enabled = owner.enabledModels();
    return filtered().filter((id) => enabled.has(id)).length;
  });
  const allVisibleEnabled = () =>
    filtered().length > 0 && visibleEnabledCount() === filtered().length;
  const noneVisibleEnabled = () => visibleEnabledCount() === 0;
  const modelsSummary = () => {
    const total = owner.modelCount();
    if (!total) return undefined;
    const enabled = owner.enabledModelCount();
    return modelQueryTrimmed()
      ? tr('{enabled} of {total} enabled · {matched} matching', {
          enabled,
          total,
          matched: filtered().length,
        })
      : tr('{enabled} of {total} enabled', { enabled, total });
  };
  const failureLabel = (errorClass: string) =>
    errorClass === 'auth'
      ? tr('Authentication')
      : errorClass === 'timeout'
        ? tr('Timeout')
        : errorClass === 'provider_unavailable'
          ? tr('Provider unavailable')
          : errorClass === 'network'
            ? tr('Network')
            : errorClass === 'invalid_response'
              ? tr('Invalid response')
              : tr('Unknown');
  const testLabel = (state: ConnectionModelTest | undefined) => {
    if (!state) return undefined;
    if (state.kind === 'testing') return tr('Testing…');
    if (state.kind === 'superseded') return tr('Superseded by newer settings');
    if (state.kind === 'not_applicable') return tr('Not tested · no enabled model');
    if (state.kind === 'verified')
      return tr('Verified · {latency} ms', { latency: state.latencyMs });
    const failure = tr('Failed · {category}', { category: failureLabel(state.errorClass) });
    return state.statusCode === null ? failure : `${failure} · HTTP ${state.statusCode}`;
  };
  const checkedAtLabel = (checkedAt: string) => {
    const date = new Date(checkedAt);
    return Number.isNaN(date.getTime()) ? checkedAt : date.toLocaleString();
  };
  const lastTestLabel = () => {
    const last = form().baseline?.editing?.lastTest;
    if (!last) return undefined;
    const time = checkedAtLabel(last.checkedAt);
    if (last.status === 'verified') return tr('Verified · {time}', { time });
    if (last.status === 'needs_reauth') return tr('Authentication required · {time}', { time });
    return tr('{category} · {time}', {
      category: failureLabel(last.errorClass ?? 'unknown'),
      time,
    });
  };
  const modelDescription = (id: string) => {
    const status = testLabel(owner.modelTest(form().baseline!.target.connectionId, id));
    return [name(id) === id ? undefined : id, status].filter(Boolean).join(' · ') || undefined;
  };
  const renderModelRow = (id: () => string, index: () => number) => (
    <SettingsRow
      label={name(id())}
      description={modelDescription(id())}
      line={index() > 0}
      trailing={
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <If when={isDefault(id())}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Default')}</Text>
          </If>
          <SettingsButton
            label={tr(
              owner.modelTest(form().baseline!.target.connectionId, id()) ? 'Retest' : 'Test',
            )}
            accessibilityLabel={tr('Test connection for {id}', { id: id() })}
            tone="quiet"
            disabled={disabled() || owner.busy() || owner.dirty()}
            onPress={inputAction(owner.testModel, { ...owner.action(), modelId: id() })}
          />
          <SettingsButton
            label={tr('Edit model {id}', { id: id() })}
            icon="edit"
            iconOnly
            tone="quiet"
            disabled={disabled() || owner.dirty()}
            onPress={inputAction(owner.editModel, { ...owner.action(), id: id() })}
          />
          <SettingsSwitchControl
            accessibilityLabel={name(id())}
            checked={owner.enabledModels().has(id())}
            disabled={disabled()}
            onChange={inputAction(owner.setModelEnabled, {
              ...owner.action(),
              id: id(),
              enabled: !owner.enabledModels().has(id()),
            })}
          />
        </View>
      }
    />
  );
  return (
    <>
      <If when={interactive()}>
        <If when={requiresSubscriptionRiskAck(form().provider.identity)}>
          <InlineCallout
            tone="warning"
            message={tr('Account restriction risk')}
            detail={subscriptionRiskDetail()}
          />
        </If>
        <ConnectionLogin owner={owner} disabled={disabled()} />
      </If>
      <If when={hasMainFields()}>
        <SettingsSection>
          <If when={hasPlanSelect()}>
            <SettingsSelect
              label={tr('Endpoint & plan')}
              value={providerIdentityKeyFromIdentity(form().provider.identity)}
              choices={props.variants().map((variant) => ({
                value: providerIdentityKey(variant),
                title: variantOptionLabel(variant),
              }))}
              disabled={disabled()}
              change={props.select}
            />
          </If>
          <If when={keyed()}>
            <SettingsInput
              label={tr('API key')}
              value={form().apiKey}
              masked
              autoFocus={props.autoFocus()}
              placeholder={owner.credential()?.configured ? tr('Stored') : undefined}
              change={(text) => owner.edit('apiKey', text)}
              onSubmit={submit}
              disabled={disabled()}
            />
          </If>
          <If when={owner.offersDictation()}>
            <SettingsSwitch
              label={tr('Use for dictation')}
              description={tr('Saving will enable dictation with this connection.')}
              checked={!!form().useForDictation}
              disabled={disabled()}
              onPress={inputAction(owner.toggleDictation, owner.action())}
            />
          </If>
          <If when={form().provider.descriptor.customEndpoint}>
            <SettingsInput
              label={tr('Base URL')}
              value={form().baseUrl}
              autoFocus={props.autoFocus() && !keyed()}
              placeholder={baseUrlPlaceholder(form().provider.descriptor)}
              change={(text) => owner.edit('baseUrl', text)}
              onSubmit={submit}
              disabled={disabled()}
            />
          </If>
          <If when={form().baseline}>
            <SettingsSwitch
              label={tr('Connection enabled')}
              checked={form().enabled}
              disabled={disabled()}
              onPress={inputAction(owner.toggleEnabled, {
                ...owner.action(),
                enabled: !form().enabled,
              })}
            />
          </If>
        </SettingsSection>
      </If>
      <If
        when={
          form().baseline &&
          (usageAuthentication() === 'access_key' || usageAuthentication() === 'team_access_key')
        }
      >
        <UsageAccessKey owner={owner} requiresTeam={usageAuthentication() === 'team_access_key'} />
      </If>
      <If when={form().baseline}>
        <SettingsSection
          title={tr('Models')}
          subtitle={modelsSummary()}
          note={
            owner.discovery() === 'failed'
              ? tr(
                  'Could not fetch models. Check the provider credential, endpoint and network, or add a model manually.',
                )
              : undefined
          }
          noteWarns={owner.discovery() === 'failed'}
          trailing={
            <>
              <If when={form().provider.descriptor.discovery}>
                <SettingsButton
                  label={
                    owner.discovery() === 'fetching' ? tr('Fetching models…') : tr('Fetch models')
                  }
                  accessibilityLabel={tr('Fetch models')}
                  tone="quiet"
                  icon="refresh"
                  disabled={!canDiscover()}
                  onPress={inputAction(owner.discover, owner.action())}
                />
              </If>
              <SettingsButton
                label={tr('Add model')}
                accessibilityLabel={tr('Add model manually')}
                icon="plus"
                disabled={disabled() || owner.dirty()}
                onPress={inputAction(owner.editModel, { ...owner.action(), id: null })}
              />
            </>
          }
        >
          <If when={form().baseline?.editing?.lastTest}>
            <SettingsRow
              label={tr('Latest model check')}
              description={lastTestLabel()}
              tone="muted"
              line={false}
            />
          </If>
          <If when={owner.representativeTest(form().baseline!.target.connectionId)}>
            <SettingsRow
              label={tr('Connection check')}
              description={testLabel(
                owner.representativeTest(form().baseline!.target.connectionId),
              )}
              tone="muted"
            />
          </If>
          <If when={owner.modelCount() > 0 || !!modelQueryTrimmed()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                flexWrap: 'wrap',
                gap: 8,
                paddingLeft: terminal
                  ? 0
                  : showsModelFilter()
                    ? settingsInset
                    : Math.max(0, settingsInset - 8),
                paddingRight: settingsInset,
                paddingVertical: terminal ? 0 : 8,
                borderBottomWidth: terminal ? 0 : 1,
                borderBottomColor: C.lineSoft,
              }}
            >
              <If when={showsModelFilter()}>
                <SettingsSearch
                  contained
                  composing={searchComposing.set}
                  onFocus={() => searchFocused.set(true)}
                  onBlur={() => searchFocused.set(false)}
                  ref={(node) => {
                    searchInput.set(node);
                  }}
                  label={tr('Search models')}
                  value={owner.modelQuery()}
                  change={setModelQuery}
                />
              </If>
              <If when={filtered().length > 0}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                  <SettingsButton
                    label={modelQueryTrimmed() ? tr('Enable matching') : tr('Enable all')}
                    tone="quiet"
                    disabled={disabled() || allVisibleEnabled()}
                    onPress={inputAction(owner.setModelsEnabled, {
                      ...owner.action(),
                      ids: filtered(),
                      enabled: true,
                    })}
                  />
                  <SettingsButton
                    label={modelQueryTrimmed() ? tr('Disable matching') : tr('Disable all')}
                    tone="quiet"
                    disabled={disabled() || noneVisibleEnabled()}
                    onPress={inputAction(owner.setModelsEnabled, {
                      ...owner.action(),
                      ids: filtered(),
                      enabled: false,
                    })}
                  />
                </View>
              </If>
            </View>
          </If>
          <If when={filtered().length > 0}>
            <If
              when={usesModelList()}
              else={
                <Each of={filtered()} key={(id) => id}>
                  {(id, index) => renderModelRow(id, index)}
                </Each>
              }
            >
              <List
                ref={(node) => {
                  modelList = node;
                }}
                each={filtered()}
                keyExtractor={(id) => id}
                estimatedItemSize={48}
                accessibilityLabel={tr('Models')}
                style={{ height: modelViewportHeight() }}
              >
                {(id, index) => renderModelRow(id, index)}
              </List>
            </If>
          </If>
          <If when={!filtered().length && owner.discovery() !== 'fetching'}>
            <SettingsRow
              label={modelQueryTrimmed() ? tr('No matching models.') : tr('No models added yet.')}
              tone="muted"
              line={false}
              trailing={
                <If when={!!modelQueryTrimmed()}>
                  <SettingsButton
                    label={tr('Clear search')}
                    tone="quiet"
                    onPress={() => {
                      setModelQuery('');
                      searchInput()?.focus();
                    }}
                  />
                </If>
              }
            />
          </If>
        </SettingsSection>
      </If>
      <SettingsSection>
        <SettingsRow
          label={tr('Advanced')}
          accessibilityLabel={tr('Advanced connection settings')}
          opens
          disabled={disabled()}
          onPress={inputAction(owner.showAdvanced, owner.action())}
        />
        <If when={form().baseline}>
          <SettingsRow
            label={tr('Delete connection')}
            tone="danger"
            disabled={disabled()}
            onPress={inputAction(owner.confirm, {
              ...owner.action(),
              kind: 'connection',
              modelId: null,
            })}
          />
        </If>
      </SettingsSection>
    </>
  );
}

function UsageAccessKey(props: { owner: ModelSettingsOwner; requiresTeam: boolean }) {
  const owner = props.owner;
  const host = useHost();
  const connectionId = computed(() => owner.editor()?.baseline?.target.connectionId);
  const state = signal<CredentialStatus | 'failed' | null>(null);
  const status = () => {
    const value = state();
    return value === 'failed' ? null : value;
  };
  const accessKeyId = signal('');
  const secretAccessKey = signal('');
  const teamId = signal('');
  let read = 0;
  cleanup(() => {
    read += 1;
  });
  effect(() => {
    const id = connectionId();
    if (!id) return;
    const request = ++read;
    state.set(null);
    void host
      .query('settings', 'credentialStatus', {
        locator: { scope: 'connection', connectionId: id, kind: 'usage' },
      })
      .then(
        (result) => {
          if (request !== read) return;
          state.set(result.kind === 'status' ? result.status : 'failed');
        },
        () => {
          if (request === read) state.set('failed');
        },
      );
  });
  const disabled = () => blocked(owner) || !status();
  const update = async (remove: boolean) => {
    const before = status();
    if (!before || disabled()) return;
    const request = read;
    const updated = await owner.setUsageAccessKey(
      owner.action(),
      before,
      remove
        ? null
        : {
            accessKeyId: accessKeyId().trim(),
            secretAccessKey: secretAccessKey().trim(),
            ...(props.requiresTeam ? { teamId: teamId().trim() } : {}),
          },
    );
    if (!updated || request !== read) return;
    state.set(updated);
    accessKeyId.set('');
    secretAccessKey.set('');
    teamId.set('');
  };
  return (
    <SettingsSection
      title={tr('Usage access key')}
      note={state() === 'failed' ? tr('Usage limits unavailable') : undefined}
    >
      <SettingsInput
        label={tr('Access key ID')}
        value={accessKeyId()}
        placeholder={status()?.configured ? tr('Stored') : undefined}
        change={(value) => accessKeyId.set(value)}
        masked
        disabled={disabled()}
      />
      <SettingsInput
        label={tr('Secret access key')}
        value={secretAccessKey()}
        placeholder={status()?.configured ? tr('Stored') : undefined}
        change={(value) => secretAccessKey.set(value)}
        masked
        disabled={disabled()}
      />
      <If when={props.requiresTeam}>
        <SettingsInput
          label={tr('Token Plan ID')}
          value={teamId()}
          placeholder={status()?.configured ? tr('Stored') : undefined}
          change={(value) => teamId.set(value)}
          disabled={disabled()}
        />
      </If>
      <SettingsRow
        label={tr('Save usage access key')}
        disabled={
          disabled() ||
          !accessKeyId().trim() ||
          !secretAccessKey().trim() ||
          (props.requiresTeam && !teamId().trim())
        }
        onPress={() => void update(false)}
      />
      <If when={status()?.configured}>
        <SettingsRow
          label={tr('Remove usage access key')}
          tone="danger"
          disabled={disabled()}
          onPress={() => void update(true)}
        />
      </If>
    </SettingsSection>
  );
}

export function ConnectionAdvanced(props: { settings: ModelSettingsOwner }) {
  const owner = props.settings;
  const form = () => owner.editor()!;
  const disabled = () => blocked(owner);
  const submit = submitConnection(owner);
  const interactive = () =>
    form().provider.descriptor.authentication.some((method) => method.interactive);
  return (
    <SettingsBody
      footerShown={!form().baseline || owner.dirty()}
      footer={
        <ConnectionFooter
          owner={owner}
          note={
            form().baseline && !owner.connectionFieldsDirty() && owner.modelsDirty()
              ? tr('Unsaved model selection changes.')
              : undefined
          }
        />
      }
    >
      <SettingsSection
        note={
          form().baseline
            ? undefined
            : tr('A unique lowercase name, such as openrouter-work. It stays fixed after creation.')
        }
      >
        <SettingsInput
          label={tr('Connection name')}
          value={form().name}
          change={(text) => owner.edit('name', text)}
          onSubmit={submit}
          disabled={disabled()}
        />
        <SettingsInput
          label={tr('Connection ID')}
          value={form().slug}
          change={(text) => owner.edit('slug', text)}
          onSubmit={submit}
          disabled={disabled()}
          readonly={!!form().baseline}
        />
        <If when={owner.editableBaseUrl() && !form().provider.descriptor.customEndpoint}>
          <SettingsInput
            label={tr('Base URL')}
            value={form().baseUrl}
            placeholder={baseUrlPlaceholder(form().provider.descriptor)}
            change={(text) => owner.edit('baseUrl', text)}
            onSubmit={submit}
            disabled={disabled()}
          />
        </If>
      </SettingsSection>
      <If when={owner.supportsServerSideCompaction()}>
        <SettingsSection>
          <SettingsSwitch
            label={tr('Provider server-side compaction')}
            checked={form().serverSideCompaction}
            disabled={disabled()}
            onPress={inputAction(owner.toggleServerSideCompaction, {
              ...owner.action(),
              enabled: !form().serverSideCompaction,
            })}
          />
        </SettingsSection>
      </If>
      <If when={owner.supportsRequestCompression()}>
        <SettingsSection>
          <SettingsSwitch
            label={tr('Compress HTTP requests (zstd)')}
            checked={form().requestCompression}
            disabled={disabled()}
            onPress={inputAction(owner.toggleRequestCompression, {
              ...owner.action(),
              enabled: !form().requestCompression,
            })}
          />
        </SettingsSection>
      </If>
      <SettingsSection
        title={tr('Advanced request JSON')}
        note={tr('Merged into model requests. Use null to clear.')}
      >
        <SettingsTextArea
          label={tr('Advanced request JSON')}
          value={form().overlay}
          lines={6}
          monospace
          change={(text) => owner.edit('overlay', text)}
          disabled={disabled()}
        />
      </SettingsSection>
      <If when={owner.credential()?.configured}>
        <SettingsSection>
          <SettingsRow
            label={interactive() ? tr('Sign out') : tr('Remove stored provider credential')}
            tone="danger"
            disabled={disabled() || owner.dirty()}
            onPress={inputAction(owner.confirm, {
              ...owner.action(),
              kind: 'key',
              modelId: null,
            })}
          />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function ConnectionFooter(props: { owner: ModelSettingsOwner; note?: string }) {
  const owner = props.owner;
  const form = () => owner.editor()!;
  const modelsOnly = () => !owner.connectionFieldsDirty() && owner.modelsDirty() && !owner.error();
  return (
    <>
      <If when={props.note}>
        <Text style={{ ...captionTextStyle, color: C.muted, flex: 1, minWidth: 160 }}>
          {props.note}
        </Text>
      </If>
      <If when={form().baseline}>
        <If
          when={modelsOnly()}
          else={
            <SettingsButton
              label={tr('Discard changes')}
              accessibilityLabel={tr('Discard changes and reload')}
              tone="quiet"
              disabled={blocked(owner)}
              onPress={inputAction(owner.reloadConnection, owner.action())}
            />
          }
        >
          <SettingsButton
            label={tr('Cancel')}
            accessibilityLabel={tr('Discard model selection changes')}
            tone="quiet"
            disabled={blocked(owner)}
            onPress={inputAction(owner.discardModelSelection, owner.action())}
          />
        </If>
      </If>
      <SettingsButton
        label={
          owner.busy() && !owner.login.state() && owner.discovery() !== 'fetching'
            ? tr('Saving…')
            : tr('Save')
        }
        accessibilityLabel={tr('Save connection')}
        tone="primary"
        disabled={blocked(owner) || !owner.dirty()}
        onPress={inputAction(owner.saveConnection, owner.action())}
      />
    </>
  );
}
