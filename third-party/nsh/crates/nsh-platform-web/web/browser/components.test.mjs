import test from "node:test";
import assert from "node:assert/strict";
import { createComponents } from "./components.js";

// A component with a TSX `on…` handler reports it to the core's presence
// record (`Scope::has_listeners`, op 316), as the native JS host does:
// Slider only sends `change` while someone listens (#6420).
test("TSX event handlers mark the component as listened and clear it on cleanup", () => {
  const calls = [];
  const cleanups = [];
  const reactive = {
    getOwner: () => null, signal: () => () => false, cleanup: fn => cleanups.push(fn),
    renderEffect: fn => fn(), computed: fn => fn, untracked: fn => fn(),
  };
  let next = 1;
  const dom = { rt: { element: () => ({ id: next++ }), prop() {} } };
  const components = createComponents((op, args) => calls.push([op, args]), {}, reactive, dom);
  const spec = { name: "Slider", id: 0, props: [], events: ["change"], methods: [], hostProps: [] };
  const Slider = components.make(spec, () => {});
  const listened = () => calls.filter(([op]) => op === 316).map(([, [node, on]]) => [node.id, on]);

  const node = Slider({ onChange() {} });
  assert.deepEqual(listened(), [[node.id, true]]);
  for (const fn of cleanups) fn();
  assert.deepEqual(listened(), [[node.id, true], [node.id, false]]);

  calls.length = 0;
  Slider({});
  assert.deepEqual(listened(), []);
});
