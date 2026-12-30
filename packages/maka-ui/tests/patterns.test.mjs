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

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  contrast,
  presetLooks,
  resolveTheme,
} from '@maka-agent/ui/tokens';
import {
  INSPECTOR_CONTROL_SIZE,
  INSPECTOR_HEADER_HEIGHT,
  SinglePrimaryCtaError,
  assertSinglePrimaryActions,
  buildCollectionSkeletonSpecs,
  clampProgress,
  createAsyncActionController,
  createDestructiveActionController,
  createPrimaryCtaTracker,
  createSettingsController,
  filterVisibleInspectorGroups,
  formatCollectionCount,
  isConcreteDestructiveVerb,
  resolveAgentActivityMeta,
  resolveNextChoiceIndex,
  resolvePatternActions,
  resolveCollectionState,
  toggleChoiceSelection,
  validateSinglePrimaryActions,
} from '../src/patterns/logic.ts';
import {
  resolveButtonRecipe,
  resolveDividerColor,
  resolveOpaqueLayer,
  resolvePillRecipe,
  resolveStatusDotColor,
} from '../src/components/recipes.ts';
import { resolveThemeCornerRadius } from '../src/runtime/contract.ts';
import {
  resolveAgentActivityRecipe,
  resolveAsyncProgressRecipe,
  resolveChoiceContainerSurface,
  resolveChoiceOptionRecipe,
  resolveCollectionRecipe,
  resolveInspectorRecipe,
  resolvePatternSurfacePalette,
  resolveSettingsDirtyBarRecipe,
  resolveUndoBarRecipe,
} from '../src/patterns/recipes.ts';

const SRC_ROOT = fileURLToPath(new URL('../src', import.meta.url));
const ALL_SURFACES = ['panel', 'group', 'sheet', 'canvas'];
const ALL_ACTIVITY_STATUSES = ['queued', 'running', 'needsDecision', 'failed', 'completed'];

function allThemeMatrix() {
  const cases = [];
  for (const [lookKey, look] of Object.entries(presetLooks)) {
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        cases.push({
          label: `${lookKey}/${scheme}/${highContrast ? 'hc' : 'std'}`,
          highContrast,
          theme: resolveTheme({
            look,
            environment: { systemColorScheme: scheme, os: 'macos', idiom: 'desktop' },
            accessibility: { highContrast },
          }),
        });
      }
    }
  }
  return cases;
}

function createManualClock() {
  let clock = 1000;
  let nextId = 1;
  const timers = new Map();
  const advance = (ms) => {
    const target = clock + ms;
    while (true) {
      let earliest = null;
      for (const entry of timers.values()) {
        if (entry.at <= target && (!earliest || entry.at < earliest.at)) {
          earliest = entry;
        }
      }
      if (!earliest) break;
      timers.delete(earliest.id);
      clock = earliest.at;
      earliest.fn();
    }
    clock = target;
  };
  return {
    now: () => clock,
    schedule: (fn, ms) => {
      const id = nextId++;
      timers.set(id, { id, at: clock + ms, fn });
      return id;
    },
    cancel: (id) => timers.delete(id),
    advance,
  };
}

