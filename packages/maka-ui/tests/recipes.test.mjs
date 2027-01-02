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
import {
  MODAL_RADIUS,
  MODAL_TERMINAL_RADIUS,
  PILL,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  SURFACE_LEVELS,
  capsuleRadius,
  concentricRadius,
  outerConcentricRadius,
  presetLooks,
  resolveCornerRadius,
  resolveTheme,
} from '@maka-agent/ui/tokens';
import {
  resolveControlFocusStyle,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveInteractiveTransition,
  resolveControlStyle,
  resolveComposerFieldStyle,
  resolveFieldBoxStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveReadingTextStyle,
  resolveSegmentedThumbStyle,
  SIDEBAR_SHEET_MIN_CONTRAST,
  resolveComposerToolbarControlStyle,
  resolveFloatingElevation,
  resolveHeaderControlStyle,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveSectionHeaderStyle,
  resolveSelectedRowStyle,
  resolveSheetStyle,
  COMPOSER_CORNER,
  COMPOSER_TRAY_INSET,
  resolveActionFocusStyle,
  resolveChartSeriesColors,
  resolveComposerIconSlotStyle,
  resolveComposerToolbarMetrics,
  resolveComposerTrayStyle,
  resolveControlShadowStyle,
  resolveDisplayTextStyle,
  resolveHoverRevealClass,
  resolveInspectorLayoutTransition,
  resolveInspectorPanelMotion,
  resolveRaisedControlStyle,
  resolveRichTooltipStyle,
  resolveFeedbackSurfaceRecipe,
  resolveInteractiveSurfaceTextColors,
  resolveSidebarSelectedRowInteractiveColors,
  resolveTopHighlightStyle,
  resolveInputBorderRadius,
  resolveSecondaryTextStyle,
  resolveSidebarLabelStyle,
  resolveSidebarSelectedRowStyle,
  resolveTitleTextStyle,
  sidebarSelectedUsesSheet,
  DISCLOSURE_GAP,
  DISCLOSURE_LEADING_SLOT,
  resolveDisclosureContentInset,
  resolveDisclosureInset,
  resolveDisclosureTitleStyle,
  resolveInsetPanelShadow,
  resolveReadingMotion,
  resolveToolbarControlStyle,
  resolveViewSegmentRecipe,
} from '../src/components/recipes.ts';

test('7-level surface hierarchy defines fills, borders, elevations, foregrounds, and state layers cleanly', () => {
  const light = resolveTheme({ look: null, environment: { systemColorScheme: 'light' } });
  const dark = resolveTheme({ look: null, environment: { systemColorScheme: 'dark' } });
  assert.deepEqual(Object.keys(light.surfaces), [...SURFACE_LEVELS]);
  assert.deepEqual(Object.keys(dark.surfaces), [...SURFACE_LEVELS]);

  assert.equal(light.surfaces.canvas.elevation, 0);
  assert.equal(light.surfaces.panel.elevation, 0);
  assert.equal(light.surfaces.group.elevation, 0);
  assert.equal(light.surfaces.sheet.elevation, 0);
  assert.equal(light.surfaces.inline.elevation, 0);
  assert.equal(light.surfaces.floating.elevation, 2);
  assert.equal(light.surfaces.modal.elevation, 3);

  assert.equal(light.surfaces.panel.boxShadow, null);
  assert.ok(light.surfaces.floating.boxShadow !== null);
  assert.ok(light.surfaces.modal.boxShadow !== null);
  assert.notEqual(light.surfaces.floating.boxShadow, light.surfaces.modal.boxShadow);

  // Dark sheets step above panel while light sheets sit flush on panel with soft border.
  assert.equal(light.surfaces.sheet.background, light.colors.background);
  assert.equal(dark.surfaces.sheet.background, dark.colors.surface);
  assert.equal(light.surfaces.inline.background, light.colors.surface);
  assert.equal(dark.surfaces.inline.background, dark.colors.raised);

  // Filled button states use OKLab blending distinct from rest background.
  assert.notEqual(light.surfaces.group.filledStates.press, light.surfaces.group.background);
  assert.notEqual(dark.surfaces.inline.filledStates.press, dark.surfaces.inline.background);

  // Flat looks omit top highlights while retaining floating drop shadows.
  const paper = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light' },
  });
  assert.equal(paper.surfaces.floating.topHighlight, null);
  assert.ok(paper.surfaces.floating.boxShadow !== null);
});

