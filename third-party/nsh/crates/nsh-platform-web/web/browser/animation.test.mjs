// The browser host's animation facade without a browser or nsh.wasm:
// `node --test crates/nsh-platform-web/web/browser/animation.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { createAnimation } from "./animation.js";

function browserAnimation() {
  const calls = [];
  const invoke = (op, args) => {
    calls.push([op, args]);
    if (op === 501) return { curves: [], motions: {}, types: [], properties: [], presets: {} };
    if (op === 506) return args[1];
    if (op === 507) return args[0][1];
  };
  const { api: { Animated, AnimatedValue, createMotion } } = createAnimation(invoke, () => true, () => {}, { api: { reduceMotion: () => false } });
  const startedSpecs = () => calls.filter(([op, args]) => op === 500 && args[0][0] === 8).map(([, args]) => args[0][3]);
  const ops = () => calls.filter(([op]) => op === 500).map(([, args]) => args[0]);
  return { Animated, AnimatedValue, createMotion, startedSpecs, ops };
}

test("stagger taken out of Animated gives the same spec as Animated.stagger for the same animations", () => {
  const { Animated, startedSpecs } = browserAnimation();
  const animations = [Animated.delay(10), Animated.delay(20)];
  Animated.stagger(60, animations).start();
  const { stagger } = Animated;
  stagger(60, animations).start();
  assert.deepEqual(startedSpecs()[1], startedSpecs()[0]);
});

test("play taken out of a motion starts the same spec as motion.play for the same motion object", () => {
  const { createMotion, startedSpecs } = browserAnimation();
  const motion = createMotion();
  motion.play({ duration: 100 });
  const { play } = motion;
  play({ duration: 100 }).catch(() => {});
  assert.deepEqual(startedSpecs()[1], startedSpecs()[0]);
});

test("Animated.stagger makes a parallel of sequences delayed by 0, 60 and 120 ms", () => {
  const { Animated, startedSpecs } = browserAnimation();
  const animations = [Animated.delay(10), Animated.delay(20), Animated.delay(30)];
  Animated.stagger(60, animations).start();
  assert.deepEqual(startedSpecs(), [{
    type: "parallel",
    children: [
      { type: "sequence", children: [{ type: "delay", ms: 0 }, { type: "delay", ms: 10 }] },
      { type: "sequence", children: [{ type: "delay", ms: 60 }, { type: "delay", ms: 20 }] },
      { type: "sequence", children: [{ type: "delay", ms: 120 }, { type: "delay", ms: 30 }] },
    ],
    stopTogether: true,
  }]);
});

test("Animated.stagger with an empty list makes a parallel with no children", () => {
  const { Animated, startedSpecs } = browserAnimation();
  Animated.stagger(60, []).start();
  assert.deepEqual(startedSpecs(), [{ type: "parallel", children: [], stopTogether: true }]);
});

test("AnimatedValue.adjust sends atomic ANIMATION_ADJUST op with factor and offset", () => {
  const { AnimatedValue, ops } = browserAnimation();
  const value = new AnimatedValue(10);
  value.adjust(2, -5);
  assert.deepEqual(ops().slice(-2), [
    [0, value.__av, 10],
    [16, value.__av, 2, -5],
  ]);
});
