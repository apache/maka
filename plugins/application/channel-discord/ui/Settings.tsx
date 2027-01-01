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
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsPageInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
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
import { createSettingsDiscard } from '../../../../products/maka/workbench/app/settingsDiscard';
import { FONT_WEIGHTS, proportionalLineHeight, useResolvedTheme } from '@maka-agent/ui';
import {
  ChannelAccountActions,
  ChannelPairingsSections,
  channelStatusMeta,
} from '../../../shared/ChannelSettingsKit';
import type { DiscordChatScope } from '../contract.js';
import type { DiscordTranslator } from './i18n';
import {
  accountChatScope,
  accountDisplayLabel,
  type DiscordChannelAccount,
  type DiscordSettingsStore,
  type TestFeedbackState,
} from './state';

export function discordSettingsSearch(t: DiscordTranslator): SettingsSearchItem[] {
  return [
    {
      id: 'discord-config',
      title: t('search.config'),
      keywords: ['discord', 'bot', 'token', 'gateway', ...t.keywords('search.config')],
      group: t('page.title'),
    },
    {
      id: 'discord-accounts',
      title: t('search.accounts'),
      keywords: ['discord', 'bot', 'accounts', ...t.keywords('search.accounts')],
      group: t('page.title'),
    },
    {
      id: 'discord-pairings',
      title: t('search.pairings'),
      keywords: ['discord', 'pairing', 'approve', ...t.keywords('search.pairings')],
      group: t('page.title'),
    },
  ];
}

function formatTestFeedback(feedback: TestFeedbackState | null, t: DiscordTranslator): string {
  if (!feedback) return '';
  if (feedback.kind === 'ok') {
    return t('test.success', { username: feedback.username, botId: feedback.botId });
  }
  return t('test.failed', { message: feedback.message });
}

