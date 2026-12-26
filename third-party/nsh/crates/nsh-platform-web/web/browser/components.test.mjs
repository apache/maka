import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createComponents } from "./components.js";
import { createDom } from "./dom.js";
import { createLists, itemsProps } from "./list.js";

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
  const components = createComponents((op, args) => calls.push([op, args]), {}, reactive, dom, () => {});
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

// The props one update of a component's props effect sends are one run: ops
// 210 and 211 mark where it begins and ends, as the native JS host marks it,
// so the core applies them in one batch (`nsh_core::PropRuns`), a text with
// the folds and the scroll that came with it.
test("one run of a component's props effect is marked from its first prop to its last", () => {
  const calls = [];
  const reactive = {
    getOwner: () => null, signal: () => () => false, cleanup() {},
    renderEffect: fn => fn(), computed: fn => fn, untracked: fn => fn(),
  };
  const dom = { rt: { element: () => ({ id: 1 }), prop() {} } };
  const components = createComponents((op, args) => { calls.push(op === 206 ? [op, args[2]] : [op]); }, {}, reactive, dom, () => {});
  const spec = {
    name: "Editor", id: 0, events: [], methods: [], hostProps: [],
    props: [{ name: "value", kind: "value" }, { name: "folds", kind: "value" }, { name: "scrollPosition", kind: "value" }],
  };
  components.make(spec, () => {})({ value: "text", folds: [], scrollPosition: 3 });
  assert.deepEqual(calls, [[210], [206, "value"], [206, "folds"], [206, "scrollPosition"], [211]]);
});

test("a run of a component's props effect ends when a prop throws", () => {
  const calls = [];
  const reactive = {
    getOwner: () => null, signal: () => () => false, cleanup() {},
    renderEffect: fn => fn(), computed: fn => fn, untracked: fn => fn(),
  };
  const dom = { rt: { element: () => ({ id: 1 }), prop() {} } };
  const invoke = op => { calls.push(op); if (op === 206) throw new Error("refused"); };
  const components = createComponents(invoke, {}, reactive, dom, () => {});
  const spec = { name: "Editor", id: 0, events: [], methods: [], hostProps: [], props: [{ name: "value", kind: "value" }] };
  assert.throws(() => components.make(spec, () => {})({ value: "text" }), /refused/);
  assert.deepEqual(calls, [210, 206, 211]);
});

/** Components on the real JSX runtime over no engine: the props set on nodes, and the effects made, a component's props effect the first. */
function componentsRuntime() {
  const values = { nodeIds: new WeakMap(), nodes: new Map(), signals: new Map(), memos: new Map() };
  const sets = [], runs = [];
  let next = 2;
  const invoke = (op, args) => {
    if (op === 300) return values.makeNode(next++);
    if (op === 303 && args[1] !== "component") sets.push(args.slice(1));
  };
  const reactive = {
    getOwner: () => null, signal: () => () => false, cleanup() {}, computed: fn => fn, untracked: fn => fn(), sharedReads: fn => fn(),
    runWithOwner: (_, fn) => fn(), renderEffect: fn => { runs.push(fn); fn(); },
  };
  const dom = createDom(invoke, values, reactive, () => true, () => {});
  const Button = createComponents(invoke, values, reactive, dom, () => {})
    .make({ name: "Button", id: 0, props: [], events: [], methods: [], hostProps: ["testID", "tooltip"] }, () => {});
  return { Button, rt: dom.rt, sets, runs };
}

// `tooltip={<Tooltip>…</Tooltip>}` is a getter that builds the element each
// time it is read: read by the effect that sends every prop, a shown tooltip
// was replaced, and gone, whenever another prop changed.
test("a component's tooltip is built once however often its other props are sent", () => {
  const { Button, sets, runs } = componentsRuntime();
  let label = "a", built = 0;
  Button({ get testID() { return label; }, get tooltip() { return `tooltip ${++built}`; } });
  assert.deepEqual(sets.splice(0), [["testID", "a"], ["tooltip", "tooltip 1"]]);
  const [props, tooltip] = runs;
  label = "b";
  props();
  label = "c";
  props();
  assert.deepEqual(sets.splice(0), [["testID", "b"], ["testID", "c"]]);
  // A signal of the tooltip's changed: it alone is built again.
  tooltip();
  assert.deepEqual(sets, [["tooltip", "tooltip 2"]]);
});

