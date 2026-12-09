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

import { Canvas, cleanup, Image, Text, View } from 'nsh';
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import { SettingsAnchor } from '../../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsInput,
  SettingsLede,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSwitchControl,
} from '../../../../products/maka/workbench/app/SettingsPage';
import { C, captionTextStyle, fontWeights } from '../../../../products/maka/workbench/app/ui';
import type { WechatTranslator } from './i18n';
import {
  accountBotId,
  accountDisplayLabel,
  type FlattenedPairing,
  type WechatChannelAccount,
  type WechatSettingsStore,
} from './state';

export function wechatSettingsSearch(t: WechatTranslator): readonly SettingsSearchItem[] {
  return [
    {
      id: 'wechat-accounts',
      title: t('search.accounts'),
      keywords: [...t.keywords('search.accounts'), 'wechat', 'ilink', 'channel', '微信'],
    },
    {
      id: 'wechat-qr-login',
      title: t('search.qrLogin'),
      keywords: [...t.keywords('search.qrLogin'), 'qr', 'qrcode', 'wechat', '扫码'],
    },
    {
      id: 'wechat-pairings',
      title: t('search.pairings'),
      keywords: [...t.keywords('search.pairings'), 'pairing', 'approve', 'deny', '审批'],
    },
  ];
}

