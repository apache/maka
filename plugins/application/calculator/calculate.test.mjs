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
import { calculate, calculatorQuery } from './calculate.ts';

const KEYWORDS = ['calc', 'calculator', '计算器', '计算'];

test('direct home calculation continues to work without any prefix', () => {
  assert.equal(calculatorQuery('1+1', null, KEYWORDS), '1+1');
  assert.equal(calculate(calculatorQuery('1+1', null, KEYWORDS)), '2');
  assert.equal(calculate(calculatorQuery('24 * 7', null, KEYWORDS)), '168');
  assert.equal(calculate(calculatorQuery('10 km to m', null, KEYWORDS)), '10000 m');
  assert.equal(calculate(calculatorQuery('10 km 转 m', null, KEYWORDS)), '10000 m');
  assert.equal(calculate(calculatorQuery('calc', null, KEYWORDS)), null);
});

test('scoped calculator strips leading keyword and evaluates expressions inside calc scope', () => {
  assert.equal(calculatorQuery('calc ', 'calc', KEYWORDS), '');
  assert.equal(calculate(calculatorQuery('calc ', 'calc', KEYWORDS)), null);
  assert.equal(calculatorQuery('calc 24 * 7', 'calc', KEYWORDS), '24 * 7');
  assert.equal(calculate(calculatorQuery('calc 24 * 7', 'calc', KEYWORDS)), '168');
  assert.equal(calculatorQuery('计算器 1024 kib to mib', 'calc', KEYWORDS), '1024 kib to mib');
  assert.equal(calculate(calculatorQuery('计算器 1024 kib to mib', 'calc', KEYWORDS)), '1 mib');
});
