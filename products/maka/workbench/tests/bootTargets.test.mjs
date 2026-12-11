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
import { collectStartupPluginIdentities, resolveBootPhase } from '../app/plugins/bootTargets.ts';

test('collectStartupPluginIdentities selects deduplicated first-screen chain and skips lazy plugins', () => {
  const catalog = {
    ui: { instance: ['workbench'], id: 'root' },
    instances: [
      {
        instance: ['workbench'],
        path: ['workbench'],
        configuration: {
          navigation: { path: ['conversations'], id: 'navigation' },
          session: { path: ['conversations'], id: 'session' },
          preview: { path: ['conversations'], id: 'preview' },
          settings: { path: ['settings'], id: 'settings' },
          rooms: { path: ['conversations'], id: 'rooms' },
        },
        contributions: { root: { kind: 'root' } },
      },
      {
        instance: ['conversations'],
        path: ['conversations'],
        configuration: {
          composer: { path: ['composer'], id: 'composer' },
          workspace: { path: ['workspace-files'], id: 'workspace' },
          settings: { path: ['settings'], id: 'settings' },
        },
        contributions: {
          navigation: { kind: 'view' },
          session: { kind: 'view' },
          preview: { kind: 'view' },
          rooms: { kind: 'view' },
        },
      },
      {
        instance: ['composer'],
        path: ['composer'],
        configuration: {},
        contributions: { composer: { kind: 'view' } },
      },
      {
        instance: ['settings'],
        path: ['settings'],
        configuration: {},
        contributions: { settings: { kind: 'view' } },
      },
      {
        instance: ['workspace-files'],
        path: ['workspace-files'],
        configuration: {},
        contributions: { workspace: { kind: 'view' } },
      },
    ],
  };

  assert.deepEqual(collectStartupPluginIdentities(catalog), [
    JSON.stringify(['workbench']),
    JSON.stringify(['conversations']),
    JSON.stringify(['composer']),
  ]);
});

test('collectStartupPluginIdentities includes dedicated preview plugin while keeping workspace and settings lazy', () => {
  const catalog = {
    ui: { instance: ['workbench'], id: 'root' },
    instances: [
      {
        instance: ['workbench'],
        path: ['workbench'],
        configuration: {
          navigation: { path: ['conversations'], id: 'navigation' },
          session: { path: ['conversations'], id: 'session' },
          preview: { path: ['preview-plugin'], id: 'preview' },
          settings: { path: ['settings'], id: 'settings' },
        },
        contributions: { root: { kind: 'root' } },
      },
      {
        instance: ['conversations'],
        path: ['conversations'],
        configuration: {
          composer: { path: ['composer'], id: 'composer' },
        },
        contributions: {
          navigation: { kind: 'view' },
          session: { kind: 'view' },
        },
      },
      {
        instance: ['preview-plugin'],
        path: ['preview-plugin'],
        configuration: {
          workspace: { path: ['workspace-files'], id: 'workspace' },
        },
        contributions: { preview: { kind: 'view' } },
      },
      {
        instance: ['composer'],
        path: ['composer'],
        configuration: {},
        contributions: { composer: { kind: 'view' } },
      },
      {
        instance: ['workspace-files'],
        path: ['workspace-files'],
        configuration: {},
        contributions: { workspace: { kind: 'view' } },
      },
      {
        instance: ['settings'],
        path: ['settings'],
        configuration: {},
        contributions: { settings: { kind: 'view' } },
      },
    ],
  };

  assert.deepEqual(collectStartupPluginIdentities(catalog), [
    JSON.stringify(['workbench']),
    JSON.stringify(['conversations']),
    JSON.stringify(['preview-plugin']),
    JSON.stringify(['composer']),
  ]);
});

test('collectStartupPluginIdentities tolerates missing root and configuration cycles', () => {
  assert.deepEqual(collectStartupPluginIdentities(null), []);
  assert.deepEqual(collectStartupPluginIdentities({ ui: null, instances: [] }), []);

  const cyclic = {
    ui: { instance: ['a'], id: 'root' },
    instances: [
      {
        instance: ['a'],
        path: ['a'],
        configuration: { session: { path: ['b'], id: 's' } },
        contributions: { root: { kind: 'root' } },
      },
      {
        instance: ['b'],
        path: ['b'],
        configuration: { composer: { path: ['a'], id: 'root' } },
        contributions: { s: { kind: 'view' } },
      },
    ],
  };
  assert.deepEqual(collectStartupPluginIdentities(cyclic), [
    JSON.stringify(['a']),
    JSON.stringify(['b']),
  ]);
});

test('resolveBootPhase holds boot until startup plugins and preferences settle, and never deadlocks on failure', () => {
  assert.equal(
    resolveBootPhase({
      hasRoot: false,
      catalogReady: false,
      hasUpdateError: false,
      preferencesReady: false,
      startupStatuses: [],
    }),
    'booting',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: false,
      catalogReady: false,
      hasUpdateError: true,
      preferencesReady: false,
      startupStatuses: [],
    }),
    'error',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: false,
      catalogReady: true,
      hasUpdateError: false,
      preferencesReady: true,
      startupStatuses: [],
    }),
    'error',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: true,
      catalogReady: true,
      hasUpdateError: false,
      preferencesReady: false,
      startupStatuses: ['active', 'active', 'active'],
    }),
    'booting',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: true,
      catalogReady: true,
      hasUpdateError: false,
      preferencesReady: true,
      startupStatuses: ['active', 'loading', 'idle'],
    }),
    'booting',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: true,
      catalogReady: true,
      hasUpdateError: false,
      preferencesReady: true,
      startupStatuses: ['active', 'active', 'active'],
    }),
    'ready',
  );
  assert.equal(
    resolveBootPhase({
      hasRoot: true,
      catalogReady: true,
      hasUpdateError: false,
      preferencesReady: true,
      startupStatuses: ['active', 'failed', 'active'],
    }),
    'ready',
  );
});