test('patterns pure logic and recipes modules have zero NSH runtime imports', () => {
  for (const file of ['patterns/logic.ts', 'patterns/recipes.ts']) {
    const source = readFileSync(join(SRC_ROOT, file), 'utf8');
    assert.doesNotMatch(
      source,
      /from\s+['"]nsh(?:\/|['"])/u,
      `${file} must stay pure TypeScript without NSH runtime imports`,
    );
  }
});

test('Single Primary CTA invariant validates, demotes, throws, and tracks multi-region scopes', () => {
  const noop = () => {};
  const valid = validateSinglePrimaryActions(
    [
      { label: 'Cancel', emphasis: 'quiet' },
      { label: 'Apply', emphasis: 'primary' },
    ],
    'ChoiceApprovalPattern',
  );
  assert.equal(valid.ok, true);
  assert.equal(valid.primaryCount, 1);
  assert.doesNotThrow(() =>
    assertSinglePrimaryActions(
      [
        { label: 'Cancel', emphasis: 'default' },
        { label: 'Save', emphasis: 'primary' },
      ],
      'SettingsPattern',
    ),
  );

  const duplicate = [
    { label: 'Approve', emphasis: 'primary', onPress: noop },
    { label: 'Escalate', emphasis: 'primary', onPress: noop },
    { label: 'Cancel', emphasis: 'quiet', onPress: noop },
  ];
  const invalid = validateSinglePrimaryActions(duplicate, 'ChoiceApprovalPattern');
  assert.equal(invalid.ok, false);
  assert.equal(invalid.primaryCount, 2);
  assert.deepEqual(invalid.primaryLabels, ['Approve', 'Escalate']);

  assert.throws(
    () => assertSinglePrimaryActions(duplicate, 'ChoiceApprovalPattern'),
    SinglePrimaryCtaError,
  );

  // Demote policy keeps only the first primary CTA and reports the violation.
  const reported = [];
  const demoted = resolvePatternActions(duplicate, {
    pattern: 'ChoiceApprovalPattern',
    policy: 'demote',
    onViolation: (v) => reported.push(v),
  });
  assert.equal(demoted.filter((a) => a.emphasis === 'primary').length, 1);
  assert.equal(demoted[0].emphasis, 'primary');
  assert.equal(demoted[1].emphasis, 'default');
  assert.equal(demoted[2].emphasis, 'quiet');
  assert.equal(reported.length, 1);
  assert.equal(reported[0].duplicateLabel, 'Escalate');

  // Throw policy fails fast for dev/test assertions.
  assert.throws(
    () =>
      resolvePatternActions(duplicate, {
        pattern: 'ChoiceApprovalPattern',
        policy: 'throw',
      }),
    SinglePrimaryCtaError,
  );

  // Multi-region container tracker prevents header + footer both claiming primary.
  const scopeViolations = [];
  const tracker = createPrimaryCtaTracker({
    pattern: 'InspectorPattern',
    policy: 'demote',
    onViolation: (v) => scopeViolations.push(v),
  });
  const headerClaim = tracker.claim('header', 'Deploy', 'primary');
  assert.equal(headerClaim.allowed, true);
  assert.equal(headerClaim.effectiveEmphasis, 'primary');

  const footerClaim = tracker.claim('footer', 'Save', 'primary');
  assert.equal(footerClaim.allowed, false);
  assert.equal(footerClaim.effectiveEmphasis, 'default');
  assert.equal(scopeViolations.length, 1);
  assert.equal(tracker.violations().length, 1);

  // Releasing header slot lets footer acquire primary cleanly.
  headerClaim.release();
  const retryFooter = tracker.claim('footer', 'Save', 'primary');
  assert.equal(retryFooter.allowed, true);
  assert.equal(retryFooter.effectiveEmphasis, 'primary');
});

test('SettingsPattern controller supports instant apply with failure rollback', async () => {
  let failNext = false;
  const applied = [];
  const ctrl = createSettingsController({
    mode: 'instant',
    initialValue: { notifications: true },
    onApply: async (next) => {
      if (failNext) throw new Error('Network unreachable');
      applied.push(next);
    },
  });

  const ok = await ctrl.update({ notifications: false });
  assert.equal(ok, true);
  assert.deepEqual(ctrl.snapshot().committed, { notifications: false });
  assert.deepEqual(ctrl.snapshot().value, { notifications: false });
  assert.equal(ctrl.snapshot().dirty, false);
  assert.equal(applied.length, 1);

  failNext = true;
  const failed = await ctrl.update({ notifications: true });
  assert.equal(failed, false);
  assert.deepEqual(ctrl.snapshot().value, { notifications: false });
  assert.deepEqual(ctrl.snapshot().committed, { notifications: false });
  assert.equal(ctrl.snapshot().rolledBack, true);
  assert.equal(ctrl.snapshot().error, 'Network unreachable');
});

test('SettingsPattern controller supports draft edit, dirty bar, unsaved-leave guard, and rollback', async () => {
  let failSave = false;
  let savedPayload = null;
  const ctrl = createSettingsController({
    mode: 'draft',
    initialValue: { model: 'gemini', temperature: 0.2 },
    onSave: async (draft) => {
      if (failSave) throw new Error('Validation rejected');
      savedPayload = draft;
    },
  });

  // Clean leave proceeds immediately without opening confirmation.
  let leftCount = 0;
  assert.equal(
    ctrl.requestLeave(() => leftCount++),
    true,
  );
  assert.equal(leftCount, 1);
  assert.equal(ctrl.snapshot().leavePromptOpen, false);

  // Editing marks draft dirty without saving yet.
  await ctrl.update({ model: 'claude', temperature: 0.7 });
  assert.equal(ctrl.snapshot().dirty, true);
  assert.equal(savedPayload, null);

  // Leave while dirty opens confirmation prompt.
  assert.equal(
    ctrl.requestLeave(() => leftCount++),
    false,
  );
  assert.equal(leftCount, 1);
  assert.equal(ctrl.snapshot().leavePromptOpen, true);

  // Cancel leave keeps draft intact.
  ctrl.cancelLeave();
  assert.equal(ctrl.snapshot().leavePromptOpen, false);
  assert.equal(ctrl.snapshot().dirty, true);

  // Failed save surfaces error and allows explicit rollback.
  failSave = true;
  assert.equal(await ctrl.save(), false);
  assert.equal(ctrl.snapshot().error, 'Validation rejected');
  assert.equal(ctrl.snapshot().dirty, true);

  ctrl.rollback();
  assert.deepEqual(ctrl.snapshot().value, { model: 'gemini', temperature: 0.2 });
  assert.equal(ctrl.snapshot().dirty, false);
  assert.equal(ctrl.snapshot().rolledBack, true);

  // Dirty -> saveAndLeave succeeds and invokes leave callback.
  failSave = false;
  await ctrl.update({ model: 'gemini-pro', temperature: 0.4 });
  assert.equal(
    ctrl.requestLeave(() => leftCount++),
    false,
  );
  assert.equal(await ctrl.saveAndLeave(), true);
  assert.equal(leftCount, 2);
  assert.deepEqual(savedPayload, { model: 'gemini-pro', temperature: 0.4 });
  assert.equal(ctrl.snapshot().dirty, false);

  // Dirty -> confirmLeave discards draft and proceeds.
  await ctrl.update({ model: 'discard-me', temperature: 1.0 });
  assert.equal(
    ctrl.requestLeave(() => leftCount++),
    false,
  );
  ctrl.confirmLeave();
  assert.equal(leftCount, 3);
  assert.deepEqual(ctrl.snapshot().value, { model: 'gemini-pro', temperature: 0.4 });
  assert.equal(ctrl.snapshot().dirty, false);
});

test('AsyncActionPattern controller enforces 300ms delay / 500ms min-hold, progress, and in-place retry', async () => {
  const clock = createManualClock();
  let resolveRun = null;
  let shouldFail = true;

  const ctrl = createAsyncActionController({
    now: clock.now,
    schedule: clock.schedule,
    cancel: clock.cancel,
    action: async (reporter) => {
      reporter.setProgress(0.25, 'Uploading…');
      await new Promise((res, rej) => {
        resolveRun = () => (shouldFail ? rej(new Error('Upload timed out')) : res('done'));
      });
      reporter.setProgress(1, 'Complete');
      return 'ok';
    },
  });

  // Start run -> no spinner before 300ms.
  const firstPromise = ctrl.run();
  assert.equal(ctrl.snapshot().status, 'running');
  assert.equal(ctrl.snapshot().progress, 0.25);
  assert.equal(ctrl.snapshot().statusMessage, 'Uploading…');
  // Overlapping run ignored while active.
  assert.equal(await ctrl.run(), false);

  clock.advance(299);
  assert.equal(ctrl.snapshot().spinnerVisible, false);
  clock.advance(1);
  assert.equal(ctrl.snapshot().spinnerVisible, true);

  // Failure after 350ms keeps spinner held until 300 + 500 = 800ms elapsed.
  clock.advance(50);
  resolveRun();
  assert.equal(await firstPromise, false);
  assert.equal(ctrl.snapshot().status, 'failed');
  assert.equal(ctrl.snapshot().error, 'Upload timed out');
  assert.equal(ctrl.snapshot().spinnerVisible, true);

  clock.advance(449);
  assert.equal(ctrl.snapshot().spinnerVisible, true);
  clock.advance(1);
  assert.equal(ctrl.snapshot().spinnerVisible, false);

  // In-place retry succeeds quickly (< 300ms) with zero spinner flicker.
  shouldFail = false;
  const retryPromise = ctrl.retry();
  clock.advance(120);
  resolveRun();
  assert.equal(await retryPromise, true);
  assert.equal(ctrl.snapshot().status, 'succeeded');
  assert.equal(ctrl.snapshot().error, null);
  assert.equal(ctrl.snapshot().progress, 1);
  assert.equal(ctrl.snapshot().spinnerVisible, false);
  assert.equal(ctrl.snapshot().attempt, 2);

  assert.equal(clampProgress(-0.5), 0);
  assert.equal(clampProgress(1.8), 1);
  assert.equal(clampProgress(Number.NaN), null);
  ctrl.dispose();
});

test('DestructiveActionPattern supports reversible Undo recovery bar and irreversible Confirm modal', async () => {
  const clock = createManualClock();
  let archived = false;
  let committed = 0;

  // Path 1: Reversible Undo bar
  const undoCtrl = createDestructiveActionController({
    path: 'undo',
    undoDurationMs: 5000,
    schedule: clock.schedule,
    cancel: clock.cancel,
    onExecute: () => {
      archived = true;
    },
    onUndo: () => {
      archived = false;
    },
    onCommit: () => {
      committed++;
    },
  });

  await undoCtrl.trigger();
  assert.equal(archived, true);
  assert.equal(undoCtrl.snapshot().undoOpen, true);

  // Clicking Undo cancels timer and restores state without committing.
  assert.equal(await undoCtrl.undo(), true);
  assert.equal(archived, false);
  assert.equal(undoCtrl.snapshot().undoOpen, false);
  clock.advance(6000);
  assert.equal(committed, 0);

  // Triggering again and letting timer expire commits cleanly.
  await undoCtrl.trigger();
  assert.equal(archived, true);
  clock.advance(5000);
  assert.equal(undoCtrl.snapshot().undoOpen, false);
  assert.equal(committed, 1);
  undoCtrl.dispose();

  // Path 2: Irreversible confirmation modal
  let deleted = 0;
  let failDelete = true;
  const confirmCtrl = createDestructiveActionController({
    path: 'confirm',
    onExecute: async () => {
      if (failDelete) throw new Error('Permission denied');
      deleted++;
    },
  });

  await confirmCtrl.trigger();
  assert.equal(confirmCtrl.snapshot().confirmOpen, true);
  assert.equal(deleted, 0);

  // Cancel closes safely without deleting.
  confirmCtrl.cancelConfirm();
  assert.equal(confirmCtrl.snapshot().confirmOpen, false);
  assert.equal(deleted, 0);

  // Failed confirm keeps dialog open with error.
  await confirmCtrl.trigger();
  assert.equal(await confirmCtrl.confirm(), false);
  assert.equal(confirmCtrl.snapshot().confirmOpen, true);
  assert.equal(confirmCtrl.snapshot().error, 'Permission denied');

  // Retrying confirm succeeds and closes modal.
  failDelete = false;
  assert.equal(await confirmCtrl.confirm(), true);
  assert.equal(confirmCtrl.snapshot().confirmOpen, false);
  assert.equal(deleted, 1);

  assert.equal(isConcreteDestructiveVerb('Delete workspace'), true);
  assert.equal(isConcreteDestructiveVerb('Clear history'), true);
  assert.equal(isConcreteDestructiveVerb('OK'), false);
  assert.equal(isConcreteDestructiveVerb('Yes'), false);
  confirmCtrl.dispose();
});

test('ChoiceApproval, Collection, Inspector, and AgentActivity pure helpers stay deterministic', () => {
  assert.deepEqual(toggleChoiceSelection(['a'], 'b', 'single'), ['b']);
  assert.deepEqual(toggleChoiceSelection(['a'], 'b', 'multiple'), ['a', 'b']);
  assert.deepEqual(toggleChoiceSelection(['a', 'b'], 'a', 'multiple'), ['b']);

  const opts = [{ disabled: false }, { disabled: true }, { disabled: false }, { disabled: false }];
  assert.equal(resolveNextChoiceIndex(opts, 0, 'ArrowDown'), 2);
  assert.equal(resolveNextChoiceIndex(opts, 2, 'ArrowUp'), 0);
  assert.equal(resolveNextChoiceIndex(opts, 0, 'ArrowUp'), 3);
  assert.equal(resolveNextChoiceIndex(opts, 2, 'Home'), 0);
  assert.equal(resolveNextChoiceIndex(opts, 0, 'End'), 3);

  assert.equal(
    resolveCollectionState({
      loading: true,
      totalCount: 0,
      filteredCount: 0,
      hasActiveFilter: false,
    }),
    'loading',
  );
  assert.equal(
    resolveCollectionState({
      error: 'Boom',
      totalCount: 0,
      filteredCount: 0,
      hasActiveFilter: false,
    }),
    'error',
  );
  assert.equal(
    resolveCollectionState({ totalCount: 0, filteredCount: 0, hasActiveFilter: false }),
    'empty',
  );
  assert.equal(
    resolveCollectionState({ totalCount: 10, filteredCount: 0, hasActiveFilter: true }),
    'filtered-empty',
  );
  assert.equal(
    resolveCollectionState({ totalCount: 10, filteredCount: 4, hasActiveFilter: true }),
    'ready',
  );
  assert.equal(formatCollectionCount(10, 10), '10');
  assert.equal(formatCollectionCount(4, 10), '4 / 10');
  assert.equal(buildCollectionSkeletonSpecs(4).length, 4);

  assert.equal(INSPECTOR_HEADER_HEIGHT, 36);
  assert.equal(INSPECTOR_CONTROL_SIZE, 28);
  assert.equal(
    filterVisibleInspectorGroups([
      { id: 'empty', items: [] },
      { id: 'meta', items: [{ label: 'ID', value: 'run_1' }] },
    ]).length,
    1,
  );

  for (const status of ALL_ACTIVITY_STATUSES) {
    const meta = resolveAgentActivityMeta(status);
    assert.equal(meta.dotSize, STATUS_DOT_SIZE);
    assert.equal(meta.dotSize, 6);
    assert.equal(meta.dotRadius, STATUS_DOT_RADIUS);
    assert.equal(meta.dotRadius, 3);
  }
  assert.equal(resolveAgentActivityMeta('running').pulse, true);
  assert.equal(resolveAgentActivityMeta('failed').role, 'alert');
  assert.equal(resolveAgentActivityMeta('needsDecision').role, 'alert');
  assert.equal(resolveAgentActivityMeta('completed').dotTone, 'success');
});

test('all 36 built-in themes x all surfaces pass WCAG contrast across all 7 Task Pattern recipes', () => {
  const matrix = allThemeMatrix();
  assert.equal(matrix.length, 36);

  for (const { label, theme, highContrast } of matrix) {
    const minText = highContrast ? 7.0 : 4.5;
    const minUi = highContrast ? 4.5 : 3.0;

    for (const surface of ALL_SURFACES) {
      // 1. Surface palette
      const palette = resolvePatternSurfacePalette(theme, surface);
      for (const [role, fg] of [
        ['text', palette.textColor],
        ['secondary', palette.secondaryColor],
        ['muted', palette.mutedColor],
        ['accent', palette.accentColor],
      ]) {
        const ratio = contrast(fg, palette.backgroundColor);
        assert.ok(
          ratio >= minText,
          `${label} [${surface}] palette.${role} contrast below ${minText}: ${ratio.toFixed(2)}`,
        );
      }

      // 2. Settings dirty bar
      const dirty = resolveSettingsDirtyBarRecipe(theme, surface);
      assert.ok(
        contrast(dirty.titleColor, dirty.backgroundColor) >= minText,
        `${label} [${surface}] SettingsDirtyBar title below ${minText}`,
      );
      assert.ok(
        contrast(dirty.detailColor, dirty.backgroundColor) >= minText,
        `${label} [${surface}] SettingsDirtyBar detail below ${minText}`,
      );
      assert.ok(
        contrast(dirty.dotColor, dirty.backgroundColor) >= minUi,
        `${label} [${surface}] SettingsDirtyBar dot below ${minUi}`,
      );

      // 3. ChoiceApproval option card across rest/hover/press x selected/unselected
      for (const selected of [false, true]) {
        const opt = resolveChoiceOptionRecipe(theme, { surface, selected });
        for (const [stateName, bg] of [
          ['rest', opt.backgroundColor],
          ['hover', opt.hoverBackgroundColor],
          ['press', opt.pressBackgroundColor],
        ]) {
          assert.ok(
            contrast(opt.titleColor, bg) >= minText,
            `${label} [${surface}] ChoiceOption(selected=${selected}) ${stateName} title below ${minText}`,
          );
          assert.ok(
            contrast(opt.descriptionColor, bg) >= minText,
            `${label} [${surface}] ChoiceOption(selected=${selected}) ${stateName} desc below ${minText}`,
          );
        }
        if (selected) {
          assert.ok(
            contrast(opt.indicatorMarkColor, opt.indicatorBackgroundColor) >= minText,
            `${label} [${surface}] ChoiceOption selected indicator mark below ${minText}`,
          );
        }
      }

      // 4. AsyncAction progress & status
      for (const status of ['running', 'succeeded', 'failed']) {
        const prog = resolveAsyncProgressRecipe(theme, surface, status);
        assert.ok(
          contrast(prog.fillColor, prog.trackColor) >= minUi,
          `${label} [${surface}] AsyncProgress(${status}) fill/track below ${minUi}`,
        );
        assert.ok(
          contrast(prog.statusColor, palette.backgroundColor) >= minText,
          `${label} [${surface}] AsyncProgress(${status}) status text below ${minText}`,
        );
      }

      // 5. DestructiveAction Undo bar
      const undo = resolveUndoBarRecipe(theme, surface);
      assert.ok(
        contrast(undo.messageColor, undo.backgroundColor) >= minText,
        `${label} [${surface}] UndoBar message below ${minText}`,
      );
      assert.ok(
        contrast(undo.detailColor, undo.backgroundColor) >= minText,
        `${label} [${surface}] UndoBar detail below ${minText}`,
      );

      // 6. Collection header & skeleton
      const col = resolveCollectionRecipe(theme, surface);
      assert.ok(
        contrast(col.titleColor, palette.backgroundColor) >= minText,
        `${label} [${surface}] Collection title below ${minText}`,
      );
      assert.ok(
        contrast(col.countColor, palette.backgroundColor) >= minText,
        `${label} [${surface}] Collection count below ${minText}`,
      );

      // 7. Inspector header & property tones
      const insp = resolveInspectorRecipe(theme, surface);
      assert.equal(insp.headerHeight, 36);
      assert.equal(insp.controlSize, 28);
      assert.ok(
        contrast(insp.propertyLabelColor, insp.cardBackgroundColor) >= minText,
        `${label} [${surface}] Inspector propertyLabel below ${minText}`,
      );
      for (const [toneName, fg] of Object.entries(insp.propertyValueColors)) {
        assert.ok(
          contrast(fg, insp.cardBackgroundColor) >= minText,
          `${label} [${surface}] Inspector value(${toneName}) below ${minText}`,
        );
      }

      // 8. AgentActivity across all 5 statuses
      for (const status of ALL_ACTIVITY_STATUSES) {
        const act = resolveAgentActivityRecipe(theme, { status, surface });
        assert.equal(act.dotSize, 6);
        assert.equal(act.dotRadius, 3);
        assert.ok(
          contrast(act.titleColor, act.backgroundColor) >= minText,
          `${label} [${surface}] AgentActivity(${status}) title below ${minText}`,
        );
        assert.ok(
          contrast(act.detailColor, act.backgroundColor) >= minText,
          `${label} [${surface}] AgentActivity(${status}) detail below ${minText}`,
        );
        assert.ok(
          contrast(act.statusLabelColor, act.backgroundColor) >= minText,
          `${label} [${surface}] AgentActivity(${status}) statusLabel below ${minText}`,
        );
        assert.ok(
          contrast(act.iconColor, act.backgroundColor) >= minUi,
          `${label} [${surface}] AgentActivity(${status}) icon below ${minUi}`,
        );
      }
    }
  }
});

test('mixed dark-sidebar (#333333 and #101010 canvas on Paper Light) passes WCAG contrast on all patterns', () => {
  for (const sidebarHex of ['#333333', '#101010']) {
    const mixedPaperLook = {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: {
          ...presetLooks.paper.cssVars.light,
          card: sidebarHex,
        },
      },
    };

    for (const highContrast of [false, true]) {
      const minText = highContrast ? 7.0 : 4.5;
      const minUi = highContrast ? 4.5 : 3.0;
      const theme = resolveTheme({
        look: mixedPaperLook,
        environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
        accessibility: { highContrast },
      });
      assert.equal(theme.surfaces.canvas.background, sidebarHex);

      const palette = resolvePatternSurfacePalette(theme, 'canvas');
      assert.ok(contrast(palette.textColor, sidebarHex) >= minText);
      assert.ok(contrast(palette.mutedColor, sidebarHex) >= minText);

      const dirty = resolveSettingsDirtyBarRecipe(theme, 'canvas');
      assert.ok(contrast(dirty.titleColor, dirty.backgroundColor) >= minText);
      assert.ok(contrast(dirty.detailColor, dirty.backgroundColor) >= minText);

      for (const selected of [false, true]) {
        const opt = resolveChoiceOptionRecipe(theme, { surface: 'canvas', selected });
        for (const bg of [
          opt.backgroundColor,
          opt.hoverBackgroundColor,
          opt.pressBackgroundColor,
        ]) {
          assert.ok(contrast(opt.titleColor, bg) >= minText);
          assert.ok(contrast(opt.descriptionColor, bg) >= minText);
        }
      }

      const undo = resolveUndoBarRecipe(theme, 'canvas');
      assert.ok(contrast(undo.messageColor, undo.backgroundColor) >= minText);

      const prog = resolveAsyncProgressRecipe(theme, 'canvas', 'running');
      assert.ok(contrast(prog.fillColor, prog.trackColor) >= minUi);

      const insp = resolveInspectorRecipe(theme, 'canvas');
      assert.ok(contrast(insp.propertyLabelColor, insp.cardBackgroundColor) >= minText);
      for (const fg of Object.values(insp.propertyValueColors)) {
        assert.ok(contrast(fg, sidebarHex) >= minText);
        assert.ok(contrast(fg, insp.cardBackgroundColor) >= minText);
      }

      for (const status of ALL_ACTIVITY_STATUSES) {
        const act = resolveAgentActivityRecipe(theme, { status, surface: 'canvas' });
        assert.ok(contrast(act.titleColor, act.backgroundColor) >= minText);
        assert.ok(contrast(act.detailColor, act.backgroundColor) >= minText);
        assert.ok(contrast(act.statusLabelColor, act.backgroundColor) >= minText);
        assert.ok(contrast(act.iconColor, act.backgroundColor) >= minUi);
      }
    }
  }
});

