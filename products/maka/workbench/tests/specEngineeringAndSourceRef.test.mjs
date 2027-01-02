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
import { buildSpecCatalogPrompt, specComponentDefinitions } from '../app/spec/catalog.ts';
import { resolveCodePalette, tokenizeCodeLine } from '../app/spec/codeHighlight.ts';
import { join } from 'node:path';
import { createPlan } from '../../../../scripts/ci/plan.mjs';
import {
  FLOW_HORIZONTAL_CHROME_PAD,
  FLOW_VERTICAL_MAX_RIGHT_RESERVE,
  FLOW_VERTICAL_MIN_NODE_WIDTH,
  applyFlowNodeSelect,
  computeFlowBackEdgeCurve,
  computeFlowBackEdgeReserve,
  computeFlowMinHorizontalWidth,
  createFlowSelectionState,
  formatTraceStepPrimary,
  formatTraceTerminalLine,
  hasCompareContent,
  isFlowEdgeActive,
  isFlowNodeClickable,
  parseCompareSide,
  parseTraceSteps,
  resolveActiveFlowSelection,
  syncExternalFlowSelection,
} from '../app/spec/engineeringCore.ts';
import {
  compositeOver,
  contrast,
  presetLooks,
  resolveTheme,
  resolveWellSurfaceLevel,
} from '../../../../packages/maka-ui/src/tokens/index.ts';
import { SPEC_COMPONENT_NAMES } from '../app/spec/names.ts';
import {
  basenameOfPath,
  buildSessionLinkTarget,
  canOpenSpecSourceRef,
  dispatchSpecSourceRef,
  formatSpecSourceRefLabel,
  normalizeSourceRefPath,
  parseSpecSourceRef,
  toZeroBasedDiffAnchor,
  toZeroBasedFileAnchor,
} from '../app/spec/sourceRefCore.ts';

const ENGINEERING_PRIMITIVES = [
  'FlowDiagram',
  'SequenceTrace',
  'BeforeAfter',
  'WaterfallSpans',
  'ExecutionSteps',
];

test('catalog, names, and prompt expose all five engineering cognitive primitives and anti-slop discipline', () => {
  for (const name of ENGINEERING_PRIMITIVES) {
    assert.ok(SPEC_COMPONENT_NAMES.includes(name), `missing ${name} in SPEC_COMPONENT_NAMES`);
    assert.ok(name in specComponentDefinitions, `missing ${name} in specComponentDefinitions`);
  }
  assert.equal(SPEC_COMPONENT_NAMES.length, Object.keys(specComponentDefinitions).length);

  const prompt = buildSpecCatalogPrompt();
  for (const name of ENGINEERING_PRIMITIVES) {
    assert.ok(prompt.includes(name), `prompt missing ${name}`);
  }
  assert.match(prompt, /ANTI-SLOP/i);
  assert.match(prompt, /sourceRef/);
});

test('parseSpecSourceRef normalizes file, diff, session, and tool provenance refs', () => {
  const fileRef = parseSpecSourceRef({ kind: 'file', path: 'src/engine.rs', line: 42.9 });
  assert.deepEqual(fileRef, { kind: 'file', path: 'src/engine.rs', line: 42 });
  assert.equal(formatSpecSourceRefLabel(fileRef), 'engine.rs:42');

  assert.equal(basenameOfPath('C:\\Users\\dev\\repo\\engine.rs'), 'engine.rs');

  const diffRef = parseSpecSourceRef({
    kind: 'diff',
    path: 'src/query.sql',
    line: 12,
    side: 'base',
  });
  assert.deepEqual(diffRef, { kind: 'diff', path: 'src/query.sql', line: 12, side: 'old' });
  assert.equal(formatSpecSourceRefLabel(diffRef), 'diff query.sql:12');

  const sessionRef = parseSpecSourceRef({
    kind: 'session',
    sessionId: 'worker-01',
    label: 'Worker #1',
  });
  assert.deepEqual(sessionRef, { kind: 'session', sessionId: 'worker-01', label: 'Worker #1' });
  assert.equal(formatSpecSourceRefLabel(sessionRef), 'Worker #1');

  const toolRef = parseSpecSourceRef({
    kind: 'tool',
    toolName: 'cargo test',
    summary: '2 failures',
    detail: 'assertion failed',
  });
  assert.deepEqual(toolRef, {
    kind: 'tool',
    toolName: 'cargo test',
    summary: '2 failures',
    detail: 'assertion failed',
  });
  assert.equal(parseSpecSourceRef({ kind: 'file', path: '   ' }), null);
});