test('geometry-aware concentric radius derivation supports Morandi floating, modal, progress bars, and arbitrary insets', () => {
  // Morandi floating outer radius = 18, row radius = 12; with 4pt padding concentric inner radius = 14.
  const morandiFloating = resolveCornerRadius(presetLooks.morandi, { kind: 'floating' });
  const morandiRow = resolveCornerRadius(presetLooks.morandi, { kind: 'row' });
  assert.equal(morandiFloating, 18);
  assert.equal(morandiRow, 12);
  assert.equal(
    resolveCornerRadius(presetLooks.morandi, {
      kind: 'concentric',
      outer: morandiFloating,
      inset: 4,
    }),
    14,
  );

  // Modal dialog radius aligns with ModalDialog.tsx (24 desktop, 12 terminal).
  assert.equal(MODAL_RADIUS, 24);
  assert.equal(MODAL_TERMINAL_RADIUS, 12);
  assert.equal(resolveCornerRadius(presetLooks.default, { kind: 'modal' }), 24);
  assert.equal(resolveCornerRadius(presetLooks.default, { kind: 'modal', terminal: true }), 12);

  // 12pt progress bar naturally resolves to 6pt radius; 6pt status dot to 3pt radius.
  assert.equal(capsuleRadius(12), 6);
  assert.equal(resolveCornerRadius(presetLooks.default, { kind: 'capsule', height: 12 }), 6);
  assert.equal(capsuleRadius(STATUS_DOT_SIZE), STATUS_DOT_RADIUS);

  // Sharp corners remain sharp; pill corners remain pill; arbitrary non-enum radii work freely.
  assert.equal(concentricRadius(0, 4), 0);
  assert.equal(concentricRadius(PILL, 4), PILL);
  assert.equal(concentricRadius(18, 4), 14);
  assert.equal(concentricRadius(10, 12), 0);
  assert.equal(concentricRadius(10, 12, 2), 2);
  assert.equal(outerConcentricRadius(14, 4), 18);
  assert.equal(outerConcentricRadius(0, 4), 0);
  assert.equal(outerConcentricRadius(PILL, 4), PILL);
});

test('status dot recipe enforces 6pt size and 3pt radius across all semantic tones', () => {
  const theme = resolveTheme({
    look: presetLooks.blueprint,
    environment: { systemColorScheme: 'dark' },
  });
  for (const tone of ['accent', 'success', 'warning', 'danger', 'muted']) {
    const dot = theme.geometry.statusDots[tone];
    assert.equal(dot.size, 6);
    assert.equal(dot.radius, 3);
    assert.equal(dot.color, theme.colors[tone]);
  }
});