test('P1-1: createSettingsController guards concurrent save, mid-flight edits, confirmLeave, and instant syncCommitted', async () => {
  // 1. Concurrent save() + mid-flight draft edit must NOT clobber newer user edits
  let resolveSave = null;
  let saveCalls = 0;
  const draftCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'v1',
    onSave: async () => {
      saveCalls++;
      await new Promise((res) => {
        resolveSave = res;
      });
    },
  });

  await draftCtrl.update('v2');
  const firstSave = draftCtrl.save();
  // Concurrent save while in flight is rejected deterministically without re-entering onSave.
  assert.equal(await draftCtrl.save(), false);
  assert.equal(saveCalls, 1);

  // User continues editing draft to 'v3' while 'v2' save is still in flight.
  await draftCtrl.update('v3');
  assert.equal(draftCtrl.snapshot().value, 'v3');
  assert.equal(draftCtrl.snapshot().dirty, true);

  resolveSave();
  assert.equal(await firstSave, true);
  assert.equal(draftCtrl.snapshot().committed, 'v2');
  assert.equal(draftCtrl.snapshot().value, 'v3', 'newer mid-flight draft edit must be preserved');
  assert.equal(draftCtrl.snapshot().dirty, true, 'must stay dirty because v3 != committed v2');
  assert.equal(draftCtrl.snapshot().saving, false);

  // 2. confirmLeave() while save() is in flight aborts stale settle and clears saving
  let rejectStaleSave = null;
  let leftCount = 0;
  const leaveCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'initial',
    onSave: async () => {
      await new Promise((_, rej) => {
        rejectStaleSave = () => rej(new Error('stale failure after leave'));
      });
    },
  });
  await leaveCtrl.update('edited');
  assert.equal(
    leaveCtrl.requestLeave(() => leftCount++),
    false,
  );
  const inFlightSave = leaveCtrl.save();
  assert.equal(leaveCtrl.snapshot().saving, true);

  leaveCtrl.confirmLeave();
  assert.equal(leftCount, 1);
  assert.equal(leaveCtrl.snapshot().saving, false);
  assert.equal(leaveCtrl.snapshot().value, 'initial');
  assert.equal(leaveCtrl.snapshot().leavePromptOpen, false);

  // Settling the stale save MUST NOT re-pollute error/rolledBack/value
  rejectStaleSave();
  assert.equal(await inFlightSave, false);
  assert.equal(leaveCtrl.snapshot().error, null);
  assert.equal(leaveCtrl.snapshot().rolledBack, false);
  assert.equal(leaveCtrl.snapshot().value, 'initial');
  assert.equal(leaveCtrl.snapshot().committed, 'initial');

  // 3. saveAndLeave() must not navigate away if user edited draft while save was in flight
  let resolveLeaveSave = null;
  let navigated = 0;
  const salCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'a',
    onSave: async () => {
      await new Promise((res) => {
        resolveLeaveSave = res;
      });
    },
  });
  await salCtrl.update('b');
  salCtrl.requestLeave(() => navigated++);
  const salPromise = salCtrl.saveAndLeave();
  await salCtrl.update('c');
  resolveLeaveSave();
  assert.equal(await salPromise, false);
  assert.equal(navigated, 0);
  assert.equal(salCtrl.snapshot().value, 'c');
  assert.equal(salCtrl.snapshot().committed, 'b');
  assert.equal(salCtrl.snapshot().dirty, true);

  // 4. instant mode syncCommitted() invalidates in-flight optimistic update so failure never rolls back to stale value
  let rejectOptimistic = null;
  const instantCtrl = createSettingsController({
    mode: 'instant',
    initialValue: 'server-v1',
    onApply: async () => {
      await new Promise((_, rej) => {
        rejectOptimistic = () => rej(new Error('old optimistic failure'));
      });
    },
  });
  const pendingApply = instantCtrl.update('optimistic-v2');
  assert.equal(instantCtrl.snapshot().saving, true);
  assert.equal(instantCtrl.snapshot().value, 'optimistic-v2');

  // External authoritative update arrives while optimistic request is in flight.
  instantCtrl.syncCommitted('server-v3');
  assert.equal(instantCtrl.snapshot().committed, 'server-v3');
  assert.equal(instantCtrl.snapshot().value, 'server-v3');
  assert.equal(instantCtrl.snapshot().saving, false);

  // Old optimistic request rejects later -> MUST NOT roll back to 'server-v1' or surface error.
  rejectOptimistic();
  assert.equal(await pendingApply, false);
  assert.equal(instantCtrl.snapshot().committed, 'server-v3');
  assert.equal(instantCtrl.snapshot().value, 'server-v3');
  assert.equal(instantCtrl.snapshot().error, null);
  assert.equal(instantCtrl.snapshot().rolledBack, false);
});