test('1-based sourceRef anchors convert to 0-based CurrentFile/CurrentDiff coordinates', () => {
  assert.deepEqual(toZeroBasedFileAnchor({ line: 1, endLine: 1, column: 1 }), {
    line: 0,
    endLine: 0,
    column: 0,
  });
  assert.deepEqual(toZeroBasedFileAnchor({ line: 42, endLine: 45, column: 7 }), {
    line: 41,
    endLine: 44,
    column: 6,
  });
  assert.deepEqual(toZeroBasedDiffAnchor({ line: 10, endLine: 12, side: 'old' }), {
    side: 'old',
    line: 9,
    endLine: 11,
  });
  assert.deepEqual(toZeroBasedDiffAnchor({ line: 1 }), {
    side: 'new',
    line: 0,
  });
  assert.equal(toZeroBasedFileAnchor({}), undefined);
});

test('normalizeSourceRefPath strips ./ and file://, converts in-workspace absolute paths, and blocks traversal', () => {
  assert.deepEqual(normalizeSourceRefPath('./src/app.ts', '/repo'), {
    kind: 'workspace',
    relative: 'src/app.ts',
  });
  assert.deepEqual(normalizeSourceRefPath('file:///repo/src/app.ts', '/repo'), {
    kind: 'workspace',
    relative: 'src/app.ts',
  });
  assert.deepEqual(normalizeSourceRefPath('/repo/nested/file.rs', '/repo/'), {
    kind: 'workspace',
    relative: 'nested/file.rs',
  });
  assert.deepEqual(normalizeSourceRefPath('C:\\work\\repo\\src\\lib.rs', 'C:\\work\\repo'), {
    kind: 'workspace',
    relative: 'src/lib.rs',
  });
  assert.deepEqual(normalizeSourceRefPath('/outside/log.txt', '/repo'), {
    kind: 'external',
    absolute: '/outside/log.txt',
  });
  assert.equal(normalizeSourceRefPath('../../etc/passwd', '/repo'), null);
});

