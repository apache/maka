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

const wbText = await import('../../../../plugins/shared/ui/text-value.ts');
const pluginText = await import('../../../../plugins/shared/ui/text-value.ts?bundle=plugin');
const wbLifecycle = await import('../../../../plugins/shared/ui/sessionLifecycleErrors.ts');
const pluginLifecycle = await import(
  '../../../../plugins/shared/ui/sessionLifecycleErrors.ts?bundle=plugin'
);

test('forkRejectionError translates reachable fork rejections and falls back on unknown reasons', () => {
  const cases = [
    [
      { kind: 'rejected', reason: 'history_unavailable' },
      wbText.message(
        'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
      ),
    ],
    [
      { kind: 'rejected', reason: 'busy' },
      wbText.message(
        'This conversation is working, has queued messages, or still needs your input. Finish it before changing its lifecycle.',
      ),
    ],
    [
      { kind: 'rejected', reason: 'closed' },
      wbText.message('Maka is shutting down. Continue after it restarts.'),
    ],
    [
      { kind: 'rejected', reason: 'workspace_unavailable' },
      wbText.message('Workspace is unavailable'),
    ],
    [
      { kind: 'rejected', reason: 'session_unavailable' },
      wbText.message('Conversation is unavailable'),
    ],
  ];

  for (const [input, expected] of cases) {
    const error = wbLifecycle.forkRejectionError(input);
    assert.equal(error instanceof wbText.UiError, true);
    assert.deepEqual(error.text, expected);
  }

  const conflict = wbLifecycle.forkRejectionError({
    kind: 'revision_conflict',
    expected: 2,
    actual: 3,
  });
  assert.equal(conflict instanceof wbLifecycle.SessionRevisionConflict, true);
  assert.equal(conflict instanceof wbText.UiError, true);
  assert.deepEqual(
    conflict.text,
    wbText.message(
      'This conversation changed. Review its current details, then try the action again.',
    ),
  );

  const unknown = wbLifecycle.forkRejectionError({ kind: 'rejected', reason: 'future_reason' });
  assert.equal(unknown instanceof wbText.UiError, true);
  assert.deepEqual(
    unknown.text,
    wbText.message('Conversation creation rejected: {reason}', { reason: 'future_reason' }),
  );

  const actionFallback = wbLifecycle.forkRejectionError(
    { kind: 'rejected', reason: 'future_reason' },
    'Conversation action rejected: {reason}',
  );
  assert.deepEqual(
    actionFallback.text,
    wbText.message('Conversation action rejected: {reason}', { reason: 'future_reason' }),
  );

  const unexpectedKind = wbLifecycle.forkRejectionError({ kind: 'unexpected_state' });
  assert.deepEqual(
    unexpectedKind.text,
    wbText.message('Conversation creation rejected: {reason}', { reason: 'unexpected_state' }),
  );
});

test('performSessionAction uses the shared fork rejection translation', async () => {
  const target = {
    id: 'sess-1',
    revision: 4,
    title: 'Main',
    labels: [],
    archived: false,
    pinned: false,
    workspace: { path: '/tmp' },
  };
  await assert.rejects(
    wbLifecycle.performSessionAction(
      async () => ({ kind: 'rejected', reason: 'history_unavailable' }),
      {
        kind: 'fork',
        session: target,
        title: 'Fork · Main',
        position: { kind: 'end' },
      },
    ),
    (err) => {
      assert.equal(err instanceof wbText.UiError, true);
      assert.deepEqual(
        err.text,
        wbText.message(
          'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
        ),
      );
      return true;
    },
  );
});

