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
import { registerMediaOpener, openMediaInStage } from '../app/viewers/mediaOpener.ts';
import { contrast, compositeOver } from '../../../../packages/maka-ui/src/tokens/color.ts';
import { defaultRuntimePalette } from '../../../../packages/maka-ui/src/tokens/look.ts';
import { sameShortcut, typingShortcut } from '../app/quick-commands.ts';
import { bakaCapsuleColors } from '../app/bakaCapsuleLayout.ts';
import {
  applyDesktopOverlayState,
  clearPlacementCooldown,
  desktopMover,
  floatingTargetKey,
  resourceSessions,
  glassFrame,
  interpolateFrame,
  noticeForDictationTransition,
  parsePin,
  pinAt,
  resolveFloatingCapsuleVisibility,
  settleDesktopOverlayExpansion,
  solveOverlay,
} from '../app/floating/FloatingOverlayController.ts';

const bounds = (x, y, width, height) => ({ origin: { x, y }, size: { width, height } });
const screen = {
  id: 'main',
  bounds: bounds(0, 0, 1280, 900),
  visibleBounds: bounds(0, 40, 1280, 840),
  cutouts: [],
};
const base = { screens: [screen], windows: [], pin: null, dictating: false, now: 0 };

test('move to the cursor wakes standby, respects negative displays and only repeats for new commands', async () => {
  const external = {
    id: 'external',
    bounds: bounds(-1600, -900, 1600, 900),
    visibleBounds: bounds(-1600, -860, 1600, 820),
    cutouts: [],
  };
  const screens = [screen, external];
  let point = { x: -800, y: -400 };
  let state = { pin: null, temporarilyHidden: true };
  const move = desktopMover(
    () => ({ screens, dictating: false, realtime: 'ready', canHide: true }),
    async () => point,
    () => assert.fail('cursor does not need the foreground window'),
    (next) => {
      state = next;
    },
  );
  const command = { kind: 'moved', seq: 1, destination: { position: 'cursor' } };
  await move(command);
  assert.deepEqual(state, {
    pin: { display: 'external', x: 682, y: 432 },
    temporarilyHidden: false,
  });
  assert.ok(
    resolveFloatingCapsuleVisibility(
      { voice: 'ready', dictating: false, hasRequest: false },
      state.temporarilyHidden,
    ).visible,
  );
  const dragged = pinAt({ x: 210, y: 110 }, screens);
  state.pin = dragged;
  await move(command);
  assert.deepEqual(state.pin, dragged);
  point = { x: -1, y: -899 };
  await move({ ...command, seq: 2 });
  assert.deepEqual(state.pin, { display: 'external', x: 1348, y: 16 });
  const previous = solveOverlay({ ...base, screens, pin: state.pin });
  await move({ kind: 'moved', seq: 3, destination: { position: 'auto' } });
  assert.equal(state.pin, null);
  const automatic = solveOverlay({
    ...base,
    screens,
    previous,
    pin: state.pin,
    now: 1,
    windows: [{ x: 600, y: 40, width: 680, height: 840 }],
  });
  assert.equal(automatic.display, 'main');
  assert.equal(automatic.capsule.x, 16);
});

test('explicit auto avoids a newly occupied edge during a previous automatic cooldown', async () => {
  const previous = solveOverlay(base);
  const windows = [{ x: 620, y: 40, width: 660, height: 840 }];
  const input = { ...base, windows, now: 100 };
  let layout = solveOverlay({ ...input, previous });
  assert.equal(layout.capsule.x, 1104);
  const move = desktopMover(
    () => base,
    () => assert.fail('auto needs no cursor'),
    async () => windows,
    ({ pin }) => {
      assert.equal(pin, null);
      layout = solveOverlay({ ...input, previous: clearPlacementCooldown(layout), pin });
    },
  );
  await move({ kind: 'moved', seq: 1, destination: { position: 'auto' } });
  assert.equal(layout.capsule.x, 16);
});

