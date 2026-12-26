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

/**
 * Shared physics, timing, and burst-scheduling tokens for the 5-state sidebar Baka avatar.
 * Distances are expressed in the 24pt Baka icon coordinate grid so motion scales
 * proportionally from 16px sidebar entries to larger preview surfaces.
 *
 * Scheduling policy: active motion runs on rAF; resting phases unsubscribe rAF completely
 * (0Hz) and rely on a single wake timer (or stay permanently 0Hz once settled for `failed`).
 */
export const BAKA_MOTION_TOKENS = {
  /** Idle stays at 0Hz between bursts; wakes every 4s for a 0.48s blink + gentle breath. */
  idle: {
    burstDurationSec: 0.48,
    settleDurationSec: 0.36,
    wakeIntervalMs: 4000,
    breathDy: 0.5,
    breathSquash: 0.028,
    blinkStartSec: 0.14,
    blinkDurationSec: 0.16,
  },
  /** Thinking runs continuously: rhythmic head bob, eye scan, and orbiting comet arc. */
  thinking: {
    bobPeriodSec: 1.35,
    tiltDeg: 9.5,
    bobDy: 0.95,
    squash: 0.045,
    gazeX: 1.15,
    gazeY: -0.45,
    orbitPeriodSec: 1.55,
    orbitArcRad: Math.PI * 0.78,
  },
  /** Waiting-for-you runs a 1.18s hop + ripple burst, then rests at 0Hz until the next beat. */
  waiting: {
    burstDurationSec: 1.18,
    nudgeWindowSec: 0.72,
    restIntervalMs: 970,
    hopDy: 2.35,
    tiltDeg: 11,
    rippleStartSec: 0.12,
    rippleDurationSec: 1.05,
  },
  /** Has-news runs a 0.78s spring pop + happy eyes + staggered badge burst, then periodic soft wiggle. */
  news: {
    initialBurstSec: 0.78,
    revisitBurstSec: 0.68,
    restIntervalMs: 3400,
    wiggleDeg: 13,
    hopDy: 1.75,
    badgeDelaySec: 0.07,
    badgeDurationSec: 0.42,
  },
  /** Failed runs a single 0.72s damped horizontal error shake, then rests permanently at 0Hz. */
  failed: {
    burstDurationSec: 0.72,
    shakeDurationSec: 0.62,
    shakeAmp: 2.55,
    shakeFreqHz: 7.5,
    shakeDecay: 6.2,
    settledTiltDeg: -5.5,
    badgeDurationSec: 0.34,
  },
  /** Frame cadence cap (ms) while an animation burst or continuous state is active. */
  activeFrameMs: 16,
} as const;

export type BakaEyeStyle = 'normal' | 'happy' | 'alert';

export type BakaAvatarPose = {
  /** Translation in 24pt icon grid coordinates. */
  readonly dx: number;
  readonly dy: number;
  /** Rotation in radians around the head center (12, 12.6). */
  readonly tiltRad: number;
  /** Squash & stretch factors around head center. */
  readonly scaleX: number;
  readonly scaleY: number;
  /** Eye gaze offset in 24pt grid units. */
  readonly eyeX: number;
  readonly eyeY: number;
  /** Eye openness [0.12 = closed blink, 1 = fully open]. */
  readonly eyeOpen: number;
  /** Expressive eye shape for the current state/moment. */
  readonly eyeStyle: BakaEyeStyle;
  /** Thinking orbiting comet arc progress [0..1] and alpha [0..1]. */
  readonly orbitPhase: number;
  readonly orbitAlpha: number;
  /** Waiting ripple ping progress [0..1] and alpha [0..1]. */
  readonly rippleProgress: number;
  readonly rippleAlpha: number;
  /** Soft ambient glow alpha [0..1] behind the silhouette. */
  readonly glowAlpha: number;
  /** Corner badge spring scale [0..~1.25] and opacity [0..1]. */
  readonly badgeScale: number;
  readonly badgeAlpha: number;
};

type BurstKind =
  | 'none'
  | 'continuous'
  | 'idle-settle'
  | 'idle-blink'
  | 'waiting'
  | 'news-entry'
  | 'news-revisit'
  | 'failed';