test('shared focus, disabled, transition, floating, menu-row, and thumb recipes adapt to GUI, terminal, HC, and reducedMotion', () => {
  const gui = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light' },
  });
  const term = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'dark', idiom: 'terminal' },
  });
  const hc = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light' },
    accessibility: { highContrast: true, reducedMotion: true },
  });

  // Focus ring & control focus
  assert.deepEqual(resolveFocusRingStyle(gui), {
    outlineStyle: 'solid',
    outlineWidth: 2,
    outlineColor: gui.states.focusRing,
    outlineOffset: -2,
  });
  assert.deepEqual(resolveFocusRingStyle(term), { backgroundColor: term.colors.raised });
  assert.deepEqual(resolveControlFocusStyle(gui), {
    backgroundColor: gui.states.hover,
    borderColor: gui.colors.accent,
  });
  assert.deepEqual(resolveControlFocusStyle(term), { backgroundColor: term.colors.raised });

  // Disabled & interactive transition
  assert.deepEqual(resolveDisabledStyle(gui), { opacity: 0.5 });
  assert.deepEqual(resolveDisabledStyle(term), { backgroundColor: term.colors.background });
  assert.ok(resolveInteractiveTransition(gui).transition?.includes('colors'));
  assert.deepEqual(resolveInteractiveTransition(term), {});
  assert.deepEqual(resolveInteractiveTransition(hc), {});

  // Floating surface & menu row
  const floatingGui = resolveFloatingSurfaceStyle(gui, { maxWidth: '100%' });
  assert.equal(floatingGui.backgroundColor, gui.surfaces.floating.background);
  assert.equal(floatingGui.borderRadius, 12);
  assert.equal(floatingGui.maxWidth, '100%');
  assert.ok(floatingGui.boxShadow);
  const floatingTerm = resolveFloatingSurfaceStyle(term);
  assert.equal(floatingTerm.borderRadius, 0);
  assert.equal(floatingTerm.boxShadow, undefined);

  const rowGui = resolveMenuRowStyle(gui);
  assert.equal(rowGui.paddingVertical, 6);
  assert.equal(rowGui.borderRadius, 8);
  const rowTerm = resolveMenuRowStyle(term);
  assert.equal(rowTerm.paddingVertical, 8);
  assert.equal(rowTerm.borderRadius, 0);

  // Segmented thumb
  const thumbHc = resolveSegmentedThumbStyle(hc);
  assert.equal(thumbHc.backgroundColor, hc.surfaces.sheet.background);
  assert.equal(thumbHc.borderWidth, hc.geometry.lineWidth);
  assert.equal(thumbHc.borderColor, hc.colors.line);

  // Wave 4 shared control geometry & surface-aware selected row recipes
  const ctrlDesktop = resolveControlStyle(gui);
  assert.equal(ctrlDesktop.minHeight, 32);
  assert.equal(ctrlDesktop.paddingHorizontal, 10);
  assert.equal(ctrlDesktop.paddingVertical, 6);
  assert.equal(ctrlDesktop.borderRadius > 0, true);
  const ctrlTouch = resolveControlStyle(gui, { touch: true, radius: 8 });
  assert.equal(ctrlTouch.minHeight, 36);
  assert.equal(ctrlTouch.borderRadius, 8);
  const ctrlTerm = resolveControlStyle(term);
  assert.equal(ctrlTerm.paddingVertical, 8);
  assert.equal(ctrlTerm.borderRadius, 0);

  assert.equal(
    resolveSelectedRowStyle(gui, 'panel').backgroundColor,
    gui.surfaces.panel.states.selected,
  );
  assert.equal(
    resolveSelectedRowStyle(gui, 'canvas').backgroundColor,
    gui.surfaces.canvas.states.selected,
  );
  assert.equal(
    resolveSelectedRowStyle(gui, 'inline').backgroundColor,
    gui.surfaces.inline.states.selected,
  );
  assert.equal(resolveSelectedRowStyle(term, 'panel').backgroundColor, term.colors.raised);

  // Wave 5 shared sheet surface recipe (resolveSheetStyle)
  const sheetGui = resolveSheetStyle(gui);
  assert.equal(sheetGui.backgroundColor, gui.surfaces.sheet.background);
  assert.equal(sheetGui.borderColor, gui.colors.lineSoft);
  assert.equal(sheetGui.borderWidth, gui.geometry.lineWidth);
  assert.equal(sheetGui.borderRadius, 12);
  assert.equal(sheetGui.boxShadow, undefined);

  const sheetCustomRadius = resolveSheetStyle(gui, { radius: 10 });
  assert.equal(sheetCustomRadius.borderRadius, 10);

  const sheetLifted = resolveSheetStyle(gui, { radius: 12, lifted: true });
  assert.equal(typeof sheetLifted.boxShadow, 'string');
  assert.ok(sheetLifted.boxShadow.length > 0);

  const sheetTerm = resolveSheetStyle(term, { radius: 12, lifted: true });
  assert.equal(sheetTerm.backgroundColor, term.surfaces.sheet.background);
  assert.equal(sheetTerm.borderRadius, 0);
  assert.equal(sheetTerm.boxShadow, undefined);

  // Wave 6 shared recipes: menu separator, field box, reading text, composer field
  const sep = resolveMenuSeparatorStyle(gui);
  assert.equal(sep.height, 1);
  assert.equal(sep.backgroundColor, gui.colors.lineSoft);
  assert.equal(sep.marginVertical, 4);
  assert.equal(sep.marginHorizontal, 8);

  const fieldGui = resolveFieldBoxStyle(gui);
  assert.equal(fieldGui.borderWidth, gui.geometry.lineWidth);
  assert.equal(fieldGui.borderColor, gui.colors.line);
  assert.equal(fieldGui.backgroundColor, gui.colors.background);
  assert.deepEqual(resolveFieldBoxStyle(term), {});

  const readingStd = resolveReadingTextStyle(gui, { chatLineSpacing: 'standard' });
  assert.equal(readingStd.fontSize, 14);
  assert.equal(readingStd.lineHeight, 22.4);
  assert.equal(readingStd.fontWeight, '400');
  const readingCompact = resolveReadingTextStyle(gui, { chatLineSpacing: 'compact' });
  assert.equal(readingCompact.lineHeight, 20);
  const readingNoTrack = resolveReadingTextStyle(gui, {
    chatLineSpacing: 'standard',
    includeLetterSpacing: false,
  });
  assert.equal(readingNoTrack.letterSpacing, undefined);
  const readingTerm = resolveReadingTextStyle(term);
  assert.equal(readingTerm.fontSize, 14);
  assert.equal(readingTerm.lineHeight, 16);

  const compRest = resolveComposerFieldStyle(gui, { focused: false, standalone: true });
  assert.equal(compRest.backgroundColor, gui.surfaces.sheet.background);
  assert.equal(compRest.borderColor, gui.colors.lineSoft);
  const compFocused = resolveComposerFieldStyle(gui, { focused: true, standalone: false });
  assert.equal(compFocused.borderColor, gui.states.focusRing);
  const compHcNested = resolveComposerFieldStyle(hc, { focused: false, standalone: false });
  assert.equal(compHcNested.borderColor, 'transparent');
  const compTerm = resolveComposerFieldStyle(term, { focused: false, standalone: true });
  assert.equal(compTerm.boxShadow, undefined);
});