test('a mixed DPI spanning window uses its native monitor for anchors and normalized points', async () => {
  const primary = {
    ...screen,
    id: '100%',
    bounds: bounds(0, 0, 1920, 1080),
    visibleBounds: bounds(0, 0, 1920, 1040),
  };
  const secondary = {
    ...screen,
    id: '200%',
    bounds: bounds(1920, 0, 1280, 720),
    visibleBounds: bounds(1920, 0, 1280, 680),
  };
  const screens = [primary, secondary];
  const rect = { x: 1120, y: 400, width: 1700, height: 450 };
  assert.equal(solveOverlay({ ...base, screens, windows: [rect] }).display, primary.id);
  const windows = [{ ...rect, display: secondary.id }];
  let pin;
  const move = desktopMover(
    () => ({ screens, dictating: false }),
    () => assert.fail('cursor was not requested'),
    async () => windows,
    (next) => {
      pin = next.pin;
    },
  );
  await move({ kind: 'moved', seq: 1, destination: { position: 'top_right' } });
  assert.deepEqual(pin, { display: secondary.id, x: 1104, y: 16 });
  await move({ kind: 'moved', seq: 2, destination: { x: 0.25, y: 0.5 } });
  assert.deepEqual(pin, { display: secondary.id, x: 240, y: 312 });
});

test('all nine positions and normalized points use the foreground work area and current call size', async () => {
  const external = {
    id: 'external',
    bounds: bounds(1280, 0, 1600, 1000),
    visibleBounds: bounds(1320, 20, 1500, 900),
    cutouts: [],
  };
  const screens = [screen, external];
  let pin;
  const move = desktopMover(
    () => ({ screens, dictating: false, realtime: 'call' }),
    () => assert.fail('named and normalized positions need no cursor'),
    async () => [{ x: 1400, y: 200, width: 710, height: 640 }],
    (next) => {
      pin = next.pin;
    },
  );
  let seq = 0;
  for (const [destination, x, y] of [
    ['top_left', 16, 16],
    ['top_center', 568, 16],
    ['top_right', 1120, 16],
    ['left', 16, 422],
    ['center', 568, 422],
    ['right', 1120, 422],
    ['bottom_left', 16, 828],
    ['bottom_center', 568, 828],
    ['bottom_right', 1120, 828],
    [{ x: 0.3, y: 0.75 }, 268, 647],
    [{ x: 0, y: 1 }, 16, 828],
  ]) {
    await move({
      kind: 'moved',
      seq: ++seq,
      destination: typeof destination === 'string' ? { position: destination } : destination,
    });
    assert.deepEqual(pin, { display: 'external', x, y });
    const layout = solveOverlay({ ...base, screens, pin, realtime: 'call' });
    const expanded = glassFrame(layout, 340);
    assert.ok(expanded.x >= 1320 && expanded.x + expanded.width <= 2820);
    assert.ok(expanded.y >= 20 && expanded.y + expanded.height <= 920);
  }
});

test('avoid the occupied edge and the cutout without leaving the work area', () => {
  const layout = solveOverlay({
    ...base,
    screens: [{ ...screen, cutouts: [bounds(0, 40, 450, 150)] }],
    windows: [{ x: 490, y: 0, width: 790, height: 900 }],
  });
  for (const r of [layout.capsule, layout.panel]) {
    assert.ok(r.x >= 0 && r.x + r.width <= 490);
    assert.ok(r.y >= 190 && r.y + r.height <= 880);
  }
});

test('keep a resting capsule steady during rapid requests, then respect the next placement', () => {
  const previous = solveOverlay({ ...base, placement: 'left' });
  assert.deepEqual(
    solveOverlay({ ...base, placement: 'right', previous, now: 100 }).capsule,
    previous.capsule,
  );
  assert.ok(
    solveOverlay({ ...base, placement: 'right', previous, now: 5000 }).capsule.x >
      previous.capsule.x,
  );
});

test('a drag survives new content, another active display, and display rearrangement', () => {
  const second = { ...screen, id: 'external', visibleBounds: bounds(-1280, 40, 1280, 840) };
  const pin = pinAt({ x: -802, y: 340 }, [screen, second]);
  const screens = [screen, { ...second, visibleBounds: bounds(1280, 80, 1280, 840) }];
  const layout = solveOverlay({
    ...base,
    screens,
    pin,
    placement: 'right',
    windows: [{ x: 0, y: 0, width: 2200, height: 900 }],
  });
  assert.equal(layout.capsule.x, 1758);
  assert.equal(layout.capsule.y, 380);
  assert.ok(
    layout.panel.y >= layout.capsule.y + layout.capsule.height ||
      layout.panel.y + layout.panel.height <= layout.capsule.y,
  );
});

