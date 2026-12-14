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
import vm from 'node:vm';
import './settingsTestHost.mjs';

const {
  ActionPending,
  ACTION_PENDING_BRAND,
  UI_ERROR_BRAND,
  UiError,
  errorText,
  isActionPending,
  isUiError,
  isUiText,
  message,
  renderText,
} = await import('../app/text.ts');
const {
  SESSION_REVISION_CONFLICT_BRAND,
  SessionRevisionConflict,
  forkRejectionError,
  isSessionRevisionConflict,
  performSessionAction,
} = await import('../app/sessionLifecycle.ts');

test('forkRejectionError translates history_unavailable, busy, closed, revision_conflict, and unknown reasons', () => {
  const historyUnavailable = forkRejectionError({
    kind: 'rejected',
    reason: 'history_unavailable',
  });
  assert.equal(isUiError(historyUnavailable), true);
  assert.deepEqual(
    historyUnavailable.text,
    message(
      'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
    ),
  );

  const busy = forkRejectionError({ kind: 'rejected', reason: 'busy' });
  assert.equal(isUiError(busy), true);
  assert.deepEqual(
    busy.text,
    message(
      'This conversation is working, has queued messages, or still needs your input. Finish it before changing its lifecycle.',
    ),
  );

  const closed = forkRejectionError({ kind: 'rejected', reason: 'closed' });
  assert.equal(isUiError(closed), true);
  assert.deepEqual(closed.text, message('This conversation is closed.'));

  const conflict = forkRejectionError({ kind: 'revision_conflict', expected: 2, actual: 3 });
  assert.equal(conflict instanceof SessionRevisionConflict, true);
  assert.equal(conflict instanceof UiError, true);
  assert.deepEqual(
    conflict.text,
    message('This conversation changed. Review its current details, then try the action again.'),
  );

  const unknown = forkRejectionError({ kind: 'rejected', reason: 'workspace_unavailable' });
  assert.equal(isUiError(unknown), true);
  assert.deepEqual(
    unknown.text,
    message('Conversation creation rejected: {reason}', { reason: 'workspace_unavailable' }),
  );

  const actionFallback = forkRejectionError(
    { kind: 'rejected', reason: 'title_invalid' },
    'Conversation action rejected: {reason}',
  );
  assert.deepEqual(
    actionFallback.text,
    message('Conversation action rejected: {reason}', { reason: 'title_invalid' }),
  );

  const unexpectedKind = forkRejectionError({ kind: 'unexpected_state' });
  assert.deepEqual(
    unexpectedKind.text,
    message('Conversation creation rejected: {reason}', { reason: 'unexpected_state' }),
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
    performSessionAction(async () => ({ kind: 'rejected', reason: 'history_unavailable' }), {
      kind: 'fork',
      session: target,
      title: 'Fork · Main',
      position: { kind: 'end' },
    }),
    (err) => {
      assert.equal(isUiError(err), true);
      assert.deepEqual(
        err.text,
        message(
          'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
        ),
      );
      return true;
    },
  );
});

test('cross-bundle/cross-realm UiError is recognized by errorText without double concatenation', () => {
  const createForeignUiError = vm.runInNewContext(`
    (function (brandKey, text, rendered) {
      class ForeignUiError extends Error {
        constructor(t, msg) {
          super(msg);
          this[Symbol.for(brandKey)] = true;
          this.text = t;
        }
      }
      return new ForeignUiError(text, rendered);
    })
  `);

  const historyText = message(
    'The Host cannot fork at this point. If work is still running, wait for it to finish. Otherwise, try an earlier turn.',
  );
  const foreignHistoryErr = createForeignUiError(
    'maka.ui.UiError',
    historyText,
    renderText(historyText),
  );

  assert.equal(foreignHistoryErr instanceof Error, false);
  assert.equal(isUiError(foreignHistoryErr), true);
  assert.equal(foreignHistoryErr instanceof UiError, true);

  const resolved = errorText(foreignHistoryErr, 'Could not ask the side question.');
  assert.deepEqual(resolved, historyText);
  assert.notEqual(typeof resolved === 'object' ? resolved.key : null, '{message} {detail}');

  const unknownText = message('Conversation creation rejected: {reason}', {
    reason: 'workspace_unavailable',
  });
  const foreignUnknownErr = createForeignUiError(
    'maka.ui.UiError',
    unknownText,
    renderText(unknownText),
  );
  assert.deepEqual(errorText(foreignUnknownErr, 'Could not ask the side question.'), unknownText);
});

