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

import { cleanup, computed, effect, inputAction, keymap, signal, Text, type InputRef } from 'nsh';
import type { SettingsProviderSummary } from '../../../../packages/plugin-sdk/src/index';
import type { RealtimeBackendId } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { protocols } from './bakaRealtime';
import { sameValue } from '../../../../plugins/shared/value';
import { BrandIcon } from './BrandIcon';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import { Icon } from './Icon';
import type { ModelShareSettingsOwner } from './modelShareState';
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
import type { ModelSettingsOwner } from './settings';
import { SettingsAnchor } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
} from './SettingsPage';
import { FONT_SIZES, useResolvedTheme } from '@maka-agent/ui';

export function CatalogProviderRow(p: {
  e: ProviderCatalogEntry;
  opening: boolean;
  linked?: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  const theme = () => useResolvedTheme();
  const st = () => (p.opening ? tr('Opening…') : p.linked ? tr('Connected') : '');
  const trail = (
    <If when={!!st()}>
      <Text
        style={{
          fontSize: FONT_SIZES.secondary,
          lineHeight: theme().terminal ? 16 : 20,
          color: theme().surfaces.group.foregrounds.secondary,
        }}
      >
        {st()}
      </Text>
    </If>
  );
  return (
    <SettingsRow
      label={p.e.label}
      accessibilityLabel={tr('Connect {name}', { name: p.e.label })}
      description={p.e.description}
      leading={<BrandIcon id={p.e.defaultProvider.identity.name} />}
      trailing={trail}
      opens={!p.opening}
      disabled={p.disabled}
      onPress={p.onPress}
    />
  );
}

export function ProviderPicker(props: {
  owner: ModelSettingsOwner;
  externalAgents?: ExternalAgentSettingsOwner;
  modelShares?: ModelShareSettingsOwner;
  realtimeBackend?: () => RealtimeBackendId | null;
}) {
  const o = props.owner;
  let input: InputRef | undefined;
  const searchFocused = signal(false);
  const showAll = signal(false);
  const realtimeBackend = () => props.realtimeBackend?.() ?? null;
  effect(() => {
    realtimeBackend();
    showAll.set(false);
  });
  effect(() => {
    if (realtimeBackend() && o.providerNext() !== null && !o.loading() && !o.error()) {
      void o.loadProviders(true);
    }
  });
  effect(() => {
    if (!searchFocused()) return;
    return keymap.bind('escape', () => !dis() && (o.providerQuery() ? clear() : o.back()), {
      when: 'always',
    });
  });
  const retry = async () => {
    const f = o.failedProvider();
    await (f ? o.chooseProvider(f) : o.loadProviders(false));
    if (o.page() === 'providers') input?.focus();
  };
  const dis = () =>
    o.busy() || !o.pendingKnown() || o.pending().length > 0 || !!o.openingProvider();
  const conn = computed(
    () => new Set(o.connections().map((c) => providerIdentityKeyFromIdentity(c.provider))),
  );
  const q = () => o.providerQuery().trim();
  const ext = () => props.externalAgents?.runtimeOptions() ?? [];
  const realtimeFiltered = computed(() => {
    const backend = realtimeBackend();
    if (!backend || showAll()) return null;
    const matched = o.providers().filter((item) => item.realtime?.includes(backend));
    const entries = groupCatalogSections(matched, currentLocale(), []).flatMap(
      (section) => section.entries,
    );
    return { backend, entries };
  });
  const secs = computed(() => groupCatalogSections(o.providers(), currentLocale(), ext()));
  const hits = computed(() =>
    q() ? searchCatalogEntries(o.providers(), o.providerQuery(), currentLocale(), ext()) : [],
  );
  const clear = () => (o.searchProviders(''), input?.focus());
  const pick = (a: { id: SettingsProviderSummary['identity']; ext: string | null }) =>
    void o.chooseProvider(a.id, 'providers', a.ext);
  type Pick = { e: ProviderCatalogEntry; t: SettingsProviderSummary; te?: string | null };
  const row = (m: () => Pick) => (
    <CatalogProviderRow
      e={m().e}
      opening={m().e.variants.some((v) => sameValue(v.identity, o.openingProvider()))}
      linked={
        m().e.variants.some((v) => conn().has(providerIdentityKey(v))) ||
        !!m().e.externalRuntime?.enabled
      }
      disabled={dis()}
      onPress={inputAction(pick, { id: m().t.identity, ext: m().te ?? null })}
    />
  );
  const has = () => o.providers().length > 0;
  return (
    <SettingsBody>
      <SettingsSearch
        label={tr('Search providers')}
        autoFocus
        value={o.providerQuery()}
        change={o.searchProviders}
        onSubmit={() => {
          const top = dis() ? undefined : hits()[0];
          if (top) void o.chooseProvider(top.target.identity, 'providers', top.targetExternal);
        }}
        onFocus={() => searchFocused.set(true)}
        onBlur={() => searchFocused.set(false)}
        ref={(node) => {
          input = node;
        }}
      />
      <If when={!!o.error() && has()}>
        <InlineCallout
          tone="danger"
          message={o.error()}
          action={{ label: tr('Retry'), disabled: o.busy(), onPress: () => void retry() }}
        />
      </If>
      <If when={o.loading() && !has() && !o.openingProvider()}>
        <SettingsSkeleton padded={false} rows={4} label={tr('Loading providers…')} />
      </If>
      <If when={!o.loading() && !!o.error() && !has()}>
        <SettingsProblem message={o.error()} retry={() => void retry()} />
      </If>
      <If when={props.modelShares && !q() && !realtimeFiltered()}>
        <SettingsSection>
          <SettingsRow
            label={tr('Add shared models')}
            description={tr('Paste a maka://model/… link from another Maka server')}
            leading={
              <Icon name="link" color={useResolvedTheme().surfaces.group.foregrounds.secondary} />
            }
            opens
            disabled={dis()}
            onPress={() => props.modelShares!.openConnect(null)}
          />
        </SettingsSection>
      </If>
      <If when={!!q() && has()}>
        {() => {
          const matchesShare = () =>
            Boolean(
              props.modelShares &&
                ['share', 'shared', 'link', 'maka://model', tr('Add shared models')].some(
                  (term) =>
                    term.toLowerCase().includes(q().toLowerCase()) ||
                    q().toLowerCase().startsWith('maka://model'),
                ),
            );
          return (
            <SettingsSection>
              <If when={matchesShare()}>
                <SettingsRow
                  label={tr('Add shared models')}
                  description={tr('Paste a maka://model/… link from another Maka server')}
                  leading={
                    <Icon
                      name="link"
                      color={useResolvedTheme().surfaces.group.foregrounds.secondary}
                    />
                  }
                  opens
                  disabled={dis()}
                  onPress={() => {
                    props.modelShares!.openConnect(null);
                    if (q().toLowerCase().startsWith('maka://model')) {
                      props.modelShares!.setConnectUri(q());
                    }
                  }}
                />
              </If>
              <Each of={hits()} key={(m) => m.entry.id}>
                {(m) => row(() => ({ e: m().entry, t: m().target, te: m().targetExternal }))}
              </Each>
              <If when={!hits().length && !matchesShare() && !o.loading()}>
                <SettingsRow
                  label={tr('No matching providers.')}
                  tone="muted"
                  trailing={
                    <SettingsButton label={tr('Clear search')} disabled={dis()} onPress={clear} />
                  }
                />
              </If>
            </SettingsSection>
          );
        }}
      </If>
      <If when={!q() && has() && !!realtimeFiltered()}>
        {() => {
          const filtered = () => realtimeFiltered()!;
          return (
            <>
              <SettingsSection
                title={tr('Compatible with {protocol}', {
                  protocol: protocols[filtered().backend].title,
                })}
              >
                <Each of={filtered().entries} key={(e) => e.id}>
                  {(e) => row(() => ({ e: e(), t: e().defaultProvider }))}
                </Each>
                <If when={!filtered().entries.length && o.loading()}>
                  <SettingsRow label={tr('Loading providers…')} tone="muted" />
                </If>
              </SettingsSection>
              <SettingsSection>
                <SettingsRow
                  label={tr('Show all providers')}
                  tone="muted"
                  disabled={dis()}
                  onPress={() => showAll.set(true)}
                />
              </SettingsSection>
            </>
          );
        }}
      </If>
      <If when={!q() && has() && !realtimeFiltered()}>
        <Each of={secs()} key={(s) => s.id}>
          {(s) => (
            <SettingsAnchor id={s().id === 'popular' ? 'external-agents' : `catalog-${s().id}`}>
              <SettingsSection title={s().label}>
                <Each of={s().entries} key={(e) => e.id}>
                  {(e) => row(() => ({ e: e(), t: e().defaultProvider }))}
                </Each>
              </SettingsSection>
            </SettingsAnchor>
          )}
        </Each>
        <If when={o.providerNext() !== null && !o.error()}>
          <SettingsSection>
            <SettingsRow
              label={tr('Show more')}
              tone="muted"
              disabled={o.loading() || dis()}
              onPress={() => void o.loadProviders(true)}
            />
          </SettingsSection>
        </If>
      </If>
      <If when={!o.loading() && !o.error() && !has()}>
        <SettingsSection>
          <SettingsRow label={tr('No providers available.')} tone="muted" />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}
