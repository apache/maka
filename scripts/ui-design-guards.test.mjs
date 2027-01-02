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
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import {
  FLAT_TEXT_ALPHA_RATCHET,
  NSH_BASE_CONTROL_RATCHET,
  RAW_CUBIC_BEZIER_RATCHET,
  SMALL_FONT_SIZE_RATCHET,
  countFlatTextAlphaCalls,
  countRawCubicBezier,
  countSmallFontSizes,
  findBareNshBaseControls,
  hasWorkbenchAppImport,
  runDesignGuards,
} from './ui-design-guards.mjs';

test('hasWorkbenchAppImport catches static, re-export, and dynamic imports while ignoring type-only and strings', () => {
  const rel = 'plugins/application/demo/ui/Panel.tsx';
  assert.equal(
    hasWorkbenchAppImport(
      "import { foo } from '../../../../products/maka/workbench/app/host'; export const x = foo;",
      rel,
    ),
    true,
  );
  assert.equal(
    hasWorkbenchAppImport(
      "export { foo } from '../../../../products/maka/workbench/app/host';",
      rel,
    ),
    true,
  );
  assert.equal(
    hasWorkbenchAppImport(
      "export async function load() { return import('../../../../products/maka/workbench/app/host'); }",
      rel,
    ),
    true,
  );
  assert.equal(
    hasWorkbenchAppImport(
      "import type { Host } from '../../../../products/maka/workbench/app/host'; export type H = Host;",
      rel,
    ),
    false,
  );
  assert.equal(
    hasWorkbenchAppImport(
      [
        "// import { foo } from '../../../../products/maka/workbench/app/host'",
        'export const s = "import(\'../../../../products/maka/workbench/app/host\')";',
      ].join('\n'),
      rel,
    ),
    false,
  );
});

test('findBareNshBaseControls detects all 7 guarded controls and ignores type-only imports or unrelated symbols', () => {
  assert.deepEqual(
    findBareNshBaseControls(
      "import { Dialog as BaseDialog, Popover, Input, type TooltipProps } from 'nsh/base'; export const x = [BaseDialog, Popover, Input];",
    ),
    ['Dialog', 'Popover'],
  );
  assert.deepEqual(
    findBareNshBaseControls(
      "import type { Dialog, Switch, Select, Tabs, Tooltip, Popover, Menu } from 'nsh/base'; export type X = Dialog;",
    ),
    [],
  );
  assert.deepEqual(
    findBareNshBaseControls("import { Input, TextView } from 'nsh/base'; export const x = Input;"),
    [],
  );
  // String literals containing import statements must never false-positive.
  assert.deepEqual(
    findBareNshBaseControls('export const doc = "import { Dialog } from \'nsh/base\';";'),
    [],
  );
  // Namespace imports accessing guarded members must never false-negative.
  assert.deepEqual(
    findBareNshBaseControls(
      "import * as Base from 'nsh/base'; const { Menu } = Base; export const x = [Base.Dialog, Base['Popover'], Menu, Base.Input];",
    ),
    ['Dialog', 'Menu', 'Popover'],
  );
  // Value re-exports from nsh/base must be caught while type-only re-exports are ignored.
  assert.deepEqual(
    findBareNshBaseControls(
      "export { Dialog as ModalDialog, type Popover } from 'nsh/base'; export type { Menu } from 'nsh/base';",
    ),
    ['Dialog'],
  );
});

test('countSmallFontSizes flags numeric fontSize < 12 and ignores >= 12, comments, and strings', () => {
  assert.equal(
    countSmallFontSizes('export const s = { fontSize: 10, nested: { fontSize: 11.5 } };'),
    2,
  );
  assert.equal(
    countSmallFontSizes('export const s = { fontSize: 12, other: { fontSize: 14 } };'),
    0,
  );
  assert.equal(
    countSmallFontSizes(['// fontSize: 9', 'export const note = "fontSize: 10";'].join('\n')),
    0,
  );
  // Computed binary expressions must not be misclassified as literal < 12.
  assert.equal(countSmallFontSizes('export const s = { fontSize: 2 * FONT_SIZES.small };'), 0);
  // JSX fontSize={<12} attributes must be caught while >= 12 and expressions are ignored.
  assert.equal(
    countSmallFontSizes(
      'export const C = () => <><Text fontSize={9} /><Text fontSize={12} /><Text fontSize={2 * base} /></>;',
    ),
    1,
  );
});