function statusMeta(
  account: WechatChannelAccount,
  t: WechatTranslator,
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
    case 'session_expired':
      return { label: t('status.session_expired'), color: C.danger };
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

export function WechatSettings(props: { store: WechatSettingsStore; t: WechatTranslator }) {
  const { store, t } = props;
  store.mount();
  cleanup(() => store.unmount());

  const qr = store.qrFlow;
  const isQrOpen = () => qr().status !== 'idle';
  const visibleAccounts = () => {
    const state = qr();
    if (state.status !== 'idle' && state.isNewDraft && state.accountId) {
      return store.accounts().filter((acc) => acc.id !== state.accountId);
    }
    return store.accounts();
  };
  const qrStatusText = () => {
    const state = qr();
    switch (state.status) {
      case 'loading':
        return t('qr.statusLoading');
      case 'waiting':
        return t('qr.statusWaiting', { seconds: store.qrSecondsLeft() });
      case 'scanned':
        return t('qr.statusScanned');
      case 'confirmed':
        return t('qr.statusConfirmed');
      case 'expired':
        return t('qr.statusExpired');
      case 'conflict':
        return t('qr.statusConflict');
      default:
        return '';
    }
  };
  const qrModuleSize = () => {
    const grid = qr().qrMatrix;
    if (!grid) return 4;
    return Math.max(2, Math.min(5, Math.floor(280 / (grid.length + 8))));
  };
  const qrCanvasSize = () => {
    const len = qr().qrMatrix?.length ?? 0;
    return len > 0 ? (len + 8) * qrModuleSize() : 0;
  };
  const qrIsHttpLink = () => {
    const content = qr().qrContent;
    return typeof content === 'string' && /^https?:\/\//i.test(content);
  };
  const qrIsDataPng = () => {
    const content = qr().qrContent;
    return typeof content === 'string' && content.startsWith('data:image/png;base64,');
  };

  return (
    <SettingsBody>
      <SettingsLede>{t('page.lede')}</SettingsLede>

      <If when={store.errorKey() !== null}>
        <SettingsProblem
          message={store.errorKey() ? t(store.errorKey()!) : ''}
          retry={() => void store.load(false)}
        />
      </If>

      <SettingsAnchor id="wechat-qr-login">
        <SettingsSection title={t('section.addAccount')}>
          <SettingsInput
            label={t('account.labelInput')}
            placeholder={t('account.labelPlaceholder')}
            value={store.labelDraft()}
            disabled={store.busy() || isQrOpen()}
            change={(value) => store.labelDraft.set(value)}
          />
          <SettingsRow
            label={
              store.installations().length > 0
                ? t('account.installation', { name: store.installations()[0]!.name })
                : t('account.noInstallation')
            }
            trailing={
              <SettingsButton
                label={t('account.addButton')}
                disabled={store.busy() || store.installations().length === 0 || isQrOpen()}
                onPress={() => void store.startNewAccountLogin()}
              />
            }
          />
        </SettingsSection>

        <If when={isQrOpen()}>
          <SettingsSection title={t('section.qrLogin')} note={t('section.qrLoginNote')}>
            <SettingsRow
              label={qrStatusText()}
              trailing={
                <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                  <If when={qr().status === 'expired' || qr().status === 'conflict'}>
                    <SettingsButton
                      label={t('qr.regenerateButton')}
                      disabled={store.busy()}
                      onPress={() => void store.regenerateQr()}
                    />
                  </If>
                  <SettingsButton
                    label={t('qr.cancelButton')}
                    onPress={() => void store.cancelQrLogin()}
                  />
                </View>
              }
            />
            <If when={qr().qrMatrix !== null}>
              <View style={{ alignItems: 'center', paddingVertical: 12 }}>
                <Canvas
                  accessibilityElementsHidden
                  style={{
                    width: qrCanvasSize(),
                    height: qrCanvasSize(),
                  }}
                  draw={(ctx) => {
                    const grid = qr().qrMatrix;
                    if (!grid) return;
                    const size = qrModuleSize();
                    const total = (grid.length + 8) * size;
                    ctx.fillStyle = '#ffffff';
                    ctx.fillRect(0, 0, total, total);
                    ctx.fillStyle = '#111111';
                    for (let y = 0; y < grid.length; y += 1) {
                      for (let x = 0; x < grid.length; x += 1) {
                        if (grid[y]![x]) {
                          ctx.fillRect((x + 4) * size, (y + 4) * size, size, size);
                        }
                      }
                    }
                  }}
                />
              </View>
            </If>
            <If when={qrIsDataPng()}>
              <View style={{ alignItems: 'center', paddingVertical: 12 }}>
                <View style={{ padding: 8, backgroundColor: '#ffffff' }}>
                  <Image
                    src={qr().qrContent ?? ''}
                    role="image"
                    accessibilityLabel={t('qr.accessibilityLabel')}
                    style={{ width: 240, height: 240, objectFit: 'contain' }}
                  />
                </View>
              </View>
            </If>
            <If when={qrIsHttpLink()}>
              <SettingsRow
                label={t('qr.linkLabel')}
                description={qr().qrContent ?? ''}
                trailing={
                  <SettingsButton
                    label={store.copiedLink() ? t('qr.copiedButton') : t('qr.copyLinkButton')}
                    onPress={() => void store.copyQrLink(qr().qrContent ?? '')}
                  />
                }
              />
            </If>
          </SettingsSection>
        </If>
      </SettingsAnchor>

      <SettingsAnchor id="wechat-accounts">
        <SettingsSection title={t('section.accounts')}>
          <If when={visibleAccounts().length === 0}>
            <SettingsRow label={t('account.empty')} tone="muted" />
          </If>
          <Each<WechatChannelAccount> of={visibleAccounts()} key={(acc) => acc.id}>
            {(item) => {
              const acc = () => item();
              const meta = () => statusMeta(acc(), t);
              const confirming = () => store.confirmRemoveId() === acc().id;
              const botId = () => accountBotId(acc(), store.botIds());
              const desc = () => {
                const parts: string[] = [];
                if (botId()) parts.push(t('account.botId', { botId: botId()! }));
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
                  label={accountDisplayLabel(acc(), t('account.defaultLabel'), store.botIds())}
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
                          label={t('account.reloginButton')}
                          disabled={store.busy() || isQrOpen()}
                          onPress={() => void store.reloginAccount(acc())}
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

      <SettingsAnchor id="wechat-pairings">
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
                    store.botIds(),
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
                      store.botIds(),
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
  );
}
