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
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { findViolations, hasBareButtonImport } from './ui-button-imports.mjs';

test('ignores comments, strings, templates, JSX text, and type-only imports while catching real value imports', () => {
  assert.equal(hasBareButtonImport("// import { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("/* import { Button } from 'nsh/base'; */"), false);
  assert.equal(hasBareButtonImport('const sample = "import { Button } from \'nsh/base\'";'), false);
  assert.equal(
    hasBareButtonImport("const sample = `\nimport { Button } from 'nsh/base';\n`;"),
    false,
  );
  assert.equal(
    hasBareButtonImport(
      'export const X = () => <Text>\nimport { Button } from "nsh/base";\n</Text>;',
    ),
    false,
  );
  assert.equal(hasBareButtonImport("import type { Button } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { type Button, Input } from 'nsh/base';"), false);
  assert.equal(hasBareButtonImport("import { Input, Select } from 'nsh/base';"), false);

  assert.equal(hasBareButtonImport("import { /* press */ Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("import { Input, Button as RawBtn } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("import Base, { Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("const re = /'/;\nimport { Button } from 'nsh/base';"), true);
  assert.equal(hasBareButtonImport("const re = /`/;\nimport { Button } from 'nsh/base';"), true);

  // Real repo file containing a regex literal with a backtick (skillMessageCore.ts).
  const skillMsg = readFileSync(
    fileURLToPath(new URL('../products/maka/workbench/app/skillMessageCore.ts', import.meta.url)),
    'utf8',
  );
  assert.equal(hasBareButtonImport(skillMsg), false);
  assert.equal(hasBareButtonImport(skillMsg + "\nimport { Button } from 'nsh/base';\n"), true);
});

test('allows packages/maka-ui/src/components/Button.tsx while flagging bare Button imports elsewhere in packages/maka-ui/src', () => {
  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-button-imports-'));
  try {
    mkdirSync(join(dir, 'packages/maka-ui/src/components'), { recursive: true });
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/Button.tsx'),
      "import { Button as BaseButton } from 'nsh/base';\nexport const X = BaseButton;\n",
    );
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/Bad.tsx'),
      "import { Button } from 'nsh/base';\nexport const Y = Button;\n",
    );
    assert.deepEqual(findViolations(dir), ['packages/maka-ui/src/components/Bad.tsx']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('repository contains no unapproved bare nsh/base Button imports', () => {
  assert.deepEqual(findViolations(), []);
});