export type BakaAvatarMotionEngine = {
  state: BakaAvatarState;
  burst: BurstKind;
  burstElapsedSec: number;
  lastNowMs: number | null;
  /** Smoothed pose channels so state transitions blend smoothly without harsh jumps. */
  dx: number;
  dy: number;
  tiltRad: number;
  scaleX: number;
  scaleY: number;
  eyeX: number;
  eyeY: number;
  orbitAlpha: number;
  orbitPhase: number;
  glowAlpha: number;
  badgeScale: number;
  badgeAlpha: number;
};

const DEG = Math.PI / 180;

function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

/** Underdamped spring curve: starts at 0, overshoots once cleanly, settles at 1. */
function springOvershoot(t: number, freq = 9.5, damping = 5.4): number {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  return 1 - Math.exp(-damping * t) * Math.cos(freq * t);
}

function settledGlowAlpha(state: BakaAvatarState): number {
  if (state === 'thinking') return 0.14;
  if (state === 'waiting-for-you') return 0.15;
  if (state === 'failed') return 0.14;
  return 0;
}

function snapToSettled(engine: BakaAvatarMotionEngine, reducedMotion: boolean): void {
  const state = engine.state;
  const hasBadge = state !== 'idle' && state !== 'thinking';
  engine.burst = 'none';
  engine.burstElapsedSec = 0;
  engine.lastNowMs = null;
  engine.dx = 0;
  engine.dy = 0;
  engine.tiltRad =
    !reducedMotion && state === 'failed' ? BAKA_MOTION_TOKENS.failed.settledTiltDeg * DEG : 0;
  engine.scaleX = 1;
  engine.scaleY = 1;
  engine.eyeX = 0;
  engine.eyeY = state === 'waiting-for-you' && !reducedMotion ? -0.55 : 0;
  engine.orbitAlpha = state === 'thinking' ? (reducedMotion ? 0.85 : 1) : 0;
  engine.glowAlpha = settledGlowAlpha(state);
  engine.badgeScale = hasBadge ? 1 : 0;
  engine.badgeAlpha = hasBadge ? 1 : 0;
}

function initialBurstForState(state: BakaAvatarState): BurstKind {
  switch (state) {
    case 'thinking':
      return 'continuous';
    case 'waiting-for-you':
      return 'waiting';
    case 'has-news':
      return 'news-entry';
    case 'failed':
      return 'failed';
    case 'idle':
      return 'none';
  }
}

export function nextBakaAvatarWakeDelayMs(state: BakaAvatarState): number | null {
  switch (state) {
    case 'idle':
      return BAKA_MOTION_TOKENS.idle.wakeIntervalMs;
    case 'waiting-for-you':
      return BAKA_MOTION_TOKENS.waiting.restIntervalMs;
    case 'has-news':
      return BAKA_MOTION_TOKENS.news.restIntervalMs;
    case 'thinking':
    case 'failed':
      return null;
  }
}

export function createBakaAvatarMotion(initialState: BakaAvatarState): BakaAvatarMotionEngine {
  const hasBadge = initialState !== 'idle' && initialState !== 'thinking';
  return {
    state: initialState,
    burst: initialBurstForState(initialState),
    burstElapsedSec: 0,
    lastNowMs: null,
    dx: 0,
    dy: 0,
    tiltRad: initialState === 'failed' ? BAKA_MOTION_TOKENS.failed.settledTiltDeg * DEG : 0,
    scaleX: 1,
    scaleY: 1,
    eyeX: 0,
    eyeY: initialState === 'waiting-for-you' ? -0.55 : 0,
    orbitAlpha: initialState === 'thinking' ? 1 : 0,
    orbitPhase: 0,
    glowAlpha: settledGlowAlpha(initialState),
    badgeScale: hasBadge ? 1 : 0,
    badgeAlpha: hasBadge ? 1 : 0,
  };
}

export function triggerBakaAvatarWakeBurst(engine: BakaAvatarMotionEngine): boolean {
  engine.burstElapsedSec = 0;
  engine.lastNowMs = null;
  switch (engine.state) {
    case 'idle':
      engine.burst = 'idle-blink';
      return true;
    case 'waiting-for-you':
      engine.burst = 'waiting';
      return true;
    case 'has-news':
      engine.burst = 'news-revisit';
      return true;
    case 'thinking':
      engine.burst = 'continuous';
      return true;
    case 'failed':
      engine.burst = 'none';
      return false;
  }
}