test('P1-4: createDestructiveActionController.dispose() blocks post-unmount undo timers and callbacks', async () => {
  const clock = createManualClock();
  let resolveExec = null;
  let commitCount = 0;
  let changeCount = 0;
  let scheduledTimers = 0;

  const ctrl = createDestructiveActionController({
    path: 'undo',
    undoDurationMs: 4000,
    schedule: (fn, ms) => {
      scheduledTimers++;
      return clock.schedule(fn, ms);
    },
    cancel: clock.cancel,
    onExecute: async () => {
      await new Promise((res) => {
        resolveExec = res;
      });
    },
    onCommit: () => {
      commitCount++;
    },
    onChange: () => {
      changeCount++;
    },
  });

  const triggerPromise = ctrl.trigger();
  const changesBeforeDispose = changeCount;
  // Component unmounts while onExecute is still awaiting.
  ctrl.dispose();

  resolveExec();
  assert.equal(await triggerPromise, false);
  assert.equal(scheduledTimers, 0, 'dispose() must prevent scheduling a new undo timer');
  assert.equal(changeCount, changesBeforeDispose, 'dispose() must suppress post-unmount emits');

  clock.advance(10000);
  assert.equal(commitCount, 0, 'dispose() must prevent onCommit firing after unmount');
});

test('P1-3 & P2-7: StatusDot, Divider, and primary Button on mixed dark canvas (#333333 & #101010) meet WCAG & contrast hygiene', () => {
  const ALL_DOT_TONES = ['muted', 'accent', 'success', 'warning', 'danger'];
  for (const sidebarHex of ['#333333', '#101010']) {
    const mixedPaperLook = {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: {
          ...presetLooks.paper.cssVars.light,
          card: sidebarHex,
        },
      },
    };
    for (const highContrast of [false, true]) {
      const minUi = highContrast ? 4.5 : 3.0;
      const theme = resolveTheme({
        look: mixedPaperLook,
        environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
        accessibility: { highContrast },
      });

      // Every StatusDot tone must achieve >= 3.0:1 (>= 4.5:1 HC) on dark canvas.
      for (const tone of ALL_DOT_TONES) {
        const dotColor = resolveStatusDotColor(theme, tone, 'canvas');
        const ratio = contrast(dotColor, sidebarHex);
        assert.ok(
          ratio >= minUi,
          `StatusDot(${tone}) on ${sidebarHex} (hc=${highContrast}) below ${minUi}: ${ratio.toFixed(2)}`,
        );
      }

      // AgentActivityRecipe.dotColor must achieve >= 3.0:1 against its actual tinted card fill.
      for (const status of ALL_ACTIVITY_STATUSES) {
        const act = resolveAgentActivityRecipe(theme, { status, surface: 'canvas' });
        const ratio = contrast(act.dotColor, act.backgroundColor);
        assert.ok(
          ratio >= minUi,
          `AgentActivity(${status}).dotColor on ${sidebarHex} (hc=${highContrast}) below ${minUi}: ${ratio.toFixed(2)}`,
        );
      }

      // Canvas divider must be subtle (not glaring light-theme #e5ddcc at 13.5:1).
      const softDivider = resolveDividerColor(theme, { surface: 'canvas', strong: false });
      assert.ok(
        contrast(softDivider, sidebarHex) < 3.0,
        `Canvas soft Divider on ${sidebarHex} is too harsh: ${contrast(softDivider, sidebarHex).toFixed(2)}`,
      );

      // Opposite-polarity dark mixed canvas derives a high-contrast light primary fill + dark text.
      const minText = highContrast ? 7.0 : 4.5;
      for (const backing of [sidebarHex, '#464646']) {
        const primaryCanvas = resolveButtonRecipe(theme, {
          emphasis: 'primary',
          tone: 'neutral',
          surface: 'canvas',
          backdrop: backing,
        });
        assert.ok(
          contrast(primaryCanvas.backgroundColor, backing) >= minUi,
          `Primary canvas fill on ${backing} (hc=${highContrast}) below ${minUi}: ${contrast(primaryCanvas.backgroundColor, backing).toFixed(2)}`,
        );
        for (const [stateName, bg] of [
          ['rest', primaryCanvas.backgroundColor],
          ['hover', primaryCanvas.hoverBackgroundColor],
          ['press', primaryCanvas.pressBackgroundColor],
        ]) {
          assert.ok(
            contrast(primaryCanvas.foregroundColor, bg) >= minText,
            `Primary canvas ${stateName} text on ${backing} (hc=${highContrast}) below ${minText}: ${contrast(primaryCanvas.foregroundColor, bg).toFixed(2)}`,
          );
        }
      }

      // Pill on dark canvas passes WCAG across all tones and selected states.
      for (const tone of ['neutral', 'accent', 'success', 'warning', 'danger']) {
        for (const selected of [false, true]) {
          const pill = resolvePillRecipe(theme, { tone, selected, surface: 'canvas' });
          for (const [stateName, bg] of [
            ['rest', pill.backgroundColor],
            ['hover', pill.hoverBackgroundColor],
            ['press', pill.pressBackgroundColor],
          ]) {
            assert.ok(
              contrast(pill.foregroundColor, bg) >= minText,
              `Canvas Pill(${tone}, selected=${selected}) ${stateName} on ${sidebarHex} below ${minText}: ${contrast(pill.foregroundColor, bg).toFixed(2)}`,
            );
          }
          assert.ok(
            contrast(pill.dotColor, pill.backgroundColor) >= minUi,
            `Canvas Pill(${tone}) dot on ${sidebarHex} below ${minUi}`,
          );
        }
      }
    }
  }
});