test('a disconnected display releases the pin until it returns', () => {
  const other = { ...screen, id: 'other', visibleBounds: bounds(-1280, 40, 1280, 840) };
  const pin = pinAt({ x: -920, y: 305 }, [screen, other]);
  const previous = solveOverlay({ ...base, screens: [screen, other], pin });
  const detached = solveOverlay({
    ...base,
    pin,
    previous,
    placement: 'right',
    windows: [{ x: 0, y: 0, width: 600, height: 900 }],
  });
  assert.ok(detached.capsule.x > 600);
  assert.deepEqual(
    solveOverlay({ ...base, screens: [screen, other], pin, previous: detached }).capsule,
    previous.capsule,
  );
});
test('invalid storage cannot supply non-numeric desktop coordinates', () => {
  assert.equal(parsePin('{"x":20,"y":"30","display":"main"}'), null);
  assert.equal(parsePin('{"x":20,"y":30}'), null);
  assert.equal(parsePin('null'), null);
  assert.deepEqual(parsePin('{"display":"main","x":20,"y":30}'), { display: 'main', x: 20, y: 30 });
});

test('floating body text stays legible over black and white desktops', () => {
  for (const dark of [true, false]) {
    const ink = dark ? defaultRuntimePalette.dark : defaultRuntimePalette.light;
    const colors = bakaCapsuleColors(dark);
    for (const tint of [colors.desktopTint, colors.desktopActiveTint]) {
      for (const backdrop of ['#000000', '#ffffff']) {
        const glass = compositeOver(tint, backdrop);
        for (const text of [ink.text, ink.secondary]) {
          assert.ok(contrast(text, glass) >= 4.5, `${text} against ${glass}`);
        }
      }
    }
  }
});

test('a single glass surface grows inward at the bottom right and returns to its pin', () => {
  const pin = pinAt({ x: 1104, y: 808 }, [screen]);
  const layout = solveOverlay({ ...base, pin });
  const closed = glassFrame(layout, 0);
  assert.deepEqual(closed, { x: 1104, y: 808, width: 160, height: 56 });
  const expanded = glassFrame(layout, 208);
  assert.deepEqual(expanded, { x: 900, y: 600, width: 364, height: 264 });
  for (const [from, to] of [
    [closed, expanded],
    [expanded, closed],
  ]) {
    assert.deepEqual(interpolateFrame(from, to, 0), from);
    assert.deepEqual(interpolateFrame(from, to, 1), to);
    const midway = interpolateFrame(from, to, 0.25);
    assert.ok(midway.width > closed.width && midway.width < expanded.width);
    assert.equal(midway.x + midway.width, 1264);
    assert.equal(midway.y + midway.height, 864);
  }
  assert.equal(glassFrame(layout, 1000).height, 436);
});

test('overlay identity survives decoding, while different publications and sessions remount', () => {
  const targets = [
    { kind: 'session', sessionId: 'a' },
    { kind: 'session', sessionId: 'b' },
    { kind: 'message', sessionId: 'a', sequence: 1 },
    { kind: 'message', sessionId: 'a', sequence: 2 },
    { kind: 'stage', sessionId: 'a', sequence: 2 },
  ];
  const mounted = new Map(targets.map((target) => [floatingTargetKey(target), target]));
  assert.equal(mounted.size, targets.length);
  for (const target of targets)
    assert.equal(mounted.get(floatingTargetKey(structuredClone(target))), target);
});

test('a floating attachment owner joins only its mounted workspace without replacing the main selection', () => {
  const main = Object.freeze(['b']);
  let active = true;
  for (const kind of ['session', 'message', 'stage']) {
    const floating = { target: { kind, sessionId: 'a' }, open: () => active };
    active = true;
    assert.deepEqual(resourceSessions(main, floating), ['b', 'a']);
    assert.deepEqual(resourceSessions(['b', 'a'], floating), ['b', 'a']);
    assert.deepEqual(resourceSessions(['c'], null), ['c']);
    active = false;
    assert.deepEqual(resourceSessions(main, floating), ['b']);
  }
});