test('cross-realm ActionPending and SessionRevisionConflict preserve identity and subclass safety', () => {
  const createForeignPending = vm.runInNewContext(`
    (function (brandKey) {
      class ForeignActionPending extends Error {
        constructor() {
          super();
          this[Symbol.for(brandKey)] = true;
        }
      }
      return new ForeignActionPending();
    })
  `);
  const foreignPending = createForeignPending('maka.ui.ActionPending');
  assert.equal(isActionPending(foreignPending), true);
  assert.equal(foreignPending instanceof ActionPending, true);
  assert.equal(errorText(foreignPending, 'Could not ask the side question.'), '');

  const createForeignConflict = vm.runInNewContext(`
    (function (uiBrand, conflictBrand, text, msg) {
      class ForeignSessionRevisionConflict extends Error {
        constructor() {
          super(msg);
          this[Symbol.for(uiBrand)] = true;
          this[Symbol.for(conflictBrand)] = true;
          this.text = text;
        }
      }
      return new ForeignSessionRevisionConflict();
    })
  `);
  const conflictText = message(
    'This conversation changed. Review its current details, then try the action again.',
  );
  const foreignConflict = createForeignConflict(
    'maka.ui.UiError',
    'maka.ui.SessionRevisionConflict',
    conflictText,
    renderText(conflictText),
  );

  assert.equal(isSessionRevisionConflict(foreignConflict), true);
  assert.equal(foreignConflict instanceof SessionRevisionConflict, true);
  assert.equal(foreignConflict instanceof UiError, true);
  assert.deepEqual(errorText(foreignConflict, 'Could not ask the side question.'), conflictText);

  const plainUiError = new UiError('Could not ask the side question.');
  assert.equal(plainUiError instanceof SessionRevisionConflict, false);
  assert.equal(isSessionRevisionConflict(plainUiError), false);

  class CustomUiSubError extends UiError {}
  const subError = new CustomUiSubError('Could not ask the side question.');
  assert.equal(plainUiError instanceof CustomUiSubError, false);
  assert.equal(subError instanceof CustomUiSubError, true);
  assert.equal(subError instanceof UiError, true);
});

test('isUiError and isUiText reject malformed or cyclic branded objects and accept DAG values', () => {
  assert.equal(isUiError(null), false);
  assert.equal(isUiError('error'), false);
  assert.equal(isUiError({ [UI_ERROR_BRAND]: true, message: 'msg' }), false);
  assert.equal(isUiError({ [UI_ERROR_BRAND]: true, text: 'ok' }), false);
  assert.equal(isUiError({ [UI_ERROR_BRAND]: true, message: 'msg', text: { key: '' } }), false);
  assert.equal(
    isUiError({ [UI_ERROR_BRAND]: true, message: 'msg', text: { key: 'k', values: { a: null } } }),
    false,
  );
  assert.equal(isActionPending({ [ACTION_PENDING_BRAND]: true }), false);
  assert.equal(
    isSessionRevisionConflict({ [SESSION_REVISION_CONFLICT_BRAND]: true, message: 'x', text: 'x' }),
    false,
  );

  const cyclic = { key: 'k', values: {} };
  cyclic.values.self = cyclic;
  assert.equal(isUiText(cyclic), false);
  assert.equal(isUiError({ [UI_ERROR_BRAND]: true, message: 'msg', text: cyclic }), false);

  const selfValues = { key: 'k' };
  selfValues.values = selfValues;
  assert.equal(isUiText(selfValues), false);

  const sharedPart = message('Update conversation');
  const dagText = message('{action} did not run. Try again.', {
    action: sharedPart,
    other: sharedPart,
    count: 2,
  });
  assert.equal(isUiText(dagText), true);
  assert.equal(isUiError({ [UI_ERROR_BRAND]: true, message: 'msg', text: dagText }), true);

  const regularErr = new Error('network timeout');
  assert.deepEqual(errorText(regularErr, 'Could not ask the side question.'), {
    key: '{message} {detail}',
    values: {
      message: message('Could not ask the side question.'),
      detail: 'network timeout',
    },
  });
});
