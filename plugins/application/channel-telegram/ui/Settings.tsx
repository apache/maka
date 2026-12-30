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
import {
  FONT_WEIGHTS,
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { ChannelAccountActions, ChannelPairingsSections } from '../../../shared/ChannelSettingsKit';
import type { TelegramChatScope } from '../contract.js';
import type { TelegramTranslator } from './i18n';
import {
  accountConfigApiBaseUrl,
  accountConfigChatScope,
  accountDisplayLabel,
  accountProfile,
  customEndpointHost,
  type ProbeStatus,
  type TelegramChannelAccount,
  type TelegramSettingsStore,
} from './state';

export function telegramSettingsSearch(t: TelegramTranslator): SettingsSearchItem[] {
  return [
    {
      id: 'telegram-bot-form',
      title: t('search.addAccount'),
      keywords: [
        'telegram',
        'bot',
        'token',
        'botfather',
        'long polling',
        'api',
        ...t.keywords('search.addAccount'),
      ],
    },
    {
      id: 'telegram-accounts',
      title: t('search.accounts'),
      keywords: ['telegram', 'bot', 'channel', ...t.keywords('search.accounts')],
    },
    {
      id: 'telegram-pairings',
      title: t('search.pairings'),
      keywords: ['telegram', 'pairing', 'approve', 'proactive', ...t.keywords('search.pairings')],
    },
  ];
}

function statusMeta(account: TelegramChannelAccount, t: TelegramTranslator, theme: ResolvedTheme) {
  const groupFg = theme.surfaces.group.foregrounds;
  if (!account.enabled) {
    return { label: t('status.disabled'), color: groupFg.muted };
  }
  switch (account.status) {
    case 'connected':
      return {
        label: t('status.connected'),
        color: resolveSurfaceStatusForeground(theme, 'group', 'success'),
      };
    case 'connecting':
      return { label: t('status.connecting'), color: groupFg.secondary };
    case 'reconnecting':
      return {
        label: t('status.reconnecting'),
        color: resolveSurfaceStatusForeground(theme, 'group', 'warning'),
      };
    case 'session_expired':
      return {
        label: t('status.sessionExpired'),
        color: resolveSurfaceStatusForeground(theme, 'group', 'danger'),
      };
    case 'error':
      return {
        label: t('status.error'),
        color: resolveSurfaceStatusForeground(theme, 'group', 'danger'),
      };
    default:
      return {
        label: account.credentialConfigured ? t('status.connecting') : t('status.awaitingToken'),
        color: groupFg.muted,
      };
  }
}

function statusDetailHint(account: TelegramChannelAccount, t: TelegramTranslator): string | null {
  if (!account.enabled) return null;
  if (account.statusDetail === 'telegram_poll_conflict') {
    return t('statusDetail.pollConflict');
  }
  if (account.statusDetail === 'invalid_endpoint') {
    return t('statusDetail.invalidEndpoint');
  }
  return null;
}

function probeMessage(
  probe: ProbeStatus | null,
  t: TelegramTranslator,
  theme: ResolvedTheme,
): { text: string; color: string } {
  if (!probe) return { text: '', color: theme.surfaces.group.foregrounds.muted };
  if (probe.kind === 'ok') {
    const label = probe.username
      ? t('probe.okUsername', { username: probe.username })
      : t('probe.okName', { name: probe.firstName || probe.botId });
    return { text: label, color: resolveSurfaceStatusForeground(theme, 'group', 'success') };
  }
  return {
    text: t(probe.messageKey),
    color: resolveSurfaceStatusForeground(theme, 'group', 'danger'),
  };
}

export function TelegramSettings(props: {
  input?: SettingsPageInput<JSX.Element> | undefined;
  store: TelegramSettingsStore;
  t: TelegramTranslator;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: theme().typography.fontSizes.secondary,
    lineHeight: proportionalLineHeight(theme().typography.fontSizes.secondary, theme().terminal),
  });
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const adding = signal(false);
  const accountsRevealed = signal(false);
  const discard = createSettingsDiscard(
    () => store.hasUnsavedDraft(),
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
        navigation: () => store.editingAccountId() ?? (adding() ? 'adding' : ''),
        busy: () => store.busy(),
        leave: (next) => {
          if (store.busy()) return;
          discard.leave(next);
        },
        back() {
          if (store.busy()) return false;
          if (discard.back()) return false;
          if (store.editingAccountId() !== null) {
            adding.set(false);
            store.cancelEdit();
            return false;
          }
          if (adding() && store.accounts().length > 0) {
            adding.set(false);
            return false;
          }
          return true;
        },
      }),
    );
  }

  const editingAccount = () => {
    const id = store.editingAccountId();
    return id ? (store.accounts().find((a) => a.id === id) ?? null) : null;
  };
  const isEditing = () => editingAccount() !== null;
  const showForm = () =>
    isEditing() || adding() || (!store.loading() && store.accounts().length === 0);
  const formInstallationLabel = () => {
    const current = editingAccount();
    if (current) {
      return t('account.installation', { name: store.installationName(current.installationId) });
    }
    return store.installations().length > 0
      ? t('account.installation', { name: store.installations()[0]!.name })
      : t('account.noInstallation');
  };
  const canSubmit = () => {
    if (store.busy()) return false;
    if (isEditing()) return store.hasUnsavedDraft();
    return store.installations().length > 0 && store.tokenDraft().trim().length > 0;
  };
  const canTest = () => store.canTestForm();

  return (
    <>
      <SettingsBody>
        <If when={store.errorKey() !== null}>
          <SettingsProblem
            message={store.errorKey() ? t(store.errorKey()!) : ''}
            retry={() => void store.load(false)}
          />
        </If>

        <SettingsAnchor id="telegram-accounts" onReveal={() => accountsRevealed.set(true)}>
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
              <Each<TelegramChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
                {(item) => {
                  const acc = () => item();
                  const meta = () => statusMeta(acc(), t, theme());
                  const confirming = () => store.confirmRemoveId() === acc().id;
                  const prof = () => accountProfile(acc(), store.profiles());
                  const probe = () => store.accountProbes()[acc().id] ?? null;
                  const detailHint = () => statusDetailHint(acc(), t);
                  const desc = () => {
                    const parts: string[] = [];
                    const p = prof();
                    if (p?.username) {
                      parts.push(t('account.username', { username: p.username }));
                    } else if (p?.botId) {
                      parts.push(t('account.botId', { botId: p.botId }));
                    }
                    const scope = accountConfigChatScope(acc());
                    parts.push(
                      scope === 'private_and_mentions'
                        ? t('account.scopeMentions')
                        : t('account.scopePrivate'),
                    );
                    const customHost = customEndpointHost(accountConfigApiBaseUrl(acc()));
                    if (customHost) {
                      parts.push(t('account.customEndpoint', { host: customHost }));
                    }
                    parts.push(
                      t('account.installation', {
                        name: store.installationName(acc().installationId),
                      }),
                    );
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
                        <View class="flex-row items-center gap-2" style={{ flexWrap: 'wrap' }}>
                          <Text
                            style={{
                              ...captionStyle(),
                              fontWeight: FONT_WEIGHTS.medium,
                              color: meta().color,
                            }}
                          >
                            {meta().label}
                          </Text>
                          <If when={probe() !== null}>
                            <Text
                              style={{
                                ...captionStyle(),
                                fontWeight: FONT_WEIGHTS.medium,
                                color: probeMessage(probe(), t, theme()).color,
                              }}
                            >
                              {probeMessage(probe(), t, theme()).text}
                            </Text>
                          </If>
                          <If when={detailHint() !== null}>
                            <Text
                              style={{
                                ...captionStyle(),
                                color: resolveSurfaceStatusForeground(theme(), 'group', 'warning'),
                              }}
                            >
                              {detailHint() ?? ''}
                            </Text>
                          </If>
                        </View>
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
                          testLabel={() => t('account.verifyButton')}
                          testDisabled={() =>
                            store.busy() || !acc().enabled || !acc().credentialConfigured
                          }
                          onTest={() => void store.verifyAccount(acc())}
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
          id="telegram-bot-form"
          onReveal={() => {
            if (!isEditing()) adding.set(true);
          }}
        >
          <If when={showForm()}>
            <SettingsSection
              title={isEditing() ? t('section.editAccount') : t('section.addAccount')}
            >
              <SettingsInput
                label={t('account.labelInput')}
                placeholder={t('account.labelPlaceholder')}
                value={store.labelDraft()}
                disabled={store.busy()}
                change={(value) => {
                  store.labelDraft.set(value);
                  store.formProbe.set(null);
                }}
              />
              <SettingsInput
                label={t('account.tokenInput')}
                description={t('account.tokenDescription')}
                placeholder={
                  isEditing() ? t('account.tokenPlaceholderKeep') : t('account.tokenPlaceholder')
                }
                masked
                value={store.tokenDraft()}
                disabled={store.busy()}
                change={(value) => {
                  store.tokenDraft.set(value);
                  store.formProbe.set(null);
                }}
              />
              <SettingsSegmented
                label={t('account.chatScopeLabel')}
                value={store.chatScopeDraft()}
                disabled={store.busy()}
                choices={[
                  { value: 'private', title: t('account.scopePrivate') },
                  { value: 'private_and_mentions', title: t('account.scopeMentions') },
                ]}
                change={(value) => {
                  store.chatScopeDraft.set(value as TelegramChatScope);
                }}
              />
              <SettingsInput
                label={t('account.apiBaseUrlInput')}
                placeholder={t('account.apiBaseUrlPlaceholder')}
                value={store.apiBaseUrlDraft()}
                disabled={store.busy()}
                change={(value) => {
                  store.apiBaseUrlDraft.set(value);
                  store.formProbe.set(null);
                }}
              />
              <SettingsRow
                label={formInstallationLabel()}
                detail={
                  <If when={store.formProbe() !== null}>
                    <Text
                      style={{
                        ...captionStyle(),
                        fontWeight: FONT_WEIGHTS.medium,
                        color: probeMessage(store.formProbe(), t, theme()).color,
                      }}
                    >
                      {probeMessage(store.formProbe(), t, theme()).text}
                    </Text>
                  </If>
                }
                trailing={
                  <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                    <SettingsButton
                      label={t('account.testButton')}
                      disabled={!canTest()}
                      onPress={() => void store.testFormConnection()}
                    />
                    <If when={isEditing() || (adding() && store.accounts().length > 0)}>
                      <SettingsButton
                        label={t('account.cancelEditButton')}
                        tone="quiet"
                        disabled={store.busy()}
                        onPress={() => {
                          adding.set(false);
                          store.cancelEdit();
                        }}
                      />
                    </If>
                    <SettingsButton
                      label={isEditing() ? t('account.saveButton') : t('account.addButton')}
                      tone="primary"
                      disabled={!canSubmit()}
                      onPress={() => {
                        void store.submitForm().then((saved) => {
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
          anchorId="telegram-pairings"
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
          name={store.labelDraft().trim() || t('page.title')}
          onDiscard={discard.discard}
          onKeep={discard.keep}
        />
      </If>
    </>
  );
}
