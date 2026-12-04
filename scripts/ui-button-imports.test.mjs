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
import { findViolations, hasBareButtonImport } from './ui-button-imports.mjs';

test('ignores commented and type-only Button imports while catching aliased and block-commented value imports', () => {
  assert.equal(hasBareButtonImport("// import { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("/* import { Button } from 'nsh/base'; */"), false);
  assert.equal(hasBareButtonImport('const sample = "import { Button } from \'nsh/base\'";'), false);
  assert.equal(hasBareButtonImport("const sample = `import { Button } from 'nsh/base'`;"), false);
  assert.equal(hasBareButtonImport("import type { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { type Button, Input } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { Input, Select } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { /* press */ Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("import { Input, Button as RawBtn } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("const re = /'/;\nimport { Button } from 'nsh/base';"), true);
});

test('repository contains no unapproved bare nsh/base Button imports', () => {
  assert.deepEqual(findViolations(), []);
});
