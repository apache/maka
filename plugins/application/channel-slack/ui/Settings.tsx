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
import type { SlackChatScope } from '../contract.js';
import type { SlackTranslator } from './i18n';
import {
  accountDisplayLabel,
  attachSlackSettingsNavigation,
  readAccountConfig,
  type FlattenedPairing,
  type SlackChannelAccount,
  type SlackSettingsStore,
} from './state';

export function slackSettingsSearch(t: SlackTranslator): readonly SettingsSearchItem[] {
  return [
    {
      id: 'slack-accounts',
      title: t('search.accounts'),
      keywords: [...t.keywords('search.accounts'), 'slack', 'channel', 'bot', 'workspace'],
    },
    {
      id: 'slack-form',
      title: t('search.form'),
      keywords: [
        ...t.keywords('search.form'),
        'slack',
        'socket mode',
        'bot token',
        'app token',
        'websocket',
      ],
    },
    {
      id: 'slack-pairings',
      title: t('search.pairings'),
      keywords: [...t.keywords('search.pairings'), 'slack', 'pairing', 'approve', 'deny'],
    },
  ];
}

function statusMeta(
  account: SlackChannelAccount,
  t: SlackTranslator,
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

function scopeLabel(scope: SlackChatScope, t: SlackTranslator): string {
  return scope === 'dm_and_mentions' ? t('account.chatScopeMentions') : t('account.chatScopeDm');
}

export function SlackSettings(props: {
  store: SlackSettingsStore;
  t: SlackTranslator;
  input?: SettingsPageInput<JSX.Element> | undefined;
}) {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const nav = attachSlackSettingsNavigation(props.input, store, () => t('page.title'));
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
      if (fb.botName && fb.teamName) {
        return {
          ok: true,
          text: t('test.successWithWorkspace', { botName: fb.botName, teamName: fb.teamName }),
        };
      }
      if (fb.botName) {
        return {
          ok: true,
          text: t('test.successWithBot', { botName: fb.botName }),
        };
      }
      return {
        ok: true,
        text: t('test.success', { apiBaseUrl: fb.apiBaseUrl ?? '' }),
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

        <SettingsAnchor id="slack-form">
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
              label={t('account.botToken')}
              description={t('account.botTokenDescription')}
              masked
              placeholder={
                editingAccount()?.credentialConfigured
                  ? t('account.tokensKeepPlaceholder')
                  : t('account.botTokenPlaceholder')
              }
              value={store.botTokenDraft()}
              disabled={store.busy()}
              change={(value) => store.botTokenDraft.set(value)}
            />
            <SettingsInput
              label={t('account.appToken')}
              description={t('account.appTokenDescription')}
              masked
              placeholder={
                editingAccount()?.credentialConfigured
                  ? t('account.tokensKeepPlaceholder')
                  : t('account.appTokenPlaceholder')
              }
              value={store.appTokenDraft()}
              disabled={store.busy()}
              change={(value) => store.appTokenDraft.set(value)}
            />
            <SettingsSegmented
              label={t('account.chatScope')}
              description={t('account.chatScopeDescription')}
              value={store.chatScopeDraft()}
              disabled={store.busy()}
              choices={[
                { value: 'dm', title: t('account.chatScopeDm') },
                { value: 'dm_and_mentions', title: t('account.chatScopeMentions') },
              ]}
              change={(value) => store.chatScopeDraft.set(value as SlackChatScope)}
            />
            <SettingsInput
              label={t('account.apiBaseUrl')}
              description={t('account.apiBaseUrlDescription')}
              placeholder={t('account.apiBaseUrlPlaceholder')}
              value={store.apiBaseUrlDraft()}
              disabled={store.busy()}
              change={(value) => store.apiBaseUrlDraft.set(value)}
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

        <SettingsAnchor id="slack-accounts">
          <SettingsSection title={t('section.accounts')}>
            <If when={!store.loading() && store.accounts().length === 0}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </If>
            <Each<SlackChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
              {(acc) => {
                const meta = () => statusMeta(acc(), t);
                const cfg = () => readAccountConfig(acc());
                const profile = () => store.profiles()[acc().id];
                const confirming = () => store.confirmRemoveId() === acc().id;
                const description = () => {
                  const p = profile();
                  const base =
                    p?.botName && p?.teamName
                      ? t('account.botMetaWithWorkspace', {
                          botName: p.botName,
                          teamName: p.teamName,
                          scope: scopeLabel(cfg().chatScope, t),
                        })
                      : p?.botName
                        ? t('account.botMetaWithBot', {
                            botName: p.botName,
                            scope: scopeLabel(cfg().chatScope, t),
                          })
                        : t('account.botMeta', {
                            scope: scopeLabel(cfg().chatScope, t),
                          });
                  const secretNote = acc().credentialConfigured
                    ? t('account.tokensConfigured')
                    : t('account.tokensMissing');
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
                            tone="quiet"
                            disabled={store.busy()}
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

        <SettingsAnchor id="slack-pairings">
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
                        color: C.secondary,
                      }}
                    >
                      {t('pairing.pendingBadge')}
                    </Text>
                  }
                  trailing={
                    <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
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
          name={store.labelDraft().trim() || t('page.title')}
          onDiscard={nav.discard.discard}
          onKeep={nav.discard.keep}
        />
      </If>
    </>
  );
}
