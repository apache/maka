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
  formatTodoToggleAccessibilityLabel,
  formatTodoToggleTooltip,
} from '../app/checklistBarCore.ts';

const EN = {
  expand: 'Expand task checklist',
  collapse: 'Collapse task checklist',
};

const ZH = {
  expand: '展开任务清单',
  collapse: '收起任务清单',
};

test('todo toggle accessibility label distinguishes expand vs collapse and includes progress', () => {
  assert.equal(formatTodoToggleAccessibilityLabel(false, '1/3', EN), 'Expand task checklist (1/3)');
  assert.equal(
    formatTodoToggleAccessibilityLabel(true, '1/3', EN),
    'Collapse task checklist (1/3)',
  );
  assert.equal(formatTodoToggleAccessibilityLabel(false, '', ZH), '展开任务清单');
  assert.equal(formatTodoToggleAccessibilityLabel(true, '2/2', ZH), '收起任务清单 (2/2)');
});

test('todo toggle tooltip pairs expand action with full preview and switches to collapse when open', () => {
  assert.equal(
    formatTodoToggleTooltip(false, 'Verify migration checksums before tagging', EN),
    'Expand task checklist · Verify migration checksums before tagging',
  );
  assert.equal(
    formatTodoToggleTooltip(true, 'Verify migration checksums before tagging', EN),
    'Collapse task checklist',
  );
  assert.equal(formatTodoToggleTooltip(false, '   ', ZH), '展开任务清单');
});