test("a component's tooltip goes and comes with its condition, and with the props it is spread from", () => {
  const { Button, rt, sets, runs } = componentsRuntime();
  let shown = false, built = 0;
  Button({ get tooltip() { return shown ? `tooltip ${++built}` : undefined; } });
  for (shown of [true, false]) for (const run of [...runs]) run();
  assert.deepEqual(sets.splice(0), [["tooltip", undefined], ["tooltip", "tooltip 1"], ["tooltip", undefined]]);

  // `<Button {...look()} />`: the tooltip is among the props from some call on.
  runs.length = 0;
  let look = { testID: "a" };
  Button(rt.merge(() => look));
  assert.deepEqual(sets.splice(0), [["testID", "a"]]);
  look = { testID: "a", get tooltip() { return `tooltip ${++built}`; } };
  runs[0]();
  runs[0]();
  assert.deepEqual(sets, [["tooltip", "tooltip 2"]]);
});

// Only a pump of the engine takes what a write queued, and nothing pumps
// after a browser timer: a timer that changed nothing but a component's prop
// showed the change at the next input.
test("each write of a component wakes the engine", () => {
  const log = [];
  const cleanups = [];
  let run;
  const reactive = {
    getOwner: () => null, signal: () => () => false, cleanup: fn => cleanups.push(fn),
    renderEffect: fn => { run = fn; fn(); }, computed: fn => fn, untracked: fn => fn(),
  };
  const dom = { rt: { element: () => ({ id: 1 }), prop() {} } };
  const components = createComponents(op => log.push(op), {}, reactive, dom, () => log.push("wake"));
  const spec = {
    name: "Sheet", id: 0, events: ["openChange"], methods: [], hostProps: [],
    props: [{ name: "open", kind: "value" }],
  };
  let open = false;
  components.make(spec, () => {})({ get open() { return open; }, onOpenChange() {} });
  assert.deepEqual(log, [305, "wake", 316, "wake", 210, 206, "wake", 211]);

  log.length = 0;
  open = true;
  run();
  assert.deepEqual(log, [210, 206, "wake", 211]);

  // A run that changes nothing leaves the engine asleep.
  log.length = 0;
  run();
  assert.deepEqual(log, [210, 211]);

  log.length = 0;
  for (const fn of cleanups) fn();
  assert.deepEqual(log, [316, "wake"]);
});

function listHarness() {
  const values = { nodeIds: new WeakMap(), nodes: new Map(), signals: new Set(), memos: new Set() };
  const calls = [];
  const effects = [];
  let nextId = 2;
  const reactive = {
    getOwner: () => null,
    signal(value) {
      const read = () => value;
      read.set = next => { value = next; };
      return read;
    },
    cleanup() {},
    computed(fn) {
      let previous;
      return () => { previous = fn(previous); return previous; };
    },
    renderEffect(fn) { effects.push(fn); fn(); },
    untracked: fn => fn(),
    batch: fn => fn(),
    listen: (_, fn) => fn(),
  };
  const invoke = (op, args) => {
    calls.push([op, args.map(a => values.nodeIds.get(a) ?? a)]);
    if (op === 300) {
      const id = (nextId += 2);
      const node = values.makeNode(id);
      created.push([id, args[0]]);
      return node;
    }
  };
  const created = [];
  const dom = createDom(invoke, values, reactive, () => true, () => {});
  const lists = createLists(invoke, values, reactive, dom, () => true, () => {});
  dom.rt.list = lists.render;
  const components = createComponents(invoke, values, reactive, dom, () => {});
  const rerun = () => { for (const fn of effects) fn(); };
  const propsOf = id => calls.filter(([op, args]) => op === 303 && args[0] === id).map(([, [, name, value]]) => [name, value]);
  const eventsOf = id => calls.filter(([op, args]) => op === 305 && args[0] === id).map(([, [, name, on]]) => [name, on]);
  return { values, calls, created, dom, lists, components, rerun, propsOf, eventsOf };
}

