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
import { errorMessage, errorText, message } from '../app/text-value.ts';

const enCatalog = JSON.parse(readFileSync(new URL('../locales/en.json', import.meta.url), 'utf8'));

test('errorText maps selected_file_permission_denied to localized guidance without exposing raw code', () => {
  const expected =
    'Maka does not have permission to read that file. Allow access in System Settings or save a copy to an accessible folder.';
  for (const reason of [
    'selected_file_permission_denied',
    new Error('selected_file_permission_denied'),
  ]) {
    assert.equal(errorMessage(reason), 'selected_file_permission_denied');
    const mapped = errorText(reason, 'Could not attach the file.');
    assert.deepEqual(mapped, message(expected));
    const rendered = enCatalog[mapped.key];
    assert.equal(rendered, expected);
    assert.equal(rendered.includes('selected_file_permission_denied'), false);
  }
});

test('errorText preserves unknown attachment error codes under fallback copy and ignores empty errors', () => {
  assert.deepEqual(errorText('unexpected_read_failure', 'Could not attach the file.'), {
    key: '{message} {detail}',
    values: {
      message: message('Could not attach the file.'),
      detail: 'unexpected_read_failure',
    },
  });
  assert.equal(errorText('', 'Could not attach the file.'), '');
});
