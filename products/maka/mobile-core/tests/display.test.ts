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
import { themeColors } from '../app/theme/colors.ts';
import { status } from '../app/ui/status.ts';

test('opaque floating controls stand apart from the canvas in either appearance', () => {
  for (const mode of ['solid', 'contrast'] as const) {
    for (const colors of Object.values(themeColors(mode).cssVars)) {
      assert.match(colors['glass-bg'], /^#[0-9a-f]{6}$/i);
      assert.notEqual(colors['glass-bg'], colors.canvas);
      assert.notEqual(colors['glass-bg'], colors['glass-pressed-bg']);
      if (mode === 'contrast') assert.equal(colors['glass-border'], colors.border);
    }
  }
});

test('unread remains a dot, distinct from a running chat even without color', () => {
  assert.equal(status.unread.glyph, undefined);
  assert.ok(status.working.glyph);
  assert.equal(status.unread.color, status.working.color);
  assert.equal(status.error.color, 'destructive');
  assert.equal(status.waiting.color, 'warning');
});
