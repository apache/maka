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

import type { HostStateSnapshot, SavedHostItem } from '../bridge';
import { notificationBinding } from './notificationPolicy.ts';

export function conversationBookmark(host: SavedHostItem | undefined, sessionId?: string) {
  const binding = notificationBinding(host);
  return host && binding ? [host.rootId, binding, sessionId ?? ''].join(':') : null;
}

export function restoreConversation(
  saved: string | null,
  hosts: SavedHostItem[],
  server?: HostStateSnapshot['server'],
) {
  if (!saved) return;
  const [rootId, binding, sessionId, extra] = saved.split(':');
  if (!rootId || !binding || sessionId === undefined || extra !== undefined) return;
  if (sessionId && !/^[A-Za-z0-9_-]+$/.test(sessionId)) return;
  if (server?.sync === 'loading' && binding.startsWith('server-'))
    return { target: 'restoreMirror' as const, generation: server.generation, saved };
  if (!hosts.some((h) => h.rootId === rootId && notificationBinding(h) === binding)) return;
  return { rootId, binding, sessionId };
}
