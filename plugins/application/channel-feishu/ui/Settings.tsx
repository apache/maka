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

import { cleanup, Text, View, type JSX } from 'nsh';
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsPageInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { SettingsAnchor } from '../../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsInput,
  SettingsLede,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitchControl,
} from '../../../../products/maka/workbench/app/SettingsPage';
import { C, captionTextStyle, fontWeights } from '../../../../products/maka/workbench/app/ui';
import type { FeishuChatScope, FeishuDomain } from '../contract.js';
import type { FeishuTranslator } from './i18n';
import {
  accountDisplayLabel,
  attachFeishuSettingsNavigation,
  readAccountConfig,
  type FeishuChannelAccount,
  type FeishuSettingsStore,
  type FlattenedPairing,
} from './state';

export function feishuSettingsSearch(t: FeishuTranslator): readonly SettingsSearchItem[] {
  return [
    {
      id: 'feishu-accounts',
      title: t('search.accounts'),
      keywords: [...t.keywords('search.accounts'), 'feishu', 'lark', 'channel', '飞书', 'bot'],
    },
    {
      id: 'feishu-form',
      title: t('search.form'),
      keywords: [
        ...t.keywords('search.form'),
        'feishu',
        'lark',
        'app id',
        'app secret',
        'websocket',
        '长连接',
      ],
    },
    {
      id: 'feishu-pairings',
      title: t('search.pairings'),
      keywords: [...t.keywords('search.pairings'), 'pairing', 'approve', 'deny', '审批'],
    },
  ];
}

function statusMeta(
  account: FeishuChannelAccount,
  t: FeishuTranslator,
): { label: string; color: string } {
  if (!account.enabled) {
    return { label: t('status.disabled'), color: C.muted };
  }
  switch (account.status) {
    case 'connected':
      return { label: t('status.connected'), color: C.success };
    case 'connecting':
      return { label: t('status.connecting'), color: C.secondary };
    case 'reconnecting':
      return { label: t('status.reconnecting'), color: C.secondary };
    case 'awaiting_login':
      return { label: t('status.awaiting_login'), color: C.secondary };
    case 'stopped':
      return {
        label: account.credentialConfigured ? t('status.stopped') : t('status.awaiting_login'),
        color: C.muted,
      };
    case 'error':
      return { label: t('status.error'), color: C.danger };
    default:
      return { label: t('status.unknown', { status: account.status }), color: C.secondary };
  }
}

function domainLabel(domain: FeishuDomain, t: FeishuTranslator): string {
  switch (domain) {
    case 'lark':
      return t('account.domainLark');
    case 'custom':
      return t('account.domainCustom');
    default:
      return t('account.domainFeishu');
  }
}

function scopeLabel(scope: FeishuChatScope, t: FeishuTranslator): string {
  return scope === 'p2p_and_group_mentions'
    ? t('account.chatScopeGroupMentions')
    : t('account.chatScopeP2p');
}

