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
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import {
  GALLERY_CAPTURE_PRESETS,
  GALLERY_SCENARIO_IDS,
  GALLERY_SCENARIOS,
  GALLERY_SECTIONS,
  resolveGalleryLook,
} from '../src/gallery/scenarios.ts';
import { auditThemeContrast, lookIds, resolveTheme } from '../src/tokens/index.ts';

const REPO_ROOT = resolve(import.meta.dirname, '../../..');
const SKILL_DIR = join(REPO_ROOT, 'skills/maka-design');
const MAKA_UI_BARREL = join(REPO_ROOT, 'packages/maka-ui/src/index.ts');
const DESIGN_GALLERY_RS = join(REPO_ROOT, 'products/maka/desktop-shell/examples/design_gallery.rs');

/**
 * Walks real TypeScript barrel exports starting from `entryFile`, following
 * `export * from '...'`, `export [type] { ... } from '...'`, and direct declarations.
 * Any symbol exported in an internal file but omitted from `src/index.ts` will NOT appear.
 */
function collectBarrelExports(entryFile, visited = new Set()) {
  const abs = resolve(entryFile);
  if (visited.has(abs)) return new Set();
  visited.add(abs);
  assert.ok(existsSync(abs), 'missing barrel source file: ' + abs);

  const src = readFileSync(abs, 'utf8');
  const exported = new Set();
  const dir = dirname(abs);

  // Direct declarations: export function/const/class/type/interface/enum Foo
  for (const match of src.matchAll(
    /^export\s+(?:async\s+)?(?:function|const|let|var|class|type|interface|enum)\s+([A-Za-z0-9_]+)/gm,
  )) {
    exported.add(match[1]);
  }

  // Wildcard re-exports: export * from './sub/index.ts'
  for (const match of src.matchAll(/^export\s+\*\s+from\s+['"]([^'"]+)['"]/gm)) {
    const target = resolve(dir, match[1]);
    for (const sym of collectBarrelExports(target, visited)) {
      exported.add(sym);
    }
  }

  // Named local/re-exported lists: export [type] { a, b as c } [from '...']
  for (const match of src.matchAll(
    /^export\s+(?:type\s+)?\{([^}]+)\}(?:\s+from\s+['"]([^'"]+)['"])?/gm,
  )) {
    const fromSpec = match[2];
    const upstream = fromSpec ? collectBarrelExports(resolve(dir, fromSpec), visited) : null;
    for (const rawItem of match[1].split(',')) {
      const cleaned = rawItem.replace(/^\s*type\s+/, '').trim();
      if (!cleaned) continue;
      const parts = cleaned.split(/\s+as\s+/);
      const original = parts[0].trim();
      const alias = (parts[1] ?? parts[0]).trim();
      if (upstream) {
        assert.ok(
          upstream.has(original),
          abs + ' re-exports missing symbol ' + original + ' from ' + fromSpec,
        );
      }
      exported.add(alias);
    }
  }

  return exported;
}

function parseRustCapturePresets(rustSource) {
  const blockMatch = rustSource.match(
    /const CAPTURE_PRESETS:\s*&\[CapturePreset\]\s*=\s*&\[([\s\S]*?)\n\s*\];/,
  );
  assert.ok(blockMatch, 'CAPTURE_PRESETS definition not found in design_gallery.rs');
  const presets = [];
  for (const item of blockMatch[1].matchAll(/CapturePreset\s*\{([\s\S]*?)\}/g)) {
    const body = item[1];
    const strField = (name) => {
      const m = body.match(new RegExp(name + ':\\s*"([^"]+)"'));
      assert.ok(m, 'missing string field ' + name + ' in CapturePreset');
      return m[1];
    };
    const boolField = (name) => {
      const m = body.match(new RegExp(name + ':\\s*(true|false)'));
      assert.ok(m, 'missing bool field ' + name + ' in CapturePreset');
      return m[1] === 'true';
    };
    presets.push({
      filename: strField('filename'),
      section: strField('section'),
      lookId: strField('look'),
      scheme: strField('scheme'),
      highContrast: boolField('high_contrast'),
      sidebarPolarity: strField('sidebar'),
    });
  }
  return presets;
}

