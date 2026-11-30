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

import { BrandIcon } from './BrandIcon';
import { cleanup, computed, inputAction, keymap, Text, type InputRef } from 'nsh';
import type { SettingsProviderSummary } from '../../../../packages/plugin-sdk/src/index';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import type { ModelSettingsOwner } from './settings';
import { InlineCallout } from './Feedback';
import { SettingsSkeleton } from './Loading';
import { currentLocale, tr } from './locale';
import {
  groupCatalogSections,
  providerIdentityKey,
  providerIdentityKeyFromIdentity,
  searchCatalogEntries,
  type ProviderCatalogEntry,
} from './providerCatalog';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
} from './SettingsPage';
import { C, captionTextStyle } from './ui';
import { sameValue } from '../../../../plugins/shared/value';

export function CatalogProviderRow(props: {
  e: ProviderCatalogEntry;
  opening: boolean;
  linked?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const st = () => (props.opening ? tr('Opening…') : props.linked ? tr('Connected') : '');
  return (
    <SettingsRow
      label={props.e.label}
      accessibilityLabel={tr('Connect {name}', { name: props.e.label })}
      description={props.e.description}
      leading={<BrandIcon id={props.e.defaultProvider.identity.name} />}
      trailing={
        <If when={Boolean(st())}>
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{st()}</Text>
        </If>
      }
      opens={!props.opening}
      disabled={props.disabled}
      onPress={props.onPress}
    />
  );
}

export function ProviderPicker(props: {
  owner: ModelSettingsOwner;
  externalAgents?: ExternalAgentSettingsOwner;
}) {
  const o = props.owner;
  let searchInput: InputRef | undefined;
  let removeKeys = () => {};
  cleanup(() => removeKeys());
  const retry = async () => {
    const f = o.failedProvider();
    await (f ? o.chooseProvider(f) : o.loadProviders(false));
    if (o.page() === 'providers') searchInput?.focus();
  };
  const disabled = () =>
    o.busy() || !o.pendingKnown() || o.pending().length > 0 || o.openingProvider() !== null;
  const connected = computed(
    () => new Set(o.connections().map((c) => providerIdentityKeyFromIdentity(c.provider))),
  );
  const query = () => o.providerQuery().trim();
  const ext = () => props.externalAgents?.runtimes() ?? [];
  const sections = computed(() => groupCatalogSections(o.providers(), currentLocale(), ext()));
  const matches = computed(() =>
    query() ? searchCatalogEntries(o.providers(), o.providerQuery(), currentLocale(), ext()) : [],
  );
  const clear = () => (o.searchProviders(''), searchInput?.focus());
  const pick = (a: { id: SettingsProviderSummary['identity']; ext: string | null }) =>
    void o.chooseProvider(a.id, 'providers', a.ext);
  const row = (
    m: () => { e: ProviderCatalogEntry; t: SettingsProviderSummary; te: string | null },
  ) => (
    <CatalogProviderRow
      e={m().e}
      opening={m().e.variants.some((v) => sameValue(v.identity, o.openingProvider()))}
      linked={
        m().e.variants.some((v) => connected().has(providerIdentityKey(v))) ||
        Boolean(m().e.externalRuntime?.enabled)
      }
      disabled={disabled()}
      onPress={inputAction(pick, { id: m().t.identity, ext: m().te })}
    />
  );

  return (
    <SettingsBody>
      <SettingsSearch
        label={tr('Search providers')}
        autoFocus
        value={o.providerQuery()}
        change={o.searchProviders}
        onSubmit={() => {
          const top = disabled() ? undefined : matches()[0];
          if (top) void o.chooseProvider(top.target.identity, 'providers', top.targetExternal);
        }}
        ref={(node) => {
          searchInput = node;
          removeKeys();
          const onEsc = () => !disabled() && (o.providerQuery() ? clear() : o.back());
          removeKeys = keymap.bind('escape', onEsc, { within: node, when: 'always' });
        }}
      />
      <If when={Boolean(o.error()) && o.providers().length > 0}>
        <InlineCallout
          tone="danger"
          message={o.error()}
          action={{ label: tr('Retry'), disabled: o.busy(), onPress: () => void retry() }}
        />
      </If>
      <If when={o.loading() && !o.providers().length && !o.openingProvider()}>
        <SettingsSkeleton padded={false} rows={4} label={tr('Loading providers…')} />
      </If>
      <If when={!o.loading() && Boolean(o.error()) && !o.providers().length}>
        <SettingsProblem message={o.error()} retry={() => void retry()} />
      </If>
      <If when={Boolean(query()) && o.providers().length > 0}>
        <SettingsSection>
          <Each of={matches()} key={(m) => m.entry.id}>
            {(m) => row(() => ({ e: m().entry, t: m().target, te: m().targetExternal }))}
          </Each>
          <If when={!matches().length && !o.loading()}>
            <SettingsRow
              label={tr('No matching providers.')}
              tone="muted"
              trailing={
                <SettingsButton label={tr('Clear search')} disabled={disabled()} onPress={clear} />
              }
            />
          </If>
        </SettingsSection>
      </If>
      <If when={!query() && o.providers().length > 0}>
        <Each of={sections()} key={(s) => s.id}>
          {(s) => (
            <SettingsSection title={s().label}>
              <Each of={s().entries} key={(e) => e.id}>
                {(e) => row(() => ({ e: e(), t: e().defaultProvider, te: null }))}
              </Each>
            </SettingsSection>
          )}
        </Each>
        <If when={o.providerNext() !== null && !o.error()}>
          <SettingsSection>
            <SettingsRow
              label={tr('Show more')}
              tone="muted"
              disabled={o.loading() || disabled()}
              onPress={() => void o.loadProviders(true)}
            />
          </SettingsSection>
        </If>
      </If>
      <If when={!o.loading() && !o.error() && !o.providers().length}>
        <SettingsSection>
          <SettingsRow label={tr('No providers available.')} tone="muted" />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}