test('dispatchSpecSourceRef routes callbacks, degrades on false returns, and preserves maka:// URIs', async () => {
  const calls = [];
  const actions = {
    openFile(target) {
      calls.push(['file', target]);
      return true;
    },
    openDiff(target) {
      calls.push(['diff', target]);
      return false; // force fallback to openFile
    },
    openBesideSession(id) {
      calls.push(['session', id]);
      return true;
    },
    openOverlay(render) {
      const rendered = render(() => calls.push(['closed']));
      calls.push(['overlay', rendered]);
      return () => {};
    },
    async openLink(target) {
      calls.push(['link', target]);
    },
  };

  assert.equal(
    await dispatchSpecSourceRef(
      { kind: 'file', path: 'app/spec.tsx', line: 88, label: 'Custom Display Label' },
      actions,
      { sessionId: 's1' },
    ),
    true,
  );
  // diff returning false degrades to openFile
  assert.equal(
    await dispatchSpecSourceRef(
      { kind: 'diff', path: 'app/spec.tsx', line: 14, side: 'new' },
      actions,
      { sessionId: 's1' },
    ),
    true,
  );
  assert.equal(
    await dispatchSpecSourceRef({ kind: 'session', sessionId: 'worker-7' }, actions),
    true,
  );
  // Full maka:// URI routes through openLink even when openBesideSession is present
  assert.equal(
    await dispatchSpecSourceRef(
      { kind: 'session', sessionId: 'maka://root/r2/session/worker-9' },
      {
        ...actions,
        async openLink(target) {
          calls.push(['link', target]);
        },
      },
    ),
    true,
  );
  assert.equal(
    await dispatchSpecSourceRef(
      { kind: 'tool', toolName: 'bench', summary: 'p99 6.4ms' },
      actions,
      { renderToolOverlay: (data) => data.summary },
    ),
    true,
  );

  assert.deepEqual(calls, [
    ['file', { path: 'app/spec.tsx', line: 88, sessionId: 's1' }],
    ['diff', { path: 'app/spec.tsx', line: 14, side: 'new', sessionId: 's1' }],
    ['file', { path: 'app/spec.tsx', line: 14, sessionId: 's1' }],
    ['session', 'worker-7'],
    ['link', 'maka://root/r2/session/worker-9'],
    ['overlay', 'p99 6.4ms'],
  ]);

  // Fallback to openLink preserves full maka://root/... URIs without double-prefixing
  assert.equal(buildSessionLinkTarget('maka://root/r1/session/s9'), 'maka://root/r1/session/s9');
  assert.equal(buildSessionLinkTarget('sub-9'), 'maka://session/sub-9');

  const fallbackLinks = [];
  const linkOnly = {
    async openLink(target) {
      fallbackLinks.push(target);
    },
  };
  assert.equal(canOpenSpecSourceRef({ kind: 'file', path: 'a.ts', line: 5 }, linkOnly), true);
  assert.equal(
    canOpenSpecSourceRef({ kind: 'tool', toolName: 'rg', summary: 'hit' }, linkOnly),
    false,
  );
  await dispatchSpecSourceRef({ kind: 'file', path: 'a.ts', line: 5, endLine: 9 }, linkOnly);
  await dispatchSpecSourceRef(
    { kind: 'session', sessionId: 'maka://root/r1/session/s9' },
    linkOnly,
  );
  await dispatchSpecSourceRef({ kind: 'session', sessionId: 'sub-9' }, linkOnly);
  assert.deepEqual(fallbackLinks, [
    'a.ts#L5-L9',
    'maka://root/r1/session/s9',
    'maka://session/sub-9',
  ]);
});

test('tokenizeCodeLine classifies keywords, types, strings, numbers, properties, and comments', () => {
  const tsTokens = tokenizeCodeLine('const next: number = (head + 1) % 4; // wrap', 'ts');
  assert.equal(tsTokens.find((t) => t.text === 'const')?.kind, 'keyword');
  assert.equal(tsTokens.find((t) => t.text === 'number')?.kind, 'type');
  assert.equal(tsTokens.find((t) => t.text === '1')?.kind, 'number');
  assert.equal(tsTokens.find((t) => t.text.startsWith('//'))?.kind, 'comment');

  const jsonTokens = tokenizeCodeLine('  "status": "ok",', 'json');
  assert.equal(jsonTokens.find((t) => t.text === '"status"')?.kind, 'property');
  assert.equal(jsonTokens.find((t) => t.text === '"ok"')?.kind, 'string');
});

test('resolveCodePalette meets WCAG AA (4.5:1) and highContrast AAA (7.0:1) across looks and states.quiet highlight rows', () => {
  for (const lookId of Object.keys(presetLooks)) {
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        const theme = resolveTheme({
          look: presetLooks[lookId],
          environment: { systemColorScheme: scheme, colorSchemePreference: scheme },
          accessibility: { highContrast, reducedMotion: false, uiScale: 1 },
        });
        const wellBg = theme.surfaces[resolveWellSurfaceLevel(theme)].background;
        const highlightedBg = compositeOver(theme.states.quiet, wellBg);
        const minRatio = highContrast ? 7.0 : 4.5;
        for (const [surfaceName, bg] of [
          ['well', wellBg],
          ['highlightRow', highlightedBg],
        ]) {
          for (const dimmed of [false, true]) {
            const palette = resolveCodePalette(theme, bg, dimmed);
            for (const [role, fg] of Object.entries(palette)) {
              const ratio = contrast(fg, bg);
              assert.ok(
                ratio >= minRatio - 0.05,
                `${lookId}/${scheme}/hc=${highContrast}/${surfaceName}/dim=${dimmed} ${role} contrast ${ratio.toFixed(2)} < ${minRatio}`,
              );
            }
          }
        }
      }
    }
  }
});

