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

import { cleanup, signal, Text, View, type JSX } from 'nsh';
import type {
  SettingsPageInput,
  SettingsSearchItem,
} from '../../../../packages/plugin-sdk/src/index.js';
import { SettingsAnchor } from '../../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
} from '../../../../products/maka/workbench/app/SettingsPage';
import { FONT_WEIGHTS, proportionalLineHeight, useResolvedTheme } from '@maka-agent/ui';
import {
  ChannelAccountActions,
  ChannelPairingsSections,
  ChannelTestBanner,
  channelStatusMeta,
} from '../../../shared/ChannelSettingsKit';
import type { SlackChatScope } from '../contract.js';
import type { SlackTranslator } from './i18n';
import {
  accountDisplayLabel,
  attachSlackSettingsNavigation,
  readAccountConfig,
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
        'bot token',
        'app token',
        'socket mode',
        'xoxb',
        'xapp',
      ],
    },
    {
      id: 'slack-pairings',
      title: t('search.pairings'),
      keywords: [...t.keywords('search.pairings'), 'slack', 'pairing', 'approve', 'deny', '审批'],
    },
  ];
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

  const adding = signal(false);
  const accountsRevealed = signal(false);
  const nav = attachSlackSettingsNavigation(props.input, store, () => t('page.title'), {
    onReset: () => adding.set(false),
    back: () => {
      if (adding() && store.accounts().length > 0) {
        adding.set(false);
        return true;
      }
      return false;
    },
  });
  cleanup(() => nav.detach());
  const isEditing = () => store.editingAccountId() !== null;
  const showForm = () =>
    isEditing() || adding() || (!store.loading() && store.accounts().length === 0);
  const editingAccount = () => {
    const id = store.editingAccountId();
    if (!id) return null;
    return store.accounts().find((acc) => acc.id === id) ?? null;
  };
  const statusLabels = () => ({
    disabled: t('status.disabled'),
    connected: t('status.connected'),
    connecting: t('status.connecting'),
    reconnecting: t('status.reconnecting'),
    awaitingLogin: t('status.awaiting_login'),
    stopped: t('status.stopped'),
    error: t('status.error'),
    unknown: (status: string) => t('status.unknown', { status }),
  });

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
        return { ok: true, text: t('test.successWithBot', { botName: fb.botName }) };
      }
      return { ok: true, text: t('test.success', { apiBaseUrl: fb.apiBaseUrl ?? '' }) };
    }
    return { ok: false, text: t('test.failed', { detail: fb.detail || t('error.testFailed') }) };
  };

  return (
    <>
      <SettingsBody>
        <If when={store.errorKey() !== null}>
          <SettingsProblem message={t(store.errorKey()!)} />
        </If>

        <ChannelTestBanner
          message={testMessage}
          connectedLabel={t('status.connected')}
          errorLabel={t('status.error')}
        />

        <SettingsAnchor id="slack-accounts" onReveal={() => accountsRevealed.set(true)}>
          <If when={accountsRevealed() && !store.loading() && store.accounts().length === 0}>
            <SettingsSection title={t('section.accounts')}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </SettingsSection>
          </If>
          <If when={store.accounts().length > 0}>
            <SettingsSection
              title={t('section.accounts')}
              trailing={
                <If when={!showForm()}>
                  <SettingsButton
                    label={t('section.addAccount')}
                    disabled={store.busy()}
                    onPress={() => adding.set(true)}
                  />
                </If>
              }
            >
              <Each<SlackChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
                {(acc) => {
                  const theme = () => useResolvedTheme();
                  const meta = () => channelStatusMeta(acc(), statusLabels());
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
                      label={accountDisplayLabel(
                        acc(),
                        t('account.defaultLabel'),
                        store.profiles(),
                      )}
                      description={description()}
                      detail={
                        <Text
                          style={{
                            fontSize: theme().typography.fontSizes.secondary,
                            lineHeight: proportionalLineHeight(
                              theme().typography.fontSizes.secondary,
                              theme().terminal,
                            ),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: meta().color,
                          }}
                        >
                          {meta().label}
                        </Text>
                      }
                      trailing={
                        <ChannelAccountActions
                          confirming={confirming}
                          busy={store.busy}
                          primaryLabel={t('account.editButton')}
                          onPrimary={() =>
                            nav.discard.leave(() => {
                              adding.set(false);
                              store.startEdit(acc());
                            })
                          }
                          testLabel={() =>
                            store.testingId() === acc().id
                              ? t('account.testingButton')
                              : t('account.testButton')
                          }
                          testDisabled={() =>
                            store.busy() ||
                            store.testing() ||
                            !acc().enabled ||
                            !acc().credentialConfigured
                          }
                          onTest={() => void store.testAccountConnection(acc())}
                          toggleLabel={() =>
                            acc().enabled ? t('account.disableButton') : t('account.enableButton')
                          }
                          onToggle={() => void store.toggleAccountEnabled(acc())}
                          removeLabel={t('account.removeButton')}
                          confirmRemoveLabel={t('account.confirmRemove')}
                          cancelRemoveLabel={t('account.cancelRemove')}
                          onRequestRemove={() => store.confirmRemoveId.set(acc().id)}
                          onConfirmRemove={() => void store.removeAccount(acc())}
                          onCancelRemove={() => store.confirmRemoveId.set(null)}
                        />
                      }
                    />
                  );
                }}
              </Each>
            </SettingsSection>
          </If>
        </SettingsAnchor>

        <SettingsAnchor
          id="slack-form"
          onReveal={() => {
            if (!isEditing()) adding.set(true);
          }}
        >
          <If when={showForm()}>
            <SettingsSection
              title={isEditing() ? t('section.editAccount') : t('section.addAccount')}
              note={isEditing() ? undefined : t('section.addAccountNote')}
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
                    <If when={isEditing() || (adding() && store.accounts().length > 0)}>
                      <SettingsButton
                        label={t('account.cancelEditButton')}
                        tone="quiet"
                        disabled={store.busy()}
                        onPress={() => {
                          adding.set(false);
                          store.resetForm();
                        }}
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
                        store.busy() || (!isEditing() && store.installations().length === 0)
                      }
                      onPress={() => {
                        void store.saveForm().then((saved) => {
                          if (saved) adding.set(false);
                        });
                      }}
                    />
                  </View>
                }
              />
            </SettingsSection>
          </If>
        </SettingsAnchor>

        <ChannelPairingsSections
          anchorId="slack-pairings"
          pending={store.pendingPairings}
          reviewed={store.reviewedPairings}
          loading={store.loading}
          busy={store.busy}
          pendingTitle={t('section.pendingPairings')}
          pendingNote={t('section.pendingPairingsNote')}
          reviewedTitle={t('section.reviewedPairings')}
          emptyLabel={t('pairing.emptyPending')}
          senderLabel={(entry) => t('pairing.senderLabel', { senderId: entry.pairing.senderId })}
          accountMeta={(entry) =>
            t('pairing.accountMeta', {
              account: accountDisplayLabel(
                entry.account,
                t('account.defaultLabel'),
                store.profiles(),
              ),
              conversationId: entry.pairing.conversationId,
            })
          }
          approveLabel={t('pairing.approveButton')}
          denyLabel={t('pairing.denyButton')}
          revokeLabel={t('pairing.revokeButton')}
          approvedBadge={t('pairing.approvedBadge')}
          deniedBadge={t('pairing.deniedBadge')}
          proactiveLabel={t('pairing.proactiveLabel')}
          proactiveNote={t('pairing.proactiveNote')}
          proactiveAccessibility={(entry) =>
            t('pairing.proactiveAccessibility', { senderId: entry.pairing.senderId })
          }
          onDecide={(account, pairing, decision) =>
            void store.decidePairing(account, pairing, decision)
          }
          onToggleProactive={(account, pairing, enabled) =>
            void store.setPairingProactive(account, pairing, enabled)
          }
        />
      </SettingsBody>

      <If when={nav.discard.asking()}>
        <SettingsDiscard
          name={store.labelDraft().trim() || t('page.title')}
          onDiscard={() => {
            adding.set(false);
            nav.discard.discard();
          }}
          onKeep={nav.discard.keep}
        />
      </If>
    </>
  );
}