test('R1/R2 Settings immediate serialized write queue, cancelLeave while saving, undo double-trigger, Async dismissError, and concentric optionRadius', async () => {
  // Serialized instant writes: at most one onApply in flight at a time while UI stays optimistic.
  const pending = {};
  const callLog = [];
  let inFlightCount = 0;
  let maxConcurrency = 0;
  const immCtrl = createSettingsController({
    mode: 'instant',
    initialValue: 'A',
    onApply: async (next, previous) => {
      inFlightCount++;
      maxConcurrency = Math.max(maxConcurrency, inFlightCount);
      callLog.push({ next, previous });
      try {
        await new Promise((res, rej) => {
          pending[next] = { res, rej };
        });
      } finally {
        inFlightCount--;
      }
    },
  });

  // (a) update(B) in flight while update(C) arrives: UI optimistically shows C,
  //     but onApply(C) strictly waits until onApply(B) completes.
  const pB = immCtrl.update('B');
  const pC = immCtrl.update('C');
  assert.equal(immCtrl.snapshot().value, 'C');
  assert.equal(immCtrl.snapshot().saving, true);
  assert.equal(callLog.length, 1);
  assert.deepEqual(callLog[0], { next: 'B', previous: 'A' });
  assert.equal(pending.C, undefined);

  // (b) B resolves -> committed advances to B and onApply(C, B) starts; C rejects -> rolls back to B (not stale A).
  pending.B.res();
  assert.equal(await pB, true);
  assert.equal(immCtrl.snapshot().committed, 'B');
  assert.equal(immCtrl.snapshot().value, 'C');
  assert.equal(immCtrl.snapshot().saving, true);
  assert.equal(callLog.length, 2);
  assert.deepEqual(callLog[1], { next: 'C', previous: 'B' });

  pending.C.rej(new Error('C failed'));
  assert.equal(await pC, false);
  assert.equal(immCtrl.snapshot().committed, 'B');
  assert.equal(immCtrl.snapshot().value, 'B');
  assert.equal(immCtrl.snapshot().saving, false);
  assert.equal(immCtrl.snapshot().rolledBack, true);

  // (c) Intermediate updates coalesce: D starts immediately, E is superseded by F, only D then F run.
  const pD = immCtrl.update('D');
  const pE = immCtrl.update('E');
  const pF = immCtrl.update('F');
  assert.equal(await pE, false);
  assert.equal(immCtrl.snapshot().value, 'F');
  assert.equal(callLog.length, 3);
  pending.D.res();
  assert.equal(await pD, true);
  assert.equal(callLog.length, 4);
  assert.deepEqual(callLog[3], { next: 'F', previous: 'D' });
  pending.F.res();
  assert.equal(await pF, true);
  assert.equal(immCtrl.snapshot().committed, 'F');
  assert.equal(immCtrl.snapshot().value, 'F');

  // (d) Earlier write fails while a newer value is queued -> controller flushes the newer intent cleanly.
  const pG = immCtrl.update('G');
  const pH = immCtrl.update('H');
  pending.G.rej(new Error('G transient failure'));
  assert.equal(await pG, false);
  assert.equal(immCtrl.snapshot().committed, 'F');
  assert.equal(immCtrl.snapshot().value, 'H');
  assert.deepEqual(callLog[5], { next: 'H', previous: 'F' });
  pending.H.res();
  assert.equal(await pH, true);
  assert.equal(immCtrl.snapshot().committed, 'H');
  assert.equal(immCtrl.snapshot().value, 'H');

  // (e) syncCommitted mid-flight cancels queued follow-up and ignores stale in-flight settlement.
  const pI = immCtrl.update('I');
  const pJ = immCtrl.update('J');
  immCtrl.syncCommitted('X');
  assert.equal(await pJ, false);
  assert.equal(immCtrl.snapshot().committed, 'X');
  assert.equal(immCtrl.snapshot().value, 'X');
  assert.equal(immCtrl.snapshot().saving, false);
  pending.I.res();
  assert.equal(await pI, false);
  assert.equal(immCtrl.snapshot().committed, 'X');
  assert.equal(immCtrl.snapshot().value, 'X');
  assert.equal(pending.J, undefined);
  assert.equal(maxConcurrency, 1);

  // (f) ChoiceApproval optionRadius never exceeds containerRadius across all 36 themes (no Paper inversion).
  for (const { label, theme } of allThemeMatrix()) {
    const containerRadius = resolveThemeCornerRadius(theme, { kind: 'group' });
    const opt = resolveChoiceOptionRecipe(theme, { surface: 'panel', selected: false });
    assert.ok(
      opt.borderRadius <= containerRadius,
      `ChoiceApproval optionRadius (${opt.borderRadius}) must not exceed containerRadius (${containerRadius}) for ${label}`,
    );
  }

  // Blocking 4: cancelLeave() is ignored while saveAndLeave() is in flight
  let resolveSaveLeave = null;
  let left = 0;
  const draftCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'x',
    onSave: async () => {
      await new Promise((res) => {
        resolveSaveLeave = res;
      });
    },
  });
  await draftCtrl.update('y');
  draftCtrl.requestLeave(() => left++);
  const sal = draftCtrl.saveAndLeave();
  assert.equal(draftCtrl.snapshot().saving, true);
  draftCtrl.cancelLeave();
  assert.equal(
    draftCtrl.snapshot().leavePromptOpen,
    true,
    'cancelLeave() must be blocked while saving is in flight',
  );
  resolveSaveLeave();
  assert.equal(await sal, true);
  assert.equal(left, 1);

  // Blocking 2: undo trigger() blocks re-triggering while undoOpen is pending
  const clock = createManualClock();
  let execCount = 0;
  let commitCount = 0;
  const undoCtrl = createDestructiveActionController({
    path: 'undo',
    undoDurationMs: 3000,
    schedule: clock.schedule,
    cancel: clock.cancel,
    onExecute: () => {
      execCount++;
    },
    onUndo: () => {},
    onCommit: () => {
      commitCount++;
    },
  });
  assert.equal(await undoCtrl.trigger(), true);
  assert.equal(undoCtrl.snapshot().undoOpen, true);
  assert.equal(await undoCtrl.trigger(), false, 're-trigger while undoOpen must be rejected');
  assert.equal(execCount, 1);
  clock.advance(3000);
  assert.equal(commitCount, 1);
  assert.equal(undoCtrl.snapshot().undoOpen, false);
  // Once settled, triggering again works normally
  assert.equal(await undoCtrl.trigger(), true);
  assert.equal(execCount, 2);
  undoCtrl.dispose();

  // Non-blocking 1: dismissError() clears progress & statusMessage; trackSpinner: false schedules 0 timers
  let scheduled = 0;
  const asyncCtrl = createAsyncActionController({
    trackSpinner: false,
    schedule: (fn, ms) => {
      scheduled++;
      return clock.schedule(fn, ms);
    },
    cancel: clock.cancel,
    action: async (reporter) => {
      reporter.setProgress(0.68, 'Uploading…');
      throw new Error('503');
    },
  });
  assert.equal(await asyncCtrl.run(), false);
  assert.equal(scheduled, 0, 'trackSpinner: false must not duplicate delayed spinner timers');
  assert.equal(asyncCtrl.snapshot().progress, 0.68);
  assert.equal(asyncCtrl.snapshot().statusMessage, 'Uploading…');
  asyncCtrl.dismissError();
  assert.equal(asyncCtrl.snapshot().status, 'idle');
  assert.equal(asyncCtrl.snapshot().error, null);
  assert.equal(asyncCtrl.snapshot().progress, null);
  assert.equal(asyncCtrl.snapshot().statusMessage, null);
  asyncCtrl.dispose();
});