test('floating audio and video open in their own Stage without taking the main keyboard', (t) => {
  const opened = [];
  t.after(
    registerMediaOpener((media, focus) => {
      if (media.sessionId !== 'a') return false;
      opened.push([media.mimeType, focus]);
      return true;
    }),
  );
  for (const mimeType of ['audio/wav', 'video/mp4']) {
    const media = { sessionId: 'a', mimeType };
    assert.ok(openMediaInStage(media, 'baka-capsule'));
    assert.ok(openMediaInStage(media, 'main'));
    assert.equal(openMediaInStage({ ...media, sessionId: 'b' }, 'baka-capsule'), false);
  }
  assert.deepEqual(opened, [
    ['audio/wav', false],
    ['audio/wav', true],
    ['video/mp4', false],
    ['video/mp4', true],
  ]);
});

test('live controls fit at the right edge and hanging up restores the pinned capsule', () => {
  const pin = pinAt({ x: 1050, y: 808 }, [screen]);
  const ready = solveOverlay({ ...base, pin, realtime: 'ready' });
  const call = solveOverlay({ ...base, pin, realtime: 'call', previous: ready });
  assert.ok(call.capsule.width > ready.capsule.width);
  assert.ok(call.capsule.x + call.capsule.width <= screen.visibleBounds.size.width);
  assert.equal(call.capsule.y, ready.capsule.y);
  assert.deepEqual(
    solveOverlay({ ...base, pin, realtime: 'ready', previous: call }).capsule,
    ready.capsule,
  );
});

test('quick reply keeps its platform chord and leaves other call shortcuts available', () => {
  assert.ok(sameShortcut('cmd+alt+shift+b', typingShortcut, true));
  assert.ok(sameShortcut('ctrl+alt+shift+b', typingShortcut, false));
  assert.ok(!sameShortcut('ctrl+alt+shift+b', typingShortcut, true));
  assert.ok(!sameShortcut('cmd+alt+shift+v', typingShortcut, true));
});

test('a pinned quick reply panel keeps its frame when a call starts and ends', () => {
  const pin = pinAt({ x: 1050, y: 808 }, [screen]);
  const ready = solveOverlay({ ...base, pin, realtime: 'ready' });
  const call = solveOverlay({ ...base, pin, realtime: 'call', previous: ready });
  const ended = solveOverlay({ ...base, pin, realtime: 'ready', previous: call });
  assert.deepEqual(glassFrame(call, 208), glassFrame(ready, 208));
  assert.deepEqual(glassFrame(ended, 208), glassFrame(ready, 208));
});

test('standby floating capsule temporary hide clears on call, dictation, ShowOnDesktop, and tray toggle', () => {
  let hidden = false;
  const apply = (input) => {
    const next = resolveFloatingCapsuleVisibility(input, hidden);
    if (next.shouldClearHidden) hidden = false;
    return next;
  };

  // Realtime ready standby: visible and eligible for temporary hide.
  const ready = { hasRequest: false, dictating: false, voice: 'ready' };
  assert.deepEqual(apply(ready), {
    canHide: true,
    shouldClearHidden: false,
    temporarilyHidden: false,
    visible: true,
  });

  // Hide from capsule or tray: stays in ready standby without disabling realtime.
  hidden = true;
  assert.deepEqual(apply(ready), {
    canHide: true,
    shouldClearHidden: false,
    temporarilyHidden: true,
    visible: false,
  });

  // Tray toggle restores visibility immediately.
  hidden = false;
  assert.equal(apply(ready).visible, true);

  // Starting a call while hidden auto-wakes and clears temporary hide; hanging up keeps capsule visible.
  hidden = true;
  const inCall = apply({ hasRequest: false, dictating: false, voice: 'call' });
  assert.deepEqual(inCall, {
    canHide: false,
    shouldClearHidden: true,
    temporarilyHidden: false,
    visible: true,
  });
  assert.equal(hidden, false);
  assert.deepEqual(apply(ready), {
    canHide: true,
    shouldClearHidden: false,
    temporarilyHidden: false,
    visible: true,
  });

  // Hold-to-dictate while hidden auto-wakes and clears temporary hide.
  hidden = true;
  const dictating = apply({ hasRequest: false, dictating: true, voice: 'ready' });
  assert.equal(dictating.visible, true);
  assert.equal(dictating.shouldClearHidden, true);
  assert.equal(hidden, false);
  assert.equal(apply(ready).visible, true);

  // New ShowOnDesktop request while hidden auto-wakes and never drops notices.
  hidden = true;
  const shown = apply({ hasRequest: true, dictating: false, voice: 'ready' });
  assert.equal(shown.visible, true);
  assert.equal(shown.canHide, false);
  assert.equal(shown.shouldClearHidden, true);
  assert.equal(hidden, false);
  assert.equal(apply(ready).visible, true);

  // Turning realtime off while hidden clears stale temporary hide so re-enabling shows the capsule.
  hidden = true;
  const off = apply({ hasRequest: false, dictating: false, voice: undefined });
  assert.equal(off.visible, false);
  assert.equal(off.canHide, false);
  assert.equal(off.shouldClearHidden, true);
  assert.equal(hidden, false);
  assert.equal(apply(ready).visible, true);
});

