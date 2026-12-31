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
  isActiveBakaOutboxHead,
  resolveChatSubtitleLine,
  showChatFilesEntry,
} from '../app/screens/chats/chatWorkspaceChrome.ts';

const labels = {
  creatingFork: 'Creating fork…',
  sideQuestion: 'Side Question',
  sideQuestionWithTitle: (title: string) => 'Side Question · ' + title,
  defaultWorkspace: 'Default workspace',
};

test('Baka chat hides workspace path in subtitle on single-host and shows only host name on multi-host', () => {
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: true,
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
      isBaka: true,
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
      isBaka: false,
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
      isBaka: false,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: true,
      labels,
    }),
    'Mac Studio · maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      manualLabel: 'Manual',
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: false,
      labels,
    }),
    'Manual · maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      manualLabel: 'Manual',
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: true,
      labels,
    }),
    'Manual · Mac Studio · maka',
  );
});

test('Baka chat hides Files & Changes header button, overflow menu, /files command, and keyboard accessory', () => {
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBaka: true }), {
    headerButton: false,
    menuItem: false,
    composerCommand: false,
    keyboardAccessory: false,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBaka: false }), {
    headerButton: true,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: true, isBaka: false }), {
    headerButton: false,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
});

test('isActiveBakaOutboxHead identifies only the current active Baka and treats restored former Bakas as ordinary chats', () => {
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-current' }, 'baka-current'), true);
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-new' }, 'baka-former'), false);
  assert.equal(isActiveBakaOutboxHead({ sessionId: null }, 'baka-former'), false);
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-current' }, 'ordinary-1'), false);
});

test('a Windows workspace keeps its host and leaf without exposing parent directories', () => {
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Win',
      workspacePath: 'C:\\Users\\Demo\\Projects\\ServerTools\\',
      multiHost: true,
      labels,
    }),
    'Win · ServerTools',
  );
});

test('workspace subtitles distinguish a literal POSIX backslash from a UNC separator', () => {
  const subtitle = (workspacePath: string) =>
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Lab',
      workspacePath,
      multiHost: true,
      labels,
    });
  assert.equal(subtitle('/home/demo/release\\weekly'), 'Lab · release\\weekly');
  assert.equal(subtitle('\\\\server\\share\\weekly'), 'Lab · weekly');
});
