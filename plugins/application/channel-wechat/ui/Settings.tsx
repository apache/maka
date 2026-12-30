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

import { Canvas, cleanup, Image, signal, Text, View } from 'nsh';
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import { SettingsAnchor } from '../../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
} from '../../../../products/maka/workbench/app/SettingsPage';
import {
  FONT_WEIGHTS,
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { ChannelAccountActions, ChannelPairingsSections } from '../../../shared/ChannelSettingsKit';
import type { WechatTranslator } from './i18n';
import {
  accountBotId,
  accountDisplayLabel,
  accountStatusDisplay,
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
  theme: ResolvedTheme,
): { label: string; color: string } {
  const display = accountStatusDisplay(account);
  const groupFg = theme.surfaces.group.foregrounds;
  const color =
    display.tone === 'success'
      ? resolveSurfaceStatusForeground(theme, 'group', 'success')
      : display.tone === 'warning'
        ? resolveSurfaceStatusForeground(theme, 'group', 'warning')
        : display.tone === 'danger'
          ? resolveSurfaceStatusForeground(theme, 'group', 'danger')
          : display.tone === 'muted'
            ? groupFg.muted
            : groupFg.secondary;
  return { label: t(display.key, display.params), color };
}

export function WechatSettings(props: { store: WechatSettingsStore; t: WechatTranslator }) {
  const { store, t } = props;
  const theme = () => useResolvedTheme();
  store.mount();
  cleanup(() => store.unmount());

  const adding = signal(false);
  const accountsRevealed = signal(false);
  const qr = store.qrFlow;
  const isQrOpen = () => qr().status !== 'idle';
  const visibleAccounts = () => {
    const state = qr();
    if (state.status !== 'idle' && state.isNewDraft && state.accountId) {
      return store.accounts().filter((acc) => acc.id !== state.accountId);
    }
    return store.accounts();
  };
  const showAddSection = () =>
    (isQrOpen() && qr().isNewDraft) ||
    adding() ||
    (!store.loading() && visibleAccounts().length === 0);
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
      <If when={store.errorKey() !== null}>
        <SettingsProblem
          message={store.errorKey() ? t(store.errorKey()!) : ''}
          retry={() => void store.load(false)}
        />
      </If>

      <SettingsAnchor id="wechat-accounts" onReveal={() => accountsRevealed.set(true)}>
        <If when={accountsRevealed() && !store.loading() && visibleAccounts().length === 0}>
          <SettingsSection title={t('section.accounts')}>
            <SettingsRow label={t('account.empty')} tone="muted" />
          </SettingsSection>
        </If>
        <If when={visibleAccounts().length > 0}>
          <SettingsSection
            title={t('section.accounts')}
            trailing={
              <If when={!showAddSection()}>
                <SettingsButton
                  label={t('section.addAccount')}
                  disabled={store.busy() || isQrOpen()}
                  onPress={() => adding.set(true)}
                />
              </If>
            }
          >
            <Each<WechatChannelAccount> of={visibleAccounts()} key={(acc) => acc.id}>
              {(item) => {
                const acc = () => item();
                const meta = () => statusMeta(acc(), t, theme());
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
                        primaryLabel={t('account.reloginButton')}
                        primaryDisabled={() => store.busy() || isQrOpen()}
                        onPrimary={() => {
                          adding.set(false);
                          void store.reloginAccount(acc());
                        }}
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
        id="wechat-qr-login"
        onReveal={() => {
          if (!isQrOpen()) adding.set(true);
        }}
      >
        <If when={showAddSection()}>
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
                <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                  <If when={adding() && visibleAccounts().length > 0 && !isQrOpen()}>
                    <SettingsButton
                      label={t('qr.cancelButton')}
                      tone="quiet"
                      disabled={store.busy()}
                      onPress={() => {
                        adding.set(false);
                        store.labelDraft.set('');
                      }}
                    />
                  </If>
                  <SettingsButton
                    label={t('account.addButton')}
                    tone="primary"
                    disabled={store.busy() || store.installations().length === 0 || isQrOpen()}
                    onPress={() => {
                      void store.startNewAccountLogin().then(() => {
                        if (isQrOpen()) adding.set(false);
                      });
                    }}
                  />
                </View>
              }
            />
          </SettingsSection>
        </If>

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

      <ChannelPairingsSections
        anchorId="wechat-pairings"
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
            account: accountDisplayLabel(entry.account, t('account.defaultLabel'), store.botIds()),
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
  );
}