test('standby capsule reserves room for the hide action while staying slimmer than live call', () => {
  const pin = pinAt({ x: 1050, y: 808 }, [screen]);
  const withRequest = solveOverlay({ ...base, pin, realtime: 'ready', canHide: false });
  const standby = solveOverlay({ ...base, pin, realtime: 'ready', canHide: true });
  const call = solveOverlay({ ...base, pin, realtime: 'call', canHide: false, previous: standby });
  assert.ok(standby.capsule.width > withRequest.capsule.width);
  assert.ok(call.capsule.width > standby.capsule.width);
  assert.ok(standby.capsule.x + standby.capsule.width <= screen.visibleBounds.size.width);
});

test('entering dictation clears stale glance notice without dropping new glance notices arriving mid-dictation', () => {
  const stale = {
    kind: 'shown',
    target: { kind: 'session', sessionId: 's1' },
    attention: 'glance',
    placement: null,
  };
  const fresh = {
    kind: 'shown',
    target: { kind: 'message', sessionId: 's2', sequence: 4 },
    attention: 'glance',
    placement: null,
  };

  // Starting dictation clears any pre-existing stale glance notice.
  let notice = stale;
  let wasDictating = false;
  notice = noticeForDictationTransition(notice, wasDictating, true);
  wasDictating = true;
  assert.equal(notice, null);

  // A new glance notice arrives while dictation is still active and must survive layout re-runs.
  notice = fresh;
  notice = noticeForDictationTransition(notice, wasDictating, true);
  assert.equal(notice, fresh);

  // Ending dictation preserves the mid-dictation glance notice so the capsule can display it.
  notice = noticeForDictationTransition(notice, wasDictating, false);
  wasDictating = false;
  assert.equal(notice, fresh);
});