export function DiscordSettings(props: {
  store: DiscordSettingsStore;
  t: DiscordTranslator;
  input?: SettingsPageInput<JSX.Element> | undefined;
}): JSX.Element {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());
  const adding = signal(false);
  const accountsRevealed = signal(false);
  const discard = createSettingsDiscard(
    () => store.isDirty(),
    () => {
      adding.set(false);
      store.discardDraft();
    },
  );

  const parent = props.input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => t('page.title'),
        nested: () => false,
        navigation: () => store.editingAccountId() ?? (adding() ? 'adding' : 'root'),
        back: () => {
          if (discard.back()) return false;
          if (store.editingAccountId() !== null) {
            adding.set(false);
            store.discardDraft();
            return false;
          }
          if (adding() && store.accounts().length > 0) {
            adding.set(false);
            return false;
          }
          return true;
        },
        leave: discard.leave,
        busy: () => store.busy(),
      }),
    );
  }

  const isEditing = () => store.editingAccountId() !== null;
  const showForm = () =>
    isEditing() || adding() || (!store.loading() && store.accounts().length === 0);
  const editingAccount = () => {
    const id = store.editingAccountId();
    return id ? (store.accounts().find((a) => a.id === id) ?? null) : null;
  };
  const statusLabels = () => ({
    disabled: t('status.disabled'),
    connected: t('status.connected'),
    connecting: t('status.connecting'),
    reconnecting: t('status.reconnecting'),
    awaitingLogin: t('status.awaiting_token'),
    stopped: t('status.stopped'),
    error: t('status.error'),
    unknown: (status: string) =>
      status === 'awaiting_token' ? t('status.awaiting_token') : t('status.unknown', { status }),
  });
  const formFeedback = () => {
    const fb = store.testFeedback();
    if (!fb) return null;
    return fb.accountId === null || fb.accountId === store.editingAccountId() ? fb : null;
  };

  return (
    <>
      <SettingsBody>
        <If when={store.errorKey() !== null}>
          <SettingsProblem
            message={store.errorKey() ? t(store.errorKey()!) : ''}
            retry={() => void store.load(false)}
          />
        </If>

        <SettingsAnchor id="discord-accounts" onReveal={() => accountsRevealed.set(true)}>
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
              <Each<DiscordChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
                {(item) => {
                  const acc = () => item();
                  const theme = () => useResolvedTheme();
                  const meta = () => channelStatusMeta(acc(), statusLabels());
                  const confirming = () => store.confirmRemoveId() === acc().id;
                  const profile = () => store.profiles()[acc().id];
                  const rowFeedback = () => {
                    const fb = store.testFeedback();
                    return fb && fb.accountId === acc().id && store.editingAccountId() !== acc().id
                      ? fb
                      : null;
                  };
                  const desc = () => {
                    const parts: string[] = [];
                    const p = profile();
                    if (p) {
                      parts.push(
                        t('account.botIdentity', { username: p.username, botId: p.botId }),
                      );
                    }
                    const scope = accountChatScope(acc());
                    parts.push(
                      scope === 'dm_and_mentions'
                        ? t('account.scopeDmAndMentions')
                        : t('account.scopeDm'),
                    );
                    parts.push(
                      t('account.installation', {
                        name: store.installationName(acc().installationId),
                      }),
                    );
                    if (acc().status === 'error' && acc().statusDetail) {
                      parts.push(acc().statusDetail!);
                    }
                    const fb = rowFeedback();
                    if (fb) {
                      parts.push(formatTestFeedback(fb, t));
                    }
                    return parts.join(' · ');
                  };
                  return (
                    <SettingsRow
                      strongLabel
                      label={accountDisplayLabel(
                        acc(),
                        t('account.defaultLabel'),
                        store.profiles(),
                      )}
                      description={desc()}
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
                            discard.leave(() => {
                              adding.set(false);
                              store.startEdit(acc());
                            })
                          }
                          testLabel={() =>
                            store.testing() ? t('form.testingButton') : t('account.testButton')
                          }
                          testDisabled={() =>
                            store.busy() ||
                            store.testing() ||
                            !acc().enabled ||
                            !acc().credentialConfigured
                          }
                          onTest={() => void store.testConnection(acc())}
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
          id="discord-config"
          onReveal={() => {
            if (!isEditing()) adding.set(true);
          }}
        >
          <If when={showForm()}>
            <SettingsSection
              title={isEditing() ? t('section.editAccount') : t('section.addAccount')}
            >
              <SettingsInput
                label={t('form.label')}
                placeholder={t('form.labelPlaceholder')}
                value={store.labelDraft()}
                disabled={store.busy()}
                change={(value) => store.labelDraft.set(value)}
              />
              <SettingsInput
                label={t('form.botToken')}
                description={t('form.botTokenDescription')}
                placeholder={
                  isEditing() && editingAccount()?.credentialConfigured
                    ? t('form.botTokenKeepPlaceholder')
                    : t('form.botTokenPlaceholder')
                }
                masked
                value={store.botTokenDraft()}
                disabled={store.busy()}
                change={(value) => store.botTokenDraft.set(value)}
              />
              <SettingsSegmented
                label={t('form.chatScope')}
                value={store.chatScopeDraft()}
                disabled={store.busy()}
                choices={[
                  { value: 'dm', title: t('form.scopeDm') },
                  { value: 'dm_and_mentions', title: t('form.scopeDmAndMentions') },
                ]}
                change={(value) => store.chatScopeDraft.set(value as DiscordChatScope)}
              />
              <SettingsInput
                label={t('form.apiBaseUrl')}
                placeholder={t('form.apiBaseUrlPlaceholder')}
                value={store.apiBaseUrlDraft()}
                disabled={store.busy()}
                change={(value) => store.apiBaseUrlDraft.set(value)}
              />
              <If when={formFeedback() !== null}>
                <SettingsRow
                  label={formatTestFeedback(formFeedback(), t)}
                  tone={formFeedback()?.kind === 'error' ? 'danger' : undefined}
                />
              </If>
              <SettingsRow
                label={
                  store.installations().length > 0
                    ? t('form.installation', { name: store.installations()[0]!.name })
                    : t('form.noInstallation')
                }
                trailing={
                  <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                    <If when={isEditing() || (adding() && store.accounts().length > 0)}>
                      <SettingsButton
                        label={t('form.cancelEditButton')}
                        tone="quiet"
                        disabled={store.busy()}
                        onPress={() => {
                          adding.set(false);
                          store.discardDraft();
                        }}
                      />
                    </If>
                    <SettingsButton
                      label={store.testing() ? t('form.testingButton') : t('form.testButton')}
                      disabled={!store.canTestForm()}
                      onPress={() => void store.testConnection()}
                    />
                    <SettingsButton
                      label={isEditing() ? t('form.updateButton') : t('form.saveButton')}
                      tone="primary"
                      disabled={store.busy() || store.installations().length === 0}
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
          anchorId="discord-pairings"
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

      <If when={discard.asking()}>
        <SettingsDiscard
          name={t('discard.body')}
          onDiscard={discard.discard}
          onKeep={discard.keep}
        />
      </If>
    </>
  );
}