test("itemsProps matches nsh-js's ITEMS_PROPS", async () => {
  const source = await readFile(new URL("../../../nsh-js/src/list.rs", import.meta.url), "utf8");
  const start = source.indexOf("pub(crate) const ITEMS_PROPS: &[&str] = &[");
  assert.ok(start >= 0, "list.rs has no ITEMS_PROPS");
  const block = source.slice(start, source.indexOf("];", start));
  const nativeItemsProps = [...block.matchAll(/"(\w+)"/g)].map(m => m[1]);
  assert.deepEqual(itemsProps, nativeItemsProps);
  assert.ok(itemsProps.includes("estimatedItemSize"));
  assert.ok(itemsProps.includes("onLoadMoreAtStart"));
  assert.ok(itemsProps.includes("loadMoreAtStartThreshold"));
});

test("items slots forward estimatedItemSize, onLoadMoreAtStart and loadMoreAtStartThreshold", () => {
  const spec = { name: "Feed", id: 0, props: [{ name: "items", kind: "items" }], events: [], methods: [], hostProps: [] };

  // Case A: custom values, non-itemsProps exclusion, callback dispatch, and reactive updates.
  {
    const h = listHarness();
    const Feed = h.components.make(spec, () => {});
    const fired = [];
    const firstHandler = () => fired.push("first");
    const secondHandler = () => fired.push("second");
    let estimated = 80;
    let threshold = 0.25;
    let onStart = firstHandler;

    Feed({
      each: ["a", "b"],
      children: () => null,
      style: { flex: 1 },
      separator: () => null,
      get estimatedItemSize() { return estimated; },
      get loadMoreAtStartThreshold() { return threshold; },
      get onLoadMoreAtStart() { return onStart; },
    });

    const listId = h.created.find(([, tag]) => tag === "list")?.[0];
    assert.ok(listId !== undefined, "expected a list element");
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "componentSlot" && v === "items"));
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "estimatedItemSize" && v === 80));
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "loadMoreAtStartThreshold" && v === 0.25));
    assert.ok(!h.propsOf(listId).some(([k]) => k === "style" || k === "separator"));
    assert.deepEqual(h.eventsOf(listId), [["onLoadMoreAtStart", true]]);

    h.dom.event(listId, "onLoadMoreAtStart");
    assert.deepEqual(fired, ["first"]);

    h.calls.length = 0;
    estimated = 64;
    threshold = 0;
    onStart = undefined;
    h.rerun();
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "estimatedItemSize" && v === 64));
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "loadMoreAtStartThreshold" && v === 0));
    assert.deepEqual(h.eventsOf(listId), [["onLoadMoreAtStart", false]]);
    h.dom.event(listId, "onLoadMoreAtStart");
    assert.deepEqual(fired, ["first"]);

    h.calls.length = 0;
    onStart = secondHandler;
    h.rerun();
    assert.deepEqual(h.eventsOf(listId), [["onLoadMoreAtStart", true]]);
    h.dom.event(listId, "onLoadMoreAtStart");
    assert.deepEqual(fired, ["first", "second"]);
  }

  // Case B: omitted props use defaults and do not attach onLoadMoreAtStart.
  {
    const h = listHarness();
    const Feed = h.components.make(spec, () => {});
    Feed({ each: ["a"], children: () => null });
    const listId = h.created.find(([, tag]) => tag === "list")?.[0];
    assert.ok(listId !== undefined, "expected a list element");
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "estimatedItemSize" && v === 50));
    assert.ok(h.propsOf(listId).some(([k, v]) => k === "loadMoreAtStartThreshold" && v === 1));
    assert.ok(!h.eventsOf(listId).some(([k]) => k === "onLoadMoreAtStart"));
  }

  // Case C: direct <List> still forwards onLoadMoreAtStart (not swallowed by own).
  {
    const h = listHarness();
    let directCalls = 0;
    const node = h.lists.render({
      each: ["a"],
      children: () => null,
      onLoadMoreAtStart: () => { directCalls++; },
    });
    const listId = h.values.nodeIds.get(node);
    assert.deepEqual(h.eventsOf(listId), [["onLoadMoreAtStart", true]]);
    h.dom.event(listId, "onLoadMoreAtStart");
    assert.equal(directCalls, 1);
  }
});
