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

import { computed, host, mount, signal, Text, View } from 'nsh';
import { hostSnapshot, type AgentWorkItem } from '../app/bridge';
import { BakaTaskButton, BakaWorkContent, BakaWorkSheet } from '../app/screens/chats/BakaWorkSheet';
import { groupBakaWorkItems } from '../app/state/bakaWorkItems';
import { startHostPool } from '../app/state/hostPool';
import { hostBakaWorkItems, startSessionsStore } from '../app/state/sessions';
import { installTheme } from '../app/theme/tokens';

installTheme();
mount(() => {
  if (host.params.retryMode === true) {
    startHostPool();
    startSessionsStore();
    const groups = computed(() => groupBakaWorkItems(hostBakaWorkItems('host-a')?.items ?? []));
    const doneExpanded = signal(false);
    return (
      <View style={{ flex: 1 }}>
        <BakaWorkContent
          rootId="host-a"
          generation={() => 1}
          groups={groups}
          doneExpanded={doneExpanded}
          onOpen={() => {}}
          onClose={() => {}}
        />
      </View>
    );
  }

  hostSnapshot.set({
    revision: 1,
    devicePeerId: 'test-device',
    server: null,
    hosts: [
      {
        rootId: 'host-a',
        hostName: 'MacBook Pro',
        peerId: 'peer-a',
        paired: true,
        endpoints: [],
      },
      {
        rootId: 'host-b',
        hostName: 'Mac Studio',
        peerId: 'peer-b',
        paired: true,
        endpoints: [],
      },
      {
        rootId: 'host-no-agent',
        hostName: 'Relay Box',
        peerId: 'peer-d',
        paired: true,
        endpoints: [],
      },
      {
        rootId: 'host-offline',
        hostName: 'Office Mini',
        peerId: 'peer-c',
        paired: true,
        endpoints: [],
      },
    ],
    connections: {
      'host-a': {
        status: 'connected',
        connection: {
          rootId: 'host-a',
          hostName: 'MacBook Pro',
          epoch: '1',
          session: 's1',
          generation: 1,
          endpoints: ['agent'],
          pathSummary: null,
          transport: 'quic',
        },
      },
      'host-b': {
        status: 'connected',
        connection: {
          rootId: 'host-b',
          hostName: 'Mac Studio',
          epoch: '1',
          session: 's2',
          generation: 1,
          endpoints: ['agent'],
          pathSummary: null,
          transport: 'quic',
        },
      },
      'host-no-agent': {
        status: 'connected',
        connection: {
          rootId: 'host-no-agent',
          hostName: 'Relay Box',
          epoch: '1',
          session: 's3',
          generation: 1,
          endpoints: ['computer'],
          pathSummary: null,
          transport: 'quic',
        },
      },
      'host-offline': {
        status: 'offline',
      },
    },
  });

  const items: AgentWorkItem[] = [
    {
      id: 'work-1',
      title: 'PR #8912: Fix OAuth refresh race',
      mode: 'delegated',
      bucket: 'needs_you',
      statusOverride: null,
      mutedNeedsYou: false,
      updatedAt: 400,
      openChoices: [],
      members: [
        {
          rootId: 'host-a',
          sessionId: 's-auth',
          title: 'OAuth refresh',
          adopted: false,
          archived: false,
          working: false,
          waiting: true,
          failed: false,
          preview: 'Choose refresh policy',
          updatedAt: 400,
        },
      ],
    },
    {
      id: 'work-remote',
      title: 'Audit bundle size',
      mode: 'direct',
      bucket: 'in_progress',
      statusOverride: null,
      mutedNeedsYou: false,
      updatedAt: 350,
      openChoices: [],
      members: [
        {
          rootId: 'host-no-agent',
          sessionId: 's-no-agent',
          title: 'Unreachable higher priority member',
          adopted: false,
          archived: false,
          working: false,
          waiting: true,
          failed: false,
          preview: 'No agent endpoint',
          updatedAt: 500,
        },
        {
          rootId: 'host-b',
          sessionId: 's-remote',
          title: 'Bundle audit',
          adopted: true,
          archived: false,
          working: true,
          waiting: false,
          failed: false,
          preview: 'Comparing symbols',
          updatedAt: 350,
        },
      ],
    },
    {
      id: 'work-offline',
      title: 'Offline build check',
      mode: 'delegated',
      bucket: 'in_progress',
      statusOverride: null,
      mutedNeedsYou: false,
      updatedAt: 300,
      openChoices: [],
      members: [
        {
          rootId: 'host-offline',
          sessionId: 's-off',
          title: 'Build check',
          adopted: false,
          archived: false,
          working: false,
          waiting: false,
          failed: false,
          preview: 'Finished build',
          updatedAt: 300,
        },
      ],
    },
    {
      id: 'work-done',
      title: 'Archived cleanup',
      mode: 'delegated',
      bucket: 'done',
      statusOverride: null,
      mutedNeedsYou: false,
      updatedAt: 100,
      openChoices: [],
      members: [
        {
          rootId: 'host-a',
          sessionId: 's-done',
          title: 'Cleanup',
          adopted: false,
          archived: true,
          working: false,
          waiting: false,
          failed: false,
          preview: 'Done',
          updatedAt: 100,
        },
      ],
    },
  ];

  const groups = groupBakaWorkItems(items);
  const mode = signal<'pill' | 'sheet' | 'content'>('pill');
  const doneExpanded = signal(false);
  const eventLog = signal('idle');

  return (
    <View style={{ flex: 1, padding: 12 }}>
      <Text testID="event-log">{eventLog()}</Text>
      <If when={mode() === 'pill'}>
        <BakaTaskButton groups={groups} onPress={() => mode.set('sheet')} />
      </If>
      <If when={mode() === 'sheet'}>
        <BakaWorkSheet
          rootId="host-a"
          groups={() => groups}
          onOpenMember={(_item, member) =>
            eventLog.set(`open:${member.rootId}:${member.sessionId}`)
          }
          onReference={(member, title) =>
            eventLog.set(`ref:${member.rootId}:${member.sessionId}:${title}`)
          }
          onClose={() => mode.set('content')}
        />
      </If>
      <If when={mode() === 'content'}>
        <BakaWorkContent
          rootId="host-a"
          generation={() => 1}
          groups={() => groups}
          doneExpanded={doneExpanded}
          onOpen={(_item, member) => eventLog.set(`open:${member.rootId}:${member.sessionId}`)}
          onReference={(member, title) =>
            eventLog.set(`ref:${member.rootId}:${member.sessionId}:${title}`)
          }
          onClose={() => mode.set('pill')}
        />
      </If>
      <Text role="button" testID="switch-content" onPress={() => mode.set('content')}>
        switch-content
      </Text>
    </View>
  );
});
