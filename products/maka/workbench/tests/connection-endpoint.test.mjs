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

const { baseUrlPlaceholder } = await import(
  new URL('../app/connectionEndpoint.ts', import.meta.url)
);

const example = 'https://api.example.com/v1';
const custom = {
  configurationSchema: { properties: { baseUrl: { type: 'string', examples: [example] } } },
  configurationDefaults: {},
};
const plain = {
  configurationSchema: { properties: { baseUrl: { type: 'string' } } },
  configurationDefaults: {},
};
const preset = { ...plain, configurationDefaults: { baseUrl: 'http://127.0.0.1:11434/v1' } };

test('the Base URL placeholder prefers defaults, then the advertised example', () => {
  assert.equal(baseUrlPlaceholder(preset), 'http://127.0.0.1:11434/v1');
  assert.equal(baseUrlPlaceholder(custom), example);
  assert.equal(baseUrlPlaceholder(plain), 'https://…');
});
