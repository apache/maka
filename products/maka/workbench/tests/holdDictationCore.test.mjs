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
  HOLD_DICTATION_DELAY_MS,
  HOLD_DICTATION_MULTI_CLICK_WINDOW_MS,
  clampCapsulePosition,
  createHoldDictationMachine,
  hasActiveHoldDictation,
  isHoldTargetEligible,
  setHoldDictationActive,
} from '../app/holdDictationCore.ts';

function fakeTimers() {
  let nextId = 1;
  const scheduled = new Map();
  return {
    timers: {
      setTimeout(callback, ms) {
        const id = nextId++;
        scheduled.set(id, { callback, ms });
        return id;
      },
      clearTimeout(handle) {
        scheduled.delete(handle);
      },
    },
    pendingCount: () => scheduled.size,
    fireAll() {
      const entries = Array.from(scheduled.entries());
      scheduled.clear();
      for (const [, entry] of entries) entry.callback();
    },
    lastDelay() {
      const entries = Array.from(scheduled.values());
      return entries.length > 0 ? entries[entries.length - 1].ms : null;
    },
  };
}

test('isHoldTargetEligible rejects disabled, readonly, masked, composing, and active inline dictation', () => {
  assert.equal(isHoldTargetEligible({ enabled: true }), true);
  assert.equal(isHoldTargetEligible({ enabled: false }), false);
  assert.equal(isHoldTargetEligible({ enabled: true, readonly: true }), false);
  assert.equal(isHoldTargetEligible({ enabled: true, masked: true }), false);
  assert.equal(isHoldTargetEligible({ enabled: true, disabled: true }), false);
  assert.equal(isHoldTargetEligible({ enabled: true, composing: true }), false);
  assert.equal(isHoldTargetEligible({ enabled: true, hasActiveDictation: true }), false);
});

test('stationary left mouse hold triggers after 400ms and stops to transcribe on release', () => {
  const clock = fakeTimers();
  const events = [];
  const machine = createHoldDictationMachine(
    {
      isEligible: () => true,
      onStartRecording: (anchor) => events.push(['start', anchor]),
      onStopAndTranscribe: () => events.push(['stop']),
      onCancelRecording: () => events.push(['cancel']),
    },
    { timers: clock.timers },
  );

  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 120,
      pageY: 200,
      clickCount: 1,
      nowMs: 1000,
    }),
    true,
  );
  assert.equal(machine.phase(), 'pending');
  assert.equal(clock.lastDelay(), HOLD_DICTATION_DELAY_MS);

  // Jitter within 6px slop stays pending.
  assert.equal(machine.pointerMove({ pageX: 123, pageY: 204 }), false);
  assert.equal(machine.phase(), 'pending');

  clock.fireAll();
  assert.equal(machine.phase(), 'recording');
  assert.deepEqual(events, [['start', { x: 120, y: 200 }]]);

  // Drift after recording has started does not abort Push-to-Talk.
  assert.equal(machine.pointerMove({ pageX: 180, pageY: 240 }), false);
  assert.equal(machine.phase(), 'recording');

  assert.equal(machine.pointerUp(), true);
  assert.equal(machine.phase(), 'transcribing');
  assert.deepEqual(events, [['start', { x: 120, y: 200 }], ['stop']]);

  machine.finishTranscription();
  assert.equal(machine.phase(), 'idle');
});

test('short click released before 400ms cancels pending hold without starting dictation', () => {
  const clock = fakeTimers();
  const events = [];
  const machine = createHoldDictationMachine(
    {
      isEligible: () => true,
      onStartRecording: () => events.push('start'),
      onStopAndTranscribe: () => events.push('stop'),
      onCancelRecording: () => events.push('cancel'),
    },
    { timers: clock.timers },
  );

  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 50, pageY: 50, clickCount: 1, nowMs: 1000 }),
    true,
  );
  assert.equal(machine.pointerUp(), false);
  assert.equal(machine.phase(), 'idle');
  assert.equal(clock.pendingCount(), 0);
  assert.deepEqual(events, []);
});

