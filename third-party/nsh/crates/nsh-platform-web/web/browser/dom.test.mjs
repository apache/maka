import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createDom, FOLLOWED } from "./dom.js";

/** The methods of nsh-js's nodes (`NODE_METHODS` in `src/dom.rs`). */
async function nativeNodeMethods() {
  const source = await readFile(new URL("../../../nsh-js/src/dom.rs", import.meta.url), "utf8");
  const start = source.indexOf("pub(crate) const NODE_METHODS: ");
  assert.ok(start >= 0, "dom.rs has no NODE_METHODS");
  const items = source.slice(start, source.indexOf("\n];\n", start));
  return [...items.matchAll(/\(\s*"(\w+)",\s*\d+,/g)].map(m => m[1]);
}

test("a node has every method of the native backends' nodes", async () => {
  const names = await nativeNodeMethods();
  assert.ok(names.includes("focus") && names.includes("animateLayout"), JSON.stringify(names));
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  createDom(() => { throw new Error("unexpected native operation"); }, values, { getOwner: () => null }, () => false, () => {});
  const node = values.makeNode(2);
  for (const name of names) assert.equal(typeof node[name], "function", `a node's \`${name}\``);
});

test("the props that take an element are the native backends'", async () => {
  const source = await readFile(new URL("../../../nsh-js/src/dom.rs", import.meta.url), "utf8");
  const names = source.match(/^const ELEMENT_PROPS: .* = (\[.*\]);$/m)?.[1];
  assert.ok(names, "dom.rs has no ELEMENT_PROPS");
  assert.deepEqual([...FOLLOWED], JSON.parse(names));
});

test("animateLayout sends the node a layout animation with the transition as its update phase", () => {
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  const calls = [];
  createDom((op, args) => { calls.push([op, args]); }, values, { getOwner: () => null }, () => true, () => {});
  const view = values.makeNode(2);
  const transition = { type: "bezier", bezier: [0.2, 0, 0, 1], duration: 320 };
  view.animateLayout(transition);
  view.animateLayout();
  view.animateLayout(300);
  assert.deepEqual(calls, [
    [314, [2, "layoutAnimation", { update: transition }]],
    [314, [2, "layoutAnimation", { update: {} }]],
    [314, [2, "layoutAnimation", { update: {} }]],
  ]);
  assert.throws(() => view.animateLayout.call({}, transition), TypeError);
});

test("WebView evaluate returns rejected promises on the browser backend", async () => {
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  createDom(() => { throw new Error("unexpected native operation"); }, values, { getOwner: () => null }, () => false, () => {});
  const web = values.makeNode(2);
  const unsupported = web.evaluate("document.title");
  assert.ok(unsupported instanceof Promise);
  await assert.rejects(unsupported, { code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" });
  await assert.rejects(web.evaluate(42), TypeError);
  await assert.rejects(web.evaluate.call(null, "1"), TypeError);
  await assert.rejects(web.evaluate("1", 5), TypeError);
});

test("imported assets retain app names and scope raw filenames to the package", () => {
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  const { rt } = createDom(() => { throw new Error("unexpected native operation"); }, values, { getOwner: () => null }, () => false, () => {});
  assert.equal(rt.assetUrl("asset:/shared/icon #?.svg", undefined), "asset:/shared/icon #?.svg");
  assert.equal(rt.assetUrl("asset:/shared/icon #?.svg", "asset:/plugin/one/ui/"), "asset:/plugin/one/ui/shared/icon%20%23%3F.svg");
  assert.equal(rt.assetUrl("asset:/shared/icon #?.svg", "asset:/plugin/two/ui/"), "asset:/plugin/two/ui/shared/icon%20%23%3F.svg");
  assert.equal(rt.assetUrl("asset:/a%20b.svg", "https://example.com/package/"), "https://example.com/package/a%2520b.svg");
  assert.throws(() => rt.assetUrl("asset:/x", "mailto:someone@example.com"), TypeError);
});

test("a template's instance is made as its elements, props, texts and appends are", () => {
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  const calls = [];
  let next = 2;
  const dom = createDom((op, args) => {
    calls.push([op, args.map(a => values.nodeIds.get(a) ?? a)]);
    if (op === 300 || op === 301) return values.makeNode(next++);
  }, values, { getOwner: () => null }, () => true, () => {});
  const t = dom.rt.template(["view", { testID: "card" }, ["text", null, "Hi"], ["view", null]]);
  dom.rt.clone(t);
  assert.deepEqual(calls, [
    [300, ["view"]],
    [303, [2, "testID", "card"]],
    [300, ["text"]],
    [301, ["Hi"]],
    [302, [3, 4, null]],
    [300, ["view"]],
    [302, [2, 3, null]],
    [302, [2, 5, null]],
  ]);
});

test("platform props skip unchanged keys unless a base prop wrote over them", () => {
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  const calls = [];
  const dom = createDom((op, args) => { calls.push([op, ...args]); }, values, { getOwner: () => null }, () => true, () => {});
  dom.setPlatform({ os: "web", desktop: false });
  const { prop } = dom.rt;
  const node = values.makeNode(2);
  const sets = () => calls.splice(0).filter(([op]) => op === 303).map(([, , name, value]) => [name, value]);
  const style = { opacity: 0.9 };
  prop(node, "style", { opacity: 0.1 });
  prop(node, "web", { style, testID: "x0" });
  assert.deepEqual(sets(), [["style", { opacity: 0.1 }], ["style", style], ["testID", "x0"]]);
  // Only the changed key is set again.
  prop(node, "web", { style, testID: "x1" });
  assert.deepEqual(sets(), [["testID", "x1"]]);
  // The base style wrote over it: the unchanged platform style is set again and wins.
  prop(node, "style", { opacity: 0.2 });
  prop(node, "web", { style, testID: "x2" });
  assert.deepEqual(sets(), [["style", { opacity: 0.2 }], ["style", style], ["testID", "x2"]]);
  prop(node, "web", { style, testID: "x3" });
  assert.deepEqual(sets(), [["testID", "x3"]]);
  // A removed key is cleared.
  prop(node, "web", { testID: "x3" });
  assert.deepEqual(sets(), [["style", undefined]]);
});

/** The runtime of compiled JSX over no engine, a node, and the effects it made. */
function propsRuntime(invoke = () => { throw new Error("unexpected native operation"); }) {
  const values = { nodeIds: new WeakMap(), nodes: new Map(), signals: new Map(), memos: new Map() };
  const runs = [];
  const reactive = { getOwner: () => null, untracked: run => run(), sharedReads: run => run(), runWithOwner: (_, run) => run(), renderEffect: run => { runs.push(run); run(); } };
  const { rt } = createDom(invoke, values, reactive, () => true, () => {});
  return { rt, node: values.makeNode(2), runs };
}

test("merged props take the element of a `ref={props.x}` no one passed", () => {
  const { rt, node } = propsRuntime();
  // What the component's `ref={props.inputRef}` compiles to.
  const give = props => rt.ref(props.inputRef, node) || (props.inputRef = node);
  const onFocus = () => {};
  const frozen = Object.freeze({ onFocus, inputRef: undefined });
  for (const spread of [{ onFocus }, { onFocus, inputRef: undefined }, frozen, () => ({ onFocus })]) {
    const own = { get label() { return "Search"; } };
    const props = rt.merge(spread, own);
    give(props);
    assert.equal(props.inputRef, node);
    assert.ok("inputRef" in props);
    assert.deepEqual(Object.keys(props).sort(), ["inputRef", "label", "onFocus"]);
    assert.equal(props.onFocus, onFocus);
    assert.equal(props.label, "Search");
    // The objects spread are the caller's: they stay as they were.
    assert.equal((typeof spread === "function" ? spread() : spread).inputRef, undefined);
    assert.deepEqual(Object.keys(own), ["label"]);
    // Props spread on again have it, and take their own.
    const again = rt.merge(props, { id: 1 });
    assert.equal(again.inputRef, node);
    again.inputRef = null;
    assert.deepEqual([again.inputRef, props.inputRef], [null, node]);
    // So does an object made from them.
    const made = Object.create(props);
    made.inputRef = null;
    assert.deepEqual([made.inputRef, props.inputRef], [null, node]);
    assert.ok(Object.hasOwn(made, "inputRef"));
  }
  // A function passed is called and stays.
  const got = [];
  const passed = rt.merge({ onFocus }, { inputRef: element => got.push(element) });
  give(passed);
  assert.deepEqual(got, [node]);
  assert.equal(typeof passed.inputRef, "function");
});

test("an accessor of merged props takes what is assigned, or refuses it without a setter", () => {
  const { rt, node } = propsRuntime();
  let value = 1;
  const props = rt.merge({ a: 1 }, { get inputRef() { return value; }, get x() { return value; }, set x(next) { value = next; } });
  for (const merged of [props, rt.merge(props, { b: 1 })]) {
    assert.throws(() => { merged.inputRef = node; }, TypeError);
    merged.x = value + 1;
    assert.deepEqual([merged.inputRef, merged.x], [value, value]);
  }
  assert.equal(value, 3);
});

test("merged props have what their sources have and nothing else", () => {
  const { rt } = propsRuntime();
  // `{...(on && { a: 1 })}`: what is no object adds nothing.
  for (const nothing of [false, null, undefined, 0, "", "text", () => false, () => undefined]) {
    for (const props of [rt.merge(nothing, { b: 2 }), rt.merge({ b: 2 }, nothing)]) {
      assert.deepEqual(Object.keys(props), ["b"]);
      assert.deepEqual([props.b, props.a], [2, undefined]);
      assert.deepEqual(["b" in props, "a" in props], [true, false]);
      props.a = 1;
      assert.equal(props.a, 1);
    }
  }
  const props = rt.merge({ a: 1, b: 1 }, { get b() { return 2; } });
  assert.deepEqual([Object.hasOwn(props, "a"), Object.hasOwn(props, "missing")], [true, false]);
  assert.equal(Object.getOwnPropertyDescriptor(props, "missing"), undefined);
  assert.equal(Object.getOwnPropertyDescriptor(props, "a").value, 1);
  assert.equal(Object.getOwnPropertyDescriptor(props, "b").get(), 2);
});

test("a spread on an element sets nothing when it is no object", () => {
  const { rt, node } = propsRuntime();
  // An operation fails the test (`propsRuntime`).
  for (const nothing of [false, null, undefined, 0, "", "text", () => false, () => undefined, () => "text"]) {
    rt.spread(node, nothing);
  }
});

test("an attribute written after a spread wins over it whenever the spread runs", () => {
  const sets = [];
  const { rt, node, runs } = propsRuntime((op, [, name, value]) => { assert.equal(op, 303); sets.push([name, value]); });
  let reads = 0;
  let props = { get testID() { reads++; return "spread"; }, cursor: "pointer" };
  // What `<View {...props()} testID="own" />` compiles to.
  rt.spread(node, () => props, { testID: 1 });
  rt.prop(node, "testID", "own");
  runs[0]();
  // Nor is it unset with what the spread no longer gives.
  props = undefined;
  runs[0]();
  assert.deepEqual(sets, [["cursor", "pointer"], ["testID", "own"], ["cursor", "pointer"], ["cursor", undefined]]);
  assert.equal(reads, 0);
});

test("an element among spread props is built once however often the others are set", () => {
  const sets = [];
  const { rt, node, runs } = propsRuntime((op, [, name, value]) => { assert.equal(op, 303); sets.push([name, value]); });
  let label = "a", built = 0;
  // What a wrapper's `<View {...props} />` gets for `<Card testID={label()}
  // tooltip={<Tooltip />} dragPreview={<Preview />} />`: a read builds one.
  rt.spread(node, {
    get testID() { return label; },
    get tooltip() { return `tooltip ${++built}`; },
    get dragPreview() { return `preview ${++built}`; },
  });
  assert.deepEqual(sets.splice(0), [["testID", "a"], ["tooltip", "tooltip 1"], ["dragPreview", "preview 2"]]);
  const [others, tooltip] = runs;
  label = "b";
  others();
  others();
  assert.deepEqual(sets.splice(0), [["testID", "b"], ["testID", "b"]]);
  // A signal of the tooltip's changed: it alone is built again.
  tooltip();
  assert.deepEqual(sets, [["tooltip", "tooltip 3"]]);
});

test("an element a spread's function gives is built once, and goes and comes with what the function gives", () => {
  const sets = [];
  const { rt, node, runs } = propsRuntime((op, [, name, value]) => { assert.equal(op, 303); sets.push([name, value]); });
  let label = "a", built = 0;
  let props = { get testID() { return label; }, get tooltip() { return `tooltip ${++built}`; } };
  rt.spread(node, () => props);
  label = "b";
  runs[0]();
  assert.deepEqual(sets.splice(0), [["testID", "a"], ["tooltip", "tooltip 1"], ["testID", "b"]]);
  // It gives other props: every effect that called it runs.
  for (props of [{}, { get tooltip() { return "again"; } }, { tooltip: "plain" }]) {
    for (const run of [...runs]) run();
  }
  assert.deepEqual(sets.splice(0), [["testID", undefined], ["tooltip", undefined], ["tooltip", "again"], ["tooltip", "plain"]]);

  // An element that is a plain value is of one call of the function, which is
  // not called once more for it.
  let calls = 0;
  runs.length = 0;
  rt.spread(node, () => ({ testID: "card", tooltip: `call ${++calls}` }));
  runs[0]();
  assert.deepEqual(sets.splice(0), [["testID", "card"], ["tooltip", "call 1"], ["testID", "card"], ["tooltip", "call 2"]]);

  // Such an element goes for a getter that gives none.
  let own = true;
  runs.length = 0;
  rt.spread(node, () => own ? { tooltip: "own" } : { get tooltip() {} });
  own = false;
  runs[0]();
  assert.deepEqual(sets, [["tooltip", "own"], ["tooltip", undefined]]);
});

test("disposing an owner wakes the engine to release its nodes", () => {
  const log = [];
  const cleanups = [];
  const values = { nodeIds: new WeakMap(), nodes: new Map() };
  createDom(op => { log.push(op); }, values, { getOwner: () => [1, 1], cleanup: fn => cleanups.push(fn) }, () => true, () => log.push("wake"));
  values.makeNode(2);
  for (const fn of cleanups) fn();
  assert.deepEqual(log, [317, "wake"]);
});
