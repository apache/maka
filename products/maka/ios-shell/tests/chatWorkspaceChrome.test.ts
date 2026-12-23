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
import {
  isActiveBotOutboxHead,
  resolveChatSubtitleLine,
  showChatFilesEntry,
} from '../app/screens/chats/chatWorkspaceChrome.ts';

const labels = {
  creatingFork: 'Creating fork…',
  sideQuestion: 'Side Question',
  sideQuestionWithTitle: (title: string) => 'Side Question · ' + title,
  defaultWorkspace: 'Default workspace',
};

test('Bot chat hides workspace path in subtitle on single-host and shows only host name on multi-host', () => {
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBot: true,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice',
      multiHost: false,
      labels,
    }),
    '',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBot: true,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice',
      multiHost: true,
      labels,
    }),
    'Mac Studio',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBot: false,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: false,
      labels,
    }),
    'maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBot: false,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: true,
      labels,
    }),
    'Mac Studio · maka',
  );
});

test('Bot chat hides Files & Changes header button, overflow menu, /files command, and keyboard accessory', () => {
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBot: true }), {
    headerButton: false,
    menuItem: false,
    composerCommand: false,
    keyboardAccessory: false,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBot: false }), {
    headerButton: true,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: true, isBot: false }), {
    headerButton: false,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
});

test('isActiveBotOutboxHead identifies only the current active Bot and treats restored former Bots as ordinary chats', () => {
  assert.equal(isActiveBotOutboxHead({ sessionId: 'bot-current' }, 'bot-current'), true);
  assert.equal(isActiveBotOutboxHead({ sessionId: 'bot-new' }, 'bot-former'), false);
  assert.equal(isActiveBotOutboxHead({ sessionId: null }, 'bot-former'), false);
  assert.equal(isActiveBotOutboxHead({ sessionId: 'bot-current' }, 'ordinary-1'), false);
});