test('FlowDiagram selection supports two-way binding, select emission, and external controlled updates', () => {
  // Uncontrolled initial external selected -> local click -> new external update overrides local
  const state = createFlowSelectionState('ingest');
  assert.equal(resolveActiveFlowSelection(state, 'ingest', false), 'ingest');

  const events = [];
  applyFlowNodeSelect(state, 'layout', {
    hasBinding: false,
    emitSelect: () => events.push('select'),
  });
  assert.equal(resolveActiveFlowSelection(state, 'ingest', false), 'layout');
  assert.deepEqual(events, ['select']);

  // External prop updates to a new node -> must not stay locked to prior local click
  syncExternalFlowSelection(state, 'commit');
  assert.equal(resolveActiveFlowSelection(state, 'commit', false), 'commit');

  // Two-way bound mode writes binding, emits select, and defers to bound external value
  const writes = [];
  const boundState = createFlowSelectionState('ingest');
  applyFlowNodeSelect(boundState, 'reconcile', {
    hasBinding: true,
    writeBinding: (v) => writes.push(v),
    emitSelect: () => events.push('bound-select'),
  });
  assert.deepEqual(writes, ['reconcile']);
  assert.deepEqual(events, ['select', 'bound-select']);
  assert.equal(resolveActiveFlowSelection(boundState, 'commit', true), 'commit');
});

test('BeforeAfter accepts pure metrics and pure summary comparisons without false empty state', () => {
  const emptyBefore = parseCompareSide({ label: 'Before' }, 'Before');
  const emptyAfter = parseCompareSide({ label: 'After' }, 'After');
  assert.equal(hasCompareContent(emptyBefore, emptyAfter), false);

  const metricsBefore = parseCompareSide(
    { label: 'Before', metrics: [{ label: 'p99', value: '184ms' }] },
    'Before',
  );
  const metricsAfter = parseCompareSide(
    { label: 'After', metrics: [{ label: 'p99', value: '6.4ms' }] },
    'After',
  );
  assert.equal(metricsBefore.metrics.length, 1);
  assert.equal(hasCompareContent(metricsBefore, metricsAfter), true);

  const summaryBefore = parseCompareSide({ summary: 'Full table scan' }, 'Before');
  const summaryAfter = parseCompareSide({ summary: 'Covering index lookup' }, 'After');
  assert.equal(summaryBefore.summary, 'Full table scan');
  assert.equal(hasCompareContent(summaryBefore, summaryAfter), true);
});

