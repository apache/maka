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

import assert from 'node:assert/strict';
import test from 'node:test';
import { messageActions } from '../app/screens/chats/messageActions.ts';

test('VoiceOver follows the current menu and ignores stale or unknown actions', () => {
  const selected: string[] = [];
  const reply = { id: 'reply', label: '回复', disabled: false };
  const copy = { id: 'copy', label: '复制', disabled: true };
  const items = [reply, copy, { id: '👍', label: '👍', disabled: false }];
  const voiceOver = messageActions(
    () => items,
    ({ id }) => selected.push(id),
  );
  assert.deepEqual(voiceOver.actions(), [
    { name: 'reply', label: '回复' },
    { name: '👍', label: '👍' },
  ]);
  voiceOver.perform({ actionName: 'reply' });
  reply.disabled = true;
  copy.disabled = false;
  items.pop();
  voiceOver.perform({ actionName: 'reply' });
  voiceOver.perform({ actionName: '👍' });
  voiceOver.perform({ actionName: 'activate' });
  voiceOver.perform({ actionName: 'copy' });
  assert.deepEqual(selected, ['reply', 'copy']);
});
