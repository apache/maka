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

import { MakaUiProvider } from '@maka-agent/ui';
import { cleanup, host as shell, mount, signal, Text, View } from 'nsh';
import type { RealtimeBackendId } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { ConnectionSettings } from '../../app/ConnectionSettings';
import { createHost, HostProvider, uiHost } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createModelSettings } from '../../app/settings';
import { createSettingsOperations } from '../../app/settingsOperations';
import { workbenchUiRuntime } from '../../app/uiRuntime';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const host = createHost(uiHost);
  const operations = createSettingsOperations(host);
  operations.startPendingRecovery();
  const active = signal(true);
  const realtimeBackend = signal<RealtimeBackendId | null>('minicpm');
  const savedLog = signal('');
  const owner = createModelSettings(host, operations, active, undefined, undefined, (id, info) => {
    savedLog.set(`saved:${id}:new=${info.isNew}:provider=${info.provider.identity.name}`);
    return false;
  });
  void owner.loadConnections().then(() => {
    owner.newConnection();
  });
  cleanup(
    shell.on('fixture.newConnection', () => {
      owner.newConnection();
    }),
  );

  return (
    <MakaUiProvider runtime={workbenchUiRuntime}>
      <HostProvider value={host}>
        <View style={{ flex: 1 }}>
          <Text>{() => savedLog()}</Text>
          <ConnectionSettings
            owner={owner}
            operations={operations}
            realtimeBackend={realtimeBackend}
          />
        </View>
      </HostProvider>
    </MakaUiProvider>
  );
}

mount(() => <Fixture />);