test('Wave 7 pure recipes support terminal zero-shadow degradation, HC borders, and zero bare hex', () => {
  const gui = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const dark = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  const hc = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const paperDarkSidebar = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  assert.equal(paperDarkSidebar.surfaces.canvas.background.toLowerCase(), '#101010');
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });

  assert.equal(SIDEBAR_SHEET_MIN_CONTRAST, 1.07);
  assert.equal(sidebarSelectedUsesSheet(term), false);
  assert.equal(sidebarSelectedUsesSheet(paperDarkSidebar), true);

  const sbTerm = resolveSidebarSelectedRowStyle(term);
  assert.deepEqual(sbTerm, { backgroundColor: term.colors.raised });
  assert.equal(sbTerm.boxShadow, undefined);

  const sbPaperDark = resolveSidebarSelectedRowStyle(paperDarkSidebar);
  assert.equal(sbPaperDark.backgroundColor, paperDarkSidebar.surfaces.sheet.background);
  assert.ok(sbPaperDark.boxShadow);

  const sbHc = resolveSidebarSelectedRowStyle(hc);
  assert.equal(sbHc.borderWidth, hc.geometry.lineWidth);
  assert.equal(sbHc.borderColor, hc.colors.line);

  const sbDark = resolveSidebarSelectedRowStyle(dark);
  assert.ok(sbDark.backgroundColor.startsWith('#'));

  const toolbarGui = resolveComposerToolbarControlStyle(gui);
  assert.equal(toolbarGui.height, 28);
  assert.equal(toolbarGui.paddingHorizontal, 6);
  const toolbarTouch = resolveComposerToolbarControlStyle(gui, { touch: true });
  assert.equal(toolbarTouch.height, 36);
  const toolbarTerm = resolveComposerToolbarControlStyle(term);
  assert.equal(toolbarTerm.borderRadius, 0);
  assert.equal(toolbarTerm.paddingHorizontal, 12);

  const headerGui = resolveHeaderControlStyle(gui);
  assert.equal(headerGui.height, 28);
  assert.equal(headerGui.paddingHorizontal, 8);
  const headerTerm = resolveHeaderControlStyle(term);
  assert.equal(headerTerm.borderRadius, 0);

  const menuLbl = resolveMenuLabelStyle(gui);
  assert.equal(menuLbl.paddingHorizontal, 8);
  assert.equal(menuLbl.paddingTop, 8);
  assert.equal(menuLbl.paddingBottom, 4);

  const secHdr = resolveSectionHeaderStyle(gui, 'group');
  assert.equal(secHdr.fontSize, 12);
  assert.ok(secHdr.color.startsWith('#'));

  assert.equal(resolveMenuDetailTextStyle(gui).lineHeight, 18);
  assert.equal(resolveMenuDetailTextStyle(term).lineHeight, 16);

  assert.ok(resolveFloatingElevation(gui));
  assert.equal(resolveFloatingElevation(term), undefined);
});

