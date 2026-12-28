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

/**
 * Decides whether loading a fresh storage overview should overwrite the
 * retention policy draft inputs. Preserves unsaved edits during background or
 * maintenance refreshes (e.g. database compaction), while hydrating on initial
 * load, after an explicit save/reset, or when the draft is clean.
 */
export function shouldHydrateStoragePolicyDraft(input: {
  hasOverview: boolean;
  policyDirty: boolean;
  resetDraft?: boolean;
}): boolean {
  if (!input.hasOverview || input.resetDraft) return true;
  return !input.policyDirty;
}

export type CopyFeedbackState = 'idle' | 'copied' | 'failed';

/**
 * Transitions invite-link copy feedback after a clipboard attempt.
 * Any failure clears prior `'copied'` state so stale confirmation never lingers.
 */
export function resolveCopyFeedbackState(ok: boolean): CopyFeedbackState {
  return ok ? 'copied' : 'failed';
}
