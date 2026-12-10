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
  isDesktopCapabilitySupportedOnOs,
  requiredGrantsForDesktopCapability,
  requiresOsPermissionGrants,
} from '../app/desktopLeasePolicy.ts';

test('Windows enables only keyMapping and keeps menuBarItems unsupported', () => {
  assert.equal(isDesktopCapabilitySupportedOnOs('keyMapping', 'windows'), true);
  assert.equal(isDesktopCapabilitySupportedOnOs('menuBarItems', 'windows'), false);

  assert.equal(isDesktopCapabilitySupportedOnOs('keyMapping', 'macos'), true);
  assert.equal(isDesktopCapabilitySupportedOnOs('menuBarItems', 'macos'), true);

  assert.equal(isDesktopCapabilitySupportedOnOs('keyMapping', 'linux'), false);
  assert.equal(isDesktopCapabilitySupportedOnOs('menuBarItems', 'linux'), false);
});

test('OS prerequisite permission grants are separated from explicit user confirmation', () => {
  const macKeyMappingGrants = requiredGrantsForDesktopCapability('keyMapping', 'macos');
  assert.deepEqual(macKeyMappingGrants, ['accessibility', 'input_monitoring']);
  assert.equal(requiresOsPermissionGrants(macKeyMappingGrants), true);

  const macMenuBarGrants = requiredGrantsForDesktopCapability('menuBarItems', 'macos');
  assert.deepEqual(macMenuBarGrants, ['accessibility']);
  assert.equal(requiresOsPermissionGrants(macMenuBarGrants), true);

  const winKeyMappingGrants = requiredGrantsForDesktopCapability('keyMapping', 'windows');
  assert.deepEqual(winKeyMappingGrants, []);
  assert.equal(requiresOsPermissionGrants(winKeyMappingGrants), false);
});
