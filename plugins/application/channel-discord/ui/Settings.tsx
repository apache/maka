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

import { cleanup, type JSX, Text, View } from 'nsh';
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
import type { DiscordChatScope } from '../contract.js';
import type { DiscordTranslator } from './i18n';
import {
  accountChatScope,
  accountDisplayLabel,
  type DiscordChannelAccount,
  type DiscordSettingsStore,
  type FlattenedPairing,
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

function statusMeta(
  account: DiscordChannelAccount,
  t: DiscordTranslator,
): { label: string; color: string } {
  if (!account.enabled) {
    return { label: t('status.disabled'), color: C.muted };
  }
  switch (account.status) {
    case 'connected':
      return { label: t('status.connected'), color: C.accentText };
    case 'connecting':
      return { label: t('status.connecting'), color: C.muted };
    case 'reconnecting':
      return { label: t('status.reconnecting'), color: C.muted };
    case 'awaiting_token':
      return { label: t('status.awaiting_token'), color: C.muted };
    case 'error':
      return { label: t('status.error'), color: C.danger };
    case 'stopped':
      return { label: t('status.stopped'), color: C.muted };
    default:
      return { label: t('status.unknown', { status: account.status }), color: C.muted };
  }
}

export function DiscordSettings(props: {
  store: DiscordSettingsStore;
  t: DiscordTranslator;
  input?: SettingsPageInput<JSX.Element> | undefined;
}): JSX.Element {
  const { store, t } = props;
  const discard = createSettingsDiscard(
    () => store.isDirty(),
    () => store.discardDraft(),
  );

  const parent = props.input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => t('page.title'),
        nested: () => false,
        navigation: () => store.editingAccountId() ?? 'root',
        back: () => {
          if (discard.back()) return false;
          return true;
        },
        leave: discard.leave,
        busy: () => store.busy(),
      }),
    );
  }

  const isEditing = () => store.editingAccountId() !== null;
  const editingAccount = () => {
    const id = store.editingAccountId();
    return id ? (store.accounts().find((a) => a.id === id) ?? null) : null;
  };
  const formFeedback = () => {
    const fb = store.testFeedback();
    if (!fb) return null;
    return fb.accountId === null || fb.accountId === store.editingAccountId() ? fb : null;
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

        <SettingsAnchor id="discord-config">
          <SettingsSection
            title={isEditing() ? t('section.editAccount') : t('section.addAccount')}
            note={t('form.intentNotice')}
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
              description={t('form.chatScopeDescription')}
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
              description={t('form.apiBaseUrlDescription')}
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
                  <If when={isEditing()}>
                    <SettingsButton
                      label={t('form.cancelEditButton')}
                      disabled={store.busy()}
                      onPress={() => store.discardDraft()}
                    />
                  </If>
                  <SettingsButton
                    label={store.testing() ? t('form.testingButton') : t('form.testButton')}
                    disabled={store.busy() || store.testing()}
                    onPress={() => void store.testConnection()}
                  />
                  <SettingsButton
                    label={isEditing() ? t('form.updateButton') : t('form.saveButton')}
                    disabled={store.busy() || store.installations().length === 0}
                    onPress={() => void store.saveForm()}
                  />
                </View>
              }
            />
          </SettingsSection>
        </SettingsAnchor>

        <SettingsAnchor id="discord-accounts">
          <SettingsSection title={t('section.accounts')}>
            <If when={store.accounts().length === 0}>
              <SettingsRow label={t('account.empty')} tone="muted" />
            </If>
            <Each<DiscordChannelAccount> of={store.accounts()} key={(acc) => acc.id}>
              {(item) => {
                const acc = () => item();
                const meta = () => statusMeta(acc(), t);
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
                    parts.push(t('account.botIdentity', { username: p.username, botId: p.botId }));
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
                    label={accountDisplayLabel(acc(), t('account.defaultLabel'), store.profiles())}
                    description={desc()}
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
                            label={t('account.editButton')}
                            disabled={store.busy()}
                            onPress={() => discard.leave(() => store.startEdit(acc()))}
                          />
                          <SettingsButton
                            label={t('account.testButton')}
                            disabled={
                              store.busy() ||
                              store.testing() ||
                              !acc().enabled ||
                              !acc().credentialConfigured
                            }
                            onPress={() => void store.testConnection(acc())}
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

        <SettingsAnchor id="discord-pairings">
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
              {(entry) => (
                <SettingsRow
                  strongLabel
                  label={t('pairing.senderLabel', { senderId: entry().pairing.senderId })}
                  description={
                    entry().pairing.decision === 'approved'
                      ? `${t('pairing.accountMeta', {
                          account: accountDisplayLabel(
                            entry().account,
                            t('account.defaultLabel'),
                            store.profiles(),
                          ),
                          conversationId: entry().pairing.conversationId,
                        })} · ${t('pairing.proactiveNote')}`
                      : t('pairing.accountMeta', {
                          account: accountDisplayLabel(
                            entry().account,
                            t('account.defaultLabel'),
                            store.profiles(),
                          ),
                          conversationId: entry().pairing.conversationId,
                        })
                  }
                  detail={
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: entry().pairing.decision === 'approved' ? C.accentText : C.muted,
                      }}
                    >
                      {entry().pairing.decision === 'approved'
                        ? t('pairing.approvedBadge')
                        : t('pairing.deniedBadge')}
                    </Text>
                  }
                  trailing={
                    <View class="flex-row items-center gap-3" style={{ flexShrink: 0 }}>
                      <If when={entry().pairing.decision === 'approved'}>
                        <View class="flex-row items-center gap-2">
                          <Text style={{ ...captionTextStyle, color: C.muted }}>
                            {t('pairing.proactiveLabel')}
                          </Text>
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
                      <SettingsButton
                        label={
                          entry().pairing.decision === 'approved'
                            ? t('pairing.revokeButton')
                            : t('pairing.approveButton')
                        }
                        disabled={store.busy()}
                        onPress={() =>
                          void store.decidePairing(
                            entry().account,
                            entry().pairing,
                            entry().pairing.decision === 'approved' ? 'denied' : 'approved',
                          )
                        }
                      />
                    </View>
                  }
                />
              )}
            </Each>
          </SettingsSection>
        </SettingsAnchor>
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
