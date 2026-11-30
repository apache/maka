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
  inputAction,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
} from 'nsh';
import { Tab, Tabs } from 'nsh/base';
import type { CredentialStatus } from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import type { ModelSettingsOwner } from './settings';
import { ConnectionLogin } from './ConnectionLogin';
import { ExternalAgentSection } from './ExternalAgentSettings';
import { InlineCallout } from './Feedback';
import { useHost } from './host';
import { tr } from './locale';
import {
  providerExternalRuntimeId,
  providerIdentityKey,
  providerIdentityKeyFromIdentity,
  providerVendorMode,
  providerVendorVariants,
  requiresSubscriptionRiskAck,
  variantOptionLabel,
} from './providerCatalog';
import {
  RowLine,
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
import { C, captionTextStyle, isDark, menuDetailTextStyle, quietFocusStyle, radius } from './ui';

const blocked = (owner: ModelSettingsOwner) =>
  owner.busy() ||
  owner.loading() ||
  owner.openingProvider() !== null ||
  !owner.pendingKnown() ||
  owner.pending().length > 0;

function VariantMethodSwitch(props: {
  choices: Array<{ value: string; title: string }>;
  value: string;
  disabled: boolean;
  onChange: (key: string) => void;
}) {
  if (platform.idiom === 'terminal')
    return (
      <SettingsSelect
        label={tr('Connection method')}
        value={props.value}
        choices={props.choices}
        disabled={props.disabled}
        change={props.onChange}
      />
    );
  const r6 = radius(6);
  const bg = (sel: boolean, d: string, l: string) => (sel ? 'transparent' : isDark() ? d : l);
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
            borderRadius: radius(8),
            backgroundColor: isDark() ? C.surface : C.raised,
            opacity: props.disabled ? 0.5 : 1,
          }}
          indicatorStyle={{
            top: 2,
            bottom: 2,
            borderRadius: r6,
            backgroundColor: isDark() ? C.pressed : C.background,
          }}
        >
          <Each of={props.choices} key={(c) => c.value}>
            {(c) => {
              const sel = () => props.value === c().value;
              return (
                <Tab
                  selected={sel()}
                  disabled={props.disabled}
                  onPress={() => !props.disabled && !sel() && props.onChange(c().value)}
                  style={{
                    minHeight: 24,
                    paddingHorizontal: 10,
                    borderRadius: r6,
                    justifyContent: 'center',
                    transitionProperty: 'background-color',
                    transitionDuration: reduceMotion() ? 0 : 120,
                  }}
                  hoverStyle={{ backgroundColor: bg(sel(), C.raised, C.surface) }}
                  activeStyle={{ backgroundColor: bg(sel(), C.raised, C.pressed), opacity: 0.72 }}
                  focusVisibleStyle={quietFocusStyle()}
                >
                  <Text
                    style={{
                      ...menuDetailTextStyle,
                      fontWeight: '500',
                      color: sel() ? C.text : C.secondary,
                      numberOfLines: 1,
                    }}
                  >
                    {c().title}
                  </Text>
                </Tab>
              );
            }}
          </Each>
        </Tabs>
      }
    />
  );
}

