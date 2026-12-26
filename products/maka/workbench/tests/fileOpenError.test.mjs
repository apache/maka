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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { errorText, message } from '../app/text-value.ts';

const enCatalog = JSON.parse(readFileSync(new URL('../locales/en.json', import.meta.url), 'utf8'));

test('errorText maps open_path_directory and open_path_unsupported to localized copy without leaking raw codes', () => {
  const cases = [
    [
      'open_path_directory',
      'Folders cannot be opened in the default app. Reveal this item instead.',
    ],
    ['open_path_unsupported', 'Only regular files can be opened in the default app.'],
    ['agent_reveal_missing', 'This file no longer exists.'],
  ];

  for (const [code, expected] of cases) {
    for (const reason of [code, new Error(code)]) {
      const result = errorText(reason, 'Could not open this item.');
      assert.deepEqual(result, message(expected), code);
      const rendered = enCatalog[result.key];
      assert.equal(rendered, expected, code);
      assert.equal(rendered.includes(code), false, code);
    }
  }
});