test('drag movement beyond 6px immediately cancels pending hold so text selection wins', () => {
  const clock = fakeTimers();
  const events = [];
  const machine = createHoldDictationMachine(
    {
      isEligible: () => true,
      onStartRecording: () => events.push('start'),
      onStopAndTranscribe: () => events.push('stop'),
      onCancelRecording: () => events.push('cancel'),
    },
    { timers: clock.timers },
  );

  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 100,
      pageY: 100,
      clickCount: 1,
      nowMs: 1000,
    }),
    true,
  );
  assert.equal(machine.pointerMove({ pageX: 107, pageY: 100 }), true);
  assert.equal(machine.phase(), 'idle');
  assert.equal(clock.pendingCount(), 0);
  clock.fireAll();
  assert.deepEqual(events, []);
});

test('rejects non-mouse pointers, NSH modifier clicks, 500ms multi-clicks, and scrollbar gutter clicks', () => {
  assert.equal(HOLD_DICTATION_MULTI_CLICK_WINDOW_MS, 500);
  const clock = fakeTimers();
  const machine = createHoldDictationMachine(
    {
      isEligible: () => true,
      onStartRecording: () => {},
      onStopAndTranscribe: () => {},
      onCancelRecording: () => {},
    },
    { timers: clock.timers },
  );

  // Non-mouse pointers
  assert.equal(
    machine.pointerDown({ pointerType: 'touch', pageX: 10, pageY: 10, nowMs: 1000 }),
    false,
  );
  assert.equal(
    machine.pointerDown({ pointerType: 'pen', pageX: 40, pageY: 10, nowMs: 2000 }),
    false,
  );

  // NSH Modifiers payload keys: control, alt, shift, platform, altGraph
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 70,
      pageY: 10,
      modifiers: { control: true },
      nowMs: 3000,
    }),
    false,
  );
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 100,
      pageY: 10,
      modifiers: { shift: true },
      nowMs: 4000,
    }),
    false,
  );
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 130,
      pageY: 10,
      modifiers: { platform: true },
      nowMs: 5000,
    }),
    false,
  );
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 150,
      pageY: 10,
      modifiers: { alt: true },
      nowMs: 6000,
    }),
    false,
  );
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 170,
      pageY: 10,
      modifiers: { altGraph: true },
      nowMs: 7000,
    }),
    false,
  );

  // Explicit clickCount > 1
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 190,
      pageY: 10,
      clickCount: 2,
      nowMs: 8000,
    }),
    false,
  );

  // Scrollbar gutter on scrollable multiline input
  assert.equal(
    machine.pointerDown({
      pointerType: 'mouse',
      pageX: 200,
      pageY: 10,
      scrollable: true,
      locationX: 292,
      targetWidth: 300,
      nowMs: 9000,
    }),
    false,
  );

  // Rapid double-click within 500ms at same coordinates without explicit clickCount
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 240, pageY: 40, nowMs: 10000 }),
    true,
  );
  machine.pointerUp();
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 242, pageY: 41, nowMs: 10460 }),
    false,
  );
  // Third click within 500ms of second click also rejected (triple-click paragraph selection)
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 241, pageY: 40, nowMs: 10900 }),
    false,
  );
  // Fresh click after 500ms window expires succeeds
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 241, pageY: 40, nowMs: 11450 }),
    true,
  );
  machine.pointerUp();
});

