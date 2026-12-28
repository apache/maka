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
  canBulkClearFinishedAutomations,
  hasActiveAutomationSearch,
  shouldResetClearFinishedConfirmation,
} from '../app/automationsCore.ts';
import {
  resolveCopyFeedbackState,
  shouldHydrateStoragePolicyDraft,
} from '../../web-nsh/src/lib/adminViewState.ts';

test('Automations bulk clear-finished is disabled during active search and resets open confirmation', () => {
  assert.equal(hasActiveAutomationSearch(''), false);
  assert.equal(hasActiveAutomationSearch('   '), false);
  assert.equal(hasActiveAutomationSearch('backup'), true);

  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    true,
  );
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '   ',
    }),
    true,
  );
  // Active search keyword must prevent wiping hidden finished tasks outside the filtered list.
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: 'backup',
    }),
    false,
  );
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'active',
      clearableFinished: 6,
      search: '',
    }),
    false,
  );

  // Typing a search query or changing session scope must invalidate an existing confirmation.
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: null },
      sessionId: null,
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: 'backup',
    }),
    true,
  );
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: 'sess-1' },
      sessionId: 'sess-2',
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    true,
  );
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: null },
      sessionId: null,
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    false,
  );
});

test('shouldHydrateStoragePolicyDraft preserves unsaved edits across maintenance refreshes', () => {
  // Initial load always hydrates form fields from server overview.
  assert.equal(shouldHydrateStoragePolicyDraft({ hasOverview: false, policyDirty: false }), true);
  assert.equal(shouldHydrateStoragePolicyDraft({ hasOverview: false, policyDirty: true }), true);

  // Background or post-compact refresh must NOT clobber dirty retention draft.
  assert.equal(shouldHydrateStoragePolicyDraft({ hasOverview: true, policyDirty: true }), false);

  // Clean draft syncs with fresh server overview.
  assert.equal(shouldHydrateStoragePolicyDraft({ hasOverview: true, policyDirty: false }), true);

  // Explicit reset (after saving policy) always re-hydrates from server overview.
  assert.equal(
    shouldHydrateStoragePolicyDraft({ hasOverview: true, policyDirty: true, resetDraft: true }),
    true,
  );
});

test('resolveCopyFeedbackState reports failure explicitly and clears stale copied status', () => {
  assert.equal(resolveCopyFeedbackState(false), 'failed');
  assert.equal(resolveCopyFeedbackState(true), 'copied');
  // A subsequent failed copy after an earlier success must transition to failed.
  assert.equal(resolveCopyFeedbackState(false), 'failed');
});