test('countFlatTextAlphaCalls catches withAlpha(*.text, 0.0x) including ternaries while ignoring accent/higher alphas/comments', () => {
  assert.equal(
    countFlatTextAlphaCalls(
      'export const a = withAlpha(c.text, 0.06); export const b = withAlpha(t.colors.text, t.dark ? 0.075 : 0.05);',
    ),
    2,
  );
  assert.equal(
    countFlatTextAlphaCalls(
      'export const a = withAlpha(c.accent, 0.08); export const b = withAlpha(c.text, 0.14); // withAlpha(c.text, 0.05)',
    ),
    0,
  );
  assert.equal(countFlatTextAlphaCalls('export const s = "withAlpha(c.text, 0.05)";'), 0);
  // Arithmetic expressions like 1 - 0.05 (= 0.95) must not be misclassified as 0.0x alpha.
  assert.equal(countFlatTextAlphaCalls('export const a = withAlpha(c.text, 1 - 0.05);'), 0);
});

test('countRawCubicBezier catches curves in strings and ignores comments', () => {
  assert.equal(
    countRawCubicBezier(
      "export const a = 'transition-opacity ease-[cubic-bezier(0.22,1,0.36,1)]'; export const b = `cubic-bezier(0, 0, 0.2, 1)`;",
    ),
    2,
  );
  assert.equal(
    countRawCubicBezier(
      ['// cubic-bezier(0.22, 1, 0.36, 1)', 'export const ok = MOTION_TW.ease;'].join('\n'),
    ),
    0,
  );
});

