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

import { cleanup, mount } from 'nsh';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createPermissionSettings } from '../../app/permissionSettingsState';
import { SystemPermissionSettings } from '../../app/SystemPermissionSettings';

mount(() => {
  installWorkbenchLocaleCatalog();
  let microphone: 'notDetermined' | 'denied' = 'notDetermined';
  let screenRecording: 'missing' | 'pendingRestart' = 'missing';
  const owner = createPermissionSettings({
    cancelMicrophoneRequest() {},
    observePermissionSetting: async () => screenRecording,
    desktopPermissionSettings: async () => ({
      supported: true,
      application: 'Maka Dev',
      bundlePath: '/Applications/Maka Dev.app',
      canReveal: true,
      canRestart: true,
      microphone,
      screen_recording: screenRecording,
      accessibility: 'effective',
      input_monitoring: 'effective',
    }),
    hostPermissionSettings: async () => ({
      local: false,
      status: {
        supported: true,
        application: 'Remote Host',
        bundlePath: '/Remote.app',
        stateDomain: 'remote',
        grants: [
          { grant: 'accessibility', state: 'missing' },
          { grant: 'screen_recording', state: 'pendingHost' },
        ],
      },
    }),
    revealPermissionApplication: async () => {},
    performPermissionSetting: async (_subject, action, grant) => {
      if (action === 'request' && grant === 'microphone') {
        microphone = 'denied';
        return;
      }
      if (action === 'open' && grant === 'screen_recording') {
        screenRecording = 'pendingRestart';
        return;
      }
      throw Error('fixture: unavailable');
    },
  });
  owner.activate();
  cleanup(owner.deactivate);
  return <SystemPermissionSettings owner={owner} />;
});
