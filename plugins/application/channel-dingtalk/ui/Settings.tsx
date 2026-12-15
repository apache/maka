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
import { DINGTALK_DEFAULT_API_BASE_URL, type DingTalkChatScope } from '../contract.js';
import type { DingTalkTranslator } from './i18n';
import {
  accountDisplayLabel,
  attachDingTalkSettingsNavigation,
  readAccountConfig,
  type DingTalkChannelAccount,
  type DingTalkSettingsStore,
  type FlattenedPairing,
} from './state';

export function dingTalkSettingsSearch(t: DingTalkTranslator): readonly SettingsSearchItem[] {
  return [
    {
      id: 'dingtalk-accounts',
      title: t('search.accounts'),
      keywords: [...t.keywords('search.accounts'), 'dingtalk', 'channel', '钉钉', 'bot'],
    },
    {
      id: 'dingtalk-form',
      title: t('search.form'),
      keywords: [
        ...t.keywords('search.form'),
        'dingtalk',
        'client id',
        'client secret',
        'appkey',
        'appsecret',
        'stream',
        '钉钉',
      ],
    },
    {
      id: 'dingtalk-pairings',
      title: t('search.pairings'),
      keywords: [...t.keywords('search.pairings'), 'pairing', 'approve', 'deny', '审批'],
    },
  ];
}