test('runDesignGuards hard-blocks regressions in packages/maka-ui, plugins, web-nsh, and mobile-core', () => {
  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-design-guards-'));
  try {
    mkdirSync(join(dir, 'packages/maka-ui/src/tokens'), { recursive: true });
    mkdirSync(join(dir, 'packages/maka-ui/src/components'), { recursive: true });
    mkdirSync(join(dir, 'plugins/demo/ui'), { recursive: true });
    mkdirSync(join(dir, 'products/maka/web-nsh'), { recursive: true });
    mkdirSync(join(dir, 'products/maka/mobile-core/app'), { recursive: true });

    // Allowed canonical wrapper and motion token file
    writeFileSync(
      join(dir, 'packages/maka-ui/src/tokens/theme.ts'),
      "export const ease = 'cubic-bezier(0.22, 1, 0.36, 1)';\n",
    );
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/Tooltip.tsx'),
      "import { Tooltip } from 'nsh/base'; export const T = Tooltip;\n",
    );

    // Violations across each hard-blocked rule
    writeFileSync(
      join(dir, 'packages/maka-ui/src/components/BadComponent.tsx'),
      [
        "import { Popover } from 'nsh/base';",
        "export const bad = { Popover, fontSize: 10, ease: 'cubic-bezier(0.2, 0, 0, 1)' };",
      ].join('\n'),
    );
    writeFileSync(
      join(dir, 'plugins/demo/ui/BadPlugin.tsx'),
      [
        "import { Select } from 'nsh/base';",
        "import { host } from '../../../products/maka/workbench/app/host';",
        'export const bad = { Select, host, bg: withAlpha(theme.colors.text, 0.06) };',
      ].join('\n'),
    );
    writeFileSync(
      join(dir, 'products/maka/web-nsh/BadWeb.tsx'),
      "import { Dialog } from 'nsh/base'; export const D = Dialog;\n",
    );
    writeFileSync(
      join(dir, 'products/maka/mobile-core/app/BadMobile.tsx'),
      [
        "import { Dialog } from 'nsh/base';",
        "export const bad = { Dialog, fontSize: 11, ease: 'cubic-bezier(0.22, 1, 0.36, 1)' };",
      ].join('\n'),
    );
    // Test directories and *.test.* files must be skipped by walk().
    mkdirSync(join(dir, 'plugins/demo/tests'), { recursive: true });
    writeFileSync(
      join(dir, 'plugins/demo/tests/fixture.tsx'),
      "import { Dialog } from 'nsh/base'; export const s = { fontSize: 9 };\n",
    );
    writeFileSync(
      join(dir, 'plugins/demo/ui/Demo.test.tsx'),
      "import { Menu } from 'nsh/base'; export const s = { fontSize: 8 };\n",
    );

    const { violations } = runDesignGuards(dir, { checkStale: false });
    assert.deepEqual(violations.workbenchAppImports, ['plugins/demo/ui/BadPlugin.tsx']);
    assert.deepEqual(violations.nshBaseControls.sort(), [
      'packages/maka-ui/src/components/BadComponent.tsx: Popover',
      'plugins/demo/ui/BadPlugin.tsx: Select',
      'products/maka/mobile-core/app/BadMobile.tsx: Dialog',
      'products/maka/web-nsh/BadWeb.tsx: Dialog',
    ]);
    assert.deepEqual(violations.smallFontSizes.sort(), [
      'packages/maka-ui/src/components/BadComponent.tsx (1 > baseline 0)',
      'products/maka/mobile-core/app/BadMobile.tsx (1 > baseline 0)',
    ]);
    assert.deepEqual(violations.flatTextAlpha, ['plugins/demo/ui/BadPlugin.tsx (1 > baseline 0)']);
    assert.deepEqual(violations.rawCubicBezier.sort(), [
      'packages/maka-ui/src/components/BadComponent.tsx (1 > baseline 0)',
      'products/maka/mobile-core/app/BadMobile.tsx (1 > baseline 0)',
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('products/maka/workbench/* has zero remaining ratchet debt and hard-blocks regressions', () => {
  for (const [name, ratchet] of [
    ['NSH_BASE_CONTROL_RATCHET', NSH_BASE_CONTROL_RATCHET],
    ['SMALL_FONT_SIZE_RATCHET', SMALL_FONT_SIZE_RATCHET],
    ['FLAT_TEXT_ALPHA_RATCHET', FLAT_TEXT_ALPHA_RATCHET],
    ['RAW_CUBIC_BEZIER_RATCHET', RAW_CUBIC_BEZIER_RATCHET],
  ]) {
    const wbEntries = Object.keys(ratchet).filter((p) => p.startsWith('products/maka/workbench/'));
    assert.deepEqual(wbEntries, [], `${name} must have zero workbench/* entries`);
  }

  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-design-wb-zero-'));
  try {
    mkdirSync(join(dir, 'products/maka/workbench/app'), { recursive: true });
    writeFileSync(
      join(dir, 'products/maka/workbench/app/Regression.tsx'),
      "import { Popover } from 'nsh/base';\nexport const x = [Popover, { fontSize: 10 }, withAlpha(theme.colors.text, 0.05), 'cubic-bezier(0.22, 1, 0.36, 1)'];\n",
    );
    const { violations } = runDesignGuards(dir, { checkStale: false });
    assert.deepEqual(violations.nshBaseControls, [
      'products/maka/workbench/app/Regression.tsx: Popover',
    ]);
    assert.deepEqual(violations.smallFontSizes, [
      'products/maka/workbench/app/Regression.tsx (1 > baseline 0)',
    ]);
    assert.deepEqual(violations.flatTextAlpha, [
      'products/maka/workbench/app/Regression.tsx (1 > baseline 0)',
    ]);
    assert.deepEqual(violations.rawCubicBezier, [
      'products/maka/workbench/app/Regression.tsx (1 > baseline 0)',
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('runDesignGuards rejects ratchet baseline increases and flags stale entries when files shrink', () => {
  const smallEntry = Object.entries(SMALL_FONT_SIZE_RATCHET)[0];
  const nshEntry = Object.entries(NSH_BASE_CONTROL_RATCHET).find(([, syms]) => syms.length >= 2);
  if (!smallEntry && !nshEntry) return;

  const dir = mkdtempSync(join(tmpdir(), 'maka-ui-design-ratchet-'));
  try {
    if (smallEntry) {
      const [rel, baseCount] = smallEntry;
      mkdirSync(dirname(join(dir, rel)), { recursive: true });
      const items = Array.from({ length: baseCount + 1 }, (_, i) => `k${i}: { fontSize: 10 }`).join(
        ', ',
      );
      writeFileSync(join(dir, rel), `export const a = { ${items} };\n`);
    }
    if (nshEntry) {
      const [rel, syms] = nshEntry;
      mkdirSync(dirname(join(dir, rel)), { recursive: true });
      const extraSym = ['Dialog', 'Switch', 'Select', 'Tabs', 'Tooltip', 'Popover', 'Menu'].find(
        (s) => !syms.includes(s),
      );
      writeFileSync(
        join(dir, rel),
        `import { ${syms[0]}, ${extraSym} } from 'nsh/base'; export const x = [${syms[0]}, ${extraSym}];\n`,
      );
    }
    const { violations, stale } = runDesignGuards(dir, { checkStale: true });
    if (smallEntry) {
      const [rel, baseCount] = smallEntry;
      assert.ok(
        violations.smallFontSizes.includes(`${rel} (${baseCount + 1} > baseline ${baseCount})`),
      );
    }
    if (nshEntry) {
      const [rel, syms] = nshEntry;
      const extraSym = ['Dialog', 'Switch', 'Select', 'Tabs', 'Tooltip', 'Popover', 'Menu'].find(
        (s) => !syms.includes(s),
      );
      assert.ok(violations.nshBaseControls.includes(`${rel}: ${extraSym}`));
      assert.ok(stale.nshBaseControls.includes(`${rel}: ${syms.slice(1).join(', ')}`));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('live repository passes all design guard rules with zero violations and zero stale ratchet entries', () => {
  const { violations, stale } = runDesignGuards();
  assert.deepEqual(violations, {
    workbenchAppImports: [],
    nshBaseControls: [],
    smallFontSizes: [],
    flatTextAlpha: [],
    rawCubicBezier: [],
  });
  assert.deepEqual(stale, {
    workbenchAppImports: [],
    nshBaseControls: [],
    smallFontSizes: [],
    flatTextAlpha: [],
    rawCubicBezier: [],
  });
});