test('Wave 8 pure recipes handle desktop, touch, high-contrast, and terminal degradation', () => {
  const gui = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const hc = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });

  const actionGui = resolveActionFocusStyle(gui);
  assert.equal(actionGui.outlineStyle, 'solid');
  assert.equal(actionGui.outlineWidth, 2);
  assert.equal(actionGui.outlineOffset, 2);
  assert.equal(actionGui.outlineColor, gui.states.focusRing);
  const actionHc = resolveActionFocusStyle(hc);
  assert.equal(actionHc.outlineColor, hc.states.focusRing);
  const actionTerm = resolveActionFocusStyle(term);
  assert.deepEqual(actionTerm, { backgroundColor: term.colors.actionHover });

  const sbLabelGui = resolveSidebarLabelStyle(gui);
  assert.equal(sbLabelGui.lineHeight, 18);
  assert.deepEqual(sbLabelGui.transform, [{ translateY: -0.5 }]);
  const sbLabelTerm = resolveSidebarLabelStyle(term);
  assert.equal(sbLabelTerm.lineHeight, 16);
  assert.equal(sbLabelTerm.transform, undefined);

  assert.ok(resolveInputBorderRadius(gui) > 0);
  assert.equal(resolveInputBorderRadius(term), 0);

  assert.equal(resolveTitleTextStyle(gui).lineHeight, 24);
  assert.equal(resolveTitleTextStyle(term).lineHeight, 18);
  assert.equal(resolveSecondaryTextStyle(gui).lineHeight, 20);
  assert.equal(resolveSecondaryTextStyle(term).lineHeight, 16);

  assert.equal(resolveComposerIconSlotStyle(gui).width, 28);
  assert.equal(resolveComposerIconSlotStyle(gui, { touch: true }).width, 34);
  assert.equal(resolveComposerIconSlotStyle(term).width, 32);

  assert.deepEqual(resolveComposerToolbarMetrics(gui), { iconSize: 14, chevronSize: 12 });
  assert.deepEqual(resolveComposerToolbarMetrics(gui, { touch: true }), {
    iconSize: 16,
    chevronSize: 12,
  });
  assert.deepEqual(resolveComposerToolbarMetrics(term), { iconSize: 16, chevronSize: 16 });
});