test('skills/maka-design/decisions.json matches real @maka-agent/ui barrel exports, Gallery scenarios, and bundled references (zero three-way drift)', () => {
  const raw = readFileSync(join(SKILL_DIR, 'decisions.json'), 'utf8');
  const doc = JSON.parse(raw);
  assert.equal(doc.schemaVersion, 1);
  assert.equal(doc.skillId, 'maka-design');
  assert.equal(doc.package, '@maka-agent/ui');
  assert.ok(
    existsSync(join(REPO_ROOT, doc.galleryEntry)),
    'missing galleryEntry ' + doc.galleryEntry,
  );
  assert.ok(Array.isArray(doc.decisions) && doc.decisions.length >= 15);

  const barrelExports = collectBarrelExports(MAKA_UI_BARREL);
  assert.ok(barrelExports.size > 100, 'expected substantial public barrel export surface');
  const realScenarioIds = new Set(GALLERY_SCENARIO_IDS);
  const buildRs = readFileSync(join(REPO_ROOT, 'plugins/skills/core/build.rs'), 'utf8');
  const asfHeaders = readFileSync(join(REPO_ROOT, 'scripts/asf-license-headers.mjs'), 'utf8');
  const skillMd = readFileSync(join(SKILL_DIR, 'SKILL.md'), 'utf8');

  assert.ok(
    Buffer.byteLength(skillMd, 'utf8') < 12_000,
    'skills/maka-design/SKILL.md must stay compact enough to load in a single Skill call',
  );

  const seenDecisionIds = new Set();
  const referencedScenarios = new Set();
  let hasRule = false;
  let hasEffect = false;

  for (const decision of doc.decisions) {
    assert.match(
      decision.id,
      /^ds\.(foundation|recipe|component|pattern|runtime|effect)\.[a-z0-9-]+$/,
    );
    assert.ok(!seenDecisionIds.has(decision.id), 'duplicate decision id ' + decision.id);
    seenDecisionIds.add(decision.id);

    assert.ok(
      decision.kind === 'rule' || decision.kind === 'effect',
      'invalid kind on ' + decision.id,
    );
    if (decision.kind === 'rule') hasRule = true;
    if (decision.kind === 'effect') hasEffect = true;

    assert.ok(
      Array.isArray(decision.symptoms) && decision.symptoms.length > 0,
      'missing symptoms on ' + decision.id,
    );
    assert.ok(
      Array.isArray(decision.signals) && decision.signals.length > 0,
      'missing signals on ' + decision.id,
    );
    assert.ok(
      Array.isArray(decision.skip) && decision.skip.length > 0,
      'missing skip on ' + decision.id,
    );
    assert.ok(
      typeof decision.decision === 'string' && decision.decision.length > 20,
      'missing decision text on ' + decision.id,
    );

    const refFull = join(SKILL_DIR, decision.reference);
    assert.ok(
      existsSync(refFull),
      'missing reference ' + decision.reference + ' for ' + decision.id,
    );
    assert.ok(
      buildRs.includes('"' + decision.reference + '"'),
      'reference ' + decision.reference + ' must be listed in plugins/skills/core/build.rs',
    );
    assert.ok(
      asfHeaders.includes("'skills/maka-design/" + decision.reference + "'"),
      'reference ' + decision.reference + ' must be listed in scripts/asf-license-headers.mjs',
    );

    assert.ok(
      Array.isArray(decision.exports) && decision.exports.length > 0,
      'missing exports on ' + decision.id,
    );
    for (const sym of decision.exports) {
      assert.ok(
        barrelExports.has(sym),
        'decision ' +
          decision.id +
          ' references symbol not exported by packages/maka-ui/src/index.ts: ' +
          sym,
      );
    }

    assert.ok(
      Array.isArray(decision.galleryScenarios) && decision.galleryScenarios.length > 0,
      'missing galleryScenarios on ' + decision.id,
    );
    for (const scId of decision.galleryScenarios) {
      assert.ok(
        realScenarioIds.has(scId),
        'decision ' + decision.id + ' references nonexistent Gallery scenario ' + scId,
      );
      referencedScenarios.add(scId);
    }
  }

  assert.ok(hasRule && hasEffect, 'decisions.json must distinguish both rule and effect entries');

  for (const scenario of GALLERY_SCENARIOS) {
    assert.ok(
      GALLERY_SECTIONS.some((sec) => sec.id === scenario.section),
      'scenario ' + scenario.id + ' targets unknown section ' + scenario.section,
    );
    for (const decId of scenario.decisionIds) {
      assert.ok(
        seenDecisionIds.has(decId),
        'Gallery scenario ' + scenario.id + ' links unknown decision id ' + decId,
      );
    }
    for (const sym of scenario.exports) {
      assert.ok(
        barrelExports.has(sym),
        'Gallery scenario ' +
          scenario.id +
          ' links symbol not exported by packages/maka-ui/src/index.ts: ' +
          sym,
      );
    }
    assert.ok(
      referencedScenarios.has(scenario.id),
      'Gallery scenario ' + scenario.id + ' is orphaned (not linked from decisions.json)',
    );
  }

  const allCitedExports = new Set(doc.decisions.flatMap((d) => d.exports));
  for (const requiredPattern of [
    'SettingsPattern',
    'ChoiceApprovalPattern',
    'AsyncActionPattern',
    'DestructiveActionPattern',
    'CollectionPattern',
    'InspectorPattern',
    'AgentActivityPattern',
    'MakaUiProvider',
    'Button',
    'Surface',
    'SegmentedControl',
    'StatusDot',
    'ModalDialog',
  ]) {
    assert.ok(
      allCitedExports.has(requiredPattern),
      'skills/maka-design/decisions.json must cover core export ' + requiredPattern,
    );
  }

  const docFiles = [
    join(SKILL_DIR, 'SKILL.md'),
    join(SKILL_DIR, 'references/foundations-and-recipes.md'),
    join(SKILL_DIR, 'references/components-and-runtime.md'),
    join(SKILL_DIR, 'references/task-patterns.md'),
    join(SKILL_DIR, 'references/anti-patterns-and-verification.md'),
  ];
  for (const file of docFiles) {
    const content = readFileSync(file, 'utf8');
    for (const match of content.matchAll(/`(ds\.[a-z]+\.[a-z0-9-]+)`/g)) {
      assert.ok(seenDecisionIds.has(match[1]), file + ' cites unknown decision ID ' + match[1]);
    }
    const proseWithoutFences = content.replace(/```[\s\S]*?```/g, '');
    for (const linkMatch of proseWithoutFences.matchAll(/(?<!!)\[[^\]]+\]\(([^)]+)\)/g)) {
      const target = linkMatch[1].trim();
      if (
        target.startsWith('http://') ||
        target.startsWith('https://') ||
        target.startsWith('mailto:') ||
        target.startsWith('#')
      ) {
        continue;
      }
      const targetPath = target.split('#')[0];
      assert.ok(
        existsSync(resolve(dirname(file), targetPath)),
        file + ' has broken relative Markdown link: ' + target,
      );
    }
  }
});