export function FeishuSettings(props: {
  store: FeishuSettingsStore;
  t: FeishuTranslator;
  input?: SettingsPageInput<JSX.Element> | undefined;
}) {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const nav = attachFeishuSettingsNavigation(props.input, store, () => t('page.title'));
  cleanup(() => nav.detach());

  const isEditing = () => store.editingAccountId() !== null;
  const editingAccount = () => {
    const id = store.editingAccountId();
    if (!id) return null;
    return store.accounts().find((acc) => acc.id === id) ?? null;
  };
  const testMessage = () => {
    const fb = store.testFeedback();
    if (!fb) return null;
    if (fb.ok) {
      if (fb.botName && fb.baseUrl) {
        return {
          ok: true,
          text: t('test.successWithBot', { botName: fb.botName, baseUrl: fb.baseUrl }),
        };
      }
      return {
        ok: true,
        text: t('test.success', { baseUrl: fb.baseUrl ?? '' }),
      };
    }
    return {
      ok: false,
      text: t('test.failed', { detail: fb.detail || t('error.testFailed') }),
    };
  };

  return (
    <>
      <SettingsBody>
        <SettingsLede>{t('page.lede')}</SettingsLede>

        <If when={store.errorKey() !== null}>
          <SettingsProblem message={t(store.errorKey()!)} />
        </If>

        <If when={testMessage() !== null}>
          <SettingsSection>
            <SettingsRow
              label={testMessage()!.text}
              detail={
                <Text
                  style={{
                    ...captionTextStyle,
                    fontWeight: fontWeights.medium,
                    color: testMessage()!.ok ? C.success : C.danger,
                  }}
                >
                  {testMessage()!.ok ? t('status.connected') : t('status.error')}
                </Text>
              }
            />
          </SettingsSection>
        </If>

        <SettingsAnchor id="feishu-form">
          <SettingsSection
            title={isEditing() ? t('section.editAccount') : t('section.addAccount')}
            note={isEditing() ? t('section.editAccountNote') : t('section.addAccountNote')}
          >
            <SettingsInput
              label={t('account.labelInput')}
              placeholder={t('account.labelPlaceholder')}
              value={store.labelDraft()}
              disabled={store.busy()}
              change={(value) => store.labelDraft.set(value)}
            />
            <SettingsSegmented
              label={t('account.domain')}
              value={store.domainDraft()}
              disabled={store.busy()}
              choices={[
                { value: 'feishu', title: t('account.domainFeishu') },
                { value: 'lark', title: t('account.domainLark') },
                { value: 'custom', title: t('account.domainCustom') },
              ]}
              change={(value) => store.domainDraft.set(value as FeishuDomain)}
            />
            <If when={store.domainDraft() === 'custom'}>
              <SettingsInput
                label={t('account.baseUrl')}
                description={t('account.baseUrlDescription')}
                placeholder={t('account.baseUrlPlaceholder')}
                value={store.baseUrlDraft()}
                disabled={store.busy()}
                change={(value) => store.baseUrlDraft.set(value)}
              />
            </If>
            <SettingsInput
              label={t('account.appId')}
              placeholder={t('account.appIdPlaceholder')}
              value={store.appIdDraft()}
              disabled={store.busy()}
              change={(value) => store.appIdDraft.set(value)}
            />
            <SettingsInput
              label={t('account.appSecret')}
              masked
              placeholder={
                editingAccount()?.credentialConfigured
                  ? t('account.appSecretKeepPlaceholder')
                  : t('account.appSecretPlaceholder')
              }
              value={store.appSecretDraft()}
              disabled={store.busy()}
              change={(value) => store.appSecretDraft.set(value)}
            />
            <SettingsSegmented
              label={t('account.chatScope')}
              description={t('account.chatScopeDescription')}
              value={store.chatScopeDraft()}
              disabled={store.busy()}
              choices={[
                { value: 'p2p', title: t('account.chatScopeP2p') },
                {
                  value: 'p2p_and_group_mentions',
                  title: t('account.chatScopeGroupMentions'),
                },
              ]}
              change={(value) => store.chatScopeDraft.set(value as FeishuChatScope)}
            />
            <SettingsRow
              label={
                store.installations().length === 0 && !isEditing()
                  ? t('account.noInstallation')
                  : ''
              }
              tone={store.installations().length === 0 && !isEditing() ? 'muted' : undefined}
              trailing={
                <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                  <If when={isEditing()}>
                    <SettingsButton
                      label={t('account.cancelEditButton')}
                      tone="quiet"
                      disabled={store.busy()}
                      onPress={() => store.resetForm()}
                    />
                  </If>
                  <SettingsButton
                    label={
                      store.testingId() === 'form'
                        ? t('account.testingButton')
                        : t('account.testButton')
                    }
                    disabled={!store.canTestForm()}
                    onPress={() => void store.testFormConnection()}
                  />
                  <SettingsButton
                    label={isEditing() ? t('account.saveChangesButton') : t('account.addButton')}
                    tone="primary"
                    disabled={store.busy() || (!isEditing() && store.installations().length === 0)}
                    onPress={() => void store.saveForm()}
                  />
                </View>
              }
            />
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="feishu-accounts">
          <SettingsSection title={t('section.accounts')}>
            <If when={!store.loading() && store.accounts().length === 0}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </If>
            <Each<FeishuChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
              {(acc) => {
                const meta = () => statusMeta(acc(), t);
                const cfg = () => readAccountConfig(acc());
                const profile = () => store.profiles()[acc().id];
                const confirming = () => store.confirmRemoveId() === acc().id;
                const description = () => {
                  const base = profile()?.botName
                    ? t('account.botMetaWithName', {
                        botName: profile()!.botName!,
                        appId: cfg().appId || '-',
                        domain: domainLabel(cfg().domain, t),
                        scope: scopeLabel(cfg().chatScope, t),
                      })
                    : t('account.botMeta', {
                        appId: cfg().appId || '-',
                        domain: domainLabel(cfg().domain, t),
                        scope: scopeLabel(cfg().chatScope, t),
                      });
                  const secretNote = acc().credentialConfigured
                    ? t('account.secretConfigured')
                    : t('account.secretMissing');
                  return acc().statusDetail
                    ? `${base} · ${secretNote} · ${acc().statusDetail}`
                    : `${base} · ${secretNote}`;
                };

                return (
                  <SettingsRow
                    strongLabel
                    label={accountDisplayLabel(acc(), t('account.defaultLabel'), store.profiles())}
                    description={description()}
                    detail={
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontWeight: fontWeights.medium,
                          color: meta().color,
                        }}
                      >
                        {meta().label}
                      </Text>
                    }
                    trailing={
                      <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                        <If when={!confirming()}>
                          <SettingsButton
                            label={
                              store.testingId() === acc().id
                                ? t('account.testingButton')
                                : t('account.testButton')
                            }
                            disabled={store.busy() || !acc().enabled || !acc().credentialConfigured}
                            onPress={() => void store.testAccountConnection(acc())}
                          />
                          <SettingsButton
                            label={t('account.editButton')}
                            disabled={store.busy()}
                            onPress={() => nav.discard.leave(() => store.startEdit(acc()))}
                          />
                          <SettingsButton
                            label={
                              acc().enabled ? t('account.disableButton') : t('account.enableButton')
                            }
                            disabled={store.busy()}
                            onPress={() => void store.toggleAccountEnabled(acc())}
                          />
                          <SettingsButton
                            label={t('account.removeButton')}
                            tone="danger"
                            disabled={store.busy()}
                            onPress={() => store.confirmRemoveId.set(acc().id)}
                          />
                        </If>
                        <If when={confirming()}>
                          <SettingsButton
                            label={t('account.confirmRemove')}
                            tone="danger"
                            disabled={store.busy()}
                            onPress={() => void store.removeAccount(acc())}
                          />
                          <SettingsButton
                            label={t('account.cancelRemove')}
                            onPress={() => store.confirmRemoveId.set(null)}
                          />
                        </If>
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="feishu-pairings">
          <SettingsSection
            title={t('section.pendingPairings')}
            note={t('section.pendingPairingsNote')}
          >
            <If when={store.pendingPairings().length === 0}>
              <SettingsRow label={t('pairing.emptyPending')} tone="muted" />
            </If>
            <Each<FlattenedPairing> of={store.pendingPairings()} key={(row) => row.key}>
              {(entry) => (
                <SettingsRow
                  strongLabel
                  label={t('pairing.senderLabel', { senderId: entry().pairing.senderId })}
                  description={t('pairing.accountMeta', {
                    account: accountDisplayLabel(
                      entry().account,
                      t('account.defaultLabel'),
                      store.profiles(),
                    ),
                    conversationId: entry().pairing.conversationId,
                  })}
                  trailing={
                    <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                      <SettingsButton
                        label={t('pairing.approveButton')}
                        disabled={store.busy()}
                        onPress={() =>
                          void store.decidePairing(entry().account, entry().pairing, 'approved')
                        }
                      />
                      <SettingsButton
                        label={t('pairing.denyButton')}
                        tone="danger"
                        disabled={store.busy()}
                        onPress={() =>
                          void store.decidePairing(entry().account, entry().pairing, 'denied')
                        }
                      />
                    </View>
                  }
                />
              )}
            </Each>
          </SettingsSection>

          <SettingsSection title={t('section.reviewedPairings')}>
            <If when={store.reviewedPairings().length === 0}>
              <SettingsRow label={t('pairing.emptyReviewed')} tone="muted" />
            </If>
            <Each<FlattenedPairing> of={store.reviewedPairings()} key={(row) => row.key}>
              {(entry) => {
                const approved = () => entry().pairing.decision === 'approved';
                return (
                  <SettingsRow
                    label={t('pairing.senderLabel', { senderId: entry().pairing.senderId })}
                    description={t('pairing.accountMeta', {
                      account: accountDisplayLabel(
                        entry().account,
                        t('account.defaultLabel'),
                        store.profiles(),
                      ),
                      conversationId: entry().pairing.conversationId,
                    })}
                    detail={
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontWeight: fontWeights.medium,
                          color: approved() ? C.success : C.muted,
                        }}
                      >
                        {approved() ? t('pairing.approvedBadge') : t('pairing.deniedBadge')}
                      </Text>
                    }
                    below={
                      <If when={approved()}>
                        <View
                          style={{
                            flexDirection: 'row',
                            flexWrap: 'wrap',
                            alignItems: 'center',
                            columnGap: 12,
                            rowGap: 6,
                            paddingTop: 8,
                          }}
                        >
                          <View style={{ flex: 1, minWidth: 180, gap: 2 }}>
                            <Text
                              style={{
                                ...captionTextStyle,
                                fontWeight: fontWeights.medium,
                                color: C.text,
                              }}
                            >
                              {t('pairing.proactiveLabel')}
                            </Text>
                            <Text style={{ ...captionTextStyle, color: C.muted }}>
                              {t('pairing.proactiveNote')}
                            </Text>
                          </View>
                          <SettingsSwitchControl
                            accessibilityLabel={t('pairing.proactiveAccessibility', {
                              senderId: entry().pairing.senderId,
                            })}
                            checked={entry().pairing.proactiveEnabled === true}
                            disabled={store.busy()}
                            onChange={() =>
                              void store.setPairingProactive(
                                entry().account,
                                entry().pairing,
                                entry().pairing.proactiveEnabled !== true,
                              )
                            }
                          />
                        </View>
                      </If>
                    }
                    trailing={
                      <SettingsButton
                        label={approved() ? t('pairing.revokeButton') : t('pairing.approveButton')}
                        tone={approved() ? 'danger' : undefined}
                        disabled={store.busy()}
                        onPress={() =>
                          void store.decidePairing(
                            entry().account,
                            entry().pairing,
                            approved() ? 'denied' : 'approved',
                          )
                        }
                      />
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
        </SettingsAnchor>
      </SettingsBody>

      <If when={nav.discard.asking()}>
        <SettingsDiscard
          name={store.labelDraft().trim() || store.appIdDraft().trim() || t('page.title')}
          onDiscard={nav.discard.discard}
          onKeep={nav.discard.keep}
        />
      </If>
    </>
  );
}
