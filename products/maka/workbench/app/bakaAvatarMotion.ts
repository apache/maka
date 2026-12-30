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

import type { BakaAvatarState } from './bakaAvatarState';

export type BakaEyeStyle = 'normal' | 'happy' | 'alert';

const durations = {
  thinking: Infinity,
  'waiting-for-you': 1.18,
  failed: 0.72,
  'has-news': 0.78,
  completed: 2.4,
};

type Motion = keyof typeof durations | 'still';

type Engine = {
  state: BakaAvatarState;
  motion: Motion;
  startedAt: number | null;
  elapsed: number;
};

function start(engine: Engine, motion: Motion) {
  engine.motion = motion;
  engine.startedAt = null;
  engine.elapsed = 0;
}

export function createBakaAvatarMotion(state: BakaAvatarState): Engine {
  return { state, motion: state === 'idle' ? 'still' : state, startedAt: null, elapsed: 0 };
}

export function setBakaAvatarMotionState(
  engine: Engine,
  next: BakaAvatarState,
  reducedMotion: boolean,
  custom = false,
) {
  const previous = engine.state;
  engine.state = next;
  if (reducedMotion) {
    start(engine, 'still');
  } else if (next === 'idle' || next === 'has-news') {
    if (previous === 'thinking') start(engine, 'completed');
    else if (engine.motion !== 'completed')
      start(engine, next === 'idle' || custom ? 'still' : next);
  } else {
    start(engine, custom ? 'still' : next);
  }
}

export function stepBakaAvatarMotion(engine: Engine, nowMs: number, reducedMotion: boolean) {
  if (engine.motion === 'still') return false;
  engine.startedAt ??= nowMs;
  engine.elapsed = (nowMs - engine.startedAt) / 1000;
  if (reducedMotion || engine.elapsed >= durations[engine.motion]) {
    start(engine, 'still');
    return false;
  }
  return true;
}

function blink(t: number, at: number) {
  const phase = (t - at) / 0.15;
  return phase > 0 && phase < 1 ? 1 - 0.87 * Math.sin(phase * Math.PI) : 1;
}

export function sampleBakaAvatarPose(engine: Engine, reducedMotion: boolean) {
  const { state, elapsed: t } = engine;
  const motion = reducedMotion ? 'still' : engine.motion;
  const pose = {
    dx: 0,
    dy: 0,
    tiltRad: state === 'failed' && !reducedMotion ? -0.09 : 0,
    scaleX: 1,
    scaleY: 1,
    eyeX: 0,
    eyeY: state === 'waiting-for-you' ? -0.55 : 0,
    eyeOpen: 1,
    eyeStyle: (state === 'failed' ? 'alert' : 'normal') as BakaEyeStyle,
    rippleProgress: 0,
    rippleAlpha: 0,
    badgeScale: 1,
  };

  if (motion === 'thinking') {
    const phase = (t / 1.65) * Math.PI * 2;
    const scan = Math.sin(phase);
    const lift = scan * scan;
    pose.tiltRad = scan * 0.12;
    pose.dy = -0.72 * lift;
    pose.scaleY = 1 + 0.032 * lift;
    pose.scaleX = 1 - 0.022 * lift;
    pose.eyeX = Math.sin(phase + 0.35) * 1.08;
    pose.eyeY = -0.35 - 0.32 * lift;
    pose.eyeOpen = blink(t % 3.3, 3.02);
  } else if (motion === 'waiting-for-you') {
    const hop = Math.min(1, t / 0.68) * Math.PI;
    const lift = Math.sin(hop) ** 2;
    pose.dy = -1.65 * lift;
    pose.tiltRad = Math.sin(2 * hop) * 0.14;
    pose.scaleX = 1 - 0.045 * lift;
    pose.scaleY = 1 + 0.055 * lift;
    pose.eyeY -= 0.45 * lift;
    pose.eyeOpen = blink(t, 0.78);
    pose.rippleProgress = t / durations[motion];
    pose.rippleAlpha = 0.48 * (1 - pose.rippleProgress) ** 2;
  } else if (motion === 'failed') {
    pose.dx = 2.15 * Math.sin(t * Math.PI * 13) * Math.exp(-6.2 * t);
    pose.tiltRad += pose.dx * 0.045;
  } else if (motion === 'has-news' || motion === 'completed') {
    const progress = t / durations[motion];
    const phase = progress * Math.PI * (motion === 'completed' ? 3 : 1);
    const lift = Math.sin(phase) ** 2 * (1 - 0.8 * progress);
    pose.dy = -1.85 * lift;
    pose.scaleY = 1 + 0.05 * lift;
    pose.scaleX = 1 - 0.035 * lift;
    pose.tiltRad = 0.15 * Math.sin(phase * 2) * (1 - progress);
    if (progress < 0.7) pose.eyeStyle = 'happy';
  }

  if (motion !== 'still' && t < 0.4) {
    const progress = t / 0.4;
    pose.badgeScale = 1 - Math.cos(progress * Math.PI * 3) * (1 - progress) ** 4;
  }
  return pose;
}