export function setBakaAvatarMotionState(
  engine: BakaAvatarMotionEngine,
  next: BakaAvatarState,
  reducedMotion: boolean,
): void {
  const prev = engine.state;
  if (prev === next && !reducedMotion) return;
  engine.state = next;
  engine.burstElapsedSec = 0;
  engine.lastNowMs = null;

  if (reducedMotion) {
    snapToSettled(engine, true);
    return;
  }

  if (next === 'idle') {
    // Smoothly glide back to neutral if transitioning from a tilted/active state; otherwise rest at 0Hz.
    engine.burst = prev !== 'idle' ? 'idle-settle' : 'none';
    return;
  }

  engine.burst = initialBurstForState(next);

  // Kick off crisp spring entry for badge states so the corner mark pops in dynamically.
  if (next === 'has-news' || next === 'failed' || next === 'waiting-for-you') {
    engine.badgeScale = 0;
    engine.badgeAlpha = 0;
  }
}

function computeBurstBlinkOpen(elapsedSec: number, startSec: number, durationSec: number): number {
  if (elapsedSec < startSec || elapsedSec > startSec + durationSec) return 1;
  const u = (elapsedSec - startSec) / durationSec;
  const close = u < 0.42 ? u / 0.42 : 1 - (u - 0.42) / 0.58;
  return 1 - 0.88 * Math.sin(close * Math.PI * 0.5);
}

/**
 * Advances the physical avatar animation by one frame.
 * Returns `false` as soon as the current burst finishes settling (or when reducedMotion is on)
 * so the driver unsubscribes rAF completely until the next wake timer or state change.
 */
