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
  botReplyFooterVisibility,
  formatReplyFooterMeta,
  shouldShowReplyFooterTimestamp,
} from '../app/replyFooterCore.ts';

test('formatReplyFooterMeta joins non-empty segments without trailing separators', () => {
  assert.equal(formatReplyFooterMeta(['14:20', 'gpt-4.1 · 1.2s']), '14:20 · gpt-4.1 · 1.2s');
  assert.equal(formatReplyFooterMeta(['14:20', '']), '14:20');
  assert.equal(formatReplyFooterMeta(['', 'gpt-4.1 · 1.2s']), 'gpt-4.1 · 1.2s');
  assert.equal(formatReplyFooterMeta(['  ', null, undefined]), '');
});

test('shouldShowReplyFooterTimestamp excludes streaming rows and compact final footers', () => {
  assert.equal(
    shouldShowReplyFooterTimestamp({
      replyActions: true,
      quickDetails: false,
      compactFinalFooter: false,
    }),
    true,
  );
  assert.equal(
    shouldShowReplyFooterTimestamp({
      replyActions: false,
      quickDetails: true,
      compactFinalFooter: false,
    }),
    true,
  );
  // Compact mode with FinalActions already renders CompactReplyFooter with the timestamp.
  assert.equal(
    shouldShowReplyFooterTimestamp({
      replyActions: true,
      quickDetails: false,
      compactFinalFooter: true,
    }),
    false,
  );
  // Streaming or non-final rows (e.g. TUI/sourceMode) must not surface a premature timestamp.
  assert.equal(
    shouldShowReplyFooterTimestamp({
      replyActions: false,
      quickDetails: false,
      compactFinalFooter: false,
    }),
    false,
  );
});

test('botReplyFooterVisibility preserves action boundaries for text, attachment-only, and empty messages', () => {
  // Regular text or choices-only BotReply (isBotMessageExportable === true)
  assert.deepEqual(
    botReplyFooterVisibility({
      hasText: true,
      hasAttachments: false,
      hasDiscoveryAction: false,
      hasTimestamp: true,
    }),
    {
      showFooter: true,
      showActions: true,
      showTimestamp: true,
      usesCompactActionInset: true,
    },
  );

  // Attachment-only BotReply with valid timestamp: show timestamp only, no copy/export actions or negative icon inset
  assert.deepEqual(
    botReplyFooterVisibility({
      hasText: false,
      hasAttachments: true,
      hasDiscoveryAction: false,
      hasTimestamp: true,
    }),
    {
      showFooter: true,
      showActions: false,
      showTimestamp: true,
      usesCompactActionInset: false,
    },
  );

  // Attachment-only BotReply with invalid/missing timestamp: render nothing
  assert.deepEqual(
    botReplyFooterVisibility({
      hasText: false,
      hasAttachments: true,
      hasDiscoveryAction: false,
      hasTimestamp: false,
    }),
    {
      showFooter: false,
      showActions: false,
      showTimestamp: false,
      usesCompactActionInset: false,
    },
  );

  // Completely empty BotReply: render nothing even if timestamp is present
  assert.deepEqual(
    botReplyFooterVisibility({
      hasText: false,
      hasAttachments: false,
      hasDiscoveryAction: false,
      hasTimestamp: true,
    }),
    {
      showFooter: false,
      showActions: false,
      showTimestamp: false,
      usesCompactActionInset: false,
    },
  );
});
