import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createDom } from "./dom.js";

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