test('passive glance does not collapse the floating panel or steal the target while the user is editing', () => {
  const expandedMsgA = {
    kind: 'shown',
    target: { kind: 'message', sessionId: 's1', sequence: 10 },
    attention: 'expand',
    placement: null,
  };
  const sameSessionGlance = {
    kind: 'shown',
    target: { kind: 'message', sessionId: 's1', sequence: 11 },
    attention: 'glance',
    placement: null,
  };
  const otherSessionGlance = {
    kind: 'shown',
    target: { kind: 'message', sessionId: 's2', sequence: 3 },
    attention: 'glance',
    placement: null,
  };
  const expandedMsgB = {
    kind: 'shown',
    target: { kind: 'message', sessionId: 's1', sequence: 12 },
    attention: 'expand',
    placement: null,
  };

  // Idle (not editing): passive glance collapses as usual.
  const idle = applyDesktopOverlayState(
    { request: expandedMsgA, expanded: true, notice: null },
    sameSessionGlance,
    null,
  );
  assert.equal(idle.expanded, false);
  assert.equal(idle.request, sameSessionGlance);
  assert.equal(idle.notice, sameSessionGlance);

  // Typing quick reply: same-session glance keeps panel expanded (RelayBar stays mounted).
  const quickSame = applyDesktopOverlayState(
    { request: expandedMsgA, expanded: true, notice: null },
    sameSessionGlance,
    { kind: 'quick' },
  );
  assert.equal(quickSame.expanded, true);
  assert.equal(quickSame.request, sameSessionGlance);
  assert.equal(quickSame.notice, sameSessionGlance);

  // Typing quick reply: cross-session glance keeps current request and panel expanded so input is not unmounted.
  const quickOther = applyDesktopOverlayState(
    { request: expandedMsgA, expanded: true, notice: null },
    otherSessionGlance,
    { kind: 'quick' },
  );
  assert.equal(quickOther.expanded, true);
  assert.equal(quickOther.request, expandedMsgA);
  assert.equal(quickOther.notice, otherSessionGlance);

  // Editing choice note: passive glance keeps both panel expanded and the note's owning target mounted.
  const noteGlance = applyDesktopOverlayState(
    { request: expandedMsgA, expanded: true, notice: null },
    sameSessionGlance,
    { kind: 'note', targetKey: floatingTargetKey(expandedMsgA.target) },
  );
  assert.equal(noteGlance.expanded, true);
  assert.equal(noteGlance.request, expandedMsgA);
  assert.equal(noteGlance.notice, sameSessionGlance);

  // Call typing with request === null: first passive glance keeps standalone RelayBar mounted (request stays null)
  // and stores the latest glance in notice without collapsing.
  const callGlance1 = applyDesktopOverlayState(
    { request: null, expanded: true, notice: null },
    sameSessionGlance,
    { kind: 'call' },
  );
  assert.equal(callGlance1.expanded, true);
  assert.equal(callGlance1.request, null);
  assert.equal(callGlance1.notice, sameSessionGlance);

  // Subsequent glance during call typing updates notice to the latest target while keeping call input alive.
  const callGlance2 = applyDesktopOverlayState(callGlance1, otherSessionGlance, { kind: 'call' });
  assert.equal(callGlance2.expanded, true);
  assert.equal(callGlance2.request, null);
  assert.equal(callGlance2.notice, otherSessionGlance);

  // Collapsing keeps the old request during the exit fade-out so no new target flashes mid-animation,
  // while retaining the deferred glance in notice until the next expand.
  const afterCallCollapse = settleDesktopOverlayExpansion(callGlance2, false);
  assert.equal(afterCallCollapse.expanded, false);
  assert.equal(afterCallCollapse.request, null);
  assert.equal(afterCallCollapse.notice, otherSessionGlance);

  // Re-expanding promotes the deferred latest glance target and clears notice.
  const afterCallReexpand = settleDesktopOverlayExpansion(afterCallCollapse, true);
  assert.equal(afterCallReexpand.expanded, true);
  assert.equal(afterCallReexpand.request, otherSessionGlance);
  assert.equal(afterCallReexpand.notice, null);

  // After editing a choice note or cross-session quick reply with a deferred glance, collapsing keeps
  // the current card for fade-out and the next expand promotes the deferred latest glance.
  const afterNoteCollapse = settleDesktopOverlayExpansion(noteGlance, false);
  assert.equal(afterNoteCollapse.expanded, false);
  assert.equal(afterNoteCollapse.request, expandedMsgA);
  assert.equal(afterNoteCollapse.notice, sameSessionGlance);
  const afterNoteReexpand = settleDesktopOverlayExpansion(afterNoteCollapse, true);
  assert.equal(afterNoteReexpand.expanded, true);
  assert.equal(afterNoteReexpand.request, sameSessionGlance);
  assert.equal(afterNoteReexpand.notice, null);

  const afterQuickOtherCollapse = settleDesktopOverlayExpansion(quickOther, false);
  assert.equal(afterQuickOtherCollapse.expanded, false);
  assert.equal(afterQuickOtherCollapse.request, expandedMsgA);
  assert.equal(afterQuickOtherCollapse.notice, otherSessionGlance);
  const afterQuickOtherReexpand = settleDesktopOverlayExpansion(afterQuickOtherCollapse, true);
  assert.equal(afterQuickOtherReexpand.expanded, true);
  assert.equal(afterQuickOtherReexpand.request, otherSessionGlance);
  assert.equal(afterQuickOtherReexpand.notice, null);

  // Explicit expand switches target normally and clears any deferred notice.
  const explicit = applyDesktopOverlayState(noteGlance, expandedMsgB, {
    kind: 'note',
    targetKey: floatingTargetKey(expandedMsgA.target),
  });
  assert.equal(explicit.expanded, true);
  assert.equal(explicit.request, expandedMsgB);
  assert.equal(explicit.notice, null);
});