export function stepBakaAvatarMotion(
  engine: BakaAvatarMotionEngine,
  nowMs: number,
  reducedMotion: boolean,
): boolean {
  if (reducedMotion) {
    snapToSettled(engine, true);
    return false;
  }
  if (engine.burst === 'none') {
    engine.lastNowMs = null;
    return false;
  }

  const dt =
    engine.lastNowMs === null
      ? 1 / 60
      : Math.max(0.001, Math.min(0.06, (nowMs - engine.lastNowMs) / 1000));
  engine.lastNowMs = nowMs;
  engine.burstElapsedSec += dt;

  const t = engine.burstElapsedSec;
  const burst = engine.burst;

  let targetDx = 0;
  let targetDy = 0;
  let targetTilt = 0;
  let targetScaleX = 1;
  let targetScaleY = 1;
  let targetEyeX = 0;
  let targetEyeY = 0;
  let targetOrbitAlpha = 0;
  let targetGlowAlpha = settledGlowAlpha(engine.state);
  let targetBadgeScale = engine.state !== 'idle' && engine.state !== 'thinking' ? 1 : 0;
  let targetBadgeAlpha = targetBadgeScale;
  let burstDuration: number | null = null;
  let crisp = false;

  if (burst === 'idle-settle') {
    burstDuration = BAKA_MOTION_TOKENS.idle.settleDurationSec;
  } else if (burst === 'idle-blink') {
    const cfg = BAKA_MOTION_TOKENS.idle;
    burstDuration = cfg.burstDurationSec;
    const wave = Math.sin(clamp(t / cfg.burstDurationSec, 0, 1) * Math.PI);
    targetDy = -wave * cfg.breathDy;
    targetScaleY = 1 + wave * cfg.breathSquash;
    targetScaleX = 1 - wave * cfg.breathSquash * 0.55;
  } else if (burst === 'continuous') {
    const cfg = BAKA_MOTION_TOKENS.thinking;
    const w = (t / cfg.bobPeriodSec) * Math.PI * 2;
    targetTilt = Math.sin(w) * cfg.tiltDeg * DEG;
    const bounce = Math.abs(Math.sin(w));
    targetDy = -bounce * cfg.bobDy;
    targetScaleY = 1 + (bounce - 0.4) * cfg.squash;
    targetScaleX = 1 - (bounce - 0.4) * cfg.squash * 0.65;
    targetEyeX = Math.sin(w + 0.35) * cfg.gazeX;
    targetEyeY = cfg.gazeY - bounce * 0.25;
    targetOrbitAlpha = 1;
    targetGlowAlpha = 0.14 + 0.06 * Math.sin(w * 0.8);
    engine.orbitPhase = (engine.orbitPhase + dt / cfg.orbitPeriodSec) % 1;
  } else if (burst === 'waiting') {
    const cfg = BAKA_MOTION_TOKENS.waiting;
    burstDuration = cfg.burstDurationSec;
    crisp = t < cfg.nudgeWindowSec;
    if (t < cfg.nudgeWindowSec) {
      const u = t / cfg.nudgeWindowSec;
      if (u < 0.18) {
        const p = u / 0.18;
        targetDy = 0.65 * Math.sin(p * Math.PI);
        targetScaleY = 1 - 0.09 * Math.sin(p * Math.PI);
        targetScaleX = 1 + 0.07 * Math.sin(p * Math.PI);
      } else if (u < 0.72) {
        const p = (u - 0.18) / 0.54;
        const arc = Math.sin(p * Math.PI);
        targetDy = -cfg.hopDy * arc;
        targetScaleY = 1 + 0.09 * arc;
        targetScaleX = 1 - 0.06 * arc;
        targetTilt = Math.sin(p * Math.PI * 2) * cfg.tiltDeg * DEG;
      } else {
        const p = (u - 0.72) / 0.28;
        const settle = Math.sin(p * Math.PI) * (1 - p);
        targetDy = 0.45 * settle;
        targetScaleY = 1 - 0.06 * settle;
        targetScaleX = 1 + 0.05 * settle;
      }
    }
    targetEyeY = -0.55;
    targetGlowAlpha = 0.15 + 0.06 * Math.sin(clamp(t / cfg.burstDurationSec, 0, 1) * Math.PI);
    if (engine.badgeAlpha < 0.99 || t < 0.4) {
      const badgeU = clamp(t / 0.36, 0, 1);
      targetBadgeScale = springOvershoot(badgeU, 10, 5.2);
      targetBadgeAlpha = clamp(t / 0.16, 0, 1);
    }
  } else if (burst === 'news-entry' || burst === 'news-revisit') {
    const cfg = BAKA_MOTION_TOKENS.news;
    const isInitial = burst === 'news-entry';
    const dur = isInitial ? cfg.initialBurstSec : cfg.revisitBurstSec;
    burstDuration = dur;
    crisp = true;
    const u = clamp(t / dur, 0, 1);
    const env = Math.exp(-3.4 * u);
    const amp = isInitial ? 1 : 0.48;
    const pop = isInitial ? springOvershoot(u, 11, 5.5) : 1 + 0.08 * Math.sin(u * Math.PI) * env;
    targetScaleX = isInitial ? 0.84 + 0.16 * pop : 1 + (pop - 1);
    targetScaleY = isInitial ? 0.84 + 0.16 * pop : 1 + (pop - 1) * 1.1;
    targetDy = -cfg.hopDy * amp * Math.sin(u * Math.PI) * Math.exp(-1.5 * u);
    targetTilt = Math.sin(u * Math.PI * 3) * cfg.wiggleDeg * amp * env * DEG;
    targetEyeY = isInitial && t < 0.55 ? -0.3 : 0;
    targetGlowAlpha = isInitial ? 0.18 * Math.max(0, 1 - t / dur) : 0;
    if (isInitial) {
      const badgeElapsed = Math.max(0, t - cfg.badgeDelaySec);
      const badgeU = clamp(badgeElapsed / cfg.badgeDurationSec, 0, 1);
      targetBadgeScale = badgeElapsed > 0 ? springOvershoot(badgeU, 11.5, 4.8) : 0;
      targetBadgeAlpha = clamp(badgeElapsed / 0.14, 0, 1);
    }
  } else if (burst === 'failed') {
    const cfg = BAKA_MOTION_TOKENS.failed;
    burstDuration = cfg.burstDurationSec;
    crisp = t < cfg.shakeDurationSec;
    if (t < cfg.shakeDurationSec) {
      const decay = Math.exp(-cfg.shakeDecay * t);
      const wave = Math.sin(t * Math.PI * 2 * cfg.shakeFreqHz);
      targetDx = cfg.shakeAmp * wave * decay;
      targetTilt = (cfg.settledTiltDeg + targetDx * 3.4) * DEG;
      targetScaleX = 1 + 0.06 * Math.abs(wave) * decay;
      targetScaleY = 1 - 0.05 * Math.abs(wave) * decay;
    } else {
      targetTilt = cfg.settledTiltDeg * DEG;
    }
    const badgeU = clamp(t / cfg.badgeDurationSec, 0, 1);
    targetBadgeScale = springOvershoot(badgeU, 10.5, 5.4);
    targetBadgeAlpha = clamp(t / 0.12, 0, 1);
  }

  const follow = Math.min(1, dt * (crisp ? 34 : 16));
  engine.dx += (targetDx - engine.dx) * follow;
  engine.dy += (targetDy - engine.dy) * follow;
  engine.tiltRad += (targetTilt - engine.tiltRad) * follow;
  engine.scaleX += (targetScaleX - engine.scaleX) * follow;
  engine.scaleY += (targetScaleY - engine.scaleY) * follow;
  engine.eyeX += (targetEyeX - engine.eyeX) * Math.min(1, dt * 16);
  engine.eyeY += (targetEyeY - engine.eyeY) * Math.min(1, dt * 16);
  engine.orbitAlpha += (targetOrbitAlpha - engine.orbitAlpha) * Math.min(1, dt * 12);
  engine.glowAlpha += (targetGlowAlpha - engine.glowAlpha) * Math.min(1, dt * 12);
  engine.badgeScale += (targetBadgeScale - engine.badgeScale) * Math.min(1, dt * 28);
  engine.badgeAlpha += (targetBadgeAlpha - engine.badgeAlpha) * Math.min(1, dt * 24);

  if (burstDuration !== null && t >= burstDuration) {
    snapToSettled(engine, false);
    return false;
  }
  return true;
}

