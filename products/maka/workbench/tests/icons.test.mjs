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
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
const srcRoot = new URL('../src/', import.meta.url);

// Measure the vertical thickness of the horizontal bar in Material Symbols'
// `remove` outline path (in the 960-unit viewBox) by summing the y deltas of
// the left cap's four quadratic curves from bottom edge to top edge.
function horizontalBarThickness(d) {
  const cap = /q([^a-zA-Z]+)h/.exec(d);
  assert.ok(cap, `unexpected remove path shape: ${d}`);
  const nums = (cap[1].match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number);
  assert.ok(nums.length > 0 && nums.length % 4 === 0, 'expected quadratic curve tuples');
  // Relative q takes (dx1 dy1 dx dy) repeated; sum endpoint dy values (index 3 of each tuple).
  let dy = 0;
  for (let i = 3; i < nums.length; i += 4) dy += nums[i];
  return Math.abs(dy);
}

test('every Icon.tsx entry resolves to generated Material Symbols or Lucide geometry', async () => {
  const [iconSource, msSource, lucideSource] = await Promise.all([
    readFile(new URL('Icon.tsx', appRoot), 'utf8'),
    readFile(new URL('materialSymbols.ts', appRoot), 'utf8'),
    readFile(new URL('lucide.ts', appRoot), 'utf8'),
  ]);
  const { materialSymbols } = await import(new URL('materialSymbols.ts', appRoot));
  const { lucide } = await import(new URL('lucide.ts', appRoot));

  const materialRefs = [...iconSource.matchAll(/material:\s*'([^']+)'/g)].map((m) => m[1]);
  const lucideRefs = [...iconSource.matchAll(/lucide:\s*'([^']+)'/g)].map((m) => m[1]);
  assert.ok(materialRefs.length > 0, 'expected Material Symbols entries in Icon.tsx');
  assert.ok(lucideRefs.length > 0, 'expected Lucide entries in Icon.tsx');

  for (const name of materialRefs) {
    const entry = materialSymbols[name];
    assert.ok(entry, `missing materialSymbols[${name}] in ${msSource.slice(0, 40)}`);
    assert.ok(entry.outline.length > 0, `empty outline for ${name}`);
    assert.ok(entry.fill.length > 0, `empty fill for ${name}`);
  }
  for (const name of lucideRefs) {
    const entry = lucide[name];
    assert.ok(
      Array.isArray(entry) && entry.length > 0,
      `missing lucide[${name}] (${lucideSource.length})`,
    );
  }
});

test('Material Symbols weight 500 stroke matches Lucide fallback widths in JS and Rust', async () => {
  const [{ materialSymbols }, iconSource, composerInputRs] = await Promise.all([
    import(new URL('materialSymbols.ts', appRoot)),
    readFile(new URL('Icon.tsx', appRoot), 'utf8'),
    readFile(new URL('composer_input.rs', srcRoot), 'utf8'),
  ]);

  const stroke960 = horizontalBarThickness(materialSymbols.remove.outline);
  // Material Symbols Rounded weight 500 draws ~68/960 strokes (~1.13 pt at 16 pt,
  // matching 14 pt regular body stems). Weight 300 is ~45/960; weight 600 is ~80/960.
  assert.ok(
    stroke960 >= 64 && stroke960 <= 72,
    `expected weight-500 stroke in [64, 72] on 960 grid, got ${stroke960}`,
  );

  const expectedLucideStroke = (stroke960 / 960) * 24;

  const jsMatch = /const lucideLineWidth\s*=\s*([\d.]+)/.exec(iconSource);
  assert.ok(jsMatch, 'expected lucideLineWidth constant in Icon.tsx');
  const jsWidth = Number(jsMatch[1]);
  assert.ok(
    Math.abs(jsWidth - expectedLucideStroke) <= 0.05,
    `Icon.tsx lucideLineWidth (${jsWidth}) diverged from Material weight (${expectedLucideStroke.toFixed(3)})`,
  );

  const rsMatch = /\.line_width\(([\d.]+)\)/.exec(composerInputRs);
  assert.ok(rsMatch, 'expected .line_width(...) in composer_input.rs');
  const rsWidth = Number(rsMatch[1]);
  assert.ok(
    Math.abs(rsWidth - expectedLucideStroke) <= 0.05,
    `composer_input.rs line_width (${rsWidth}) diverged from Material weight (${expectedLucideStroke.toFixed(3)})`,
  );
});
