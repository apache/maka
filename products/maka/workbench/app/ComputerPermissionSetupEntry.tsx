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
import { cleanup, mount, View, Text, signal, host as shell } from 'nsh';
import { Window } from 'nsh/desktop';
import type { LanguagePreference } from '../../../../packages/plugin-sdk/src/index.js';
import { createHost, HostProvider, uiHost } from './host';
import { initializeAppearance } from './appearance';
import { applyLanguagePreference, tr } from './locale';
import { installWorkbenchLocaleCatalog } from './localeCatalog';
import { computerPermissionClient } from './computerPermissionClient';
import { SettingsButton } from './SettingsPage';
import {
  ComputerPermissionSetup,
  PermissionDragRow,
  systemPermissionName,
  type SystemPermissionDisplayGrant,
} from './ComputerPermissionSetup';
import type { SystemPermissionRequest } from './computerPermissionSetupState';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  MakaUiProvider,
  registerHostUiRuntime,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { workbenchUiRuntime } from './uiRuntime';

function ComputerPermissionSetupEntry() {
  cleanup(registerHostUiRuntime(workbenchUiRuntime));
  const params = shell.params as {
    settingsGuide?: { application: string; grant: SystemPermissionDisplayGrant };
    systemPermission?: {
      sessionId: string;
      requestId: string;
      request: SystemPermissionRequest;
      remote: boolean;
      computer?: string | null;
    };
    nativeApplicationDrag?: boolean;
    languagePreference: {
      preference: LanguagePreference;
      revision: number;
      resolvedLanguage?: string;
    };
  };
  applyLanguagePreference(
    params.languagePreference.preference,
    params.languagePreference.revision,
    params.languagePreference.resolvedLanguage,
  );
  installWorkbenchLocaleCatalog();
  void initializeAppearance();
  if (params.settingsGuide) {
    const { application, grant } = params.settingsGuide;
    const error = signal('');
    const reveal = async () => {
      try {
        error.set('');
        await shell.call('permissionGuide.reveal');
      } catch {
        error.set(tr('permissionGuide.finderFailed'));
      }
    };
    const theme = () => useResolvedTheme();
    const captionStyle = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });
    return (
      <Window
        id="main"
        title={systemPermissionName(grant)}
        titleBar={{ style: 'hidden', height: 0 }}
      >
        <MakaUiProvider runtime={workbenchUiRuntime}>
          <View
            class="flex-1 p-3 gap-2"
            style={{ backgroundColor: theme().surfaces.group.background }}
          >
            <Text
              style={{
                ...captionStyle(),
                color: theme().surfaces.group.foregrounds.secondary,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {systemPermissionName(grant)}
            </Text>
            <If
              when={params.nativeApplicationDrag}
              else={
                <Text style={{ ...captionStyle(), color: theme().surfaces.group.foregrounds.text }}>
                  {tr('permissionGuide.switch', { application })}
                </Text>
              }
            >
              <PermissionDragRow
                application={application}
                onStart={() => error.set('')}
                onError={() => error.set(tr('permissionSetup.dragFailed'))}
              />
            </If>
            <View class="flex-row items-center justify-end gap-2">
              <If when={error()}>
                <Text
                  role="alert"
                  style={{
                    ...captionStyle(),
                    color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                    flex: 1,
                  }}
                >
                  {error()}
                </Text>
              </If>
              <If when={params.nativeApplicationDrag}>
                <SettingsButton
                  tone="quiet"
                  label={tr('permissionSetup.finder')}
                  onPress={() => void reveal()}
                />
              </If>
              <SettingsButton
                label={tr('Close')}
                onPress={() => void shell.call('computerPermissions.close')}
              />
            </View>
          </View>
        </MakaUiProvider>
      </Window>
    );
  }
  const host = createHost(uiHost);
  const owner = params.systemPermission;
  if (!owner?.sessionId || !owner.requestId)
    throw new Error('Missing system permission request identity.');
  return (
    <Window id="main" title={tr('permissionSetup.title')} titleBar={{ style: 'hidden', height: 0 }}>
      <MakaUiProvider runtime={workbenchUiRuntime}>
        <HostProvider value={host}>
          <ComputerPermissionSetup
            client={computerPermissionClient(host, owner.sessionId, owner.requestId)}
            request={owner.request}
            presentation="window"
            remote={owner.remote}
            remoteComputer={owner.computer ?? undefined}
            nativeApplicationDrag={params.nativeApplicationDrag === true}
            onClose={async () => {
              await shell.call('computerPermissions.close');
            }}
          />
        </HostProvider>
      </MakaUiProvider>
    </Window>
  );
}
mount(ComputerPermissionSetupEntry);
