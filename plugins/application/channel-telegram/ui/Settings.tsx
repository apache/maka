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
import { createSettingsDiscard } from '../../../../products/maka/workbench/app/settingsDiscard';
import { C, captionTextStyle, fontWeights } from '../../../../products/maka/workbench/app/ui';
import type { TelegramChatScope } from '../contract.js';
import type { TelegramTranslator } from './i18n';
import {
  accountConfigApiBaseUrl,
  accountConfigChatScope,
  accountDisplayLabel,
  accountProfile,
  customEndpointHost,
  type FlattenedPairing,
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
        'botfather',
        'token',
        'long polling',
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

function statusMeta(account: TelegramChannelAccount, t: TelegramTranslator) {
  if (!account.enabled) {
    return { label: t('status.disabled'), color: C.muted };
  }
  switch (account.status) {
    case 'connected':
      return { label: t('status.connected'), color: C.success };
    case 'connecting':
      return { label: t('status.connecting'), color: C.secondary };
    case 'reconnecting':
      return { label: t('status.reconnecting'), color: C.warning };
    case 'session_expired':
      return { label: t('status.sessionExpired'), color: C.danger };
    case 'error':
      return { label: t('status.error'), color: C.danger };
    default:
      return {
        label: account.credentialConfigured ? t('status.connecting') : t('status.awaitingToken'),
        color: C.muted,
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
): { text: string; color: string } {
  if (!probe) return { text: '', color: C.muted };
  if (probe.kind === 'ok') {
    const label = probe.username
      ? t('probe.okUsername', { username: probe.username })
      : t('probe.okName', { name: probe.firstName || probe.botId });
    return { text: label, color: C.success };
  }
  return { text: t(probe.messageKey), color: C.danger };
}

export function TelegramSettings(props: {
  input?: SettingsPageInput<JSX.Element> | undefined;
  store: TelegramSettingsStore;
  t: TelegramTranslator;
}): JSX.Element {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const discard = createSettingsDiscard(
    () => store.hasUnsavedDraft(),
    () => store.discardDraft(),
  );

  const parent = props.input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => t('page.title'),
        nested: () => false,
        navigation: () => store.editingAccountId() ?? '',
        busy: () => store.busy(),
        leave: (next) => {
          if (store.busy()) return;
          discard.leave(next);
        },
        back() {
          if (store.busy()) return false;
          if (discard.back()) return false;
          if (store.editingAccountId() !== null) {
            store.cancelEdit();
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
  const canTest = () => {
    if (store.busy()) return false;
    if (store.tokenDraft().trim().length > 0) return true;
    return isEditing();
  };

  return (
    <>
      <SettingsBody>
        <SettingsLede>{t('page.lede')}</SettingsLede>

        <If when={store.errorKey() !== null}>
          <SettingsProblem
            message={store.errorKey() ? t(store.errorKey()!) : ''}
            retry={() => void store.load(false)}
          />
        </If>

        <SettingsAnchor id="telegram-bot-form">
          <SettingsSection title={isEditing() ? t('section.editAccount') : t('section.addAccount')}>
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
              description={t('account.chatScopeDescription')}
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
              description={t('account.apiBaseUrlDescription')}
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
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                      color: probeMessage(store.formProbe(), t).color,
                    }}
                  >
                    {probeMessage(store.formProbe(), t).text}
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
                  <If when={isEditing()}>
                    <SettingsButton
                      label={t('account.cancelEditButton')}
                      tone="quiet"
                      disabled={store.busy()}
                      onPress={() => store.cancelEdit()}
                    />
                  </If>
                  <SettingsButton
                    label={isEditing() ? t('account.saveButton') : t('account.addButton')}
                    tone="primary"
                    disabled={!canSubmit()}
                    onPress={() => void store.submitForm()}
                  />
                </View>
              }
            />
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="telegram-accounts">
          <SettingsSection title={t('section.accounts')}>
            <If when={store.accounts().length === 0}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </If>
            <Each<TelegramChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
              {(item) => {
                const acc = () => item();
                const meta = () => statusMeta(acc(), t);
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
                    label={accountDisplayLabel(acc(), t('account.defaultLabel'), store.profiles())}
                    description={desc()}
                    detail={
                      <View class="flex-row items-center gap-2" style={{ flexWrap: 'wrap' }}>
                        <Text
                          style={{
                            ...captionTextStyle,
                            fontWeight: fontWeights.medium,
                            color: meta().color,
                          }}
                        >
                          {meta().label}
                        </Text>
                        <If when={probe() !== null}>
                          <Text
                            style={{
                              ...captionTextStyle,
                              fontWeight: fontWeights.medium,
                              color: probeMessage(probe(), t).color,
                            }}
                          >
                            {probeMessage(probe(), t).text}
                          </Text>
                        </If>
                        <If when={detailHint() !== null}>
                          <Text style={{ ...captionTextStyle, color: C.warning }}>
                            {detailHint() ?? ''}
                          </Text>
                        </If>
                      </View>
                    }
                    trailing={
                      <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                        <If when={!confirming()}>
                          <SettingsButton
                            label={t('account.verifyButton')}
                            disabled={store.busy() || !acc().enabled || !acc().credentialConfigured}
                            onPress={() => void store.verifyAccount(acc())}
                          />
                          <SettingsButton
                            label={t('account.editButton')}
                            disabled={store.busy()}
                            onPress={() => discard.leave(() => store.startEdit(acc()))}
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

        <SettingsAnchor id="telegram-pairings">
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