export type BakaAvatarPose = ReturnType<typeof sampleBakaAvatarPose>;

export function createBakaAvatarDriver(options: {
  initialState: BakaAvatarState;
  isReducedMotion: () => boolean;
  isVisible?: () => boolean;
  isCustom?: () => boolean;
  subscribeFrame: (cb: (nowMs: number) => boolean) => () => void;
  onFrame: (nowMs: number) => void;
  scheduleTimeout?: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearScheduledTimeout?: (id: ReturnType<typeof setTimeout>) => void;
}) {
  const engine = createBakaAvatarMotion(options.initialState);
  const setTimer = options.scheduleTimeout ?? setTimeout;
  const clearTimer = options.clearScheduledTimeout ?? clearTimeout;

  let unsubscribe: (() => void) | null = null;
  let wakeTimer: ReturnType<typeof setTimeout> | null = null;
  let lastEmitMs = -Infinity;
  let paused = options.isReducedMotion() || !(options.isVisible?.() ?? true);
  let custom = options.isCustom?.() ?? false;

  function stop() {
    unsubscribe?.();
    unsubscribe = null;
    if (wakeTimer !== null) clearTimer(wakeTimer);
    wakeTimer = null;
  }

  function frame(nowMs: number) {
    if (nowMs - lastEmitMs < 16) return true;
    lastEmitMs = nowMs;
    const keep = stepBakaAvatarMotion(engine, nowMs, false);
    if (!keep) {
      unsubscribe = null;
      if (engine.state === 'waiting-for-you') {
        wakeTimer = setTimer(() => {
          wakeTimer = null;
          start(engine, 'waiting-for-you');
          unsubscribe = options.subscribeFrame(frame);
        }, 1800);
      }
    }
    options.onFrame(nowMs);
    return keep;
  }

  function sync(next: BakaAvatarState, reducedMotion: boolean, visible = true) {
    const nextPaused = reducedMotion || !visible;
    const nextCustom = options.isCustom?.() ?? false;
    if (engine.state === next && nextPaused === paused && custom === nextCustom) return;
    stop();
    setBakaAvatarMotionState(engine, next, nextPaused || paused, nextCustom);
    if (
      paused &&
      !nextPaused &&
      !nextCustom &&
      (next === 'thinking' || next === 'waiting-for-you')
    ) {
      start(engine, next);
    }
    paused = nextPaused;
    custom = nextCustom;
    lastEmitMs = -Infinity;
    if (engine.motion !== 'still') unsubscribe = options.subscribeFrame(frame);
  }

  if (paused || custom) start(engine, 'still');
  else if (engine.motion !== 'still') unsubscribe = options.subscribeFrame(frame);

  return { engine, sync, stop };
}