test('FlowDiagram back-edge reserve and curve geometry adapt to multi-back-edges and vertical mode', () => {
  assert.deepEqual(computeFlowBackEdgeReserve(0, false), { bottom: 0, right: 0 });
  assert.deepEqual(computeFlowBackEdgeReserve(0, true), { bottom: 0, right: 0 });

  const h1 = computeFlowBackEdgeReserve(1, false);
  const h3 = computeFlowBackEdgeReserve(3, false);
  assert.equal(h1.right, 0);
  assert.ok(h1.bottom >= 54);
  assert.ok(h3.bottom > h1.bottom);

  const v1 = computeFlowBackEdgeReserve(1, true);
  const v3 = computeFlowBackEdgeReserve(3, true);
  const v10 = computeFlowBackEdgeReserve(10, true, 320);
  assert.equal(v1.bottom, 0);
  assert.ok(v1.right >= 80);
  assert.ok(v3.right > v1.right);
  // Multi-back-edge vertical reserve caps to protect readable node width on 320pt mobile
  assert.ok(v3.right <= FLOW_VERTICAL_MAX_RIGHT_RESERVE);
  assert.ok(v10.right <= 320 - FLOW_HORIZONTAL_CHROME_PAD - FLOW_VERTICAL_MIN_NODE_WIDTH);

  // Ultra-narrow containers (240px, 256px) shrink channel reserve so node width stays >= 160px
  for (const containerWidth of [240, 256]) {
    const reserve = computeFlowBackEdgeReserve(3, true, containerWidth);
    const nodeWidth = containerWidth - FLOW_HORIZONTAL_CHROME_PAD - reserve.right;
    assert.ok(
      nodeWidth >= FLOW_VERTICAL_MIN_NODE_WIDTH,
      `containerWidth=${containerWidth} nodeWidth=${nodeWidth} must be >= ${FLOW_VERTICAL_MIN_NODE_WIDTH}`,
    );
    const narrowTop = { x: 12, y: 12, width: nodeWidth, height: 72 };
    const narrowBottom = { x: 12, y: 204, width: nodeWidth, height: 72 };
    const narrowRight = 12 + nodeWidth;
    for (let idx = 0; idx < 3; idx++) {
      const c = computeFlowBackEdgeCurve(
        narrowBottom,
        narrowTop,
        idx,
        true,
        narrowRight,
        reserve.right,
        3,
      );
      assert.ok(Number.isFinite(c.c1x) && Number.isFinite(c.x2) && Number.isFinite(c.labelX));
      assert.ok(c.c1x >= narrowRight && c.c1x <= narrowRight + reserve.right);
      assert.ok(c.x2 >= narrowRight && c.x2 <= narrowRight + reserve.right);
      assert.ok(c.labelX >= narrowRight && c.labelX <= narrowRight + reserve.right);
    }
  }

  // Zero-reserve vertical channel stays cleanly bounded without falling back to 128px overflow
  const vZero = computeFlowBackEdgeReserve(2, true, 200);
  assert.equal(vZero.right, 0);
  const zeroTop = { x: 12, y: 12, width: 144, height: 72 };
  const zeroBottom = { x: 12, y: 204, width: 144, height: 72 };
  const zeroCurve = computeFlowBackEdgeCurve(zeroBottom, zeroTop, 0, true, 156, vZero.right, 2);
  assert.equal(zeroCurve.c1x, 156);
  assert.equal(zeroCurve.c2x, 156);
  assert.equal(zeroCurve.x2, 156);
  assert.equal(zeroCurve.labelX, 156);

  // Horizontal breakpoint derives from actual geometry (n * 120 + (n - 1) * 64 + 56)
  assert.equal(computeFlowMinHorizontalWidth(1), 0);
  assert.equal(computeFlowMinHorizontalWidth(3), 544);
  assert.equal(computeFlowMinHorizontalWidth(4), 728);

  // Vertical back-edge routes strictly inside capped right channel with leftward arrow (Math.PI)
  const topNode = { x: 12, y: 12, width: 220, height: 72 };
  const bottomNode = { x: 12, y: 204, width: 220, height: 72 };
  const maxRight = 232;
  const vCurve0 = computeFlowBackEdgeCurve(bottomNode, topNode, 0, true, maxRight, v3.right, 3);
  const vCurve2 = computeFlowBackEdgeCurve(bottomNode, topNode, 2, true, maxRight, v3.right, 3);
  assert.ok(vCurve0.c1x > maxRight);
  assert.ok(vCurve2.c1x > vCurve0.c1x);
  assert.ok(vCurve2.c1x <= maxRight + v3.right);
  assert.equal(vCurve0.arrowAngle, Math.PI);

  // Horizontal back-edge arches below both nodes with upward arrow (-Math.PI / 2)
  const leftNode = { x: 12, y: 12, width: 180, height: 80 };
  const rightNode = { x: 420, y: 12, width: 180, height: 80 };
  const hCurve0 = computeFlowBackEdgeCurve(rightNode, leftNode, 0, false);
  const hCurve1 = computeFlowBackEdgeCurve(rightNode, leftNode, 1, false);
  assert.ok(hCurve0.c1y > leftNode.y + leftNode.height);
  assert.ok(hCurve1.c1y > hCurve0.c1y);
  assert.equal(hCurve0.arrowAngle, -Math.PI / 2);
});

