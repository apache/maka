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

import { safeAreaInsets, Scroll, token } from 'nsh';
import { NavPage } from 'nsh/base';
import { tr } from '../../locale';
import { categories } from '../../state/notificationPolicy';
import {
  notificationEnabled,
  notificationsBusy,
  notificationsDenied,
  notificationsReadFailed,
  notificationsUnavailable,
  openNotificationSettings,
  retryNotificationReads,
  setNotification,
} from '../../state/notifications';
import { BannerNotice, GroupRow, InsetGroup, ScreenHeader } from '../../ui';
import { SettingSwitch } from './SettingsForm';

const notificationLabels = {
  approvals: 'Approvals',
  questions: 'Questions',
  completed: 'Turn completed',
  failed: 'Turn failed',
} as const;

export function NotificationsSettingsScreen(props: { onBack: () => void }) {
  const insets = safeAreaInsets();
  return (
    <NavPage
      title={tr('Notifications')}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={
        <ScreenHeader
          title={tr('Notifications')}
          backLabel={tr('Settings')}
          onBack={props.onBack}
        />
      }
      style={{ flex: 1 }}
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{ paddingTop: 16, paddingBottom: Math.max(insets().bottom, 20) + 24 }}
      >
        <If when={notificationsReadFailed()}>
          <BannerNotice
            tone="destructive"
            title={tr('Could not read or update settings.')}
            actionLabel={tr('Retry')}
            onAction={retryNotificationReads}
          />
        </If>
        <If when={notificationsUnavailable()}>
          <BannerNotice title={tr('Unavailable')} />
        </If>
        <If when={notificationsDenied()}>
          <InsetGroup header={tr('Notifications are off in Settings.')}>
            <GroupRow
              title={tr('Open Settings')}
              chevron
              onPress={() => void openNotificationSettings()}
            />
          </InsetGroup>
        </If>
        <InsetGroup
          footer={tr(
            'You may not receive notifications when Maka is in the background or disconnected.',
          )}
        >
          <Each of={categories} key={(category) => category}>
            {(category) => (
              <SettingSwitch
                title={tr(notificationLabels[category()])}
                checked={notificationEnabled(category())}
                disabled={notificationsBusy() || notificationsDenied()}
                divider={category() !== 'failed'}
                change={(checked) => void setNotification(category(), checked)}
              />
            )}
          </Each>
        </InsetGroup>
      </Scroll>
    </NavPage>
  );
}
