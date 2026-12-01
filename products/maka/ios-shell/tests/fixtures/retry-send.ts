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

import { computed, host, mount, signal } from 'nsh';
import { hostSnapshot, type AgentSession, type HostStateSnapshot } from '../../app/bridge';
import { createConversationController, setDraft } from '../../app/state/chat';

mount(() => {
  const room = signal<{ rootId: string; session: AgentSession } | null>(null);
  // Keep subscriptions off so the proxy intercepts the first outgoing send stream.
  const controller = computed(() => {
    const target = room();
    return target && createConversationController(target.rootId, target.session, () => true, false);
  });
  host.on('ios.operationRecovery', (data) => host.post('test.recovery', data));
  host.on('test.rpc', async ([[name, data]]) => {
    try {
      let value: unknown;
      switch (name) {
        case 'test.openRoom':
          room.set(data);
          value = true;
          break;
        case 'test.send': {
          const { rootId, session } = room()!;
          setDraft(rootId, session.id, 'ok');
          value = await controller()!.sendMessage('queue');
          break;
        }
        case 'test.retry': {
          const chat = controller()!;
          const pending = chat.pendingSends().find((send) => send.state === 'unknown')!;
          value = await chat.retryPendingSend(pending.id);
          break;
        }
        case 'test.unconfirmed':
          value = controller()!
            .pendingSends()
            .filter((send) => send.state === 'unknown').length;
          break;
        default:
          value = await host.call(name, data, { timeout: 0 });
          if (name === 'ios.connectWebSocket') hostSnapshot.set(value as HostStateSnapshot);
      }
      host.post('test.reply', [{ ok: value }]);
    } catch (error) {
      host.post('test.reply', [{ error: String(error) }]);
    }
  });
  return null;
});