test('real cross-bundle UiError, ActionPending, and SessionRevisionConflict survive errorText and instanceof without subclass false positives', () => {
  assert.notEqual(pluginText.UiError, wbText.UiError);
  assert.notEqual(pluginText.ActionPending, wbText.ActionPending);
  assert.notEqual(pluginLifecycle.SessionRevisionConflict, wbLifecycle.SessionRevisionConflict);

  // Plugin-side UiError -> workbench errorText & instanceof (no double concatenation)
  const historyText = pluginText.message(
    'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
  );
  const pluginHistoryErr = new pluginText.UiError(historyText.key);
  assert.equal(pluginHistoryErr instanceof wbText.UiError, true);
  assert.deepEqual(
    wbText.errorText(pluginHistoryErr, 'Could not ask the side question.'),
    historyText,
  );

  const pluginUnknownErr = new pluginText.UiError('Conversation creation rejected: {reason}', {
    reason: 'future_reason',
  });
  assert.equal(pluginUnknownErr instanceof wbText.UiError, true);
  assert.deepEqual(
    wbText.errorText(pluginUnknownErr, 'Could not ask the side question.'),
    wbText.message('Conversation creation rejected: {reason}', { reason: 'future_reason' }),
  );

  // Plugin-side ActionPending -> workbench errorText & instanceof
  const pluginPending = new pluginText.ActionPending();
  assert.equal(pluginPending instanceof wbText.ActionPending, true);
  assert.equal(wbText.errorText(pluginPending, 'Could not ask the side question.'), '');

  // Plugin-side SessionRevisionConflict -> workbench SessionRevisionConflict & plugin UiError
  const pluginConflict = new pluginLifecycle.SessionRevisionConflict();
  assert.equal(pluginConflict instanceof wbLifecycle.SessionRevisionConflict, true);
  assert.equal(pluginConflict instanceof pluginText.UiError, true);
  assert.deepEqual(
    pluginText.errorText(pluginConflict, 'Could not ask the side question.'),
    wbText.message(
      'This conversation changed. Review its current details, then try the action again.',
    ),
  );

  // Subclass safety: base UiError must never match SessionRevisionConflict or another subclass
  assert.equal(pluginHistoryErr instanceof wbLifecycle.SessionRevisionConflict, false);
  assert.equal(pluginHistoryErr instanceof pluginLifecycle.SessionRevisionConflict, false);

  class CustomUiSubError extends wbText.UiError {}
  const subError = new CustomUiSubError('Could not ask the side question.');
  assert.equal(pluginHistoryErr instanceof CustomUiSubError, false);
  assert.equal(
    new wbText.UiError('Could not ask the side question.') instanceof CustomUiSubError,
    false,
  );
  assert.equal(subError instanceof CustomUiSubError, true);
  assert.equal(subError instanceof wbText.UiError, true);
  assert.equal(subError instanceof pluginText.UiError, true);

  // Non-UiError Error still falls through to fallback concatenation
  const regularErr = new Error('network timeout');
  assert.deepEqual(wbText.errorText(regularErr, 'Could not ask the side question.'), {
    key: '{message} {detail}',
    values: {
      message: wbText.message('Could not ask the side question.'),
      detail: 'network timeout',
    },
  });
});

test('UiError interpolates placeholders in pure Node and delegates to the active localized renderer across bundles', () => {
  const plain = new wbText.UiError('Conversation creation rejected: {reason}', { reason: 'busy' });
  assert.equal(plain.message, 'Conversation creation rejected: busy');
  assert.equal(wbText.errorMessage(plain), 'Conversation creation rejected: busy');

  const nested = new wbText.UiError('{message} {detail}', {
    message: wbText.message('Could not ask the side question.'),
    detail: 'disk_full',
  });
  assert.equal(nested.message, 'Could not ask the side question. disk_full');

  wbText.setUiTextRenderer((value) => {
    if (typeof value === 'string') return value;
    if (value.key === 'Conversation creation rejected: {reason}') {
      return '会话创建被拒绝：' + String(value.values?.reason ?? '');
    }
    return wbText.formatFallbackText(value);
  });
  try {
    const localized = new wbText.UiError('Conversation creation rejected: {reason}', {
      reason: 'busy',
    });
    const crossBundle = new pluginText.UiError('Conversation creation rejected: {reason}', {
      reason: 'closed',
    });
    assert.equal(localized.message, '会话创建被拒绝：busy');
    assert.equal(wbText.errorMessage(localized), '会话创建被拒绝：busy');
    assert.equal(crossBundle.message, '会话创建被拒绝：closed');
  } finally {
    wbText.setUiTextRenderer(null);
  }
});