test('Wave 9 pure recipes support terminal flat fallback, HC borders, reduced motion, and Paper Light dark sidebar isolation', () => {
  const gui = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const dark = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  const hc = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const reduced = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { reducedMotion: true },
  });
  const paperDarkSidebar = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });

  // Composer tray
  assert.equal(COMPOSER_CORNER, 18);
  assert.equal(COMPOSER_TRAY_INSET, 4);
  const trayGui = resolveComposerTrayStyle(gui);
  assert.equal(trayGui.backgroundColor, gui.surfaces.canvas.background);
  assert.ok((trayGui.borderRadius ?? 0) > COMPOSER_TRAY_INSET);
  assert.deepEqual(resolveComposerTrayStyle(gui, COMPOSER_CORNER, false), {});
  assert.deepEqual(resolveComposerTrayStyle(term), {});
  const trayPaperDark = resolveComposerTrayStyle(paperDarkSidebar);
  assert.equal(trayPaperDark.backgroundColor, paperDarkSidebar.surfaces.group.background);
  assert.notEqual(trayPaperDark.backgroundColor?.toLowerCase(), '#101010');
  const trayHc = resolveComposerTrayStyle(hc);
  assert.equal(trayHc.borderColor, hc.colors.line);

  // Raised control & control shadow
  const raisedGui = resolveRaisedControlStyle(gui);
  assert.equal(raisedGui.backgroundColor, gui.surfaces.sheet.background);
  assert.ok(raisedGui.boxShadow);
  const raisedDark = resolveRaisedControlStyle(dark);
  assert.equal(raisedDark.backgroundColor, dark.surfaces.sheet.background);
  assert.ok(raisedDark.boxShadow);
  const raisedHc = resolveRaisedControlStyle(hc);
  assert.equal(raisedHc.borderWidth, hc.geometry.lineWidth);
  assert.equal(raisedHc.borderColor, hc.colors.line);
  const raisedTerm = resolveRaisedControlStyle(term);
  assert.deepEqual(raisedTerm, { backgroundColor: term.colors.raised });
  assert.equal(raisedTerm.boxShadow, undefined);

  assert.deepEqual(resolveControlShadowStyle(gui), {});
  assert.deepEqual(resolveControlShadowStyle(term), {});

  // Display text & rich tooltip
  assert.equal(resolveDisplayTextStyle(gui).lineHeight, 28);
  assert.equal(resolveDisplayTextStyle(term).lineHeight, 16);

  const richGui = resolveRichTooltipStyle(gui);
  assert.equal(richGui.padding, 10);
  assert.equal(richGui.gap, 8);
  assert.ok(richGui.borderRadius > 0);
  const richTerm = resolveRichTooltipStyle(term);
  assert.equal(richTerm.borderRadius, 0);
  assert.equal(richTerm.boxShadow, undefined);

  // Chart series colors
  const series = resolveChartSeriesColors(gui, 'sheet');
  assert.equal(series.length, 6);
  for (const hex of series) assert.ok(hex.startsWith('#'));

  // Sidebar selected row interactive colors
  const sbPaper = resolveSidebarSelectedRowInteractiveColors(paperDarkSidebar);
  assert.equal(sbPaper.usesSheet, true);
  assert.equal(sbPaper.restBg, paperDarkSidebar.surfaces.sheet.background);
  assert.notEqual(sbPaper.hoverBg.toLowerCase(), '#101010');
  assert.notEqual(sbPaper.pressBg.toLowerCase(), '#101010');
  const sbTerm = resolveSidebarSelectedRowInteractiveColors(term);
  assert.equal(sbTerm.usesSheet, false);
  assert.equal(sbTerm.restBg, term.colors.raised);

  // Hover reveal & inspector motion
  assert.ok(resolveHoverRevealClass(gui)?.includes('group-hover:opacity-100'));
  assert.ok(resolveHoverRevealClass(gui, { keepVisible: true })?.startsWith('opacity-100'));
  assert.equal(resolveHoverRevealClass(reduced)?.includes('transition-opacity'), false);
  assert.equal(resolveHoverRevealClass(gui, { touch: true }), undefined);
  assert.equal(resolveHoverRevealClass(term), undefined);

  assert.ok(resolveInspectorPanelMotion(gui, 'docked').class);
  assert.ok(resolveInspectorPanelMotion(gui, 'floating').startingClass?.includes('scale-'));
  assert.deepEqual(resolveInspectorPanelMotion(term, 'docked'), {});
  assert.deepEqual(resolveInspectorPanelMotion(reduced, 'floating'), {});

  const openTx = resolveInspectorLayoutTransition(gui, true);
  const closeTx = resolveInspectorLayoutTransition(gui, false);
  assert.equal(openTx.type, 'bezier');
  assert.equal(openTx.duration, gui.motion.panelEnter);
  assert.equal(closeTx.duration, gui.motion.panelExit);
});

