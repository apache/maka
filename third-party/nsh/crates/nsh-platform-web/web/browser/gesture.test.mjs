// The browser host's touch and responder handlers without a browser or
// nsh.wasm: `node --test crates/nsh-platform-web/web/browser/gesture.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { createGestures } from "./gesture.js";

function browserGestures() {
  let nextId = 1, current, boundary;
  const caught = [];
  const invoke = (op) => {
    if (op === 700) return nextId++;
    if (op === 701) return {};
  };
  const values = { nodes: new Map() };
  const reactive = {
    batch: fn => fn(),
    untracked: fn => fn(),
    runWithOwner(owner, fn) {
      const previous = current;
      current = owner;
      try { return fn(); } finally { current = previous; }
    },
    protect(fn) {
      try { return fn(); }
      catch (error) {
        if (boundary !== undefined && current === boundary) { caught.push(error); return; }
        throw error;
      }
    },
  };
  const dom = { listen() {} };
  const gestures = createGestures(invoke, values, reactive, dom, () => true, () => {});
  const node = id => {
    const value = {};
    values.nodes.set(id, { deref: () => value });
    return value;
  };
  const makeBoundary = () => (boundary = {});
  return { gestures, node, makeBoundary, caught };
}

const touch = (phase, path) => ({
  phase, timestamp: 0,
  points: [{
    identifier: 1, target: path[0], path, pageX: 0, pageY: 0,
    locationX: 0, locationY: 0, changed: true, timestamp: 0,
  }],
});

test("an error thrown by onTouchStart under a boundary reaches the boundary and does not leave dispatch", () => {
  const { gestures, node, makeBoundary, caught } = browserGestures();
  const target = node(1), owner = makeBoundary(), error = new Error("onTouchStart");
  gestures.set(target, "onTouchStart", () => { throw error; }, owner);
  assert.doesNotThrow(() => gestures.dispatch(touch("start", [1])));
  assert.deepEqual(caught, [error]);
});

test("a responder whose onResponderEnd throws under a boundary still gets onResponderRelease", () => {
  const { gestures, node, makeBoundary, caught } = browserGestures();
  const target = node(1), owner = makeBoundary(), error = new Error("onResponderEnd");
  let released = false;
  gestures.set(target, "onStartShouldSetResponder", () => true, owner);
  gestures.set(target, "onResponderEnd", () => { throw error; }, owner);
  gestures.set(target, "onResponderRelease", () => { released = true; }, owner);
  gestures.dispatch(touch("start", [1]));
  gestures.dispatch(touch("end", [1]));
  assert.equal(released, true);
  assert.deepEqual(caught, [error]);
});

test("without a boundary an error thrown by onTouchStart leaves dispatch", () => {
  const { gestures, node, caught } = browserGestures();
  const target = node(1), error = new Error("onTouchStart");
  gestures.set(target, "onTouchStart", () => { throw error; });
  assert.throws(() => gestures.dispatch(touch("start", [1])), error);
  assert.deepEqual(caught, []);
});

test("a handler that does not throw gets its event and its return value counts", () => {
  const { gestures, node, caught } = browserGestures();
  const target = node(1);
  let received, becameResponder = false;
  gestures.set(target, "onStartShouldSetResponder", event => { received = event; return true; });
  gestures.set(target, "onResponderStart", () => { becameResponder = true; });
  gestures.dispatch(touch("start", [1]));
  assert.equal(received?.identifier, 1);
  assert.equal(becameResponder, true);
  assert.deepEqual(caught, []);
});
