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
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '../src/i18n.ts';

test('invalidate rebuilds a lazily filled locale layer', () => {
  let japanese;
  const bundle = { en: { hello: 'Hello' } };
  Object.defineProperty(bundle, 'ja', {
    enumerable: true,
    get: () => japanese,
  });
  const i18n = createI18n(bundle);

  assert.equal(i18n.t('ja', 'hello'), 'Hello');
  japanese = { hello: 'こんにちは' };
  i18n.invalidate('ja');
  assert.equal(i18n.t('ja', 'hello'), 'こんにちは');
});

test('invalidate refreshes overlays when a fallback layer changes', () => {
  let zhTW = { hello: '你好', bye: '再見' };
  let zhHK = { bye: '再見' };
  const bundle = { en: { hello: 'Hello', bye: 'Bye' } };
  Object.defineProperty(bundle, 'zh-TW', { enumerable: true, get: () => zhTW });
  Object.defineProperty(bundle, 'zh-HK', { enumerable: true, get: () => zhHK });
  const i18n = createI18n(bundle);

  assert.equal(i18n.t('zh-HK', 'hello'), '你好');
  zhTW = { hello: '哈囉', bye: '再見' };
  i18n.invalidate('zh-TW');
  assert.equal(i18n.t('zh-HK', 'hello'), '哈囉');
  assert.equal(i18n.t('zh-HK', 'bye'), '再見');
});