test('Wave 10 recipes: top highlight, feedback surface (incl. Paper Light dark sidebar), and interactive surface text colors', () => {
  const gui = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const hc = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const flat = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });
  const paperDarkSidebar = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });

  // Top highlight: lifted desktop gets highlight; flat, HC, and terminal get empty {}
  assert.ok(resolveTopHighlightStyle(gui).boxShadow?.includes('inset 0 1px 0'));
  assert.deepEqual(resolveTopHighlightStyle(hc), {});
  assert.deepEqual(resolveTopHighlightStyle(flat), {});
  assert.deepEqual(resolveTopHighlightStyle(term), {});

  // Feedback surface recipe on Paper Light dark sidebar stays dark and opposite-polarity
  const fbPaper = resolveFeedbackSurfaceRecipe(paperDarkSidebar, 'chrome', 'danger');
  assert.equal(fbPaper.hostSurface, 'canvas');
  assert.equal(fbPaper.oppositePolarity, true);
  assert.notEqual(fbPaper.containerBg.toLowerCase(), '#ffffff');
  const fbTerm = resolveFeedbackSurfaceRecipe(term, 'panel', 'warning');
  assert.equal(fbTerm.containerBg, term.colors.surface);

  // Interactive surface text colors solve across rest/hover/press/selected
  const rowColors = resolveInteractiveSurfaceTextColors(gui, 'panel', { includeSelected: true });
  assert.equal(rowColors.restBg, gui.surfaces.panel.background);
  assert.ok(rowColors.muted.startsWith('#'));
  assert.ok(rowColors.danger.startsWith('#'));
  const termRow = resolveInteractiveSurfaceTextColors(term, 'floating', { includeSelected: true });
  assert.equal(termRow.hoverBg, term.colors.raised);
  assert.equal(termRow.pressBg, term.colors.pressed);
});