test('R1 Blocking 6: AgentActivity tinted card nested actions + ChoiceApproval/Inspector surface alignment pass WCAG across all 36 themes', () => {
  const matrix = allThemeMatrix();
  for (const { label, theme, highContrast } of matrix) {
    const minText = highContrast ? 7.0 : 4.5;

    // 1. AgentActivity nested actions against actual tinted card background (including quiet/subtle danger on Paper Dark sheet)
    for (const surface of ALL_SURFACES) {
      for (const status of ALL_ACTIVITY_STATUSES) {
        const act = resolveAgentActivityRecipe(theme, { status, surface });
        const ctrlSurface =
          surface === 'canvas' ? 'canvas' : surface === 'group' ? 'group' : 'panel';
        for (const emphasis of ['primary', 'default', 'subtle', 'quiet', 'bare']) {
          for (const tone of ['neutral', 'danger']) {
            const btn = resolveButtonRecipe(theme, {
              emphasis,
              tone,
              surface: ctrlSurface,
              backdrop: act.backgroundColor,
            });
            const states =
              emphasis === 'bare'
                ? [['rest', act.backgroundColor]]
                : (emphasis === 'primary' || emphasis === 'default') &&
                    tone === 'neutral' &&
                    highContrast
                  ? [['rest', resolveOpaqueLayer(btn.backgroundColor, act.backgroundColor)]]
                  : [
                      ['rest', resolveOpaqueLayer(btn.backgroundColor, act.backgroundColor)],
                      ['hover', resolveOpaqueLayer(btn.hoverBackgroundColor, act.backgroundColor)],
                      ['press', resolveOpaqueLayer(btn.pressBackgroundColor, act.backgroundColor)],
                    ];
            const required =
              emphasis === 'primary' && tone === 'neutral' && surface !== 'canvas' ? 4.5 : minText;
            for (const [stateName, bg] of states) {
              const ratio = contrast(btn.foregroundColor, bg);
              assert.ok(
                ratio >= required,
                `${label} [${surface}] AgentActivity(${status}) action ${emphasis}+${tone} ${stateName} below ${required}: ${ratio.toFixed(2)}`,
              );
            }
          }
        }
      }

      // 2. InspectorPattern sectionSurface matches cardBackgroundColor on non-canvas surfaces
      const insp = resolveInspectorRecipe(theme, surface);
      if (surface !== 'canvas') {
        assert.equal(
          insp.cardBackgroundColor,
          theme.surfaces[insp.sectionSurface].background,
          `${label} [${surface}] Inspector cardBackgroundColor must match rendered sectionSurface`,
        );
      }

      // 3. ChoiceApprovalPattern unselected option steps cleanly off container surface on GUI themes
      const containerSurface = resolveChoiceContainerSurface(surface);
      const opt = resolveChoiceOptionRecipe(theme, { surface, selected: false });
      assert.ok(
        contrast(opt.titleColor, opt.backgroundColor) >= minText,
        `${label} [${surface}] ChoiceOption on ${containerSurface} title below ${minText}`,
      );
    }
  }
});

