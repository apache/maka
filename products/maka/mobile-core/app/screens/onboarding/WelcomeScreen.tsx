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

import { platform, safeAreaInsets, Scroll, Text, View, token } from 'nsh';
import { NavPage } from 'nsh/base';
import { isAvailable } from 'nsh/mobile';
import { tr } from '../../locale';
import {
  cancelActivePairing,
  currentPairingError,
  isAdvancedSheetOpen,
  openAdvancedConnectSheet,
} from '../../state/hostPool';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, Icon, ScreenHeader } from '../../ui';
import { LanguageHeaderButton } from './LanguageMenuTrigger';

export function WelcomeScreen(props: {
  onStartScan: () => void;
  onOpenLog: () => void;
  onCloseModal?: () => void;
}) {
  const insets = safeAreaInsets();
  const introduceBaka = platform.os === 'ios' && !props.onCloseModal;

  const closeButton = () =>
    props.onCloseModal ? (
      <View
        role="button"
        accessibilityLabel={tr('Cancel')}
        onPress={props.onCloseModal}
        class="active:opacity-60"
        style={{
          minHeight: 44,
          paddingHorizontal: 8,
          justifyContent: 'center',
        }}
      >
        <Text style={{ ...type.bodyMedium, color: token('primary') }}>{tr('Cancel')}</Text>
      </View>
    ) : undefined;

  return (
    <NavPage
      style={{ flex: 1 }}
      title={props.onCloseModal ? tr('Add Computer') : ''}
      headerTransparent={platform.os !== 'android'}
      headerShadowVisible={false}
      ios={{
        headerLeftItems: props.onCloseModal
          ? [
              {
                key: 'cancel',
                systemItem: 'cancel',
                label: tr('Cancel'),
                onPress: props.onCloseModal,
              },
            ]
          : [],
      }}
      headerLeft={isAvailable && platform.os !== 'ios' ? closeButton() : undefined}
      headerRight={isAvailable && !props.onCloseModal ? <LanguageHeaderButton /> : undefined}
      header={
        isAvailable ? undefined : (
          <ScreenHeader
            title={props.onCloseModal ? tr('Add Computer') : 'Maka'}
            backLabel={props.onCloseModal ? tr('Cancel') : undefined}
            onBack={props.onCloseModal}
            trailing={props.onCloseModal ? undefined : <LanguageHeaderButton />}
          />
        )
      }
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('canvas') }}
        contentStyle={{
          flexGrow: 1,
          paddingTop: isAvailable && platform.os !== 'android' ? insets().top + 52 : 16,
          paddingBottom: Math.max(insets().bottom, 20) + 12,
          paddingLeft: Math.max(insets().left, spacing.pageX + 4),
          paddingRight: Math.max(insets().right, spacing.pageX + 4),
          justifyContent: 'space-between',
        }}
      >
        <View
          style={{
            flexGrow: 1,
            alignItems: 'center',
            justifyContent: 'center',
            gap: 14,
            paddingBottom: 32,
          }}
        >
          <View
            style={{
              width: 68,
              height: 68,
              borderRadius: 18,
              borderCurve: 'continuous',
              backgroundColor: token('primary-tint'),
              alignItems: 'center',
              justifyContent: 'center',
              marginBottom: 6,
            }}
          >
            <Icon
              name={props.onCloseModal ? 'laptop' : introduceBaka ? 'baka' : 'maka'}
              color={token('primary')}
              size={34}
              strokeWidth={2.1}
            />
          </View>

          <If when={!props.onCloseModal}>
            <Text style={{ ...type.title2, color: token('foreground'), textAlign: 'center' }}>
              {introduceBaka ? 'Baka' : tr('Add Computer')}
            </Text>
            <If when={introduceBaka}>
              <Text style={{ ...type.body, textAlign: 'center', color: token('muted-foreground') }}>
                {tr('Connect your computer to chat and track tasks.')}
              </Text>
            </If>
          </If>
        </View>

        <View style={{ gap: 10 }}>
          <If when={!isAdvancedSheetOpen() && currentPairingError()}>
            <BannerNotice
              tone="destructive"
              title={currentPairingError()!}
              onDismiss={() => void cancelActivePairing()}
            />
          </If>
          <ActionButton
            title={tr('Scan QR code to connect computer')}
            icon="qr"
            onPress={() => {
              hapticSelection();
              props.onStartScan();
            }}
          />
          <ActionButton
            title={tr('Paste link or connect manually')}
            variant="secondary"
            onPress={() => {
              hapticSelection();
              openAdvancedConnectSheet();
            }}
          />
          <If when={platform.os === 'ios' && !props.onCloseModal}>
            <ActionButton title={tr('Diagnostics')} variant="quiet" onPress={props.onOpenLog} />
          </If>
        </View>
      </Scroll>
    </NavPage>
  );
}