function statusMeta(
  account: DingTalkChannelAccount,
  t: DingTalkTranslator,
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

function scopeLabel(scope: DingTalkChatScope, t: DingTalkTranslator): string {
  return scope === 'p2p_and_group_mentions'
    ? t('account.chatScopeGroupMentions')
    : t('account.chatScopeP2p');
}

export function DingTalkSettings(props: {
  store: DingTalkSettingsStore;
  t: DingTalkTranslator;
  input?: SettingsPageInput<JSX.Element> | undefined;
}) {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const nav = attachDingTalkSettingsNavigation(props.input, store, () => t('page.title'));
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
      return {
        ok: true,
        text: t('test.success', { apiBaseUrl: fb.apiBaseUrl ?? DINGTALK_DEFAULT_API_BASE_URL }),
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

        <SettingsAnchor id="dingtalk-form">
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
            <SettingsInput
              label={t('account.clientId')}
              placeholder={t('account.clientIdPlaceholder')}
              value={store.clientIdDraft()}
              disabled={store.busy()}
              change={(value) => store.clientIdDraft.set(value)}
            />
            <SettingsInput
              label={t('account.clientSecret')}
              masked
              placeholder={
                editingAccount()?.credentialConfigured
                  ? t('account.clientSecretKeepPlaceholder')
                  : t('account.clientSecretPlaceholder')
              }
              value={store.clientSecretDraft()}
              disabled={store.busy()}
              change={(value) => store.clientSecretDraft.set(value)}
            />
            <SettingsInput
              label={t('account.apiBaseUrl')}
              description={t('account.apiBaseUrlDescription')}
              placeholder={t('account.apiBaseUrlPlaceholder')}
              value={store.apiBaseUrlDraft()}
              disabled={store.busy()}
              change={(value) => store.apiBaseUrlDraft.set(value)}
            />
            <SettingsSegmented
              label={t('account.chatScope')}
              description={t('account.chatScopeDescription')}
              value={store.chatScopeDraft()}
              disabled={store.busy()}
              choices={[
                { value: 'p2p_and_group_mentions', title: t('account.chatScopeGroupMentions') },
                { value: 'p2p', title: t('account.chatScopeP2p') },
              ]}
              change={(value) => store.chatScopeDraft.set(value as DingTalkChatScope)}
            />
            <SettingsRow
              label={
                store.installations().length === 0 && !isEditing()
                  ? t('account.noInstallation')
                  : ''
              }
              tone={store.installations().length === 0 && !isEditing() ? 'muted' : undefined}
              trailing={
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <If when={isEditing()}>
                    <SettingsButton
                      label={t('account.cancelButton')}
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
                    disabled={
                      store.busy() ||
                      store.testing() ||
                      !store.clientIdDraft().trim() ||
                      (!isEditing() && store.installations().length === 0)
                    }
                    onPress={() => void store.saveForm()}
                  />
                </View>
              }
            />
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="dingtalk-accounts">
          <SettingsSection title={t('section.accounts')}>
            <If when={!store.loading() && store.accounts().length === 0}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </If>
            <Each<DingTalkChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
              {(acc) => {
                const meta = () => statusMeta(acc(), t);
                const cfg = () => readAccountConfig(acc());
                const confirming = () => store.confirmRemoveId() === acc().id;
                const metaLine = () =>
                  cfg().apiBaseUrl ? `${cfg().clientId} · ${cfg().apiBaseUrl}` : cfg().clientId;
                return (
                  <SettingsRow
                    label={accountDisplayLabel(acc(), t('account.defaultLabel'))}
                    description={
                      <View style={{ gap: 2 }}>
                        <Text style={{ ...captionTextStyle, color: C.secondary }}>
                          {metaLine()}
                        </Text>
                        <Text style={{ ...captionTextStyle, color: C.muted }}>
                          {`${scopeLabel(cfg().chatScope, t)} · ${
                            acc().credentialConfigured
                              ? t('account.secretConfigured')
                              : t('account.secretMissing')
                          }`}
                        </Text>
                        <If when={Boolean(acc().statusDetail)}>
                          <Text style={{ ...captionTextStyle, color: C.muted }}>
                            {acc().statusDetail!}
                          </Text>
                        </If>
                      </View>
                    }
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
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <If when={confirming()}>
                          <SettingsButton
                            label={t('account.cancelButton')}
                            disabled={store.busy()}
                            onPress={() => store.confirmRemoveId.set(null)}
                          />
                          <SettingsButton
                            label={t('account.confirmRemove')}
                            tone="danger"
                            disabled={store.busy()}
                            onPress={() => void store.removeAccount(acc())}
                          />
                        </If>
                        <If when={!confirming()}>
                          <SettingsButton
                            label={
                              store.testingId() === acc().id
                                ? t('account.testingButton')
                                : t('account.testButton')
                            }
                            disabled={
                              store.busy() ||
                              store.testing() ||
                              !acc().enabled ||
                              !acc().credentialConfigured
                            }
                            onPress={() => void store.testAccountConnection(acc())}
                          />
                          <SettingsButton
                            label={t('account.editButton')}
                            disabled={store.busy()}
                            onPress={() => store.startEdit(acc())}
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
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="dingtalk-pairings">
          <SettingsSection
            title={t('section.pendingPairings')}
            note={t('section.pendingPairingsNote')}
          >
            <If when={store.pendingPairings().length === 0}>
              <SettingsRow label={t('pairing.emptyPending')} tone="muted" />
            </If>
            <Each<FlattenedPairing> of={store.pendingPairings()} key={(entry) => entry.key}>
              {(entry) => (
                <SettingsRow
                  label={t('pairing.senderLabel', { senderId: entry().pairing.senderId })}
                  description={t('pairing.accountMeta', {
                    account: accountDisplayLabel(entry().account, t('account.defaultLabel')),
                    conversationId: entry().pairing.conversationId,
                  })}
                  detail={
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: C.secondary,
                      }}
                    >
                      {t('pairing.pendingBadge')}
                    </Text>
                  }
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <SettingsButton
                        label={t('pairing.approveButton')}
                        tone="primary"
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
            <Each<FlattenedPairing> of={store.reviewedPairings()} key={(entry) => entry.key}>
              {(entry) => {
                const approved = () => entry().pairing.decision === 'approved';
                return (
                  <SettingsRow
                    label={t('pairing.senderLabel', { senderId: entry().pairing.senderId })}
                    description={t('pairing.accountMeta', {
                      account: accountDisplayLabel(entry().account, t('account.defaultLabel')),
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
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 12,
                            paddingTop: 6,
                          }}
                        >
                          <View style={{ flex: 1, gap: 2 }}>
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
                            checked={entry().pairing.proactiveEnabled}
                            disabled={store.busy()}
                            accessibilityLabel={t('pairing.proactiveAccessibility', {
                              senderId: entry().pairing.senderId,
                            })}
                            change={(next) =>
                              void store.setPairingProactive(entry().account, entry().pairing, next)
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
          name={store.labelDraft().trim() || store.clientIdDraft().trim() || t('page.title')}
          onDiscard={nav.discard.discard}
          onKeep={nav.discard.keep}
        />
      </If>
    </>
  );
}