test('Wave 11 recipes: inset panel shadow, reading motion, toolbar control, disclosure metrics, view segments, and sidebar status tones', () => {
  const light = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const dark = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });
  const paperDarkSidebar = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });

  assert.ok(resolveInsetPanelShadow(dark).includes('inset 0 1px 0'));
  assert.ok(!resolveInsetPanelShadow(light).includes('inset 0 1px 0'));

  assert.ok(resolveReadingMotion(light).class?.includes('transition-[opacity,transform]'));
  assert.deepEqual(resolveReadingMotion(term), {});

  assert.equal(resolveToolbarControlStyle(light).paddingHorizontal, 8);
  assert.equal(resolveToolbarControlStyle(term).paddingHorizontal, 12);
  assert.equal(resolveToolbarControlStyle(light, { touch: true }).minHeight, 36);

  assert.equal(DISCLOSURE_LEADING_SLOT, 16);
  assert.equal(DISCLOSURE_GAP, 8);
  assert.equal(resolveDisclosureInset(light, 2), 8);
  assert.equal(resolveDisclosureInset(term, 2), 2);
  assert.equal(resolveDisclosureContentInset(light, 24), 24);
  assert.equal(resolveDisclosureContentInset(term, 24), 24);
  assert.equal(resolveDisclosureTitleStyle(light).lineHeight, 20);
  assert.equal(resolveDisclosureTitleStyle(term).lineHeight, 16);

  const segGui = resolveViewSegmentRecipe(light, 'sheet');
  assert.ok(segGui.selectedTextColor.startsWith('#'));
  assert.ok(segGui.unselectedTextColor.startsWith('#'));
  assert.ok(segGui.disabledTextColor.startsWith('#'));
  const segTerm = resolveViewSegmentRecipe(term, 'panel');
  assert.equal(segTerm.trackBackgroundColor, term.colors.background);
  assert.equal(segTerm.thumbBackgroundColor, term.colors.raised);

  const canvasHeader = resolveSectionHeaderStyle(paperDarkSidebar, 'canvas');
  assert.ok(canvasHeader.color.startsWith('#'));

  const selPaper = resolveSidebarSelectedRowInteractiveColors(paperDarkSidebar);
  assert.equal(selPaper.usesSheet, true);
  assert.ok(selPaper.warningColor.startsWith('#'));
  assert.ok(selPaper.dangerColor.startsWith('#'));
  assert.ok(selPaper.successColor.startsWith('#'));
});
test('interactive surface and sidebar selected-row palettes cache per ResolvedTheme and invalidate on every theme switch', () => {
  const light = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const lightHc = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const dark = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  const paperObsidian = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const paperCharcoal = resolveTheme({
    look: {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: '#333333' },
      },
    },
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });

  // Same ResolvedTheme snapshot reuses the exact cached object reference across repeated reads
  const a1 = resolveInteractiveSurfaceTextColors(lightHc, 'canvas', { includeSelected: true });
  const a2 = resolveInteractiveSurfaceTextColors(lightHc, 'canvas', { includeSelected: true });
  assert.equal(a1, a2);

  // Distinct surface / options keys remain isolated on the same theme
  const aNoSel = resolveInteractiveSurfaceTextColors(lightHc, 'canvas');
  const aFloating = resolveInteractiveSurfaceTextColors(lightHc, 'floating');
  const aBackdrop = resolveInteractiveSurfaceTextColors(lightHc, 'canvas', {
    includeSelected: true,
    backdrop: lightHc.colors.raised,
  });
  assert.notEqual(a1, aNoSel);
  assert.notEqual(a1, aFloating);
  assert.notEqual(a1, aBackdrop);

  const s1 = resolveSidebarSelectedRowInteractiveColors(paperObsidian);
  const s2 = resolveSidebarSelectedRowInteractiveColors(paperObsidian);
  assert.equal(s1, s2);

  // Distinct ResolvedTheme snapshots (light -> HC -> dark -> Paper #101010 -> Paper #333333)
  // never leak stale entries and return exact colors matching fresh snapshots
  assert.notEqual(
    resolveInteractiveSurfaceTextColors(light, 'canvas', { includeSelected: true }).text,
    resolveInteractiveSurfaceTextColors(dark, 'canvas', { includeSelected: true }).text,
  );
  assert.notEqual(
    resolveInteractiveSurfaceTextColors(paperObsidian, 'canvas', { includeSelected: true }).restBg,
    resolveInteractiveSurfaceTextColors(paperCharcoal, 'canvas', { includeSelected: true }).restBg,
  );
  assert.equal(
    resolveInteractiveSurfaceTextColors(paperObsidian, 'canvas', { includeSelected: true }).restBg,
    '#101010',
  );
  assert.equal(
    resolveInteractiveSurfaceTextColors(paperCharcoal, 'canvas', { includeSelected: true }).restBg,
    '#333333',
  );

  // Verify 100% value parity between cached hits and freshly resolved snapshots across all 40 themes
  for (const lookId of Object.keys(presetLooks)) {
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        const t1 = resolveTheme({
          look: presetLooks[lookId],
          environment: { systemColorScheme: scheme, os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        });
        const t2 = resolveTheme({
          look: presetLooks[lookId],
          environment: { systemColorScheme: scheme, os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        });
        const c1 = resolveInteractiveSurfaceTextColors(t1, 'canvas', { includeSelected: true });
        const c1Hit = resolveInteractiveSurfaceTextColors(t1, 'canvas', { includeSelected: true });
        const c2Fresh = resolveInteractiveSurfaceTextColors(t2, 'canvas', {
          includeSelected: true,
        });
        assert.equal(c1, c1Hit);
        assert.deepEqual(c1Hit, c2Fresh);

        const sel1 = resolveSidebarSelectedRowInteractiveColors(t1);
        const sel1Hit = resolveSidebarSelectedRowInteractiveColors(t1);
        const sel2Fresh = resolveSidebarSelectedRowInteractiveColors(t2);
        assert.equal(sel1, sel1Hit);
        assert.deepEqual(sel1Hit, sel2Fresh);
      }
    }
  }
});
