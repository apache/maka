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

import { mount, signal, View } from 'nsh';
import { NavStack, createNavStack } from 'nsh/base';
import { installTheme } from '../app/theme/tokens';
import { GoalSheet } from '../app/screens/chats/GoalSheet';
import { NewChatSheet } from '../app/screens/chats/NewChatSheet';
import { AdvancedConnectSheet } from '../app/screens/onboarding/AdvancedConnectSheet';
import { NetworkLogScreen } from '../app/screens/ConnectionDiagnostics';
import { WelcomeScreen } from '../app/screens/onboarding/WelcomeScreen';
import { createGoalController } from '../app/state/goal';
import { startHostPool } from '../app/state/hostPool';

installTheme();
mount(() => {
  const nav = createNavStack<{ name: 'welcome' | 'networkLog'; volume?: string }>([
    { name: 'welcome' },
  ]);
  startHostPool();
  const screen = signal<'welcome' | 'goal' | 'chat'>('welcome');
  const close = () => screen.set('welcome');
  const goal = createGoalController({
    rootId: 'studio',
    sessionId: 'test',
    active: () => screen() === 'goal',
    writable: () => true,
    approval: async () => ({
      target: {
        sessionId: 'test',
        workspace: { path: '/repo' },
        permissions: { access: 'read_only', requestPermissions: false },
        boundaryRevision: 1,
        binding: { id: 'test', permissionEpoch: 1 },
      },
      backend: { kind: 'model', connectionId: 'local', modelId: 'test' },
    }),
  });
  return (
    <View style={{ flex: 1 }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) =>
          route.name === 'networkLog' ? (
            <NetworkLogScreen
              volume={route.volume}
              onOpen={(volume) => nav.push({ name: 'networkLog', volume })}
              onBack={() => nav.pop()}
            />
          ) : (
            <WelcomeScreen
              onOpenLog={() => nav.push({ name: 'networkLog' })}
              onStartScan={() => screen.set('goal')}
            />
          )
        }
      </NavStack>
      <AdvancedConnectSheet onTicketReady={close} onManualServer={() => screen.set('chat')} />
      <If when={screen() === 'goal'}>
        <GoalSheet goal={goal} onClose={close} />
      </If>
      <If when={screen() === 'chat'}>
        <NewChatSheet open onClose={close} onCreated={close} />
      </If>
    </View>
  );
});