test('P2-1 & P2-3: tracker policyOverride + onOwnerChange and resolveNextChoiceIndex from -1 with ArrowUp', () => {
  let ownerChanges = 0;
  let violations = 0;
  const strictTracker = createPrimaryCtaTracker({
    pattern: 'ChoiceApprovalPattern',
    policy: 'throw',
    onViolation: () => violations++,
    onOwnerChange: () => ownerChanges++,
  });
  strictTracker.claim('bar-1', 'Primary', 'primary');
  // Explicit local 'demote' override must NOT throw even under a 'throw' scope.
  assert.doesNotThrow(() => {
    const claim = strictTracker.claim('bar-2', 'Second', 'primary', 'demote');
    assert.equal(claim.allowed, false);
    assert.equal(claim.effectiveEmphasis, 'default');
  });
  assert.equal(violations, 1);
  strictTracker.release('bar-1');
  assert.equal(ownerChanges, 1);
  assert.equal(strictTracker.owner(), null);

  // resolveNextChoiceIndex starting from -1: ArrowUp -> last enabled, ArrowDown -> first enabled.
  const opts = [{ disabled: false }, { disabled: false }, { disabled: false }];
  assert.equal(resolveNextChoiceIndex(opts, -1, 'ArrowUp'), 2);
  assert.equal(resolveNextChoiceIndex(opts, -1, 'ArrowDown'), 0);
  const trailingDisabled = [{ disabled: false }, { disabled: false }, { disabled: true }];
  assert.equal(resolveNextChoiceIndex(trailingDisabled, -1, 'ArrowUp'), 1);
});

test('reducedMotion disables AgentActivity pulse and terminal mode flattens progress/skeleton radii', () => {
  const reduced = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { reducedMotion: true },
  });
  assert.equal(resolveAgentActivityRecipe(reduced, { status: 'running' }).pulse, false);

  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });
  assert.equal(resolveAgentActivityRecipe(term, { status: 'running' }).pulse, false);
  assert.equal(resolveAsyncProgressRecipe(term, 'panel', 'running').trackRadius, 0);
  assert.equal(resolveCollectionRecipe(term, 'panel').skeletonBarRadius, 0);
});