test('Rust design_gallery.rs CAPTURE_PRESETS stay 100% in sync with TS GALLERY_CAPTURE_PRESETS', () => {
  const rustSource = readFileSync(DESIGN_GALLERY_RS, 'utf8');
  const rustPresets = parseRustCapturePresets(rustSource);
  const tsPresets = GALLERY_CAPTURE_PRESETS.map((p) => ({
    filename: p.filename,
    section: p.state.section,
    lookId: p.state.lookId,
    scheme: p.state.scheme,
    highContrast: p.state.highContrast,
    sidebarPolarity: p.state.sidebarPolarity,
  }));
  assert.deepEqual(
    rustPresets,
    tsPresets,
    'CAPTURE_PRESETS in products/maka/desktop-shell/examples/design_gallery.rs drifted from GALLERY_CAPTURE_PRESETS in scenarios.ts',
  );
});

test('Gallery presets and all 108 Look x scheme x sidebar polarity x contrast combinations pass WCAG contrast audit', () => {
  assert.ok(GALLERY_CAPTURE_PRESETS.length >= 6);
  for (const preset of GALLERY_CAPTURE_PRESETS) {
    const look = resolveGalleryLook(
      preset.state.lookId,
      preset.state.scheme,
      preset.state.sidebarPolarity,
    );
    const theme = resolveTheme({
      look,
      environment: {
        systemColorScheme: preset.state.scheme,
        colorSchemePreference: preset.state.scheme,
        os: 'macos',
        idiom: 'desktop',
      },
      accessibility: {
        highContrast: preset.state.highContrast,
        reducedMotion: preset.state.reducedMotion,
      },
    });
    const report = auditThemeContrast(theme);
    assert.equal(
      report.pass,
      true,
      'Capture preset ' +
        preset.filename +
        ' failed contrast audit: ' +
        JSON.stringify(report.failures),
    );
  }

  for (const id of lookIds) {
    for (const scheme of ['light', 'dark']) {
      for (const polarity of ['matched', 'charcoal', 'obsidian']) {
        for (const highContrast of [false, true]) {
          const look = resolveGalleryLook(id, scheme, polarity);
          const theme = resolveTheme({
            look,
            environment: {
              systemColorScheme: scheme,
              colorSchemePreference: scheme,
              os: 'macos',
              idiom: 'desktop',
            },
            accessibility: { highContrast },
          });
          const report = auditThemeContrast(theme);
          assert.equal(
            report.pass,
            true,
            'Look=' +
              id +
              ' scheme=' +
              scheme +
              ' sidebar=' +
              polarity +
              ' hc=' +
              highContrast +
              ' failed contrast: ' +
              JSON.stringify(report.failures),
          );
        }
      }
    }
  }
});