export function sampleBakaAvatarPose(
  engine: BakaAvatarMotionEngine,
  reducedMotion: boolean,
): BakaAvatarPose {
  const state = engine.state;
  const eyeStyle: BakaEyeStyle =
    state === 'failed'
      ? 'alert'
      : state === 'has-news' &&
          !reducedMotion &&
          engine.burst === 'news-entry' &&
          engine.burstElapsedSec < 0.65
        ? 'happy'
        : 'normal';

  if (reducedMotion) {
    const hasBadge = state !== 'idle' && state !== 'thinking';
    return {
      dx: 0,
      dy: 0,
      tiltRad: 0,
      scaleX: 1,
      scaleY: 1,
      eyeX: 0,
      eyeY: 0,
      eyeOpen: 1,
      eyeStyle,
      orbitPhase: 0.15,
      orbitAlpha: state === 'thinking' ? 0.85 : 0,
      rippleProgress: 0,
      rippleAlpha: 0,
      glowAlpha: state === 'thinking' || state === 'waiting-for-you' ? 0.15 : 0,
      badgeScale: hasBadge ? 1 : 0,
      badgeAlpha: hasBadge ? 1 : 0,
    };
  }

  let eyeOpen = 1;
  if (engine.burst === 'idle-blink') {
    eyeOpen = computeBurstBlinkOpen(
      engine.burstElapsedSec,
      BAKA_MOTION_TOKENS.idle.blinkStartSec,
      BAKA_MOTION_TOKENS.idle.blinkDurationSec,
    );
  } else if (engine.burst === 'waiting') {
    eyeOpen = computeBurstBlinkOpen(engine.burstElapsedSec, 0.78, 0.14);
  } else if (engine.burst === 'continuous') {
    const phase = engine.burstElapsedSec % 3.3;
    eyeOpen = computeBurstBlinkOpen(phase, 3.02, 0.13);
  }

  let rippleProgress = 0;
  let rippleAlpha = 0;
  if (engine.burst === 'waiting') {
    const cfg = BAKA_MOTION_TOKENS.waiting;
    const t = engine.burstElapsedSec;
    if (t >= cfg.rippleStartSec && t < cfg.rippleStartSec + cfg.rippleDurationSec) {
      rippleProgress = (t - cfg.rippleStartSec) / cfg.rippleDurationSec;
      rippleAlpha = Math.pow(1 - rippleProgress, 1.7) * 0.62;
    }
  }

  return {
    dx: engine.dx,
    dy: engine.dy,
    tiltRad: engine.tiltRad,
    scaleX: engine.scaleX,
    scaleY: engine.scaleY,
    eyeX: engine.eyeX,
    eyeY: engine.eyeY,
    eyeOpen,
    eyeStyle,
    orbitPhase: engine.orbitPhase,
    orbitAlpha: engine.orbitAlpha,
    rippleProgress,
    rippleAlpha,
    glowAlpha: engine.glowAlpha,
    badgeScale: Math.max(0, engine.badgeScale),
    badgeAlpha: clamp(engine.badgeAlpha, 0, 1),
  };
}

