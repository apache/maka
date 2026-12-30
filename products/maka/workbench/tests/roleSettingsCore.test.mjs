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
  isRoleDisabled,
  partitionRolesByScope,
  visibleRoomRoles,
} from '../app/roleSettingsCore.ts';

function role(slug, scope, kind, overridden = false) {
  return {
    slug,
    scope,
    overridden,
    availability: { kind },
  };
}

test('visibleRoomRoles hides disabled and overridden roles while keeping other unavailable states', () => {
  const input = [
    role('pm', 'user', 'available'),
    role('disabled-role', 'user', 'disabled'),
    role('shadowed', 'user', 'available', true),
    role('missing-model', 'project', 'backendUnavailable'),
    role('bad-effort', 'user', 'thinkingLevelUnavailable'),
    role('broken-file', 'project', 'invalidFile'),
  ];
  assert.deepEqual(
    visibleRoomRoles(input).map((r) => r.slug),
    ['pm', 'missing-model', 'bad-effort', 'broken-file'],
  );
  assert.deepEqual(
    visibleRoomRoles([role('a', 'user', 'disabled'), role('b', 'project', 'disabled')]),
    [],
  );
});

test('partitionRolesByScope separates enabled and disabled roles within project and personal scopes', () => {
  const input = [
    role('proj-active', 'project', 'available'),
    role('proj-disabled', 'project', 'disabled'),
    role('proj-invalid', 'project', 'invalidFile'),
    role('user-disabled-1', 'user', 'disabled'),
    role('user-active', 'user', 'available'),
    role('user-missing-backend', 'user', 'backendUnavailable'),
    role('user-disabled-2', 'user', 'disabled'),
  ];
  const result = partitionRolesByScope(input);
  assert.deepEqual(
    result.project.enabled.map((r) => r.slug),
    ['proj-active', 'proj-invalid'],
  );
  assert.deepEqual(
    result.project.disabled.map((r) => r.slug),
    ['proj-disabled'],
  );
  assert.deepEqual(
    result.user.enabled.map((r) => r.slug),
    ['user-active', 'user-missing-backend'],
  );
  assert.deepEqual(
    result.user.disabled.map((r) => r.slug),
    ['user-disabled-1', 'user-disabled-2'],
  );
});

test('isRoleDisabled only treats explicitly disabled availability as disabled', () => {
  assert.equal(isRoleDisabled(role('a', 'user', 'disabled')), true);
  assert.equal(isRoleDisabled(role('b', 'user', 'available')), false);
  assert.equal(isRoleDisabled(role('c', 'user', 'backendUnavailable')), false);
  assert.equal(isRoleDisabled(role('d', 'user', 'thinkingLevelUnavailable')), false);
  assert.equal(isRoleDisabled(role('e', 'user', 'invalidFile')), false);
});