test('FlowDiagram edge activity parity and single-node clickability with binding or select listener', () => {
  // Single active predicate drives both animation startup and forward/back-edge draw paths
  assert.equal(isFlowEdgeActive({ active: false }, 'done', 'todo'), false);
  assert.equal(isFlowEdgeActive({ active: true }, 'done', 'todo'), true);
  assert.equal(isFlowEdgeActive({ active: false }, 'doing', 'done'), true);
  assert.equal(isFlowEdgeActive({ active: false }, 'done', 'doing'), true);

  // Single-node diagram without sourceRef stays clickable when bound or listening to on.select
  assert.equal(
    isFlowNodeClickable({
      hasSourceRef: false,
      nodeCount: 1,
      hasSelectedBinding: false,
      hasSelectListener: false,
    }),
    false,
  );
  assert.equal(
    isFlowNodeClickable({
      hasSourceRef: false,
      nodeCount: 1,
      hasSelectedBinding: true,
      hasSelectListener: false,
    }),
    true,
  );
  assert.equal(
    isFlowNodeClickable({
      hasSourceRef: false,
      nodeCount: 1,
      hasSelectedBinding: false,
      hasSelectListener: true,
    }),
    true,
  );
});

test('SequenceTrace preserves and formats step detail such as SQLITE_BUSY', () => {
  const steps = parseTraceSteps([
    {
      from: 'worker',
      to: 'db',
      label: 'COMMIT',
      detail: 'SQLITE_BUSY',
      kind: 'error',
      durationMs: 18,
    },
    {
      from: 'db',
      to: 'worker',
      label: 'RETRY_OK',
      kind: 'return',
      durationMs: 4,
    },
  ]);
  assert.equal(steps.length, 2);
  assert.equal(steps[0]?.detail, 'SQLITE_BUSY');
  assert.equal(steps[1]?.detail, '');
  assert.equal(formatTraceStepPrimary(steps[0], 0), '1. COMMIT  ·  18ms');
  assert.equal(
    formatTraceTerminalLine(steps[0], 0),
    '1. worker --> db: COMMIT [SQLITE_BUSY] (18ms)',
  );
  assert.equal(formatTraceTerminalLine(steps[1], 1), '2. db <-- worker: RETRY_OK (4ms)');
});

test('CI createPlan selects all mobile crates when packages/maka-ui tokens change', () => {
  const root = join(import.meta.dirname, '../../../..');
  const packages = [
    ['maka-mobile-core', 'products/maka/mobile-core'],
    ['maka-ios-shell', 'products/maka/ios-shell'],
    ['maka-android-shell', 'products/maka/android-shell'],
    ['maka-workbench', 'products/maka/workbench'],
  ].map(([name, directory]) => ({
    name,
    id: name,
    source: null,
    manifest_path: join(root, directory, 'Cargo.toml'),
  }));
  const plan = createPlan({
    root,
    revision: 'head',
    baseline: 'base',
    changes: ['packages/maka-ui/src/tokens/color.ts'],
    metadata: {
      root: {
        packages,
        workspace_members: packages.map((pkg) => pkg.id),
        resolve: {
          nodes: packages.map((pkg) => ({ id: pkg.id, deps: [] })),
        },
      },
    },
  });
  for (const pkg of ['maka-mobile-core', 'maka-ios-shell', 'maka-android-shell']) {
    assert.ok(
      plan.suites.root.filter.includes(`package(=${pkg})`),
      `packages/maka-ui change must select ${pkg}`,
    );
  }
});