export function createBakaAvatarDriver(options: {
  initialState: BakaAvatarState;
  isReducedMotion: () => boolean;
  isVisible?: () => boolean;
  subscribeFrame: (cb: (nowMs: number) => boolean) => () => void;
  onFrame: (nowMs: number) => void;
  scheduleTimeout?: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearScheduledTimeout?: (id: ReturnType<typeof setTimeout>) => void;
}) {
  const engine = createBakaAvatarMotion(options.initialState);
  const visible = () => options.isVisible?.() ?? true;
  const paused = () => options.isReducedMotion() || !visible();
  const setTimer = options.scheduleTimeout ?? ((cb, ms) => setTimeout(cb, ms));
  const clearTimer = options.clearScheduledTimeout ?? ((id) => clearTimeout(id));

  let unsubscribe: (() => void) | null = null;
  let wakeTimer: ReturnType<typeof setTimeout> | null = null;
  let lastEmitMs = 0;
  let wasPaused = paused();

  const clearWake = () => {
    if (wakeTimer !== null) {
      clearTimer(wakeTimer);
      wakeTimer = null;
    }
  };

  const stopLoop = () => {
    unsubscribe?.();
    unsubscribe = null;
  };

  const stop = () => {
    stopLoop();
    clearWake();
  };

  const scheduleNextWake = () => {
    clearWake();
    if (paused() || unsubscribe) return;
    const delayMs = nextBakaAvatarWakeDelayMs(engine.state);
    if (delayMs === null) return;
    wakeTimer = setTimer(() => {
      wakeTimer = null;
      if (paused()) return;
      if (triggerBakaAvatarWakeBurst(engine)) {
        ensureLoop();
      }
    }, delayMs);
  };

  const ensureLoop = () => {
    if (unsubscribe || paused() || engine.burst === 'none') return;
    clearWake();
    lastEmitMs = 0;
    unsubscribe = options.subscribeFrame((nowMs) => {
      if (paused()) {
        unsubscribe = null;
        return false;
      }
      if (lastEmitMs !== 0 && nowMs - lastEmitMs < BAKA_MOTION_TOKENS.activeFrameMs) {
        return true;
      }
      lastEmitMs = nowMs;
      const keep = stepBakaAvatarMotion(engine, nowMs, false);
      options.onFrame(nowMs);
      if (!keep) {
        unsubscribe = null;
        scheduleNextWake();
      }
      return keep;
    });
  };

  const sync = (next: BakaAvatarState, reducedMotion: boolean, isVisible = true) => {
    const nextPaused = reducedMotion || !isVisible;
    const stateChanged = engine.state !== next;

    if (nextPaused) {
      stop();
      setBakaAvatarMotionState(engine, next, reducedMotion);
      if (!reducedMotion && !isVisible) {
        // Hidden workspace: pause cleanly without discarding settled posture.
        snapToSettled(engine, false);
      }
      wasPaused = true;
      return;
    }

    if (stateChanged) {
      stop();
      setBakaAvatarMotionState(engine, next, false);
    } else if (wasPaused) {
      // Returning from hidden workspace or turning off reduceMotion: resume smoothly.
      if (engine.state === 'thinking') {
        engine.burst = 'continuous';
        engine.burstElapsedSec = 0;
        engine.lastNowMs = null;
      } else {
        snapToSettled(engine, false);
      }
    }
    wasPaused = false;

    if (engine.burst !== 'none') {
      ensureLoop();
    } else {
      scheduleNextWake();
    }
  };

  sync(options.initialState, options.isReducedMotion(), visible());

  return { engine, sync, stop };
}
