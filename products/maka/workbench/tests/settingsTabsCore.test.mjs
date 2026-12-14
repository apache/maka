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
import { nextSettingsTabKey, rovingTabKey } from '../app/settingsTabsCore.ts';

test('nextSettingsTabKey handles empty and single-item lists', () => {
  assert.equal(nextSettingsTabKey([], null, 'ArrowRight'), null);
  assert.equal(nextSettingsTabKey([], 'a', 'ArrowLeft'), null);
  assert.equal(nextSettingsTabKey([], null, 'Home'), null);
  assert.equal(nextSettingsTabKey([], null, 'End'), null);

  assert.equal(nextSettingsTabKey([{ key: 'only' }], 'only', 'ArrowRight'), null);
  assert.equal(nextSettingsTabKey([{ key: 'only' }], 'only', 'ArrowLeft'), null);
  assert.equal(nextSettingsTabKey([{ key: 'only' }], 'only', 'Home'), null);
  assert.equal(nextSettingsTabKey([{ key: 'only' }], 'only', 'End'), null);
  assert.equal(nextSettingsTabKey([{ key: 'only' }], null, 'ArrowRight'), 'only');
  assert.equal(nextSettingsTabKey([{ key: 'only' }], null, 'ArrowLeft'), 'only');
});

test('nextSettingsTabKey wraps on ArrowLeft and ArrowRight and jumps on Home and End', () => {
  const tabs = [{ key: 'first' }, { key: 'second' }, { key: 'third' }];

  assert.equal(nextSettingsTabKey(tabs, 'first', 'ArrowRight'), 'second');
  assert.equal(nextSettingsTabKey(tabs, 'second', 'ArrowRight'), 'third');
  assert.equal(nextSettingsTabKey(tabs, 'third', 'ArrowRight'), 'first');

  assert.equal(nextSettingsTabKey(tabs, 'third', 'ArrowLeft'), 'second');
  assert.equal(nextSettingsTabKey(tabs, 'second', 'ArrowLeft'), 'first');
  assert.equal(nextSettingsTabKey(tabs, 'first', 'ArrowLeft'), 'third');

  assert.equal(nextSettingsTabKey(tabs, 'second', 'Home'), 'first');
  assert.equal(nextSettingsTabKey(tabs, 'first', 'Home'), null);
  assert.equal(nextSettingsTabKey(tabs, 'first', 'End'), 'third');
  assert.equal(nextSettingsTabKey(tabs, 'third', 'End'), null);

  assert.equal(nextSettingsTabKey(tabs, null, 'ArrowRight'), 'first');
  assert.equal(nextSettingsTabKey(tabs, null, 'ArrowLeft'), 'third');
  assert.equal(nextSettingsTabKey(tabs, 'first', 'Enter'), null);
  assert.equal(nextSettingsTabKey(tabs, 'first', 'ArrowDown'), null);
});

test('nextSettingsTabKey skips disabled tabs and handles all-disabled lists', () => {
  const withDisabled = [
    { key: 'a', disabled: true },
    { key: 'b' },
    { key: 'c', disabled: true },
    { key: 'd' },
    { key: 'e', disabled: true },
  ];

  assert.equal(nextSettingsTabKey(withDisabled, 'b', 'ArrowRight'), 'd');
  assert.equal(nextSettingsTabKey(withDisabled, 'd', 'ArrowRight'), 'b');
  assert.equal(nextSettingsTabKey(withDisabled, 'b', 'ArrowLeft'), 'd');
  assert.equal(nextSettingsTabKey(withDisabled, 'd', 'ArrowLeft'), 'b');
  assert.equal(nextSettingsTabKey(withDisabled, 'd', 'Home'), 'b');
  assert.equal(nextSettingsTabKey(withDisabled, 'b', 'Home'), null);
  assert.equal(nextSettingsTabKey(withDisabled, 'b', 'End'), 'd');
  assert.equal(nextSettingsTabKey(withDisabled, 'd', 'End'), null);
  assert.equal(nextSettingsTabKey(withDisabled, 'a', 'ArrowRight'), 'b');
  assert.equal(nextSettingsTabKey(withDisabled, 'a', 'ArrowLeft'), 'd');

  const allDisabled = [
    { key: 'x', disabled: true },
    { key: 'y', disabled: true },
  ];
  assert.equal(nextSettingsTabKey(allDisabled, 'x', 'ArrowRight'), null);
  assert.equal(nextSettingsTabKey(allDisabled, null, 'Home'), null);

  const singleEnabled = [{ key: 'x', disabled: true }, { key: 'y' }, { key: 'z', disabled: true }];
  assert.equal(nextSettingsTabKey(singleEnabled, 'y', 'ArrowRight'), null);
  assert.equal(nextSettingsTabKey(singleEnabled, 'y', 'Home'), null);
  assert.equal(nextSettingsTabKey(singleEnabled, 'y', 'End'), null);
});

test('rovingTabKey keeps only the active enabled tab or first enabled fallback focusable', () => {
  assert.equal(rovingTabKey([], null), null);
  assert.equal(rovingTabKey([], 'a'), null);

  const tabs = [
    { key: 'a', disabled: true },
    { key: 'b' },
    { key: 'c' },
    { key: 'd', disabled: true },
  ];

  assert.equal(rovingTabKey(tabs, 'c'), 'c');
  assert.equal(rovingTabKey(tabs, 'b'), 'b');
  assert.equal(rovingTabKey(tabs, 'a'), 'b');
  assert.equal(rovingTabKey(tabs, 'missing'), 'b');
  assert.equal(rovingTabKey(tabs, null), 'b');

  assert.equal(
    rovingTabKey(
      [
        { key: 'x', disabled: true },
        { key: 'y', disabled: true },
      ],
      'x',
    ),
    null,
  );
});