function createMethodState(o: ModelSettingsOwner, externalAgents?: ExternalAgentSettingsOwner) {
  const form = () => o.editor()!;
  const variants = computed(() =>
    form().baseline ? [] : providerVendorVariants(form().provider.identity, o.providers()),
  );
  let cachedExt: { id: string; name: string } | null = null;
  const ext = () => {
    const id = !form().baseline ? providerExternalRuntimeId(form().provider.identity) : null;
    if (!id) return null;
    const found = externalAgents?.runtimes().find((r) => r.id === id) ?? null;
    if (found) cachedExt = { id: found.id, name: found.name };
    else if (cachedExt?.id === id && (externalAgents?.loading() || blocked(o))) return cachedExt;
    return found;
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
  const select = (key: string) => {
    if (key.startsWith('external:')) return o.selectExternal(key.slice(9));
    o.selectExternal(null);
    const t = variants().find((item) => providerIdentityKey(item) === key);
    if (t) void o.chooseProviderVariant(t.identity);
  };
  const value = () =>
    activeExt()
      ? `external:${activeExt()!.id}`
      : providerIdentityKeyFromIdentity(form().provider.identity);
  return { variants, mode, activeExt, choices, value, select };
}
export function ConnectionForm(props: {
  settings: ModelSettingsOwner;
  externalAgents?: ExternalAgentSettingsOwner;
}) {
  const m = createMethodState(props.settings, props.externalAgents);
  const bar = () => (
    <SettingsSection>
      <VariantMethodSwitch
        choices={m.choices()}
        value={m.value()}
        disabled={blocked(props.settings)}
        onChange={m.select}
      />
    </SettingsSection>
  );
  return (
    <If
      when={m.activeExt()}
      else={<ConnectionStandardForm settings={props.settings} methods={m} bar={bar} />}
    >
      <SettingsBody footerShown={false}>
        {bar()}
        <InlineCallout
          tone="warning"
          message={m.activeExt()!.name}
          detail={tr(
            'This agent runs in its native full-access mode. It can read and write files, run commands and access the network outside the Maka sandbox.',
          )}
        />
        <ExternalAgentSection
          owner={props.externalAgents!}
          query=""
          runtimeId={m.activeExt()!.id}
        />
      </SettingsBody>
    </If>
  );
}
function ConnectionStandardForm(props: {
  settings: ModelSettingsOwner;
  methods: ReturnType<typeof createMethodState>;
  bar: () => ReturnType<typeof SettingsSection>;
}) {
  const owner = props.settings;
  const form = () => owner.editor()!;
  const disabled = () => blocked(owner);
  const interactive = () =>
    form().provider.descriptor.authentication.some((method) => method.interactive);
  const usageAuthentication = () => form().provider.descriptor.usageAuthentication;
  const keyed = () =>
    form().provider.descriptor.authentication.some(
      (method) => method.id === 'api-key' && !method.interactive,
    );
  const loginPrimaryCreate = () =>
    !form().baseline && interactive() && !keyed() && !form().provider.descriptor.anonymous;
  const canDiscover = () =>
    !disabled() &&
    !owner.dirty() &&
    (form().provider.descriptor.anonymous || !!owner.credential()?.configured);
  const name = (id: string) => form().baseline?.editing?.modelOverrides?.[id]?.displayName ?? id;
  const isDefault = (id: string) =>
    owner.defaultTarget()?.connectionId === form().baseline?.target.connectionId &&
    owner.defaultTarget()?.modelId === id;
  return (
    <SettingsBody
      footerShown={!loginPrimaryCreate() && (!form().baseline || owner.dirty())}
      footer={
        <ConnectionFooter
          owner={owner}
          note={
            form().baseline && owner.dirty()
              ? tr('Save or discard the connection changes before editing models.')
              : undefined
          }
        />
      }
    >
      <If when={props.methods.choices().length > 1}>{props.bar()}</If>
      <If when={interactive()}>
        <If when={requiresSubscriptionRiskAck(form().provider.identity)}>
          <InlineCallout
            tone="warning"
            message={tr('Account restriction risk')}
            detail={tr(
              'This uses personal subscription OAuth rather than the official API, which may trigger rate limits or account restrictions under provider terms. Use an API key for production or heavy workloads.',
            )}
          />
        </If>
        <ConnectionLogin owner={owner} disabled={disabled()} />
      </If>
      <SettingsSection>
        <If
          when={
            !form().baseline &&
            props.methods.variants().length > 1 &&
            props.methods.mode() === 'plan'
          }
        >
          <SettingsSelect
            label={tr('Endpoint & plan')}
            value={providerIdentityKeyFromIdentity(form().provider.identity)}
            choices={props.methods.variants().map((variant) => ({
              value: providerIdentityKey(variant),
              title: variantOptionLabel(variant),
            }))}
            disabled={disabled()}
            change={props.methods.select}
          />
        </If>
        <If when={keyed()}>
          <SettingsInput
            label={tr('API key')}
            value={form().apiKey}
            masked
            placeholder={owner.credential()?.configured ? tr('Stored') : undefined}
            change={(text) => owner.edit('apiKey', text)}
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
            change={(text) => owner.edit('baseUrl', text)}
            disabled={disabled()}
          />
        </If>
        <SettingsSwitch
          label={tr('Connection enabled')}
          checked={form().enabled}
          disabled={disabled()}
          onPress={inputAction(owner.toggleEnabled, {
            ...owner.action(),
            enabled: !form().enabled,
          })}
        />
      </SettingsSection>
      <If
        when={
          form().baseline &&
          (usageAuthentication() === 'access_key' || usageAuthentication() === 'team_access_key')
        }
      >
        <UsageAccessKey owner={owner} requiresTeam={usageAuthentication() === 'team_access_key'} />
      </If>
      <If when={form().baseline && (owner.modelCount() > 8 || owner.modelQuery().trim())}>
        <SettingsSearch
          label={tr('Search models')}
          value={owner.modelQuery()}
          change={(text) => owner.modelQuery.set(text)}
        />
      </If>
      <If when={form().baseline}>
        <SettingsSection
          title={tr('Models · {count}', { count: owner.modelCount() })}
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
                tone="quiet"
                icon="plus"
                disabled={disabled() || owner.dirty()}
                onPress={inputAction(owner.editModel, { ...owner.action(), id: null })}
              />
            </>
          }
        >
          <Each of={owner.filteredModels()} key={(id) => id}>
            {(id) => (
              <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                <RowLine />
                <View style={{ flex: 1, minWidth: 0 }}>
                  <SettingsRow
                    label={name(id())}
                    description={name(id()) === id() ? undefined : id()}
                    accessibilityLabel={tr('Edit model {id}', { id: id() })}
                    trailing={
                      <If when={isDefault(id())}>
                        <Text style={{ ...captionTextStyle, color: C.secondary }}>
                          {tr('Default')}
                        </Text>
                      </If>
                    }
                    opens
                    line={false}
                    disabled={disabled() || owner.dirty()}
                    onPress={inputAction(owner.editModel, { ...owner.action(), id: id() })}
                  />
                </View>
                <View
                  style={{
                    paddingHorizontal: settingsInset,
                    alignSelf: 'stretch',
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <SettingsSwitchControl
                    accessibilityLabel={name(id())}
                    checked={owner.enabledModels().has(id())}
                    disabled={disabled() || owner.dirty()}
                    onChange={inputAction(owner.setModelEnabled, {
                      ...owner.action(),
                      id: id(),
                      enabled: !owner.enabledModels().has(id()),
                    })}
                  />
                </View>
              </View>
            )}
          </Each>
          <If when={!owner.filteredModels().length && owner.discovery() !== 'fetching'}>
            <SettingsRow
              label={
                owner.modelQuery().trim() ? tr('No matching models.') : tr('No models added yet.')
              }
              tone="muted"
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
    </SettingsBody>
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
  const interactive = () =>
    form().provider.descriptor.authentication.some((method) => method.interactive);
  return (
    <SettingsBody
      footerShown={!form().baseline || owner.dirty()}
      footer={<ConnectionFooter owner={owner} />}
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
          disabled={disabled()}
        />
        <SettingsInput
          label={tr('Connection ID')}
          value={form().slug}
          change={(text) => owner.edit('slug', text)}
          disabled={disabled()}
          readonly={!!form().baseline}
        />
        <If when={owner.editableBaseUrl() && !form().provider.descriptor.customEndpoint}>
          <SettingsInput
            label={tr('Base URL')}
            value={form().baseUrl}
            change={(text) => owner.edit('baseUrl', text)}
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
  return (
    <>
      <If when={props.note}>
        <Text style={{ ...captionTextStyle, color: C.muted, flex: 1, minWidth: 160 }}>
          {props.note}
        </Text>
      </If>
      <If when={form().baseline}>
        <SettingsButton
          label={tr('Discard changes')}
          accessibilityLabel={tr('Discard changes and reload')}
          tone="quiet"
          disabled={blocked(owner)}
          onPress={inputAction(owner.reloadConnection, owner.action())}
        />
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