test('Escape and blur cancel active recording without transcribing; keydown/blur cancel pending hold', () => {
  const clock = fakeTimers();
  const events = [];
  const machine = createHoldDictationMachine(
    {
      isEligible: () => true,
      onStartRecording: () => events.push('start'),
      onStopAndTranscribe: () => events.push('stop'),
      onCancelRecording: () => events.push('cancel'),
    },
    { timers: clock.timers },
  );

  // Blur cancels pending hold
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 20, pageY: 20, nowMs: 1000 }),
    true,
  );
  assert.equal(machine.blur(), true);
  assert.equal(machine.phase(), 'idle');

  // Typing cancels pending hold
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 20, pageY: 20, nowMs: 2000 }),
    true,
  );
  assert.equal(machine.keyDown('a'), true);
  assert.equal(machine.phase(), 'idle');

  // Escape aborts active recording without calling onStopAndTranscribe
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 20, pageY: 20, nowMs: 3000 }),
    true,
  );
  clock.fireAll();
  assert.equal(machine.phase(), 'recording');
  assert.equal(machine.keyDown('Escape'), true);
  assert.equal(machine.phase(), 'idle');
  assert.equal(machine.pointerUp(), false);

  // Blur during active recording (e.g. Cmd+Tab away) also cancels microphone cleanly
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 20, pageY: 20, nowMs: 4000 }),
    true,
  );
  clock.fireAll();
  assert.equal(machine.phase(), 'recording');
  assert.equal(machine.blur(), true);
  assert.equal(machine.phase(), 'idle');
  assert.equal(machine.pointerUp(), false);
  assert.deepEqual(events, ['start', 'cancel', 'start', 'cancel']);
});

test('re-checks eligibility and rejects non-empty selection expansion when 400ms timer fires', () => {
  const clock = fakeTimers();
  let eligible = true;
  let selection = { start: 3, end: 3 };
  let started = 0;
  const machine = createHoldDictationMachine(
    {
      isEligible: () => eligible,
      getSelection: () => selection,
      onStartRecording: () => {
        started += 1;
      },
      onStopAndTranscribe: () => {},
      onCancelRecording: () => {},
    },
    { timers: clock.timers },
  );

  // Eligibility flip (e.g. IME composition started) aborts
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 50, pageY: 50, nowMs: 1000 }),
    true,
  );
  eligible = false;
  clock.fireAll();
  assert.equal(started, 0);
  assert.equal(machine.phase(), 'idle');

  // Slow drag expanding a non-empty selection before 400ms aborts
  eligible = true;
  selection = { start: 2, end: 2 };
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 50, pageY: 50, nowMs: 2000 }),
    true,
  );
  selection = { start: 2, end: 8 };
  clock.fireAll();
  assert.equal(started, 0);
  assert.equal(machine.phase(), 'idle');

  // Empty caret relocation (start === end) still triggers hold dictation
  selection = { start: 0, end: 0 };
  assert.equal(
    machine.pointerDown({ pointerType: 'mouse', pageX: 50, pageY: 50, nowMs: 3000 }),
    true,
  );
  selection = { start: 5, end: 5 };
  clock.fireAll();
  assert.equal(started, 1);
  assert.equal(machine.phase(), 'recording');
  machine.cancel();
});

test('shared hold-dictation active flag coordinates mutual exclusion', () => {
  setHoldDictationActive(false);
  assert.equal(hasActiveHoldDictation(), false);
  setHoldDictationActive(true);
  assert.equal(hasActiveHoldDictation(), true);
  setHoldDictationActive(false);
  assert.equal(hasActiveHoldDictation(), false);
});

test('clampCapsulePosition keeps floating capsule inside viewport bounds', () => {
  assert.deepEqual(
    clampCapsulePosition(
      { x: 300, y: 200 },
      { width: 800, height: 600 },
      { width: 220, height: 36 },
    ),
    { left: 190, top: 146 },
  );
  assert.deepEqual(
    clampCapsulePosition(
      { x: 300, y: 24 },
      { width: 800, height: 600 },
      { width: 220, height: 36 },
    ),
    { left: 190, top: 42 },
  );
  assert.deepEqual(
    clampCapsulePosition(
      { x: 10, y: 200 },
      { width: 800, height: 600 },
      { width: 220, height: 36 },
    ),
    { left: 12, top: 146 },
  );
  assert.deepEqual(
    clampCapsulePosition(
      { x: 790, y: 200 },
      { width: 800, height: 600 },
      { width: 220, height: 36 },
    ),
    { left: 568, top: 146 },
  );
});
