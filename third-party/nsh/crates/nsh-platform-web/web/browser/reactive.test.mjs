import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { Values } from "./values.js";
import { createReactive } from "./reactive.js";
import { createModules } from "./modules.js";
import { createDom } from "./dom.js";
import { createGestures } from "./gesture.js";
import { createAnimation } from "./animation.js";
import { createCanvas } from "./canvas.js";
import { createNavigation } from "./navigation.js";
import { createHot } from "./hot.js";
import { createKeymap } from "./keymap.js";
import { createEnvironment } from "./environment.js";
import { createComponents } from "./components.js";
import { createLists } from "./list.js";

const path = process.env.NSH_BROWSER_WASM;

test("platform props set the props of the web's and the desktop's objects and ignore the others", () => {
  const values = new Values();
  const calls = [];
  const dom = createDom((op, args) => calls.push([op, args]), values, { getOwner: () => null }, () => true, () => {});
  const platform = { os: "web", desktop: true };
  dom.setPlatform(platform);
  const view = values.makeNode(2);
  const props = () => calls.filter(([op]) => op === 303).map(([, [, name, value]]) => [name, value]);

  dom.rt.prop(view, "ios", { style: { opacity: 0.1 } });
  dom.rt.prop(view, "android", { style: { opacity: 0.2 } });
  assert.deepEqual(props(), []);

  dom.rt.prop(view, "web", { style: { opacity: 0.5 }, class: "p-2" });
  dom.rt.prop(view, "desktop", { cursor: "pointer" });
  assert.deepEqual(props(), [["style", { opacity: 0.5 }], ["class", "p-2"], ["cursor", "pointer"]]);

  // A key the new object no longer has is unset.
  calls.length = 0;
  dom.rt.prop(view, "web", { style: { opacity: 1 } });
  assert.deepEqual(props(), [["class", undefined], ["style", { opacity: 1 }]]);

  // A handler inside the object listens as one on the element; a value that is not an object unsets it all.
  calls.length = 0;
  dom.rt.prop(view, "web", { style: { opacity: 1 }, onPress: () => {} });
  assert.deepEqual(calls.filter(([op]) => op === 305).map(([, [, name, on]]) => [name, on]), [["onPress", true]]);
  calls.length = 0;
  dom.rt.prop(view, "web", null);
  assert.deepEqual(props(), [["style", undefined]]);
  assert.deepEqual(calls.filter(([op]) => op === 305).map(([, [, name, on]]) => [name, on]), [["onPress", false]]);

  // Not the desktop idiom: `desktop` applies nothing.
  calls.length = 0;
  platform.desktop = false;
  dom.rt.prop(view, "desktop", { cursor: "default" });
  assert.deepEqual(props(), []);
});

test("a spread of a function sets what it gives on each run and unsets what it no longer gives", () => {
  const values = new Values();
  const calls = [];
  const runs = [];
  const reactive = { getOwner: () => null, renderEffect: fn => { runs.push(fn); fn(); } };
  const dom = createDom((op, args) => calls.push([op, args]), values, reactive, () => true, () => {});
  const view = values.makeNode(2);
  let given = { class: "p-2", cursor: "pointer" };
  dom.rt.spread(view, () => given);
  given = { class: "p-4" };
  runs[0]();
  given = null;
  runs[0]();
  assert.deepEqual(calls.filter(([op]) => op === 303).map(([, [, name, value]]) => [name, value]), [
    ["class", "p-2"], ["cursor", "pointer"],
    ["cursor", undefined], ["class", "p-4"],
    ["class", undefined],
  ]);
});

test("a spread never reads `children`, which the element's own render", () => {
  const values = new Values();
  const calls = [];
  const runs = [];
  const reactive = { getOwner: () => null, renderEffect: fn => { runs.push(fn); fn(); } };
  const dom = createDom((op, args) => calls.push([op, args]), values, reactive, () => true, () => {});
  let built = 0;
  dom.rt.spread(values.makeNode(2), {
    class: "p-2",
    get children() { built++; return "content"; },
    cursor: "pointer",
  });
  runs[0]();
  assert.equal(built, 0);
  assert.deepEqual(calls.filter(([op]) => op === 303).map(([, [, name]]) => name), [
    "class", "cursor",
    "class", "cursor",
  ]);
});

test("platform backdrops set, update and clear with the matching decoder key", () => {
  const mac = { blending: "behindWindow" };
  const macUpdated = { material: "sidebar" };
  const win = { material: "blur" };
  for (const [os, group, key, first, updated] of [
    ["windows", "windows", "windows.backdrop", win, {}],
    ["macos", "macos", "backdrop", mac, macUpdated],
  ]) {
    const values = new Values();
    const calls = [];
    const dom = createDom((op, args) => calls.push([op, args]), values, { getOwner: () => null }, () => true, () => {});
    dom.setPlatform({ os, desktop: true });
    const view = values.makeNode(2);
    const other = group === "windows" ? "macos" : "windows";
    dom.rt.prop(view, group, { backdrop: first });
    dom.rt.prop(view, other, { backdrop: group === "windows" ? mac : win });
    dom.rt.prop(view, group, { backdrop: updated });
    dom.rt.prop(view, other, {});
    dom.rt.prop(view, group, {});
    assert.deepEqual(calls, [
      [303, [view, key, first]],
      [303, [view, key, updated]],
      [303, [view, key, undefined]],
    ]);
  }
});

test("browser web view refs forward sendInput to the command bridge", () => {
  const values = new Values();
  const calls = [];
  createDom((op, args) => calls.push([op, args]), values, { getOwner: () => null }, () => true, () => {});
  const page = values.makeNode(2);
  const inputs = [
    { type: "click", x: 20, y: 20 },
    { type: "text", text: "a b!" },
    { type: "key", key: "Enter" },
  ];
  for (const input of inputs) page.sendInput(input);
  assert.deepEqual(calls, inputs.map(input => [314, [2, "sendInput", input]]));
});

test("a tooltip given by a function is the element the function gives", () => {
  const values = new Values();
  const calls = [];
  const effects = [];
  const reactive = { getOwner: () => null, renderEffect: fn => { effects.push(fn); fn(); } };
  const dom = createDom((op, args) => calls.push([op, args]), values, reactive, () => true, () => {});
  const view = values.makeNode(2), first = values.makeNode(4), second = values.makeNode(6);
  const tooltips = () => calls.filter(([op, [, name]]) => op === 303 && name === "tooltip").map(([, [, , value]]) => value);

  // A development bundle's component: a memo of the element, here a memo of a memo.
  let hint = first;
  dom.rt.prop(view, "tooltip", () => () => hint);
  assert.equal(tooltips().length, 1);
  assert.equal(tooltips()[0], first);

  // The binding follows the function: run again, it sets what it gives now.
  calls.length = 0;
  hint = second;
  effects[0]();
  assert.deepEqual(tooltips(), [second]);

  // An element is set as it is.
  calls.length = 0;
  dom.rt.prop(view, "tooltip", first);
  assert.deepEqual(tooltips(), [first]);
});

async function fixture() {
  const module = await WebAssembly.compile(await readFile(path));
  let bridge;
  let valueCalls = 0;
  const imports = {};
  for (const entry of WebAssembly.Module.imports(module)) {
    assert.equal(entry.kind, "function");
    (imports[entry.module] ??= {})[entry.name] = () => 0;
    assert.doesNotMatch(entry.name, /rquickjs/);
  }
  imports.nsh_browser = { value: (...args) => { valueCalls++; return bridge.value(...args); } };
  let pumps = 0;
  imports.nsh.request_pump = () => { pumps++; };
  const raw = (await WebAssembly.instantiate(module, imports)).exports;
  // As `nsh.js` does: link every part, standard module and feature the runtime kept.
  for (const name of Object.keys(raw)) if (/^nsh_(part|std|feature)_/.test(name)) raw[name]();
  const start = () => {
    const values = new Values();
    bridge = values.imports(() => raw.memory);
    const wasm = values.bind(raw);
    wasm.nsh_browser_initialize();
    let live = true;
    const invoke = (op, args) => values.boundary(() => values.with(args, ids => values.result(wasm.nsh_browser_call(op, ...ids))), () => raw.nsh_browser_trace());
    const api = createReactive(invoke, () => live, values);
    const dom = createDom(invoke, values, api, () => live, () => {});
    const components = createComponents(invoke, values, api, dom, () => {});
    const close = () => { if (live) { wasm.nsh_browser_dispose(); live = false; values.dispose(); } };
    return { api, values, invoke, dom, components, get valueCalls() { return valueCalls; }, resetValueCalls() { valueCalls = 0; }, takeOps: () => values.result(wasm.nsh_browser_test_take_ops()), takePumps: () => { const asked = pumps; pumps = 0; return asked; }, hasPendingOps: () => wasm.nsh_browser_test_has_pending_ops() !== 0, edit: (id, text) => values.with([text], ([text]) => wasm.nsh_browser_test_edit(id, text)), typed: host => wasm.nsh_browser_test_typed(host), mouseEvents: () => values.result(wasm.nsh_browser_test_mouse_events()), newSignal: () => values.result(wasm.nsh_browser_test_new_signal()), runPosted: () => wasm.nsh_browser_test_run_posted(), fileDropEvents: () => values.result(wasm.nsh_browser_test_file_drop_events()), touchEvents: () => values.result(wasm.nsh_browser_test_touch_events()), keyEvent: () => values.result(wasm.nsh_browser_test_key_event()), videoLoadEvent: () => values.result(wasm.nsh_browser_test_video_load_event()), live: () => live, modules: () => createModules(invoke, values, () => live, () => {}, components.make), close,
      restart() { close(); return start(); } };
  };
  return start();
}

test("browser closures run on the shared Wasm reactive scheduler", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const seen = [];
  let dispose;
  let count;
  api.root(stop => {
    dispose = stop;
    count = api.signal(1);
    const doubled = api.computed(() => count() * 2);
    api.effect(() => seen.push(doubled()));
    api.batch(() => { count.set(2); count.set(3); });
    api.cleanup(() => seen.push("disposed"));
  });
  assert.deepEqual(seen, [6]);
  dispose();
  count.set(4);
  assert.deepEqual(seen, [6, "disposed"]);
  close();
  assert.throws(() => count(), /disposed/);
});

test("what a posted call throws goes to its reply only", { skip: !path }, async () => {
  const f = await fixture();
  const Box = f.modules().exports.get("test/browser").CallbackBox;
  const count = f.api.signal(1);
  let asked = 0;
  Box.ask(() => { asked++; throw new Error("no answer"); });
  f.runPosted();
  assert.equal(asked, 1);
  assert.equal(count(), 1, "the next read does not throw it");
  f.close();
});

test("contexts and untracked reads keep their owner across callbacks", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const Context = api.context("default");
  let dispose;
  let read;
  let owner;
  api.root(stop => {
    dispose = stop;
    Context.Provider({ value: "provided", get children() { owner = api.getOwner(); return null; } });
    read = () => api.runWithOwner(owner, Context);
  });
  assert.equal(read(), "provided");
  assert.equal(Context(), "default");
  dispose();
  close();
});

test("providers reach functions among their children: nested, alone and wrapped", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const Group = api.context("none");
  const read = value => typeof value === "function" ? read(value()) : Array.isArray(value) ? value.flatMap(read) : [value];
  const item = id => () => `${id}:${Group()}`;
  let dispose, nested, alone, wrapped;
  api.root(stop => {
    dispose = stop;
    nested = Group.Provider({ value: "A", get children() { return [item("a0"), () => ["x", "y"].map(id => item(`a-${id}`))]; } });
    alone = Group.Provider({ value: "B", get children() { return () => ["x", "y"].map(id => item(`b-${id}`)); } });
    wrapped = Group.Provider({ value: "C", get children() { return [[item("c0"), [item("c-x")]]]; } });
  });
  assert.deepEqual(read(nested), ["a0:A", "a-x:A", "a-y:A"]);
  assert.deepEqual(read(alone), ["b-x:B", "b-y:B"]);
  assert.deepEqual(read(wrapped), ["c0:C", "c-x:C"]);
  dispose();
  close();
});

test("exceptions restore the graph and comparison callbacks preserve identity", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const signal = api.signal({ n: 1 }, { equals: (a, b) => a.n === b.n });
  let runs = 0;
  let dispose;
  api.root(stop => { dispose = stop; api.effect(() => { signal(); runs++; }); });
  signal.set({ n: 1 });
  assert.equal(runs, 1);
  signal.set({ n: 2 });
  assert.equal(runs, 2);
  assert.throws(() => api.batch(() => { throw new Error("callback failed"); }), /callback failed/);
  signal.set({ n: 3 });
  assert.equal(runs, 3);
  dispose();
  close();
});


test("registry functions use Rust conversions and preserve error classes", { skip: !path }, async () => {
  const fixture = await fixtureForModules();
  try {
    const os = fixture.modules.exports.get("os");
    assert.equal(typeof os.platform(), "string");
    assert.equal(os.arch(), "wasm32");
    assert.equal(os.default, os);
    assert.equal(os.EOL, "\n");
    assert.throws(() => os.homedir(), error => error instanceof Error && error.code === "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
    const process = fixture.modules.exports.get("process");
    // A function returning a promise never throws: a wrong argument rejects.
    let thrown = false, run;
    try { run = process.run(42); } catch { thrown = true; }
    assert.equal(thrown, false);
    await assert.rejects(run, TypeError);
    assert.equal(process.platform, os.platform());
  } finally { fixture.modules.dispose(); fixture.close(); }
});
async function fixtureForModules() { const f = await fixture(); return { ...f, modules: f.modules() }; }


test("null owner clears context and root disposal is idempotent", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const Context = api.context("default");
  let dispose;
  api.root(stop => {
    dispose = stop;
    Context.Provider({ value: "provided", get children() {
      assert.equal(api.runWithOwner(null, Context), "default");
      assert.equal(api.runWithOwner(null, api.getOwner), null);
      return null;
    }});
  });
  dispose();
  assert.doesNotThrow(dispose);
  close();
});

test("hostile thrown message getters preserve the exception without recursive decoding", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const error = { get message() { throw error; } };
  assert.throws(() => api.batch(() => { throw error; }), caught => caught === error);
  assert.equal(api.signal(3)(), 3);
  close();
});


test("computed options and returned effect cleanups match the public API", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const signal = api.signal(1);
  let effects = 0, cleanups = 0, dispose;
  api.root(stop => {
    dispose = stop;
    const derived = api.computed(() => ({ value: signal() % 2 }), { equals: (a, b) => a?.value === b.value });
    api.effect(() => { derived(); effects++; return () => cleanups++; });
  });
  signal.set(3);
  assert.equal(effects, 1);
  signal.set(4);
  assert.equal(effects, 2);
  assert.equal(cleanups, 1);
  dispose();
  assert.equal(cleanups, 2);
  close();
});

test("throwing null and undefined preserves their identity", { skip: !path }, async () => {
  const { api, close } = await fixture();
  for (const error of [null, undefined]) {
    let caught = false;
    try { api.batch(() => { throw error; }); }
    catch (value) { caught = true; assert.equal(value, error); }
    assert.ok(caught);
  }
  close();
});


test("keyed rows reuse zero keys and recover after a key callback throws", { skip: !path }, async () => {
  const { invoke, close } = await fixture();
  const id = invoke(310, []);
  let created = 0, disposed = 0;
  const factory = () => ({
    item: { set() {} }, index: { set() {} },
    output: ++created, dispose() { disposed++; },
  });
  try {
    assert.deepEqual(invoke(311, [id, [-0], factory]), [1]);
    assert.deepEqual(invoke(311, [id, [0], factory]), [1]);
    assert.equal(disposed, 0);
    const failure = new Error("key failed");
    assert.throws(() => invoke(311, [id, [0], factory, () => { throw failure; }]), error => error === failure);
    assert.equal(disposed, 1);
    assert.deepEqual(invoke(311, [id, [1], factory]), [2]);
    invoke(312, [id]);
    assert.equal(disposed, 2);
  } finally { close(); }
});

test("a row's branch expression stays while other rows come and go", { skip: !path }, async () => {
  const { api, dom, close } = await fixture();
  const ids = api.signal([0]);
  let made = 0, dispose;
  api.root(stop => {
    dispose = stop;
    const view = dom.rt.element("view");
    // A row whose root is an `<If>` with an expression child
    // (`{<X />}`): its branch gives a function that makes the nodes.
    const row = () => dom.rt.cond(() => true, () => () => { made++; return dom.rt.element("view"); });
    dom.rt.insert(view, dom.rt.each(ids, row));
  });
  assert.equal(made, 1);
  ids.set([0, 1]);
  assert.equal(made, 2);
  ids.set([0]);
  assert.equal(made, 2);
  dispose();
  close();
});

test("a list's parent reads the memos its rows own as they are", { skip: !path }, async () => {
  const { api, values, invoke, close } = await fixture();
  let memos = 0;
  const counted = { ...api, computed: (fn, options) => { memos++; return api.computed(fn, options); } };
  // Live while the fixture is: its nodes' finalizers must not call a
  // disposed app.
  const dom = createDom(invoke, values, counted, () => !values.closed, () => {});
  const ids = api.signal(Array.from({ length: 50 }, (_, i) => i));
  const other = api.signal(false);
  let dispose;
  api.root(stop => {
    dispose = stop;
    const view = dom.rt.element("view");
    const row = () => dom.rt.cond(() => true, () => dom.rt.element("view"));
    dom.rt.insert(view, [dom.rt.each(ids, row), () => (other() ? dom.rt.element("view") : null)]);
  });
  const before = memos;
  ids.set([...ids(), 50]);
  // The new row's (its `<If>`'s and the one it owns), none for the 50 kept.
  assert.ok(memos - before < 10, `${memos - before} memos for a row added`);
  dispose();
  close();
});

test("discarded signal cycles are collected without disposing the app", { skip: !path || !global.gc }, async () => {
  const { api, values, close } = await fixture();
  const baseline = values.retained;
  const refs = [];
  for (let i = 0; i < 30; i++) {
    (() => {
      const initial = {};
      const signal = api.signal(initial);
      initial.read = signal;
      const next = { read: signal };
      signal.set(next);
      refs.push(new WeakRef(signal));
    })();
  }
  for (let i = 0; i < 30; i++) {
    await new Promise(resolve => setTimeout(resolve, 5));
    global.gc();
  }
  assert.ok(refs.every(ref => !ref.deref()));
  assert.equal(values.retained, baseline);
  close();
});


test("class cycles collect, escaped callbacks stay live, and old callbacks are inert after remount", { skip: !path || !global.gc }, async () => {
  let f = await fixture();
  let modules = f.modules();
  let Box = modules.exports.get("test/browser")?.CallbackBox;
  assert.ok(Box, "build ownership tests with --features browser-tests");
  const collect = async () => { for (let i = 0; i < 30; i++) { await new Promise(resolve => setTimeout(resolve, 5)); global.gc(); } };
  let weak;
  (() => { const object = new Box(() => object ? 42 : 0); weak = new WeakRef(object); })();
  await collect();
  assert.equal(weak.deref(), undefined);
  (() => { const object = new Box(() => object ? 43 : 0); object.escape(); weak = new WeakRef(object); })();
  await collect();
  assert.ok(weak.deref());
  assert.equal(Box.callKept(), 43);
  Box.clearKept();
  await collect();
  assert.equal(weak.deref(), undefined);
  (() => { const object = new Box(() => object ? 44 : 0); object.escape(); })();
  modules.dispose();
  f = f.restart();
  modules = f.modules();
  Box = modules.exports.get("test/browser").CallbackBox;
  assert.equal(Box.callKept(), -1);
  const signal = f.api.signal({ live: true });
  Box.clearKept();
  assert.deepEqual(signal(), { live: true });
  modules.dispose();
  f.close();
});


test("a Rust stop function runs once and goes with its owner", { skip: !path }, async () => {
  const f = await fixture();
  const modules = f.modules();
  const Box = modules.exports.get("test/browser").CallbackBox;
  const stop = Box.listen(() => 1);
  assert.equal(typeof stop, "function");
  assert.equal(Box.listening(), 1);
  stop();
  stop();
  assert.equal(Box.listening(), 0);
  let dispose;
  f.api.root(d => { dispose = d; Box.listen(() => 2); Box.listen(() => 3)(); });
  assert.equal(Box.listening(), 1);
  dispose();
  assert.equal(Box.listening(), 0);
  modules.dispose();
  f.close();
});

test("a value Rust mirrors to JS reads, tracks and follows its writer", { skip: !path }, async () => {
  const f = await fixture();
  const [read, write] = f.newSignal();
  const seen = [];
  let dispose;
  f.api.root(stop => { dispose = stop; f.api.effect(() => seen.push(read())); });
  assert.deepEqual(seen, [1]);
  assert.equal(write(2), true);
  assert.equal(read(), 2);
  assert.deepEqual(seen, [1, 2]);
  dispose();
  f.close();
  assert.equal(write(3), false);
});

test("a Rust value's writer keeps nothing alive and says false once JS let the accessor go", { skip: !path || !global.gc }, async () => {
  const f = await fixture();
  let write;
  // Only the writer leaves this scope.
  (() => {
    const [read, writer] = f.newSignal();
    write = writer;
    assert.equal(write(2), true);
    assert.equal(read(), 2);
  })();
  for (let i = 0; i < 20; i++) { await new Promise(resolve => setTimeout(resolve, 5)); global.gc(); }
  assert.equal(write(3), false);
  f.close();
});

test("active memo payloads survive accessor collection until their owner is disposed", { skip: !path || !global.gc }, async () => {
  const { api, close } = await fixture();
  let dispose, payload;
  api.root(stop => { dispose = stop; const memo = api.computed(() => ({ alive: true })); payload = new WeakRef(memo()); });
  const collect = async () => { for(let i=0;i<20;i++){await new Promise(resolve=>setTimeout(resolve,5));global.gc();} };
  await collect();
  assert.ok(payload.deref());
  dispose();
  await collect();
  assert.equal(payload.deref(), undefined);
  close();
});

test("native animation samples and derived-node identity use the Rust graph protocol", { skip: !path }, async () => {
  const f = await fixture();
  const animation = createAnimation(f.invoke, ()=>!f.values.closed, ()=>{}, {api:{reduceMotion:()=>false}});
  const {AnimatedValue,Animated,Easing}=animation.api;
  assert.deepEqual(Easing.sample(Easing.quad,3),[0,0.25,1]);
  const a=AnimatedValue(1),b=AnimatedValue(2);
  assert.equal(a.add(3),a.add(3));
  assert.notEqual(a.add(3),b.add(3));
  a.add(NaN);
  assert.throws(()=>a.add(null),TypeError);
  let jsonCalls=0;
  const range=[0,1];range.toJSON=()=>{jsonCalls++;return [];};
  const first=a.interpolate({inputRange:range,outputRange:[0,10]});
  range[1]=2;
  assert.notEqual(first,a.interpolate({inputRange:range,outputRange:[0,10]}));
  assert.equal(jsonCalls,0);
  assert.ok(a instanceof AnimatedValue);
  assert.ok(Animated.sampleSpring({toValue:1}).length>1);
  const read=a.getValue();animation.finished([[2,true,7]]);assert.equal(await read,7);
  let finished;
  const composite=Animated.sequence([Animated.timing(a,{toValue:3}),Animated.delay(5)]);
  const end=composite.start(value=>{finished=value.finished;});animation.finished([[4,true]]);
  assert.deepEqual(await end,{finished:true});assert.equal(finished,true);
  animation.dispose();f.close();
});

test("canvas records paths and gradients through the shared Rust decoder", { skip: !path }, async () => {
  const f = await fixture();
  const canvas = createCanvas(f.invoke,f.api,f.dom,()=>!f.values.closed,()=>{});
  let node,dispose,hit,context;
  f.api.root(stop=>{dispose=stop;node=canvas.Canvas({draw(cx){
    context=cx;const path=new canvas.Path2D();path.rect(0,0,10,10);
    const gradient=cx.createLinearGradient(0,0,10,10);gradient.addColorStop(0,"red");gradient.addColorStop(1,"blue");
    cx.fillStyle=gradient;cx.fill(path);hit=cx.isPointInPath(path,5,5);cx.save();cx.lineWidth=4;cx.restore();
  }});});
  f.dom.event(f.values.nodeIds.get(node),"onLayout",{bounds:{origin:{x:0,y:0},size:{width:20,height:20}}});
  assert.equal(f.invoke(602,[[999],null,0,0,undefined,false]),false);
  assert.equal(hit,true);assert.equal(context.lineWidth,1);assert.equal(context.canvas.width,20);
  assert.ok(context instanceof canvas.CanvasRenderingContext2D);
  assert.equal(context.isPointInPath(new canvas.Path2D("M0 0L10 0L10 10Z"),7,3),true);
  dispose();f.close();
});

// #3725: a canvas redrawn every frame read each recorded number through a
// value slot of its own, and every slot used up its generations in about
// 4,000 reads: the value table grew for as long as the canvas drew.
test("a canvas redrawn many times reads its recording without using up value slots", { skip: !path }, async () => {
  const f = await fixture();
  const canvas = createCanvas(f.invoke,f.api,f.dom,()=>!f.values.closed,()=>{});
  const tick = f.api.signal(0);
  let node,dispose,draws=0;
  f.api.root(stop=>{dispose=stop;node=canvas.Canvas({draw(cx){
    const t=tick();draws++;
    for(let i=0;i<200;i++){cx.fillStyle=i%2?"#ff0000":"#0000ff";cx.fillRect(i,t,1,1);}
    const path=new canvas.Path2D();path.rect(0,0,10,10);cx.stroke(path);
  }});});
  f.dom.event(f.values.nodeIds.get(node),"onLayout",{bounds:{origin:{x:0,y:0},size:{width:20,height:20}}});
  const used = () => f.values.slots.reduce((sum,slot)=>sum+(slot?.generation??0),0);
  const before = { used: used(), slots: f.values.slots.length };
  const frames = 100;
  for(let t=1;t<=frames;t++)tick.set(t);
  assert.equal(draws,frames+1);
  // About 1,400 values a frame: read one by one, 140,000 slot uses and
  // dozens of retired slots. Read at once, the path (an object) and a few
  // calls' arguments a frame.
  assert.ok(used()-before.used < frames*20, `slot uses: ${used()-before.used}`);
  assert.ok(f.values.slots.length-before.slots < 4, `slots: ${before.slots} -> ${f.values.slots.length}`);
  dispose();f.close();
});

// #3725: every signal update and redraw still puts a few values in slots
// (a call's arguments and result), and the same few slots are reused: one
// used up its 4,096 generations every few seconds and was retired for good,
// so the table grew until it ran out of ids. Generations now start over.
test("a canvas redrawn for long reuses its value slots once their generations are used up", { skip: !path }, async () => {
  const f = await fixture();
  const canvas = createCanvas(f.invoke,f.api,f.dom,()=>!f.values.closed,()=>{});
  const tick = f.api.signal(0);
  let node,dispose;
  f.api.root(stop=>{dispose=stop;node=canvas.Canvas({draw(cx){cx.fillRect(0,tick(),1,1);}});});
  f.dom.event(f.values.nodeIds.get(node),"onLayout",{bounds:{origin:{x:0,y:0},size:{width:20,height:20}}});
  f.values.collect(f.values.trace);
  const slots = f.values.slots.length;
  const generations = () => f.values.slots.map(slot=>slot?.generation??0);
  // Slots neither held nor free to reuse: retired.
  const retired = () => {
    const free = new Set([...f.values.freeSlots,...f.values.resting]);
    return f.values.slots.filter((slot,i)=>i>=4&&!slot.refs&&!free.has(i)).length;
  };
  // A slot rests at most once between two accountings, so the generations
  // each moved, modulo 4,096, count the slot's uses.
  let used = 0, t = 0;
  for (let round = 0; round < 90; round++) {
    const before = generations();
    for (let frame = 0; frame < 60; frame++) tick.set(++t);
    used += generations().reduce((sum,generation,i)=>sum+((generation-(before[i]??0))&4095),0);
    // As the page does at most every 100 ms, outside every call into Wasm.
    f.values.collect(f.values.trace);
  }
  assert.ok(used > 3*4096, `slot uses: ${used}`);
  assert.equal(retired(), 0);
  assert.ok(f.values.slots.length - slots < 4, `slots: ${slots} -> ${f.values.slots.length}`);
  dispose();f.close();
});

test("nsh's OffscreenCanvas records as a canvas view does and asks the engine to render", { skip: !path }, async () => {
  const f = await fixture();
  const requests=[];
  const canvas = createCanvas(f.invoke,f.api,f.dom,()=>!f.values.closed,()=>{},(op,receiver,args)=>{requests.push([op,receiver,args]);return Promise.resolve(f.invoke(op,[receiver,args,0]));});
  const offscreen=new canvas.OffscreenCanvas(20.7,10);
  assert.equal(offscreen.width,20);assert.equal(offscreen.height,10);
  assert.notEqual(canvas.OffscreenCanvas,globalThis.OffscreenCanvas);
  assert.throws(()=>new canvas.OffscreenCanvas(-1,1),TypeError);
  assert.equal(offscreen.getContext("webgl"),null);
  const cx=offscreen.getContext("2d");assert.equal(offscreen.getContext("2d"),cx);
  assert.ok(cx instanceof canvas.CanvasRenderingContext2D);assert.equal(cx.canvas.width,20);
  cx.fillStyle="red";cx.fillRect(0,0,5,5);
  await offscreen.convertToBlob({type:"image/png",scale:2});
  assert.equal(requests.length,1);
  const [op,ops,args]=requests[0];
  assert.equal(op,604);assert.ok(ops.length>0);assert.deepEqual(args,[20,10,"image/png",2]);
  await offscreen.convertToBlob();assert.deepEqual(requests[1][2],[20,10,"",null]);
  await assert.rejects(canvas.OffscreenCanvas.prototype.convertToBlob.call({}),TypeError);
  f.close();
});

test("an OffscreenCanvas cleared whole starts its recording anew", { skip: !path }, async () => {
  const f = await fixture();
  const requests=[];
  const canvas = createCanvas(f.invoke,f.api,f.dom,()=>!f.values.closed,()=>{},(op,receiver,args)=>{requests.push(receiver);return Promise.resolve(f.invoke(op,[receiver,args,0]));});
  const offscreen=new canvas.OffscreenCanvas(40,20);const cx=offscreen.getContext("2d");
  for(let i=0;i<30;i++){
    cx.clearRect(0,0,40,20);cx.fillStyle=i%2?"#ff0000":"#0000ff";cx.fillStyle="not a color";
    cx.beginPath();cx.arc(20,10,i,0,6);cx.fill();
    await offscreen.convertToBlob();
  }
  // The fill style that took effect and the current path are kept; the
  // earlier frames are not.
  assert.deepEqual(requests.at(-1),[24,"#0000ff",12,20,10,28,0,6,false,24,"#ff0000",24,"not a color",7,12,20,10,29,0,6,false,18,null,"nonzero"]);
  const kept=new canvas.OffscreenCanvas(40,20);const k=kept.getContext("2d");
  k.fillRect(0,0,1,1);k.translate(1,0);k.clearRect(0,0,40,20);k.save();k.resetTransform();k.clearRect(-10,-10,60,40);k.restore();
  await kept.convertToBlob();
  assert.equal(requests.at(-1).filter(v=>v===21).length,1);assert.equal(requests.at(-1)[0],21);
  f.close();
});

test("navigation keeps duplicate route entries and keymaps validate atomically", { skip: !path }, async () => {
  const f=await fixture();const env=createEnvironment(f.api,f.invoke,f.dom,()=>{});
  const {createNavStack}=createNavigation(f.api,f.dom,env);
  let dispose,nav;
  f.api.root(stop=>{dispose=stop;nav=createNavStack(["a","a","b"]);});
  const before=nav.__nshEntries();nav.setRoutes(["a","b","a"]);
  assert.deepEqual(nav.__nshEntries(),[before[0],before[2],before[1]]);
  nav.pop(99);assert.deepEqual(nav.routes(),["a"]);nav.replace("c");assert.deepEqual(nav.routes(),["c"]);
  const keymap=createKeymap(f.invoke,f.api,f.dom,{appleKeyboard:false},()=>{});
  assert.equal(keymap.label("mod+k"),"Ctrl+K");
  let hits=0;const unbind=keymap.bind("mod+k",()=>hits++);
  assert.throws(()=>keymap.bind({"mod+l":()=>{},"invalid-key":()=>{}}),TypeError);
  f.dom.event(1,"onKeyCommand",1);assert.equal(hits,1);unbind();unbind();f.dom.event(1,"onKeyCommand",1);assert.equal(hits,1);
  dispose();f.close();
});


test("a pop reads the outgoing page's animation before the route disappears", { skip: !path }, async () => {
  const f = await fixture();
  const changes = [];
  const dom = createDom((op, args) => {
    if (op === 303 && args[1] === "animation") changes.push([args[0], args[2]]);
    return f.invoke(op, args);
  }, f.values, f.api, f.live, () => {});
  const env = createEnvironment(f.api, f.invoke, dom, () => {});
  const { createNavStack, NavStack, NavPage } = createNavigation(f.api, dom, env);
  for (const method of ["pop", "popToRoot"]) {
    const pages = [];
    let nav, animation, dispose, observed;
    f.api.root(stop => {
      dispose = stop;
      nav = createNavStack(["home", "list", "detail"]);
      animation = f.api.signal("slide");
      f.api.effect(() => { observed = animation(); });
      // Both mounts of the same stack state need the new animation.
      const mount = () => NavStack({ state: nav, children: route => {
        if (route !== "detail") return NavPage({});
        const props = { get animation() { return nav.routes().includes(route) ? animation() : "none"; } };
        const page = NavPage(pages.length ? dom.rt.merge({}, props) : props);
        pages.push(page);
        return page;
      } });
      mount();
      mount();
    });
    assert.equal(pages.length, 2);
    assert.deepEqual(changes.splice(0), pages.map(page => [page, "slide"]));
    f.api.batch(() => {
      animation.set("fade");
      nav[method]();
      assert.equal(observed, "slide");
      assert.deepEqual(changes.splice(0), pages.map(page => [page, "fade"]));
    });
    assert.equal(observed, "fade");
    assert.deepEqual(changes, []);
    dispose();
  }
  f.close();
});

test("a route's page made by nested hot components is the stack's own screen", { skip: !path }, async () => {
  const f = await fixture();
  // The nodes each parent shows: what the last insert (op 308) returned.
  const shown = new Map(), screens = [];
  const invoke = (op, args) => {
    const result = f.invoke(op, args);
    if (op === 300 && args[0] === "screen") screens.push(result);
    if (op === 308) shown.set(args[0], result);
    return result;
  };
  const dom = createDom(invoke, f.values, f.api, f.live, () => {});
  const env = createEnvironment(f.api, f.invoke, dom, () => {});
  const { createNavStack, NavStack, NavPage } = createNavigation(f.api, dom, env);
  // A development bundle's components: each a proxy returning an accessor, here one around the next.
  const { hot } = createHot(f.api, error => { throw error; });
  let Screen;
  const app = sig => () => {
    const Page = hot.component("App.js", "Page", () => NavPage({ title: "Page" }), sig);
    Screen = hot.component("App.js", "Screen", () => dom.rt.component(Page, {}), "screen");
  };
  hot.define("App.js", app("a"));
  hot.start("App.js", {});
  let dispose, nav, stack;
  f.api.root(stop => {
    dispose = stop;
    nav = createNavStack(["home"]);
    stack = NavStack({ state: nav, children: route => route === "home" ? NavPage({}) : dom.rt.component(Screen, {}) });
  });
  nav.push("page");
  // One screen for each route, each the stack's child.
  assert.equal(screens.length, 2);
  assert.deepEqual(shown.get(stack), screens);

  // An edit of the inner component renders the route's screen again.
  hot.update({ "App.js": app("b") });
  assert.equal(screens.length, 3);
  assert.deepEqual(shown.get(stack), [screens[0], screens[2]]);

  // A pop by the user removes the page's route.
  dom.event(f.values.nodeIds.get(screens[2]), "onDismiss", {});
  assert.deepEqual(nav.routes(), ["home"]);
  dispose(); f.close();
});

test("touch dispatch captures, grants, tracks the Rust pan, and releases", { skip: !path }, async () => {
  const f=await fixture();const gestures=createGestures(f.invoke,f.values,f.api,f.dom,()=>!f.values.closed,()=>{});f.dom.setTouches(gestures);
  const seen=[];let child,parent,dispose;
  f.api.root(stop=>{
    dispose=stop;parent=f.dom.rt.element("view");child=f.dom.rt.element("view");f.dom.rt.append(parent,child);
    f.dom.rt.prop(parent,"onTouchStartCapture",()=>seen.push("capture"));
    const pan=gestures.PanResponder.create({onStartShouldSetPanResponder:()=>true,onPanResponderGrant:()=>seen.push("grant"),onPanResponderMove:(e,g)=>seen.push([g.dx,g.dy]),onPanResponderRelease:(e,g)=>seen.push(["release",g.dx])});
    f.dom.rt.spread(child,pan.panHandlers);
  });
  const target=f.values.nodeIds.get(child),outer=f.values.nodeIds.get(parent);
  const touch=(phase,x,y,timestamp)=>f.dom.event(target,"onTouch",{phase,timestamp,points:[{identifier:1,target,path:[target,outer],pageX:x,pageY:y,locationX:x,locationY:y,changed:true,timestamp}]});
  touch("start",0,0,0);touch("move",10,5,10);touch("end",10,5,20);
  assert.deepEqual(seen,["capture","grant",[10,5],["release",10]]);
  dispose();f.close();
});

test("virtualized lists recycle owners and preserve the last item while data shrinks", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const data = api.signal([{ id: "a" }, { id: "b" }, { id: "c" }]);
  const rows = [], reports = [];
  let node, dispose, cleaned = 0;
  api.root(stop => {
    dispose = stop;
    node = lists.render({ get each() { return data(); },
      children(item, index) { rows.push({ item, index }); api.cleanup(() => cleaned++); return () => item()?.id; },
      onViewableItemsChange(info) { reports.push(info); } });
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 0], [1, 1]]);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].item().id, "a");
  lists.bind(id, [[0, 2]]);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].item().id, "c");
  data.set([{ id: "d" }]);
  assert.equal(rows[0].item().id, "c");
  lists.bind(id, [[0, 0]]);
  assert.equal(rows[0].item().id, "d");
  dom.event(id, "onViewableItemsChange", { first: 0, last: 0 });
  assert.equal(reports[0].viewableItems[0].key, "d");
  dispose();
  assert.equal(cleaned, 2);
  lists.bind(id, [[0, 0]]);
  assert.equal(rows.length, 2);
  close();
});

test("virtualized lists make no new cell for a row past the end after data shrinks", () => {
  const values = { nodeIds: new WeakMap(), signals: new Set(), memos: new Set() };
  const calls = [];
  const invoke = (op, args) => calls.push([op, args]);
  let nextId = 2;
  const dom = {
    rt: {
      element(kind) {
        const node = { kind };
        values.nodeIds.set(node, nextId);
        nextId += 2;
        return node;
      },
      prop() {}, append() {}, insert() {},
    },
    listen() {},
    takesElement: () => false,
  };
  const reactive = {
    getOwner: () => null,
    cleanup() {},
    untracked: f => f(),
    batch: f => f(),
    runWithOwner: (owner, f) => f(),
    root: f => f(() => {}),
    signal(value) {
      const get = () => value;
      get.set = next => { value = next; };
      return get;
    },
    computed(fn) {
      let last;
      return () => { last = fn(last); return last; };
    },
    renderEffect(fn) { fn(); },
  };
  const lists = createLists(invoke, values, reactive, dom, () => true, () => {});
  const all = Array.from({ length: 6 }, (_, i) => ({ id: `r${i}` }));
  const data = reactive.signal(all), rows = [];
  const node = lists.render({
    get each() { return data(); },
    keyExtractor: item => item.id,
    children(item) {
      const row = { id: item().id };
      rows.push(row);
      return row.id;
    },
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 0], [1, 1]]);
  assert.deepEqual(rows.map(row => row.id), ["r0", "r1"]);

  data.set(all.slice(0, 2));
  assert.doesNotThrow(() => lists.bind(id, [[2, 4]]));
  assert.equal(rows.length, 2);
  lists.bind(id, [[1, 1]]);
  assert.equal(rows.length, 2);

  data.set(all);
  lists.bind(id, [[2, 4]]);
  assert.deepEqual(rows.map(row => row.id), ["r0", "r1", "r4"]);
});

test("a keyed row a filter leaves at another index lives in one cell", () => {
  const values = { nodeIds: new WeakMap(), signals: new Set(), memos: new Set() };
  const removed = [], cells = [];
  const invoke = (op, args) => { if (op === 306) removed.push(args[1]); };
  let nextId = 2;
  const dom = {
    rt: {
      element(kind) {
        const node = { kind };
        values.nodeIds.set(node, nextId);
        nextId += 2;
        if (kind === "cell") cells.push(node);
        return node;
      },
      prop() {}, append() {}, insert() {},
    },
    listen() {},
    takesElement: () => false,
  };
  const reactive = {
    getOwner: () => null,
    cleanup() {},
    untracked: f => f(),
    batch: f => f(),
    runWithOwner: (owner, f) => f(),
    root: f => f(() => {}),
    signal(value) {
      const get = () => value;
      get.set = next => { value = next; };
      return get;
    },
    computed(fn) {
      let last;
      return () => { last = fn(last); return last; };
    },
    renderEffect(fn) { fn(); },
  };
  const lists = createLists(invoke, values, reactive, dom, () => true, () => {});
  const all = Array.from({ length: 7 }, (_, i) => ({ id: `r${i}` }));
  const data = reactive.signal(all), items = [];
  const node = lists.render({
    get each() { return data(); },
    keyExtractor: item => item.id,
    children(item) { items.push(item); return null; },
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, all.map((_, i) => [i, i]));
  assert.deepEqual(items.map(item => item().id), all.map(row => row.id));

  data.set([all[3]]);
  // The cell at index 0 shows the row; the one it left lets its content go.
  assert.equal(items[0]().id, "r3");
  assert.deepEqual(removed, [cells[3]]);
  const live = items.filter((_, slot) => !removed.includes(cells[slot]));
  assert.equal(live.filter(item => item().id === "r3").length, 1);
});

test("an Each in a cell the shrinking list lets go while the Each runs ends with it", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const all = Array.from({ length: 8 }, (_, id) => ({ id, tags: [`${id}a`, `${id}b`] }));
  const even = api.signal(false), made = [], gone = [];
  let node, dispose;
  api.root(stop => {
    dispose = stop;
    const rows = api.computed(() => even() ? all.filter(row => row.id % 2 === 0) : all);
    // Read before the row, so the change runs the `<Each>` first; the row it reads next brings the list
    // up to date, which lets the cell of row 6 go: the row is at index 3 now.
    const shown = api.computed(() => rows().length > 4 ? 2 : 1);
    node = lists.render({ get each() { return rows(); }, keyExtractor: row => row.id,
      children: row => dom.rt.each(() => { const count = shown(); return row().tags.slice(0, count); }, tag => {
        const text = tag();
        made.push(text);
        api.cleanup(() => gone.push(text));
        return dom.rt.text(text);
      }) });
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 6], [1, 7]]);
  assert.deepEqual(made, ["6a", "6b", "7a", "7b"]);
  even.set(true);
  assert.deepEqual(gone.toSorted(), ["6a", "6b", "7b"]);
  // The list goes on: the rows left take cells.
  lists.bind(id, [[2, 2], [3, 3]]);
  assert.deepEqual(made.slice(4), ["4a", "6a"]);
  dispose();
  assert.deepEqual(gone.toSorted(), made.toSorted());
  close();
});

test("list cells keep their items when items are inserted before them", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const data = api.signal([{ id: "a" }, { id: "b" }]);
  const shown = [], indices = [];
  let node, dispose;
  api.root(stop => {
    dispose = stop;
    node = lists.render({ get each() { return data(); },
      children(item, index) { indices.push(index); return () => { shown.push(item().id); return item().id; }; } });
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 0], [1, 1]]);
  assert.deepEqual(shown, ["a", "b"]);
  data.set([{ id: "new" }, ...data()]);
  assert.deepEqual(indices.map(index => index()), [1, 2]);
  // The core's bindings after the splice move nothing more.
  lists.bind(id, [[0, 1], [1, 2]]);
  assert.deepEqual(shown, ["a", "b"]);
  dispose();
  close();
});

test("list header, footer and empty that are one If or Each follow their conditions", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const on = api.signal(false), shown = [];
  const reader = name => () => () => { shown.push(name); return name; };
  let dispose;
  api.root(stop => {
    dispose = stop;
    lists.render({ each: [], children: () => null,
      get header() { return dom.rt.cond(() => on(), reader("header")); },
      get footer() { return dom.rt.each(() => on() ? ["footer"] : [], item => reader(item())()); },
      get empty() { return dom.rt.cond(() => on(), reader("empty")); } });
  });
  assert.deepEqual(shown, []);
  on.set(true);
  assert.deepEqual(shown.sort(), ["empty", "footer", "header"]);
  dispose();
  close();
});

test("a list separator that is one If follows its condition after rows move", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const on = api.signal(false), data = api.signal(["a", "b", "c"]);
  let reads = 0, node, dispose;
  api.root(stop => {
    dispose = stop;
    node = lists.render({ get each() { return data(); }, children: item => () => item(),
      get separator() { return dom.rt.cond(() => on(), () => () => { reads++; return "sep"; }); } });
  });
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 0], [1, 1], [2, 2]]);
  on.set(true);
  assert.equal(reads, 2);
  data.set(["z", "a", "b", "c"]);
  lists.bind(id, [[3, 0]]);
  on.set(false);
  reads = 0;
  on.set(true);
  assert.equal(reads, 3);
  dispose();
  close();
});

test("list reads props.each once per reactive change across empty, separator and viewability", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const data = api.signal([{ id: "a" }, { id: "b" }, { id: "c" }]);
  const reports = [];
  let reads = 0, node, dispose;
  api.root(stop => {
    dispose = stop;
    node = lists.render({
      get each() { reads++; return data(); },
      keyExtractor: item => item.id,
      empty: () => "empty",
      separator: () => "-",
      onViewableItemsChange: info => reports.push(info),
      children: item => () => item()?.id,
    });
  });
  assert.equal(reads, 1);
  const id = values.nodeIds.get(node);
  lists.bind(id, [[0, 0], [1, 1], [2, 2]]);
  lists.bind(id, [[0, 2], [1, 1], [2, 0]]);
  assert.equal(reads, 1);
  dom.event(id, "onViewableItemsChange", { first: 0, last: 1 });
  dom.event(id, "onViewableItemsChange", { first: 1, last: 2 });
  assert.equal(reads, 1);
  assert.deepEqual(reports[1].viewableItems.map(t => t.key), ["b", "c"]);
  data.set([{ id: "x" }, { id: "y" }]);
  assert.equal(reads, 2);
  lists.bind(id, [[0, 0], [1, 1]]);
  dom.event(id, "onViewableItemsChange", { first: 0, last: 1 });
  assert.equal(reads, 2);
  assert.deepEqual(reports[2].viewableItems.map(t => t.key), ["x", "y"]);
  data.set([]);
  assert.equal(reads, 3);
  dispose();
  close();
});

test("a list diffs rebuilt rows by keyExtractor keys and treats key errors as changes", () => {
  const splicesOnRebuild = (keyExtractor, nextIds = ["a", "b", "c", "d"]) => {
    const values = { nodeIds: new WeakMap(), signals: new Set(), memos: new Set() };
    const effects = [], setProps = [];
    let nextNodeId = 0;
    const reactive = {
      getOwner: () => null,
      cleanup() {},
      untracked: f => f(),
      batch: f => f(),
      runWithOwner: (owner, f) => f(),
      root: f => f(() => {}),
      signal(value) {
        const get = () => value;
        get.set = next => { value = next; };
        return get;
      },
      computed(fn) {
        let previous;
        return () => { previous = fn(previous); return previous; };
      },
      renderEffect(fn) { effects.push(fn); fn(); },
    };
    const dom = {
      rt: {
        element(kind) {
          const node = { kind };
          nextNodeId += 2;
          values.nodeIds.set(node, nextNodeId);
          return node;
        },
        prop(node, key, value) { setProps.push([key, value]); },
        append() {},
        insert() {},
      },
      listen() {},
      takesElement: () => false,
    };
    const lists = createLists(() => {}, values, reactive, dom, () => true, () => {});
    const data = reactive.signal(["a", "b", "c"].map(id => ({ id })));
    lists.render({ get each() { return data(); }, keyExtractor, children: () => null });
    data.set(nextIds.map(id => ({ id })));
    for (const effect of effects) effect();
    return setProps.filter(([key]) => key === "splice").map(([, value]) => value);
  };

  assert.deepEqual(splicesOnRebuild(item => item.id), [[3, 0, 1]]);
  assert.deepEqual(splicesOnRebuild(), [[0, 3, 4]]);
  assert.deepEqual(splicesOnRebuild(item => {
    if (item.id === "b") throw new Error("missing key");
    return item.id;
  }, ["a", "b", "c"]), [[1, 1, 1]]);
});

test("resources cancel superseded loads, retain values, and ignore settlement after disposal", { skip: !path }, async () => {
  const { createResource } = await import("./resource.js");
  const { api, invoke, close, live } = await fixture();
  const resource = createResource(invoke, api, live, () => {});
  const source = api.signal(1), requests = [];
  let result, dispose;
  api.root(stop => {
    dispose = stop;
    result = resource(source, (key, info) => new Promise((resolve, reject) => requests.push({ key, info, resolve, reject })));
  });
  assert.equal(result.state(), "pending");
  source.set(2);
  assert.equal(requests[0].info.signal.aborted, true);
  requests[0].resolve("stale"); requests[1].resolve("current");
  await Promise.resolve(); await Promise.resolve();
  assert.equal(result(), "current"); assert.equal(result.state(), "ready");
  result.refetch(); assert.equal(result.state(), "refreshing"); assert.equal(requests[2].info.refetching, true);
  assert.equal(result.mutate("local"), "local");
  requests[2].reject("failure"); await Promise.resolve(); await Promise.resolve();
  assert.equal(result.error(), "failure"); assert.equal(result(), "local");
  source.set(false); assert.equal(result.state(), "ready");
  source.set(3); dispose(); assert.equal(requests[3].info.signal.aborted, true);
  requests[3].resolve("late"); await Promise.resolve(); await Promise.resolve();
  assert.equal(result(), "local"); close();
});

test("list binding continues after a row failure and teardown finishes after cleanup throws", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  let node, dispose, made = [], cleaned = [];
  api.root(stop => {
    dispose = stop;
    node = lists.render({ each: [0, 1, 2], children(item) {
      const key = item(); made.push(key);
      api.cleanup(() => { cleaned.push(key); if (key === 1) throw new Error("cleanup"); });
      if (key === 0) throw new Error("render");
      return key;
    } });
  });
  const id = values.nodeIds.get(node);
  assert.throws(() => lists.bind(id, [[0, 0], [1, 1], [2, 2]]), /render/);
  assert.deepEqual(made, [0, 1, 2]);
  assert.throws(dispose, /cleanup/);
  assert.deepEqual(cleaned, [0, 1, 2]);
  assert.doesNotThrow(() => lists.bind(id, [[0, 0]]));
  close();
});

test("readonly list sources bind lazily, replace without scanning keys, and support spliceFrom and viewability", { skip: !path }, async () => {
  const { createLists } = await import("./list.js");
  const { api, invoke, values, dom, close, live } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const reads = [];
  const makeSource = (prefix, len, spliceFrom) => ({
    length: len,
    at(i) {
      reads.push(`${prefix}:${i}`);
      return { id: `${prefix}-${i}`, label: `${prefix}:${i}` };
    },
    ...(spliceFrom ? { spliceFrom } : {}),
  });
  const first = makeSource("v1", 100000);
  const data = api.signal(first);
  const tick = api.signal(0);
  const shown = [], reports = [];
  let node, dispose;
  api.root(stop => {
    dispose = stop;
    node = lists.render({
      get each() { tick(); return data(); },
      keyExtractor: item => item.id,
      onViewableItemsChange: info => reports.push(info),
      children(item) { return () => { const v = item().label; shown.push(v); return v; }; },
    });
  });
  const id = values.nodeIds.get(node);
  assert.deepEqual(reads, []);
  lists.bind(id, [[0, 0], [1, 99999]]);
  assert.deepEqual(reads, ["v1:0", "v1:99999"]);
  assert.deepEqual(shown, ["v1:0", "v1:99999"]);
  // Same-identity re-evaluation short-circuits without reading rows.
  tick.set(1);
  assert.deepEqual(reads, ["v1:0", "v1:99999"]);
  // Full replacement reads only bound cells, never scanning 100,000 keys.
  const second = makeSource("v2", 100000);
  data.set(second);
  assert.deepEqual(reads, ["v1:0", "v1:99999", "v2:0", "v2:99999"]);
  // Prepend via spliceFrom shifts bound indices cleanly.
  const third = {
    length: 100001,
    at(i) { reads.push(`v3:${i}`); return { id: `v3-${i}`, label: i === 0 ? "prepended" : `v2:${i - 1}` }; },
    spliceFrom(prev) { if (prev === second) return [0, 0, 1]; },
  };
  data.set(third);
  assert.deepEqual(reads.slice(-2).sort(), ["v3:1", "v3:100000"]);
  // [0, 0, 0] refreshes bound cells without structural splice.
  const fourth = {
    length: 100001,
    at(i) { reads.push(`v4:${i}`); return { id: `v4-${i}`, label: `v4:${i}` }; },
    spliceFrom(prev) { if (prev === third) return [0, 0, 0]; },
  };
  data.set(fourth);
  assert.deepEqual(shown.slice(-2).sort(), ["v4:1", "v4:100000"]);
  // Viewability reads each newly viewable row once and recovers after a thrown read.
  const beforeView = reads.length;
  dom.event(id, "onViewableItemsChange", { first: 5, last: 6 });
  assert.deepEqual(reads.slice(beforeView), ["v4:5", "v4:6"]);
  assert.equal(reports.length, 1);
  assert.deepEqual(reports[0].viewableItems.map(t => t.key), ["v4-5", "v4-6"]);
  let failRow = true;
  data.set({
    length: 100001,
    at(i) {
      if (failRow && i === 8) throw new Error("view boom");
      return { id: `v5-${i}`, label: `v5:${i}` };
    },
  });
  assert.throws(() => dom.event(id, "onViewableItemsChange", { first: 7, last: 8 }), /view boom/);
  assert.equal(reports.length, 1);
  failRow = false;
  dom.event(id, "onViewableItemsChange", { first: 7, last: 8 });
  assert.equal(reports.length, 2);
  assert.deepEqual(reports[1].viewableItems.map(t => t.key), ["v5-7", "v5-8"]);
  // Validation rejects missing at, invalid length, non-function spliceFrom, and invalid splice tuple.
  assert.throws(() => lists.render({ each: { length: 1 }, children: () => null }), TypeError);
  assert.throws(() => lists.render({ each: { length: 4194305, at: () => 0 }, children: () => null }), RangeError);
  assert.throws(() => lists.render({ each: { length: 1, at: () => 0, spliceFrom: 123 }, children: () => null }), TypeError);
  assert.throws(() => data.set({ length: 100001, at: i => i, spliceFrom: () => [0, 1] }), RangeError);
  assert.throws(() => lists.render({ each: new Proxy([], { get(t, p, r) { return p === "length" ? 4294967296 : Reflect.get(t, p, r); } }), children: () => null }), RangeError);
  // Atomic multi-slot recycle: cross-row observer runs once with [2, 3], never torn [2, 1].
  const idxGetters = [], seenPairs = [];
  let aNode, aDispose;
  api.root(stop => {
    aDispose = stop;
    aNode = lists.render({
      each: { length: 6, at: i => "a-" + i },
      children: (item, idx) => { idxGetters.push(idx); return () => item(); },
    });
  });
  const aId = values.nodeIds.get(aNode);
  lists.bind(aId, [[0, 0], [1, 1]]);
  let wDispose;
  api.root(stop => {
    wDispose = stop;
    api.effect(() => { seenPairs.push(idxGetters[0]() + "," + idxGetters[1]()); });
  });
  assert.deepEqual(seenPairs, ["0,1"]);
  lists.bind(aId, [[0, 2], [1, 3]]);
  assert.deepEqual(seenPairs, ["0,1", "2,3"]);
  wDispose();
  aDispose();
  // Throwing onViewableItemsChange getter must not consume the range.
  let failGetter = true;
  const getterReports = [];
  let gNode, gDispose;
  api.root(stop => {
    gDispose = stop;
    gNode = lists.render({
      each: { length: 4, at: i => ({ id: `g-${i}` }) },
      children: () => null,
      get onViewableItemsChange() {
        if (failGetter) throw new Error("getter boom");
        return info => getterReports.push(info.viewableItems.map(t => t.key));
      },
    });
  });
  const gId = values.nodeIds.get(gNode);
  assert.throws(() => dom.event(gId, "onViewableItemsChange", { first: 1, last: 2 }), /getter boom/);
  assert.equal(getterReports.length, 0);
  failGetter = false;
  dom.event(gId, "onViewableItemsChange", { first: 1, last: 2 });
  assert.deepEqual(getterReports, [["g-1", "g-2"]]);
  gDispose();
  // Disposing the list from an empty snapshot's length getter must not mount the empty slot.
  let emptyRenders = 0, eDispose;
  const eSrc = api.signal({ length: 1, at: () => "x" });
  api.root(stop => {
    eDispose = stop;
    lists.render({
      get each() { return eSrc(); },
      empty: () => { emptyRenders++; return "empty"; },
      children: () => null,
    });
  });
  let eLenReads = 0;
  eSrc.set({
    get length() {
      eLenReads++;
      if (eLenReads === 3) eDispose();
      return 0;
    },
    at: () => "x",
  });
  assert.equal(eLenReads, 3);
  assert.equal(emptyRenders, 0);
  // Disposing the list from a snapshot's length getter inside a bound cell's separator effect must not call the separator factory.
  let sepRenders = 0, sepDispose;
  const sepSrc = api.signal({ length: 1, at: () => "only" });
  let sepNode;
  api.root(stop => {
    sepDispose = stop;
    sepNode = lists.render({
      get each() { return sepSrc(); },
      separator: () => { sepRenders++; return "sep"; },
      children: item => () => item(),
    });
  });
  lists.bind(values.nodeIds.get(sepNode), [[0, 0]]);
  assert.equal(sepRenders, 0);
  let sepLenReads = 0;
  sepSrc.set({
    get length() {
      sepLenReads++;
      // 1: items memo, 2: splice/count effect, 3: bound cell item memo, 4: separator effect.
      if (sepLenReads === 4) sepDispose();
      return 2;
    },
    at: i => "row-" + i,
  });
  assert.equal(sepLenReads, 4);
  assert.equal(sepRenders, 0);
  // A spliceFrom callable with a shadowed non-function .call property still runs with next as receiver.
  const cFirst = { length: 2, at: i => "c" + i };
  const cSrc = api.signal(cFirst);
  let cReceiver, cNode, cDispose;
  api.root(stop => {
    cDispose = stop;
    cNode = lists.render({
      get each() { return cSrc(); },
      children: item => () => item(),
    });
  });
  const cSplice = function(prev) { cReceiver = this; return prev === cFirst ? [0, 0, 1] : undefined; };
  cSplice.call = 123;
  const cSecond = { length: 3, at: i => "c" + i, spliceFrom: cSplice };
  cSrc.set(cSecond);
  assert.equal(cReceiver, cSecond);
  cDispose();
  // Viewability keyExtractor and onViewableItemsChange preserve props as their `this` receiver.
  const receivers = [];
  let rProps, rNode, rDispose;
  api.root(stop => {
    rDispose = stop;
    rProps = {
      each: ["x", "y"],
      children: () => null,
      keyExtractor(item, i) { receivers.push(["key", this === rProps, this.each[i]]); return item; },
      onViewableItemsChange(info) { receivers.push(["view", this === rProps, info.viewableItems.length]); },
    };
    rNode = lists.render(rProps);
  });
  dom.event(values.nodeIds.get(rNode), "onViewableItemsChange", { first: 0, last: 0 });
  assert.deepEqual(receivers, [["key", true, "x"], ["view", true, 1]]);
  rDispose();
  // Replacing a closed source (length/at throw) or a revoked Proxy source must not freeze the list.
  const recSplices = [], recCounts = [];
  const recDom = {
    ...dom,
    rt: {
      ...dom.rt,
      prop(target, key, value) {
        if (key === "splice") recSplices.push(value);
        if (key === "count") recCounts.push(value);
        return dom.rt.prop(target, key, value);
      },
    },
  };
  const recLists = createLists(invoke, values, api, recDom, live, () => {});
  let closed = false;
  const closedPrev = {
    get length() { if (closed) throw new Error("source closed"); return 2; },
    at(i) { if (closed) throw new Error("source closed"); return i === 0 ? "old0" : "old1"; },
  };
  const recoverySrc = api.signal(closedPrev);
  const recoverySeen = [];
  let recNode, recDispose;
  api.root(stop => {
    recDispose = stop;
    recNode = recLists.render({
      get each() { return recoverySrc(); },
      children: (item, index) => {
        api.renderEffect(() => { recoverySeen.push(index() + ":" + item()); });
        return null;
      },
    });
  });
  const recId = values.nodeIds.get(recNode);
  recLists.bind(recId, [[0, 0]]);
  assert.equal(recoverySeen.at(-1), "0:old0");
  // Rejected spliceFrom keeps previous length/kind intact.
  assert.throws(() => recoverySrc.set({ length: 5, at: i => "bad" + i, spliceFrom() { throw new Error("splice boom"); } }), /splice boom/);
  recSplices.length = 0;
  recCounts.length = 0;
  closed = true;
  recoverySrc.set(["a"]);
  assert.deepEqual(recSplices, [[0, 2, 1]]);
  assert.deepEqual(recCounts, [1]);
  assert.equal(recoverySeen.at(-1), "0:a");
  recSplices.length = 0;
  recCounts.length = 0;
  recoverySrc.set(["a", "b", "c"]);
  assert.deepEqual(recSplices, [[1, 0, 2]]);
  assert.deepEqual(recCounts, [3]);
  // Revoked Proxy previous source recovers cleanly including spliceFrom cell shift.
  const { proxy: revProxy, revoke: revokeSrc } = Proxy.revocable({ length: 2, at: i => i === 0 ? "p0" : "p1" }, {});
  recoverySrc.set(revProxy);
  assert.equal(recoverySeen.at(-1), "0:p0");
  recSplices.length = 0;
  recCounts.length = 0;
  revokeSrc();
  const prepended = ["n0", "n1", "p0", "p1"];
  recoverySrc.set({
    length: prepended.length,
    at: i => prepended[i],
    spliceFrom(prev) { return prev === revProxy ? [0, 0, 2] : undefined; },
  });
  assert.deepEqual(recSplices, [[0, 0, 2]]);
  assert.deepEqual(recCounts, [4]);
  assert.equal(recoverySeen.at(-1), "2:p0");
  recDispose();
  dispose();
  close();
});

test("standard utilities retain Buffer, hash, compression, and virtual path behavior", { skip: !path }, async () => {
  const { createStandard } = await import("./standard.js");
  const { invoke, close, live } = await fixture();
  const modules = createStandard(invoke, live), { Buffer } = modules.get("buffer"), crypto = modules.get("crypto"), zlib = modules.get("zlib"), paths = modules.get("path"), url = modules.get("url");
  const native = await import("node:crypto");
  const bytes = Buffer.from("Native Shell");
  assert.equal(bytes.toString("base64"), "TmF0aXZlIFNoZWxs");
  assert.equal(Buffer.from([0, 1, 255]).readUInt16BE(1), 511);
  for (const algorithm of ["md5", "sha1", "sha256", "sha384", "sha512"]) {
    assert.equal(crypto.createHash(algorithm).update(bytes).digest("hex"), native.createHash(algorithm).update(bytes).digest("hex"));
    assert.equal(crypto.createHmac(algorithm, "key").update(bytes).digest("hex"), native.createHmac(algorithm, "key").update(bytes).digest("hex"));
  }
  for (const [compress, decompress] of [["gzip", "gunzip"], ["deflate", "inflate"], ["deflateRaw", "inflateRaw"], ["brotliCompress", "brotliDecompress"], ["zstdCompress", "zstdDecompress"]]) {
    assert.equal(zlib[decompress + "Sync"](zlib[compress + "Sync"](bytes)).toString(), "Native Shell");
  }
  assert.throws(() => zlib.gunzipSync(zlib.gzipSync(bytes), { maxOutputLength: 1 }), { name: "RangeError", message: /output exceeds/ });
  assert.equal(paths.resolve("docs", "..", "images"), "/images");
  assert.equal(url.pathToFileURL("docs/a b#c%20.txt").href, "file:///docs/a%20b%23c%2520.txt");
  assert.equal(url.fileURLToPath("file:///a%20b"), "/a b");
  assert.equal(url.fileURLToPath("file:///%E4%BD%A0%E5%A5%BD.txt"), "/你好.txt");
  assert.throws(() => url.fileURLToPath("file:///a%2Fb"), TypeError);
  assert.throws(() => url.fileURLToPath("https://example.com/a"), TypeError);
  assert.equal(url.domainToUnicode("xn--bcher-kva.de"), "bücher.de");
  close();
});

test("symbol and bigint keyed rows reuse identity and release symbol intern entries", { skip: !path }, async () => {
  const { api, dom, values, close } = await fixture();
  const symbol = Symbol.for("row"), local = Symbol("row");
  const source = api.signal([symbol, 123n, local]); let rows, dispose, created = 0;
  api.root(stop => { dispose = stop; rows = dom.rt.each(source, () => ++created); });
  assert.deepEqual(rows(), [1, 2, 3]);
  source.set([local, symbol, 123n]);
  assert.deepEqual(rows(), [3, 1, 2]);
  source.set([]); assert.deepEqual(rows(), []);
  for (let i = 0; i < 20 && values.symbols.size; i++) { await new Promise(resolve => setTimeout(resolve, 5)); global.gc?.(); }
  assert.equal(values.symbols.size, 0);
  dispose(); close();
});

test("hash updates consume ArrayBuffers immediately and HMAC refuses CRC", { skip: !path }, async () => {
  const { createStandard } = await import("./standard.js");
  const { invoke, close, live } = await fixture();
  const crypto = createStandard(invoke, live).get("crypto");
  const input = new Uint8Array([1, 2]), key = new Uint8Array([3, 4]);
  const hash = crypto.createHash("sha256").update(input.buffer), hmac = crypto.createHmac("sha256", key.buffer).update(input.buffer);
  input.fill(0); key.fill(0);
  const native = await import("node:crypto");
  assert.equal(hash.digest("hex"), native.createHash("sha256").update(new Uint8Array([1, 2])).digest("hex"));
  assert.equal(hmac.digest("hex"), native.createHmac("sha256", new Uint8Array([3, 4])).update(new Uint8Array([1, 2])).digest("hex"));
  assert.throws(() => crypto.createHmac("crc32", "secret"), /not available/);
  assert.throws(() => crypto.createHash("crc32c"), /not available/);
  assert.equal(new crypto.Crc32().update("123456789").digest("hex"), "cbf43926");
  close();
});

test("compiled refs assign variables, signals and callbacks and reject memo refs", { skip: !path }, async () => {
  const { api, dom, close } = await fixture();
  const node = dom.rt.element("view"), ref = api.signal(null), memo = api.computed(() => null);
  assert.equal(dom.rt.ref(undefined, node), false);
  assert.equal(dom.rt.ref(ref, node), true); assert.equal(ref(), node);
  let received; assert.equal(dom.rt.ref(value => { received = value; }, node), true); assert.equal(received, node);
  assert.throws(() => dom.rt.ref(memo, node), /read-only/);
  assert.throws(() => dom.rt.ref(null, node, "constant"), /cannot be assigned/);
  close();
});

test("error boundaries catch component, binding and listener failures and reset", { skip: !path }, async () => {
  const { api, dom, values, close } = await fixture();
  const fail = api.signal(false); let output, reset, dispose, node;
  const read = value => typeof value === "function" ? read(value()) : value;
  api.root(stop => {
    dispose = stop;
    output = api.ErrorBoundary({
      fallback(error, retry) { reset = retry; return `caught ${error}`; },
      get children() { node = dom.rt.element("view"); dom.rt.prop(node, "onPress", () => { throw "event"; }); return () => { if (fail()) throw "binding"; return "ok"; }; },
    });
  });
  assert.equal(read(output), "ok"); fail.set(true);
  assert.equal(read(output), "caught binding"); fail.set(false); reset(); assert.equal(read(output), "ok");
  dom.event(values.nodeIds.get(node), "onPress", {});
  assert.equal(read(output), "caught event"); dispose(); close();
});

test("detached DOM parent-child callback cycles collect without stopping the app", { skip: !path || !global.gc }, async () => {
  const { api, dom, values, close } = await fixture();
  let parentRef, childRef;
  api.root(dispose => {
    const parent = dom.rt.element("view"), child = dom.rt.element("view");
    dom.rt.append(parent, child);
    dom.rt.prop(child, "onPress", () => parent.focus());
    parentRef = new WeakRef(parent); childRef = new WeakRef(child);
    dispose();
  });
  for (let i = 0; i < 30; i++) { await new Promise(resolve => setTimeout(resolve, 5)); global.gc(); }
  assert.equal(parentRef.deref(), undefined);
  assert.equal(childRef.deref(), undefined);
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(values.nodes.size, 1);
  close();
});

test("error boundaries deliver the first failure after a batch unwinds", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const trigger = api.signal(false), order = [];
  let output, dispose;
  const read = v => typeof v === "function" ? read(v()) : v;
  api.root(stop => {
    dispose = stop;
    output = api.ErrorBoundary({ fallback(error) { order.push("fallback"); return error; }, get children() {
      api.renderEffect(() => { if (trigger()) { order.push("first"); throw "first error"; } });
      api.renderEffect(() => { if (trigger()) { order.push("second"); throw "second error"; } });
      api.cleanup(() => { throw "cleanup error"; });
      return "ok";
    } });
  });
  assert.equal(read(output), "ok");
  api.batch(() => { trigger.set(true); order.push("batch end"); });
  assert.equal(read(output), "first error");
  assert.deepEqual(order, ["batch end", "first", "second", "fallback"]);
  dispose(); close();
});

test("a listener whose owner went runs unowned, as QuickJS runs it", { skip: !path }, async () => {
  const { api, values, dom, close } = await fixture();
  const heard = [];
  let owner, node, dispose;
  api.root(stop => {
    dispose = stop;
    owner = api.getOwner();
    node = dom.rt.element("view");
    dom.rt.prop(node, "onPress", payload => heard.push([payload, api.getOwner()]));
  });
  // The view outlives the owner it was made under (a popup leaving with
  // its exit motion still reports its events).
  dispose();
  assert.equal(api.runWithOwner(owner, () => api.getOwner()), null);
  assert.doesNotThrow(() => dom.event(values.nodeIds.get(node), "onPress", 1));
  assert.deepEqual(heard, [[1, null]]);
  close();
});

test("a listener runs unowned while its view's owner lives, as QuickJS runs it", { skip: !path }, async () => {
  const { api, values, dom, close } = await fixture();
  const count = api.signal(1);
  let node, dispose, doubled, owner = "not called";
  api.root(stop => {
    dispose = stop;
    node = dom.rt.element("view");
    // A press that closes the view it belongs to (a page switch), then
    // makes state that outlives it.
    dom.rt.prop(node, "onPress", () => {
      owner = api.getOwner();
      dispose();
      doubled = api.computed(() => count() * 2);
      api.cleanup(() => assert.fail("a listener's cleanup has no owner to run with"));
    });
  });
  dom.event(values.nodeIds.get(node), "onPress", 1);
  assert.equal(owner, null);
  assert.equal(doubled(), 2);
  count.set(5);
  assert.equal(doubled(), 10);
  close();
});

/** An app whose events reach their handlers, and the `value`s its inputs are given since the last call. */
async function inputs() {
  const f = await fixture();
  f.invoke(400, [(name, args) => {
    if (name === "event") f.dom.event(...args);
    if (name === "typed") f.components.typed(...args);
  }]);
  return { ...f, given: () => f.takeOps().filter(([op]) => op === "value").map(([, , text]) => text) };
}

test("an input the user typed into goes back to its value for a write that changes nothing", { skip: !path }, async () => {
  const { api, values, dom, edit, given, hasPendingOps, takePumps, close } = await inputs();
  try {
    const code = api.signal("12"), limit = api.signal(3);
    let reads = 0;
    const input = dom.rt.element("input");
    dom.rt.bindProp(input, "value", () => { reads++; return code().slice(0, limit()); });
    dom.rt.prop(input, "onChange", ({ value }) => { if (value !== "later") code.set(value.replace(/\D/g, "")); });
    const id = values.nodeIds.get(input);
    assert.deepEqual(given(), ["12"]);
    code.set("12");
    assert.deepEqual([given(), takePumps()], [[], 0], "no one typed");
    edit(id, "12a");
    assert.deepEqual(given(), ["12"]);
    code.set("12");
    assert.deepEqual(given(), [], "it shows its value already");
    assert.equal(reads, 1);
    // Its handler leaves this edit for later: whatever writes then asks the
    // engine to look, no op being queued.
    edit(id, "later");
    takePumps();
    assert.deepEqual(given(), []);
    assert.ok(!hasPendingOps());
    code.set("12");
    assert.ok(takePumps() > 0);
    assert.ok(hasPendingOps());
    assert.deepEqual(given(), ["12"]);
    assert.ok(!hasPendingOps());
    // The write for an edit does not answer the one after it.
    edit(id, "12b");
    edit(id, "later");
    assert.deepEqual(given(), []);
    // Nor does a write its value does not read, and one that gives another
    // text is told as any is.
    api.signal(0).set(0);
    assert.deepEqual(given(), []);
    code.set("1234");
    assert.deepEqual(given(), ["123"]);
    // The value runs again and gives the text it gave.
    edit(id, "12345");
    assert.deepEqual(given(), ["123"]);
  } finally { close(); }
});

test("an input's value in a spread goes back as its own does, and no other prop puts it back", { skip: !path }, async () => {
  const { api, values, dom, edit, given, hasPendingOps, close } = await inputs();
  const { merge, spread } = dom.rt;
  const sources = [
    getters => getters(),
    getters => getters,
    getters => merge(getters, { maxLength: 9 }),
    getters => api.split(merge(getters, { maxLength: 9 }), ["maxLength"])[1],
    (_, code, hint) => merge(() => ({ get value() { return code(); } }), { get placeholder() { return hint(); } }),
  ];
  try {
    for (const source of sources) {
      const code = api.signal("12"), hint = api.signal("Code");
      const getters = () => ({ get value() { return code(); }, get placeholder() { return hint(); } });
      const input = dom.rt.element("input");
      const dispose = api.root(dispose => { spread(input, source(getters, code, hint)); return dispose; });
      const id = values.nodeIds.get(input);
      assert.deepEqual(given(), ["12"]);
      const writes = [
        [() => hint.set("a"), []],
        [() => hint.set("a"), []],
        [() => code.set("12"), ["12"]],
        [() => { hint.set("b"); code.set("12"); }, ["12"]],
        [() => api.batch(() => { hint.set("c"); code.set("12"); }), ["12"]],
        [() => api.batch(() => { code.set("12"); hint.set("d"); }), ["12"]],
        // Another text goes to it by itself, once.
        [() => api.batch(() => { code.set("34"); hint.set("e"); }), ["34"]],
        [() => code.set("12"), ["12"]],
      ];
      for (const [write, texts] of writes) {
        edit(id, "12a");
        assert.deepEqual(given(), [], "nothing was written");
        write();
        assert.deepEqual(given(), texts, `${source}, ${write}`);
        assert.ok(!hasPendingOps());
      }
      dispose();
    }
  } finally { close(); }
});

// Which of its props a write is for cannot be told.
test("a function that reads all its props at once leaves an input what the user typed", { skip: !path }, async () => {
  const { api, values, dom, modules, edit, typed, given, takeOps, close } = await inputs();
  const { bindProp, merge, spread } = dom.rt;
  const give = [
    (input, read) => spread(input, read),
    (input, read) => spread(input, merge(read, { maxLength: 9 })),
    (input, read) => spread(input, api.split(merge(read, { maxLength: 9 }), ["maxLength"])[1]),
    // A component's, which gives its input the one.
    (input, read) => { const props = merge(read, { maxLength: 9 }); bindProp(input, "value", () => props.value); },
    (input, read) => { const props = merge(read, { maxLength: 9 }), text = api.computed(() => props.value); bindProp(input, "value", () => text()); },
  ];
  try {
    for (const props of give) {
      const code = api.signal("12"), hint = api.signal("Code");
      const input = dom.rt.element("input");
      const dispose = api.root(dispose => { props(input, () => ({ value: code(), placeholder: hint() })); return dispose; });
      const id = values.nodeIds.get(input);
      assert.deepEqual(given(), ["12"]);
      const writes = [
        [() => hint.set("a"), []],
        [() => hint.set("a"), []],
        [() => code.set("12"), []],
        [() => api.batch(() => { code.set("12"); hint.set("b"); }), []],
        [() => code.set("34"), ["34"]],
      ];
      for (const [write, texts] of writes) {
        edit(id, "12a");
        write();
        assert.deepEqual(given(), texts, `${props}, ${write}`);
      }
      dispose();
    }
    // So does one that gives a component written in Rust its props.
    const { Field } = modules().exports.get("test/browser");
    const code = api.signal("12"), length = api.signal(4);
    const field = props => values.nodeIds.get(api.root(() => Field(merge(props, { onChange() {} }))));
    const read = field(() => ({ value: code(), length: length() }));
    const getters = field(() => ({ get value() { return code(); }, get length() { return length(); } }));
    const again = () => takeOps().filter(([op]) => op === "prop").map(([, id, name]) => [id === read ? "read" : "getters", name]);
    again();
    typed(read);
    typed(getters);
    length.set(4);
    assert.deepEqual(again(), [["getters", "length"]]);
    length.set(5);
    assert.deepEqual(again(), [["read", "length"], ["getters", "length"]]);
    code.set("12");
    assert.deepEqual(again(), [["getters", "value"]]);
  } finally { close(); }
});

test("of two inputs of one signal, the one its handler takes out is told nothing", { skip: !path }, async () => {
  const { api, values, dom, edit, takeOps, close } = await inputs();
  try {
    const code = api.signal("12");
    const field = change => {
      let id;
      api.root(dispose => {
        const input = dom.rt.element("input");
        dom.rt.bindProp(input, "value", () => code());
        dom.rt.prop(input, "onChange", () => change(dispose));
        id = values.nodeIds.get(input);
      });
      return id;
    };
    const kept = field(() => {}), gone = field(dispose => { code.set("12"); dispose(); });
    takeOps();
    edit(kept, "12k");
    edit(gone, "12a");
    assert.deepEqual(takeOps().filter(([op]) => op === "value"), [["value", kept, "12"]]);
  } finally { close(); }
});

// The input a component written in Rust shows its text in is the component's:
// the app gives it the text as a prop.
test("a component typed into is given a text again for a write that changes nothing", { skip: !path }, async () => {
  const { api, values, modules, typed, takeOps, takePumps, close } = await inputs();
  try {
    const { Field } = modules().exports.get("test/browser");
    const code = api.signal("12"), length = api.signal(4), locked = api.signal(false);
    const field = api.root(() => Field({
      get value() { return code(); }, get length() { return length(); }, get locked() { return locked(); }, onChange() {},
    }));
    const id = values.nodeIds.get(field);
    const given = () => takeOps().filter(([op, to]) => op === "prop" && to === id).map(([, , name]) => name);
    assert.deepEqual(given(), ["value", "length", "locked"]);
    code.set("12");
    assert.deepEqual(given(), [], "no one typed");
    typed(id);
    takePumps();
    assert.deepEqual(given(), [], "nothing was written since");
    code.set("12");
    assert.ok(takePumps() > 0);
    assert.deepEqual(given(), ["value"]);
    code.set("12");
    assert.deepEqual(given(), [], "it was given again already");
    typed(id);
    locked.set(false);
    assert.deepEqual(given(), [], "no input shows a boolean");
    length.set(4);
    assert.deepEqual(given(), ["length"]);
    // A write that changes it gives it once, as before anyone typed.
    code.set("3");
    assert.deepEqual(given(), ["value"]);
    code.set("3");
    assert.deepEqual(given(), []);
  } finally { close(); }
});

test("an on* prop NSH does not know is skipped, as QuickJS skips it", { skip: !path }, async () => {
  const { api, dom, close } = await fixture();
  api.root(() => {
    const node = dom.rt.element("view");
    for (const name of ["onDoubleClick", "onClick", "onHoverIn", "onPressIn", "onDrag"]) {
      assert.doesNotThrow(() => dom.rt.prop(node, name, () => {}));
      assert.doesNotThrow(() => dom.rt.prop(node, name, undefined));
    }
    // A known handler on the same view still listens.
    assert.doesNotThrow(() => dom.rt.prop(node, "onPress", () => {}));
  });
  close();
});

test("host events preserve order, owner cleanup and platform calls", { skip: !path }, async () => {
  const { createHost } = await import("./host.js");
  const { api, invoke, dom, close, live } = await fixture();
  const calls = [], heard = [], posts = [];
  const channel = createHost(invoke, api, dom, { host: () => true }, live, { call: async (...args) => { calls.push(args); return 42; }, post: (...args) => posts.push(args) });
  assert.equal(channel.host.available(), true);
  channel.event("ready", 1);
  let dispose;
  api.root(stop => { dispose = stop; channel.host.on("ready", value => heard.push(value)); });
  await Promise.resolve(); assert.deepEqual(heard, [1]);
  channel.event("ready", 2); assert.deepEqual(heard, [1, 2]);
  assert.equal(await channel.host.call("example", { a: 1 }, { timeout: 0 }), 42);
  assert.deepEqual(calls, [["example", { a: 1 }, { timeout: 0 }]]);
  channel.host.post("note", { b: 2 });
  assert.deepEqual(posts, [["note", { b: 2 }]]);
  // Without the page's host, posts go nowhere.
  createHost(invoke, api, dom, { host: () => false }, live, { post: () => assert.fail("posted without a host") }).host.post("note");
  dispose(); channel.event("ready", 3); assert.deepEqual(heard, [1, 2]);
  const top = [];
  channel.host.on("top", value => top.push(value));
  channel.event("top", 4); assert.deepEqual(top, [4]);
  channel.dispose(); channel.event("top", 5); assert.deepEqual(top, [4]);
  close();
});


test("Rust component event callbacks retain their error boundary owner", { skip: !path }, async () => {
  const { api, values, components, close } = await fixture();
  const Component = components.make({ name: "Fixture", id: 0, props: [], events: ["change"], methods: [], hostProps: [] }, () => {});
  let output, node, dispose;
  api.root(stop => {
    dispose = stop;
    output = api.ErrorBoundary({ fallback: error => error, get children() {
      node = Component({ onChange() { throw "component event"; } });
      return node;
    } });
  });
  components.component(values.nodeIds.get(node), "change", 1);
  const read = value => typeof value === "function" ? read(value()) : value;
  assert.equal(read(output), "component event");
  dispose(); close();
});

// A lone child's getter holds the app's expression as written
// (`{items().map(..)}`), with no effect of its own: the children are read
// again when what it reads changes, while the component shows them.
test("a lazy component's children follow what their expression reads while shown", { skip: !path }, async () => {
  const { api, values, components, close } = await fixture();
  const Component = components.make({ name: "Fixture", id: 0, props: [{ name: "children", kind: "children" }], events: [], methods: [], hostProps: [], lazy: true }, () => {});
  const seen = [];
  const cleaned = [];
  let dispose, node, count;
  api.root(stop => {
    dispose = stop;
    count = api.signal(1);
    node = Component({ get children() {
      const value = count();
      seen.push(value);
      api.cleanup(() => cleaned.push(value));
      return `Item ${value}`;
    } });
  });
  const id = values.nodeIds.get(node);
  assert.deepEqual(seen, []);
  components.children(id, true);
  assert.deepEqual(seen, [1]);
  count.set(2);
  assert.deepEqual([seen, cleaned], [[1, 2], [1]]);
  components.children(id, false);
  count.set(3);
  assert.deepEqual([seen, cleaned], [[1, 2], [1, 2]]);
  components.children(id, true);
  assert.deepEqual(seen, [1, 2, 3]);
  dispose();
  close();
});

// `user.set(null)` closes `<Sheet open={user() !== null}>{card(user()!)}</Sheet>`:
// its child is not read again on its way out, only when it opens again.
test("a lazy component's children stay as they are while it closes", { skip: !path }, async () => {
  const { api, values, components, close } = await fixture();
  const spec = { name: "Fixture", id: 0, props: [{ name: "children", kind: "children" }], events: ["openChange"], methods: [], hostProps: [], lazy: true };
  const Component = components.make(spec, () => {});
  const mount = make => {
    const result = { made: [], cleaned: [], user: undefined };
    api.root(dispose => {
      result.dispose = dispose;
      result.user = api.signal({ name: "Ann" });
      const children = () => {
        const { name } = result.user();
        result.made.push(name);
        api.cleanup(() => result.cleaned.push(name));
        return name;
      };
      result.id = values.nodeIds.get(Component(make(result, children)));
    });
    components.children(result.id, true);
    return result;
  };

  const controlled = mount(({ user }, children) => ({ get open() { return user() !== null; }, get children() { return children(); } }));
  controlled.user.set(null);
  assert.deepEqual([controlled.made, controlled.cleaned], [["Ann"], []]);
  controlled.user.set({ name: "Bob" });
  assert.deepEqual([controlled.made, controlled.cleaned], [["Ann", "Bob"], ["Ann"]]);
  controlled.user.set(null);
  components.children(controlled.id, false);
  assert.deepEqual([controlled.made, controlled.cleaned], [["Ann", "Bob"], ["Ann", "Bob"]]);
  controlled.dispose();

  // Closed by its trigger: the app clears the user as it hears of it.
  const own = mount(({ user }, children) => ({ onOpenChange({ open }) { user.set(open ? { name: "Cid" } : null); }, get children() { return children(); } }));
  components.component(own.id, "openChange", { open: false });
  assert.deepEqual([own.made, own.cleaned], [["Ann"], []]);
  components.component(own.id, "openChange", { open: true });
  assert.deepEqual([own.made, own.cleaned], [["Ann", "Cid"], ["Ann"]]);
  own.dispose();
  assert.deepEqual(own.cleaned, ["Ann", "Cid"]);

  // Nothing its children read changed: they are kept as it opens again.
  let shown;
  const kept = mount((_, children) => { shown = api.signal(true); return { get open() { return shown(); }, get children() { return children(); } }; });
  shown.set(false);
  shown.set(true);
  assert.deepEqual([kept.made, kept.cleaned], [["Ann"], []]);
  kept.dispose();
  close();
});

test("Rust renderer getters retain their error boundary owner", { skip: !path }, async () => {
  const { api, values, components, close } = await fixture();
  const Component = components.make({ name: "Fixture", id: 0, props: [], events: [], methods: [], hostProps: [] }, () => {});
  let output, node, dispose;
  api.root(stop => {
    dispose = stop;
    output = api.ErrorBoundary({ fallback: error => error, get children() {
      node = Component({ get cell() { throw "renderer getter"; } });
      return node;
    } });
  });
  components.render(values.nodeIds.get(node), "cell", "row", 1);
  const read = value => typeof value === "function" ? read(value()) : value;
  assert.equal(read(output), "renderer getter");
  dispose(); close();
});

test("a Rust renderer of a pair gets the pair as two arguments", { skip: !path }, async () => {
  const { api, values, components, close } = await fixture();
  const Component = components.make({ name: "Fixture", id: 0, props: [], events: [], methods: [], hostProps: [] }, () => {});
  const calls = [];
  let node, dispose;
  api.root(stop => {
    dispose = stop;
    node = Component({ cell: (...args) => { calls.push(args); return null; } });
  });
  const id = values.nodeIds.get(node);
  components.render(id, "cell", "a", { src: "x" }, false);
  components.render(id, "cell", "b", [{ src: "x" }, { link: { url: "u" } }], true);
  assert.deepEqual(calls, [[{ src: "x" }], [{ src: "x" }, { link: { url: "u" } }]]);
  dispose(); close();
});

test("cleanup returns its callback and permits an unowned registration", { skip: !path }, async () => {
  const { api, close } = await fixture();
  let calls = 0;
  const cleanup = () => calls++;
  assert.equal(api.cleanup(cleanup), cleanup);
  api.root(dispose => {
    assert.equal(api.cleanup(cleanup), cleanup);
    dispose();
  });
  assert.equal(calls, 1);
  close();
  assert.equal(calls, 1);
});


test("native mouse payloads preserve positions, modifiers and nullable pressed buttons", { skip: !path }, async () => {
  const f = await fixture();
  try {
    assert.deepEqual(f.mouseEvents(), [null, "left", "right", "middle", "back", "forward"].map(pressedButton => ({
      position: { x: 3, y: 4 }, pagePosition: { x: 30, y: 40 },
      modifiers: { control: false, alt: false, shift: true, platform: false, altGraph: false }, pressedButton, button: null,
    })));
  } finally { f.close(); }
});


test("native touch payloads keep each point's pointer type, pressure and tilt", { skip: !path }, async () => {
  const f = await fixture();
  try {
    const pointers = [["mouse", 0.5, 0, 0], ["pen", 0.25, 30, -15], ["touch", 0.5, 0, 0]];
    assert.deepEqual(f.touchEvents(), pointers.map(([pointerType, pressure, tiltX, tiltY]) => ({
      phase: "move", timestamp: 10, activated: undefined,
      points: [{ identifier: 1, target: 2, path: [2, 1], pageX: 30, pageY: 40, locationX: 3, locationY: 4, changed: true, timestamp: 10, pointerType, pressure, tiltX, tiltY, eraser: false, barrel: false, coalesced: [] }],
    })));
  } finally { f.close(); }
});

test("a key's payload carries the native host's fields, its time included", { skip: !path }, async () => {
  const f = await fixture();
  try {
    assert.deepEqual(f.keyEvent(), {
      key: "Enter", code: "Enter", repeat: false, defaultPrevented: false, timestamp: 1234.5,
      cancelled: false, isComposing: false,
      modifiers: { control: false, alt: false, shift: false, platform: false, altGraph: false },
    });
  } finally { f.close(); }
});

test("touch handlers see the pointer fields on the event, touches and changedTouches", { skip: !path }, async () => {
  const f=await fixture();const gestures=createGestures(f.invoke,f.values,f.api,f.dom,()=>!f.values.closed,()=>{});f.dom.setTouches(gestures);
  const seen=[];let view,dispose;
  f.api.root(stop=>{dispose=stop;view=f.dom.rt.element("view");f.dom.rt.prop(view,"onTouchMove",e=>seen.push(e));});
  const target=f.values.nodeIds.get(view);
  const at=(pointerType,pressure,tiltX,tiltY)=>({identifier:1,target,path:[target],pageX:5,pageY:6,locationX:5,locationY:6,changed:true,timestamp:10,pointerType,pressure,tiltX,tiltY});
  for(const p of [at("mouse",0.5,0,0),at("pen",0.25,30,-15),at("touch",0.5,0,0)]){
    f.dom.event(target,"onTouch",{phase:"start",timestamp:0,points:[p]});
    f.dom.event(target,"onTouch",{phase:"move",timestamp:10,points:[p]});
    f.dom.event(target,"onTouch",{phase:"end",timestamp:20,points:[p]});
  }
  const fields=e=>[e.pointerType,e.pressure,e.tiltX,e.tiltY];
  assert.deepEqual(seen.map(fields),[["mouse",0.5,0,0],["pen",0.25,30,-15],["touch",0.5,0,0]]);
  assert.deepEqual(seen.map(e=>fields(e.touches[0])),seen.map(fields));
  assert.deepEqual(seen.map(e=>fields(e.changedTouches[0])),seen.map(fields));
  dispose();f.close();
});

test("native file drops preserve URIs, links and optional page position", { skip: !path }, async () => {
  const f = await fixture();
  try {
    const uris = ["file:///tmp/hello.txt", "file:///tmp/world.txt"];
    const mimeTypes = ["text/plain", "text/plain"];
    assert.deepEqual(f.fileDropEvents(), [
      { uris, mimeTypes, files: [], links: [] },
      { uris, mimeTypes, files: [], links: [], pagePosition: { x: 30, y: 40 } },
      {
        uris: ["file:///tmp/notes.pdf"],
        mimeTypes: ["application/pdf", "image/png"],
        files: [],
        links: ["https://example.com/a.png", "http://example.org/page"],
        pagePosition: { x: 12, y: 34 },
      },
      { uris: [], mimeTypes: ["text/plain"], files: [], links: [] },
    ]);
  } finally { f.close(); }
});

test("merged props answer `in` from their sources, getters included", { skip: !path }, async () => {
  const { dom, close } = await fixture();
  const props = dom.rt.merge({ onPress() {} }, () => ({ style: {} }), { get children() { return "label"; } });
  assert.ok("children" in props);
  assert.ok("style" in props);
  assert.ok(!("missing" in props));
  assert.equal(props.children, "label");
  close();
});

test("an element prop is built again only for what it reads, and goes with its view", { skip: !path }, async () => {
  const { api, dom, components, values, invoke, live, close } = await fixture();
  const lists = createLists(invoke, values, api, dom, live, () => {});
  const makers = {
    component: components.make({ name: "Fixture", id: 0, props: [], events: [], methods: [], hostProps: ["testID", "tooltip"] }, () => {}),
    spread: props => dom.rt.spread(dom.rt.element("view"), props),
    list: props => lists.render(Object.defineProperties({ each: [], children: () => null }, Object.getOwnPropertyDescriptors(props))),
  };
  // `tooltip={<Tooltip />}` is a getter that builds the element; a function
  // (`tooltip={() => <Tooltip />}`) is a plain value, which gives it.
  for (const name of Object.keys(makers)) for (const kind of ["get", "value"]) {
    const label = api.signal("a"), tip = api.signal("Save");
    let built = 0, gone = 0, dispose;
    const build = () => {
      if (!tip()) return undefined;
      built++;
      api.cleanup(() => { gone++; });
      return dom.rt.element("view");
    };
    const props = Object.defineProperty({ get testID() { return label(); } }, "tooltip", { enumerable: true, [kind]: build });
    api.root(stop => { dispose = stop; makers[name](props); });
    const seen = [[built, gone]];
    for (const change of [
      () => label.set("b"), () => label.set("c"),
      // Followed as before the other prop changed: replaced, gone, back.
      () => tip.set("Save all"), () => tip.set(""), () => tip.set("Save"),
      dispose, () => { tip.set("Save all"); label.set("d"); },
    ]) { change(); seen.push([built, gone]); }
    assert.deepEqual(seen, [[1, 0], [1, 0], [1, 0], [2, 1], [2, 2], [3, 2], [3, 3], [3, 3]], `${name}, ${kind}`);
  }
  close();
});

test("what a component's children read runs them alone, never the expression that made the component", { skip: !path }, async () => {
  const { api, dom, close } = await fixture();
  const seq = api.signal(0);
  let made = 0, runs = 0, dispose;
  // A component returning a fragment's dynamic child, and one returning an
  // array holding a function.
  const Fragment = () => { made++; return () => { runs++; return `seq ${seq()}`; }; };
  const Items = () => { made++; return ["a", () => { runs++; return seq(); }]; };
  api.root(stop => {
    dispose = stop;
    for (const Component of [Fragment, Items]) {
      const kind = "message";
      dom.rt.insert(dom.rt.element("view"), () => kind === "message" ? dom.rt.component(Component, {}) : null);
    }
  });
  seq.set(1); seq.set(2);
  assert.equal(made, 2);
  assert.equal(runs, 6);
  dispose(); close();
});

test("nested dynamic arrays isolate sibling memos and prevent effect-driven remount loops", { skip: !path }, async () => {
  const { api, dom, close } = await fixture();
  let mounts = 0, siblingRuns = 0, dispose;
  let trigger = null;
  let cached = null;
  const UsageWidget = () => {
    mounts++;
    const obs = api.signal(null);
    api.effect(() => {
      if (cached !== null && mounts < 5) obs.set(cached);
      trigger = value => { cached = value; obs.set(value); };
    });
    return dom.rt.cond(() => obs() !== null, () => dom.rt.text("ok:" + obs()));
  };
  const slots = api.signal(["other", "usage"]);
  api.root(stop => {
    dispose = stop;
    const parent = dom.rt.element("view");
    dom.rt.insert(parent, [
      dom.rt.cond(() => false, () => dom.rt.element("view")),
      dom.rt.cond(() => true, () => [
        dom.rt.element("view"),
        dom.rt.cond(() => true, () =>
          dom.rt.each(slots, item => item() === "usage"
            ? dom.rt.cond(() => true, () => () => dom.rt.component(UsageWidget, {}))
            : dom.rt.element("view"), item => item),
        ),
        dom.rt.cond(() => false, () => dom.rt.element("view"), () => () => { siblingRuns++; return dom.rt.element("view"); }),
      ]),
    ]);
  });
  assert.equal(mounts, 1);
  assert.equal(siblingRuns, 1);
  trigger("ready");
  assert.equal(mounts, 1);
  assert.equal(siblingRuns, 1);
  trigger("updated");
  assert.equal(mounts, 1);
  assert.equal(siblingRuns, 1);
  slots.set(["usage"]);
  const mountsAfterResize = mounts;
  trigger(null);
  trigger("single-slot");
  assert.equal(mounts, mountsAfterResize);
  assert.equal(siblingRuns, 1);

  // Directly nested arrays inside insert() also isolate dynamic siblings.
  const nestedA = api.signal("a0");
  let nestedARuns = 0, nestedBRuns = 0;
  let disposeNested;
  api.root(stop => {
    disposeNested = stop;
    dom.rt.insert(dom.rt.element("view"), [
      [() => { nestedARuns++; return nestedA(); }, () => { nestedBRuns++; return "b"; }],
      dom.rt.element("view"),
    ]);
  });
  assert.equal(nestedARuns, 1);
  assert.equal(nestedBRuns, 1);
  nestedA.set("a1");
  assert.equal(nestedARuns, 2);
  assert.equal(nestedBRuns, 1);
  disposeNested();
  dispose(); close();
});

test("item memo does not swallow in-place array updates notified via equals: false signals", { skip: !path }, async () => {
  const { api, dom, values, invoke, close } = await fixture();
  const contains = (p, c) => Boolean(invoke(313, [values.nodeIds.get(p), values.nodeIds.get(c)]));
  for (const withSibling of [false, true]) {
    let dispose;
    const parent = dom.rt.element("view");
    const a = dom.rt.element("view");
    const b = dom.rt.element("view");
    const footer = dom.rt.element("view");
    const items = [a];
    const children = api.signal(items, { equals: false });
    api.root(stop => {
      dispose = stop;
      dom.rt.insert(parent, withSibling ? [children, footer] : [children]);
    });
    assert.equal(contains(parent, a), true);
    assert.equal(contains(parent, b), false);
    items.push(b);
    children.set(items);
    assert.equal(contains(parent, a), true);
    assert.equal(contains(parent, b), true);
    if (withSibling) assert.equal(contains(parent, footer), true);
    dispose();
  }
  close();
});

test("native video loads nest their size as the native JS host does", { skip: !path }, async () => {
  const f = await fixture();
  try {
    assert.deepEqual(f.videoLoadEvent(), { duration: 12.5, size: { width: 1920, height: 1080 } });
  } finally { f.close(); }
});

test("released DOM nodes and disposed row lists reject stale operations including re-entrant dispose", { skip: !path }, async () => {
  const { api, dom, values, invoke, close } = await fixture();
  let disposedRows = 0;
  let stopInner = null;
  const items = api.signal(["a", "b"]);
  api.root(stop => {
    stopInner = stop;
    const parent = dom.rt.element("view");
    dom.rt.insert(parent, dom.rt.each(items, item => {
      api.cleanup(() => disposedRows++);
      if (item() === "dispose-now") stopInner();
      return dom.rt.text(item());
    }, item => item));
  });
  assert.equal(disposedRows, 0);
  // Trigger re-entrant disposal mid-update: both previous and newly created rows must dispose cleanly.
  items.set(["a", "dispose-now"]);
  assert.equal(disposedRows, 3);

  // Explicitly create and dispose row lists; slot reuse bumps generation so
  // stale handles fail cleanly and never alias a newly allocated list.
  const listId = invoke(310, []);
  invoke(312, [listId]);
  const reusedListId = invoke(310, []);
  assert.notEqual(reusedListId, listId);
  assert.throws(() => invoke(311, [listId, ["x"], () => ({ output: null, dispose() {} }), null]), /row list disposed/);
  invoke(312, [reusedListId]);

  // Creating, populating, and releasing nodes drops them from the active table and rejects stale ops.
  const released = [];
  for (let i = 0; i < 64; i++) {
    const parent = dom.rt.element("view");
    const child = dom.rt.text("row-" + i);
    dom.rt.append(parent, child);
    const parentId = values.nodeIds.get(parent);
    const childId = values.nodeIds.get(child);
    invoke(307, [parentId]);
    invoke(307, [childId]);
    released.push(parent);
  }
  assert.throws(() => dom.rt.prop(released[0], "testID", "stale"), /released node/);
  close();
});

test("browser DOM child insertion, reorder, and removal stay linear across the value bridge", { skip: !path }, async () => {
  const f = await fixture();
  const { dom, invoke, values } = f;
  try {
    const measure = n => {
      const parent = dom.rt.element("view");
      const kids = Array.from({ length: n }, () => dom.rt.element("view"));
      let prev = invoke(308, [parent, kids, [], null]);
      f.resetValueCalls();
      prev = invoke(308, [parent, kids, prev, null]);
      const sameOrder = f.valueCalls;
      f.resetValueCalls();
      prev = invoke(308, [parent, [...kids].reverse(), prev, null]);
      const reversed = f.valueCalls;
      f.resetValueCalls();
      invoke(308, [parent, [], prev, null]);
      const cleared = f.valueCalls;
      return { sameOrder, reversed, cleared };
    };
    const c100 = measure(100);
    const c400 = measure(400);
    assert.ok(c400.sameOrder < c100.sameOrder * 6, `re-insert scaled super-linearly: 100=${c100.sameOrder}, 400=${c400.sameOrder}`);
    assert.ok(c400.reversed < c100.reversed * 6, `reverse scaled super-linearly: 100=${c100.reversed}, 400=${c400.reversed}`);
    assert.ok(c400.cleared < c100.cleared * 6, `clear scaled super-linearly: 100=${c100.cleared}, 400=${c400.cleared}`);

    // Same-parent moves (head, tail, adjacent anchor) keep sibling links consistent,
    // releasing a linked child unlinks it cleanly, and scroll contentClass migrates
    // surviving children into the content container.
    const box = dom.rt.element("view");
    const x = dom.rt.element("view"), y = dom.rt.element("view"), z = dom.rt.element("view");
    let shown = invoke(308, [box, [x, y, z], [], null]);
    shown = invoke(308, [box, [z, x, y], shown, null]);
    shown = invoke(308, [box, [y, z, x], shown, null]);
    assert.deepEqual(shown, [y, z, x]);

    const scroll = dom.rt.element("scroll");
    const a = dom.rt.element("view"), b = dom.rt.element("view"), c = dom.rt.element("view"), d = dom.rt.element("view");
    dom.rt.append(scroll, a);
    dom.rt.append(scroll, b);
    dom.rt.append(scroll, c);
    invoke(307, [values.nodeIds.get(b)]);
    dom.rt.prop(scroll, "contentClass", "p-2");
    dom.rt.prop(scroll, "contentClass", "p-4");
    // Anchoring before `c` inserts into the content container and fails unless
    // `b` was cleanly unlinked and `c` migrated into the content container.
    invoke(302, [scroll, d, c]);
    assert.equal(invoke(313, [values.nodeIds.get(scroll), values.nodeIds.get(a)]), true);
    assert.equal(invoke(313, [values.nodeIds.get(scroll), values.nodeIds.get(c)]), true);
    assert.equal(invoke(313, [values.nodeIds.get(scroll), values.nodeIds.get(d)]), true);
    assert.equal(invoke(313, [values.nodeIds.get(scroll), values.nodeIds.get(b)]), false);
  } finally { f.close(); }
});

test("browser DOM sibling list handles cross-parent moves, subtree moves, and releasing linked parents", { skip: !path }, async () => {
  const f = await fixture();
  const { dom, invoke, values } = f;
  const contains = (parent, child) => Boolean(invoke(313, [values.nodeIds.get(parent), values.nodeIds.get(child)]));
  const assertInPlaceOrder = (parent, expected) => {
    // Calling op 308 twice with prev === next: the second call always hits
    // `all_in_place`, so matching bridge call counts verify the first call
    // already saw every child's `parent` and `next_sibling` linked in order.
    f.resetValueCalls();
    invoke(308, [parent, expected, expected, null]);
    const first = f.valueCalls;
    f.resetValueCalls();
    invoke(308, [parent, expected, expected, null]);
    const second = f.valueCalls;
    assert.equal(first, second, "expected children to already be linked in order");
  };
  try {
    // 1. Cross-parent move of a middle child.
    const p1 = dom.rt.element("view"), p2 = dom.rt.element("view");
    const a = dom.rt.element("view"), b = dom.rt.element("view"), c = dom.rt.element("view");
    const x = dom.rt.element("view"), y = dom.rt.element("view");
    dom.rt.append(p1, a);
    dom.rt.append(p1, b);
    dom.rt.append(p1, c);
    dom.rt.append(p2, x);
    dom.rt.append(p2, y);

    invoke(302, [p2, b, y]);
    assert.equal(contains(p1, b), false);
    assert.equal(contains(p2, b), true);
    assert.throws(() => invoke(302, [p1, dom.rt.element("view"), b]), /insertion anchor has another parent/);
    assertInPlaceOrder(p1, [a, c]);
    assertInPlaceOrder(p2, [x, b, y]);
    // Inserting before `c` exercises `c.prev_sibling` (relinked to `a`), and
    // inserting before `b` and `y` exercises `b`'s new sibling links under `p2`.
    const m = dom.rt.element("view"), n = dom.rt.element("view"), k = dom.rt.element("view");
    invoke(302, [p1, m, c]);
    invoke(302, [p2, n, b]);
    invoke(302, [p2, k, y]);
    assertInPlaceOrder(p1, [a, m, c]);
    assertInPlaceOrder(p2, [x, n, b, k, y]);

    // 2. Moving a parent that still has children into another parent.
    const src = dom.rt.element("view"), dst = dom.rt.element("view");
    const sub = dom.rt.element("view"), s1 = dom.rt.element("view");
    const c1 = dom.rt.element("view"), c2 = dom.rt.element("view");
    const t1 = dom.rt.element("view"), t2 = dom.rt.element("view");
    dom.rt.append(sub, c1);
    dom.rt.append(sub, c2);
    dom.rt.append(src, sub);
    dom.rt.append(src, s1);
    dom.rt.append(dst, t1);
    dom.rt.append(dst, t2);

    invoke(302, [dst, sub, t2]);
    assert.equal(contains(src, sub), false);
    assert.equal(contains(src, c1), false);
    assert.equal(contains(src, c2), false);
    assert.equal(contains(src, s1), true);
    assert.equal(contains(dst, sub), true);
    assert.equal(contains(dst, c1), true);
    assert.equal(contains(dst, c2), true);
    assert.equal(contains(sub, c1), true);
    assert.equal(contains(sub, c2), true);
    assert.throws(() => invoke(302, [c1, dst, null]), /cannot insert a node into its descendant/);
    assertInPlaceOrder(src, [s1]);
    assertInPlaceOrder(dst, [t1, sub, t2]);
    assertInPlaceOrder(sub, [c1, c2]);
    // Mutating `src`, `sub`, and `dst` exercises updated head and sibling links.
    const s0 = dom.rt.element("view"), cMid = dom.rt.element("view"), tMid = dom.rt.element("view");
    invoke(302, [src, s0, s1]);
    invoke(302, [sub, cMid, c2]);
    invoke(302, [dst, tMid, t2]);
    assertInPlaceOrder(src, [s0, s1]);
    assertInPlaceOrder(sub, [c1, cMid, c2]);
    assertInPlaceOrder(dst, [t1, sub, tMid, t2]);

    // 3. Op 307 releasing a parent while its children are still linked, followed
    // by inserting before its former sibling (middle and head) and at the tail.
    const root = dom.rt.element("view");
    const headParent = dom.rt.element("view"), midParent = dom.rt.element("view"), tailParent = dom.rt.element("view");
    const sib1 = dom.rt.element("view"), sib2 = dom.rt.element("view");
    const hChild = dom.rt.element("view");
    const mChild1 = dom.rt.element("view"), mChild2 = dom.rt.element("view");
    const tChild = dom.rt.element("view");
    dom.rt.append(headParent, hChild);
    dom.rt.append(midParent, mChild1);
    dom.rt.append(midParent, mChild2);
    dom.rt.append(tailParent, tChild);
    dom.rt.append(root, headParent);
    dom.rt.append(root, sib1);
    dom.rt.append(root, midParent);
    dom.rt.append(root, sib2);
    dom.rt.append(root, tailParent);

    invoke(307, [values.nodeIds.get(midParent)]);
    assert.equal(contains(root, midParent), false);
    assert.equal(contains(root, mChild1), false);
    assert.equal(contains(root, mChild2), false);
    assert.equal(contains(midParent, mChild1), false);
    assert.equal(contains(midParent, mChild2), false);
    assertInPlaceOrder(root, [headParent, sib1, sib2, tailParent]);
    // Inserting before `sib2` would trap in `link_child_before` if `sib2.prev_sibling`
    // still pointed at the released `midParent`.
    const beforeSib2 = dom.rt.element("view");
    invoke(302, [root, beforeSib2, sib2]);
    assertInPlaceOrder(root, [headParent, sib1, beforeSib2, sib2, tailParent]);

    // Releasing the head parent with a linked child clears `sib1.prev_sibling`.
    invoke(307, [values.nodeIds.get(headParent)]);
    assert.equal(contains(root, hChild), false);
    assert.equal(contains(headParent, hChild), false);
    assertInPlaceOrder(root, [sib1, beforeSib2, sib2, tailParent]);
    const beforeSib1 = dom.rt.element("view");
    invoke(302, [root, beforeSib1, sib1]);
    assertInPlaceOrder(root, [beforeSib1, sib1, beforeSib2, sib2, tailParent]);

    // Releasing the tail parent with a linked child updates `root.last_child` so append does not trap.
    invoke(307, [values.nodeIds.get(tailParent)]);
    assert.equal(contains(root, tChild), false);
    assert.equal(contains(tailParent, tChild), false);
    assertInPlaceOrder(root, [beforeSib1, sib1, beforeSib2, sib2]);
    const atTail = dom.rt.element("view");
    invoke(302, [root, atTail, null]);
    assertInPlaceOrder(root, [beforeSib1, sib1, beforeSib2, sib2, atTail]);

    // Reference tracing sees no mirrors for released parents, and detached children
    // can be re-inserted cleanly without stale parent or sibling links.
    values.collect(values.trace);
    assert.equal(values.mirrors.get(headParent), undefined);
    assert.equal(values.mirrors.get(midParent), undefined);
    assert.equal(values.mirrors.get(tailParent), undefined);
    assert.equal(values.mirrors.get(root)?.includes(midParent), false);
    assert.equal(values.mirrors.get(root)?.includes(beforeSib2), true);
    invoke(302, [root, mChild2, sib2]);
    invoke(302, [root, mChild1, mChild2]);
    assert.equal(contains(root, mChild1), true);
    assert.equal(contains(root, mChild2), true);
    assertInPlaceOrder(root, [beforeSib1, sib1, beforeSib2, mChild1, mChild2, sib2, atTail]);
  } finally { f.close(); }
});

test("keyed rows skip unchanged index writes and structure-preserving churn while tracking moves and errors", { skip: !path }, async () => {
  const { api, dom, invoke, close } = await fixture();
  try {
    // Custom factory directly verifies index.set is skipped when position is unchanged
    // and resyncs cleanly if index.set throws.
    const listId = invoke(310, []);
    let indexSetCalls = 0;
    let failIndexOnce = false;
    const lastIndex = new Map();
    const factory = (item, pos) => {
      const id = item.id;
      lastIndex.set(id, pos);
      return {
        item: { set() {} },
        index: {
          set(next) {
            indexSetCalls++;
            lastIndex.set(id, next);
            if (failIndexOnce) {
              failIndexOnce = false;
              throw new Error("index setter failed");
            }
          },
        },
        output: id,
        dispose() {},
      };
    };
    const key = item => item.id;
    const out0 = invoke(311, [listId, [{ id: "a" }, { id: "b" }, { id: "c" }], factory, key]);
    assert.deepEqual(out0, ["a", "b", "c"]);
    assert.equal(indexSetCalls, 0);

    // Same keys, same order: zero index.set calls, identical cached array returned.
    const out1 = invoke(311, [listId, [{ id: "a" }, { id: "b" }, { id: "c" }], factory, key]);
    assert.equal(out1, out0);
    assert.equal(indexSetCalls, 0);

    // Reverse: b stays at 1 (no write), a and c move (2 index.set calls), fresh array.
    const out2 = invoke(311, [listId, [{ id: "c" }, { id: "b" }, { id: "a" }], factory, key]);
    assert.notEqual(out2, out0);
    assert.deepEqual(out2, ["c", "b", "a"]);
    assert.equal(indexSetCalls, 2);
    assert.deepEqual(Object.fromEntries(lastIndex), { a: 2, b: 1, c: 0 });

    // If index.set throws after mutating the row's signal, moving the row back to its
    // prior position still writes the index instead of treating it as unchanged.
    failIndexOnce = true;
    assert.throws(() => invoke(311, [listId, [{ id: "a" }, { id: "b" }, { id: "c" }], factory, key]), /index setter failed/);
    assert.equal(lastIndex.get("a"), 0);
    // Row "a" was kept at index 0 in `next` (old_len=1); moving it back to index 2
    // must still write its index rather than assuming it never changed.
    const out3 = invoke(311, [listId, [{ id: "x" }, { id: "y" }, { id: "a" }], factory, key]);
    assert.deepEqual(out3, ["x", "y", "a"]);
    assert.equal(lastIndex.get("a"), 2);
    invoke(312, [listId]);

    // A throwing `output` getter on a newly created row still disposes that row.
    let badDisposed = 0;
    const badListId = invoke(310, []);
    assert.throws(
      () => invoke(311, [badListId, ["x"], () => ({
        get output() { throw new Error("output failed"); },
        dispose() { badDisposed++; },
      }), null]),
      /output failed/,
    );
    assert.equal(badDisposed, 1);
    invoke(312, [badListId]);

    // Throwing at index 1 after matching index 0 invalidates cached outputs even when
    // recovery has the same length and order as the surviving prefix.
    const items = api.signal([
      { id: "a", label: "A0" },
      { id: "b", label: "B0" },
    ]);
    let failOn = null;
    const seenLabels = new Map();
    let rowsMemo;
    let dispose;
    api.root(stop => {
      dispose = stop;
      const parent = dom.rt.element("view");
      rowsMemo = dom.rt.each(
        items,
        item => {
          const id = item().id;
          api.effect(() => { seenLabels.set(id, item().label); });
          return dom.rt.text(id);
        },
        item => {
          if (item.id === failOn) throw new Error("key failed");
          return item.id;
        },
      );
      dom.rt.insert(parent, rowsMemo);
    });
    const initial = rowsMemo();
    items.set([{ id: "a", label: "A1" }, { id: "b", label: "B1" }]);
    assert.equal(rowsMemo(), initial);
    assert.deepEqual(Object.fromEntries(seenLabels), { a: "A1", b: "B1" });

    failOn = "b";
    assert.throws(() => items.set([{ id: "a", label: "A2" }, { id: "b", label: "B2" }]), /key failed/);
    failOn = null;
    // Surviving prefix has only ["a"]; recovery with ["a"] has same_order=true and must
    // return a 1-element array, not the stale 2-element cached array.
    items.set([{ id: "a", label: "A3" }]);
    assert.equal(rowsMemo().length, 1);
    assert.equal(seenLabels.get("a"), "A3");
    dispose();
  } finally { close(); }
});

test("direct signal reads and writes avoid per-field handle unpacking across the value bridge", { skip: !path }, async () => {
  const f = await fixture();
  try {
    const flag = f.api.signal(false);
    const count = f.api.signal(1);

    f.resetValueCalls();
    assert.equal(flag(), false);
    assert.equal(f.valueCalls, 0);

    f.resetValueCalls();
    assert.equal(flag.set(true), true);
    assert.equal(f.valueCalls, 0);
    assert.equal(flag(), true);

    f.resetValueCalls();
    assert.equal(count(), 1);
    assert.ok(f.valueCalls <= 1, `expected <= 1 value bridge call for read, got ${f.valueCalls}`);

    f.resetValueCalls();
    assert.equal(count.set(2), 2);
    assert.ok(f.valueCalls <= 2, `expected <= 2 value bridge calls for write, got ${f.valueCalls}`);
    assert.equal(count(), 2);
  } finally { f.close(); }
});

// #7423: every argument crossed as an item of an array, to be read, retained
// and released on its own, so a static view took some 200 calls.
test("making an element takes a few value bridge calls per prop", { skip: !path }, async () => {
  const f = await fixture();
  try {
    let node;
    const count = body => { f.resetValueCalls(); body(); return f.valueCalls; };
    f.api.root(() => {
      const created = count(() => { node = f.dom.rt.element("view"); });
      assert.ok(created <= 6, `element: ${created}`);
      const prop = count(() => f.dom.rt.prop(node, "testID", "a"));
      assert.ok(prop <= 6, `string prop: ${prop}`);
      const style = count(() => f.dom.rt.prop(node, "style", { width: 20 }));
      assert.ok(style <= 15, `style of one property: ${style}`);
      const effect = count(() => f.api.renderEffect(() => {}));
      assert.ok(effect <= 5, `effect: ${effect}`);
      const untracked = count(() => f.api.untracked(() => {}));
      assert.ok(untracked <= 1, `untracked: ${untracked}`);
      const computed = count(() => f.api.computed(() => 1));
      assert.ok(computed <= 5, `computed: ${computed}`);
    });
  } finally { f.close(); }
});

test("call arguments keep their values, missing ones are undefined and text of any length crosses whole", { skip: !path }, async () => {
  const f = await fixture();
  try {
    // A context's fallback comes back as it was given.
    const symbol = Symbol("s"), object = {}, fn = () => {};
    for (const value of [undefined, null, false, true, 0, NaN, 4294967295, -1, "", "é", "😀".repeat(40), "a".repeat(64), "a".repeat(65), symbol, object, fn, 5n]) {
      assert.ok(Object.is(f.invoke(112, [{}, value]), value), String(value));
    }
    assert.equal(f.invoke(112, [{}]), undefined);
    // Text around the sizes of the buffers it is read into.
    const { echo } = f.modules().exports.get("test/browser").CallbackBox;
    for (const text of ["", "a", "é", "a".repeat(32), "a".repeat(33), "a".repeat(31) + "é", "é".repeat(32), "é".repeat(33), "a".repeat(63) + "é", "a".repeat(64), "a".repeat(65), "中".repeat(200), "😀".repeat(200)]) {
      assert.equal(echo(text), text);
    }
    assert.equal(echo("\ud800"), "\ufffd");
    assert.throws(() => f.invoke(301, [1]), /expected text/);
    assert.throws(() => f.invoke(301, []), /expected text/);
  } finally { f.close(); }
});

test("linked signals follow their source until set, as in nsh-js", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const seen = [];
  let dispose, options, selected;
  api.root(stop => {
    dispose = stop;
    options = api.signal(["a", "b"]);
    selected = api.linkedSignal(() => options()[0]);
    api.effect(() => seen.push(selected()));
  });
  assert.deepEqual(seen, ["a"]);
  selected.set("b"); assert.equal(selected(), "b");
  selected.update(v => v + "!"); assert.equal(selected(), "b!");
  // The source changes: the derived value again, even when equal to before.
  options.set(["a", "c"]); assert.equal(selected(), "a");
  selected.set("c"); options.set(["c"]); assert.equal(selected(), "c");
  assert.deepEqual(seen, ["a", "b", "b!", "a", "c"]);
  dispose(); close();
});

test("loading boundaries show their fallback until first loads end and async computeds track their reads", { skip: !path }, async () => {
  const { api, invoke, close, live } = await fixture();
  const { createResource } = await import("./resource.js");
  const resource = createResource(invoke, api, live, () => {});
  const read = v => typeof v === "function" ? read(v()) : v;
  const loads = [], aborted = [];
  let output, dispose, id, user;
  api.root(stop => {
    dispose = stop;
    id = api.signal(1);
    output = api.Loading({
      fallback: () => "loading",
      get children() {
        user = resource.tracked(async info => {
          const n = id();
          info.signal.addEventListener("abort", () => aborted.push(n));
          return await new Promise(resolve => loads.push(resolve));
        });
        // A resource with an initial value does not hold the boundary.
        resource(() => new Promise(() => {}), { initialValue: 0 });
        return () => `${user.state()} ${user() ?? "-"}`;
      },
    });
  });
  assert.equal(read(output), "loading");
  assert.equal(loads.length, 1);
  // A new read value supersedes the running load.
  id.set(2);
  assert.deepEqual(aborted, [1]);
  assert.equal(loads.length, 2);
  loads[0]("one"); await new Promise(resolve => setImmediate(resolve));
  assert.equal(read(output), "loading");
  loads[1]("two"); await new Promise(resolve => setImmediate(resolve));
  assert.equal(read(output), "ready two");
  // Loading again keeps the content, not the fallback.
  user.refetch();
  assert.equal(read(output), "refreshing two");
  dispose(); close();
});

// A lone child's getter holds the app's expression as written
// (`{items().map(..)}`), with no effect of its own: the boundary and the
// provider read it again when what it reads changes.
test("a lone child of ErrorBoundary, Loading and a provider follows what its expression reads", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const Name = api.context("none");
  const read = value => typeof value === "function" ? read(value()) : Array.isArray(value) ? value.flatMap(read) : [value];
  const cleaned = [];
  let dispose, count, outputs;
  api.root(stop => {
    dispose = stop;
    count = api.signal(1);
    const props = () => ({ value: "x", get children() {
      const value = count();
      api.cleanup(() => cleaned.push(value));
      // The function runs later: it still finds the provider.
      return [value].map(n => () => `${n} ${Name()}`);
    } });
    outputs = [api.ErrorBoundary(props()), api.Loading(props()), Name.Provider(props())];
  });
  assert.deepEqual(outputs.flatMap(read), ["1 none", "1 none", "1 x"]);
  count.set(2);
  assert.deepEqual(outputs.flatMap(read), ["2 none", "2 none", "2 x"]);
  assert.deepEqual(cleaned, [1, 1, 1]);
  dispose();
  assert.deepEqual(cleaned, [1, 1, 1, 2, 2, 2]);
  close();
});

test("a lone child that throws when read again reaches its own boundary, and reset reads it again", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const read = value => typeof value === "function" ? read(value()) : value;
  let dispose, count, output, reset, runs = 0;
  api.root(stop => {
    dispose = stop;
    count = api.signal(1);
    output = api.ErrorBoundary({
      fallback: () => "outer",
      get children() {
        return api.ErrorBoundary({
          fallback: (error, again) => { reset = again; return `caught ${error.message}`; },
          get children() { runs++; if (count() === 2) throw new Error("two"); return `Item ${count()}`; },
        });
      },
    });
  });
  assert.equal(read(output), "Item 1");
  count.set(2);
  assert.equal(read(output), "caught two");
  assert.equal(runs, 2);
  // The children are gone: only the reset reads them again.
  count.set(3);
  assert.equal(read(output), "caught two");
  reset();
  assert.equal(read(output), "Item 3");
  count.set(4);
  assert.deepEqual([read(output), runs], ["Item 4", 4]);
  dispose();
  close();
});

test("a provider's lone child that throws is rendered once, whatever is around it", { skip: !path }, async () => {
  for (const boundary of [true, false]) {
    const { api, close } = await fixture();
    const Name = api.context("none");
    const read = value => typeof value === "function" ? read(value()) : value;
    let runs = 0;
    const provide = depth => (depth % 2 ? Name.Provider : api.Loading)({ value: "x", get children() {
      if (depth) return provide(depth - 1);
      runs++;
      throw new Error("child");
    } });
    // Read after the root is made: a boundary gets the error as that ends.
    const render = () => read(api.root(() => boundary
      ? api.ErrorBoundary({ fallback: error => `caught ${error.message}`, get children() { return provide(5); } })
      : provide(5)));
    if (boundary) assert.equal(render(), "caught child");
    else assert.throws(render, /child/);
    assert.equal(runs, 1, `boundary: ${boundary}`);
    close();
  }
});

// Setting the context again on each run would stack a frame per run, which
// every lookup walks and whose drop recurses.
test("a lone child read many times keeps the one context set for it", { skip: !path }, async () => {
  const { api, close } = await fixture();
  const Name = api.context("none");
  const seen = [];
  let dispose, count;
  api.root(stop => {
    dispose = stop;
    count = api.signal(0);
    const props = () => ({ value: "x", get children() {
      const value = count();
      return () => { if (value % 20000 === 0) seen.push(`${value} ${Name()}`); };
    } });
    const outputs = [api.ErrorBoundary(props()), api.Loading(props()), Name.Provider(props())];
    api.renderEffect(() => outputs.forEach(read => read()));
  });
  for (let i = 1; i <= 20000; i++) count.set(i);
  assert.deepEqual(seen, ["0 none", "0 none", "0 x", "20000 none", "20000 none", "20000 x"]);
  assert.doesNotThrow(dispose);
  close();
});

test("Loading waits for a lone child read again, and keeps showing its children once it has", { skip: !path }, async () => {
  const { api, invoke, close, live } = await fixture();
  const { createResource } = await import("./resource.js");
  const resource = createResource(invoke, api, live, () => {});
  const read = value => typeof value === "function" ? read(value()) : value;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const loads = [];
  let dispose, id, output, fallbacks = 0;
  api.root(stop => {
    dispose = stop;
    id = api.signal(1);
    output = api.Loading({
      fallback: () => { fallbacks++; return "loading"; },
      get children() {
        const n = id();
        const data = resource(() => new Promise(resolve => loads.push(resolve)));
        return () => `${n} ${data() ?? "pending"}`;
      },
    });
  });
  assert.equal(read(output), "loading");
  id.set(2);
  assert.equal(read(output), "loading");
  loads[0]("old"); await settle();
  assert.equal(read(output), "loading");
  loads[1]("new"); await settle();
  assert.equal(read(output), "2 new");
  id.set(3);
  assert.equal(read(output), "3 pending");
  assert.equal(fallbacks, 1);
  dispose();
  close();
});

test("unmounted If, Each, scroll content, component renders, and root mounts emit Op::Release synchronously", { skip: !path }, async () => {
  const f = await fixture();
  const { api, dom, values, components, invoke } = f;
  const releasedIds = ops => ops.filter(([kind]) => kind === "release").map(([, id]) => id);
  try {
    const show = api.signal(true);
    const items = api.signal(["a", "b"]);
    const HostComponent = components.make({ name: "Fixture", id: 0, props: [], events: ["change"], methods: [], hostProps: [] }, () => {});
    let dispose, container, branchRoot, hostNode, renderChild, scrollView, scrollChild, externalNode, rowNodes = new Map();

    api.root(stop => {
      dispose = stop;
      container = dom.rt.element("view");
      externalNode = dom.rt.element("view");
      dom.rt.insert(container, [
        dom.rt.cond(show, () => {
          branchRoot = dom.rt.element("view");
          hostNode = HostComponent({
            onChange() {},
            cell() { renderChild = dom.rt.element("text"); return renderChild; },
          });
          scrollView = dom.rt.element("scroll");
          dom.rt.prop(scrollView, "contentClass", "p-2");
          scrollChild = dom.rt.element("view");
          dom.rt.append(scrollView, scrollChild);
          dom.rt.append(branchRoot, hostNode);
          dom.rt.append(branchRoot, scrollView);
          dom.rt.append(branchRoot, externalNode);
          return branchRoot;
        }),
        dom.rt.each(items, item => {
          const key = item();
          const row = dom.rt.element("view");
          const label = dom.rt.text(key);
          dom.rt.append(row, label);
          rowNodes.set(key, [row, label]);
          return row;
        }, item => item),
      ]);
    });

    const hostId = values.nodeIds.get(hostNode);
    components.render(hostId, "cell", "k1", 1);
    f.takeOps();

    const branchId = values.nodeIds.get(branchRoot);
    const renderChildId = values.nodeIds.get(renderChild);
    const scrollId = values.nodeIds.get(scrollView);
    const scrollChildId = values.nodeIds.get(scrollChild);
    const externalId = values.nodeIds.get(externalNode);

    // 1. Toggling <If> off releases the entire disposed subtree synchronously
    //    (after SetListened(false) and Remove), without releasing `externalNode`.
    show.set(false);
    const ifOps = f.takeOps();
    const ifReleased = releasedIds(ifOps);
    for (const id of [branchId, hostId, renderChildId, scrollId, scrollChildId]) {
      assert.ok(ifReleased.includes(id), `expected node ${id} to be released synchronously`);
      assert.equal(values.nodes.has(id), false, `expected node ${id} to be dropped from values.nodes`);
    }
    const unlistenedAt = ifOps.findIndex(([k, id, on]) => k === "listened" && id === hostId && on === false);
    const removedAt = ifOps.findIndex(([k, , child]) => k === "remove" && child === branchId);
    const hostReleasedAt = ifOps.findIndex(([k, id]) => k === "release" && id === hostId);
    assert.ok(unlistenedAt >= 0 && unlistenedAt < hostReleasedAt, "SetListened(false) must precede Op::Release");
    assert.ok(removedAt >= 0 && removedAt < hostReleasedAt, "Op::Remove must precede Op::Release");
    assert.ok(!ifReleased.includes(externalId), "externally owned node must not be released");
    assert.equal(values.nodes.has(externalId), true);
    // Externally owned node can be re-inserted cleanly into a live parent.
    assert.doesNotThrow(() => invoke(302, [container, externalNode, null]));

    // 2. Removing a row from <Each> releases only the removed row's subtree.
    const [rowA, labelA] = rowNodes.get("a");
    const [rowB, labelB] = rowNodes.get("b");
    const rowAId = values.nodeIds.get(rowA), labelAId = values.nodeIds.get(labelA);
    const rowBId = values.nodeIds.get(rowB), labelBId = values.nodeIds.get(labelB);
    f.takeOps();
    items.set(["b"]);
    const eachReleased = releasedIds(f.takeOps());
    assert.ok(eachReleased.includes(rowAId) && eachReleased.includes(labelAId));
    assert.ok(!eachReleased.includes(rowBId) && !eachReleased.includes(labelBId));

    // 3. Removing and re-inserting a live node inside the same batch does not release it.
    const target = dom.rt.element("view");
    let moved;
    api.root(stopMoved => {
      moved = dom.rt.element("view");
      dom.rt.append(container, moved);
      api.batch(() => {
        invoke(306, [container, moved]);
        stopMoved();
        invoke(302, [target, moved, null]);
      });
    });
    const movedId = values.nodeIds.get(moved);
    assert.ok(!releasedIds(f.takeOps()).includes(movedId));
    assert.equal(invoke(313, [values.nodeIds.get(target), movedId]), true);

    // 3b. Re-inserting a cached node from a disposed computation in a *later*
    //     batch is rejected because it was released when the earlier batch unwound.
    let cachedFromDisposed;
    api.root(stopCached => {
      cachedFromDisposed = dom.rt.element("view");
      dom.rt.append(container, cachedFromDisposed);
      invoke(306, [container, cachedFromDisposed]);
      stopCached();
    });
    assert.ok(releasedIds(f.takeOps()).includes(values.nodeIds.get(cachedFromDisposed)));
    assert.throws(() => invoke(302, [target, cachedFromDisposed, null]), /released child node/);

    // 4. Unmounting a root mount releases its mounted tree synchronously.
    let appNode;
    const unmount = dom.mount(() => {
      appNode = dom.rt.element("view");
      dom.rt.append(appNode, dom.rt.text("hello"));
      return appNode;
    }, {});
    const appId = values.nodeIds.get(appNode);
    f.takeOps();
    unmount();
    assert.ok(releasedIds(f.takeOps()).includes(appId));

    dispose();
  } finally { f.close(); }
});

test("weak values and detached cycles still collect under continuous boundary traffic", { skip: !path || !global.gc }, async () => {
  const f = await fixture();
  const modules = f.modules();
  const Box = modules.exports.get("test/browser").CallbackBox;
  const liveTick = f.api.signal(0);
  const liveView = f.dom.rt.element("view");
  let ticks = 0;
  // Continuous timer crossing the Wasm boundary every 4 ms: previously
  // `Values.promote()` re-strengthened all weak slots on every entry.
  const timer = setInterval(() => {
    ticks++;
    liveTick.set(ticks);
    liveTick();
    f.dom.rt.prop(liveView, "testID", `t-${ticks}`);
  }, 4);
  try {
    let domParentRef, domChildRef, signalRef, boxRef, escapedRef;
    f.api.root(dispose => {
      const parent = f.dom.rt.element("view"), child = f.dom.rt.element("view");
      f.dom.rt.append(parent, child);
      f.dom.rt.prop(child, "onPress", () => parent.focus());
      domParentRef = new WeakRef(parent);
      domChildRef = new WeakRef(child);
      dispose();
    });
    (() => {
      const box = {};
      const sig = f.api.signal(box);
      box.read = sig;
      signalRef = new WeakRef(sig);
    })();
    (() => {
      const obj = new Box(() => (obj ? 11 : 0));
      boxRef = new WeakRef(obj);
    })();
    (() => {
      const obj = new Box(() => (obj ? 99 : 0));
      obj.escape();
      escapedRef = new WeakRef(obj);
    })();

    // Let accounting weaken the cycles, then exercise multiple Wasm boundary
    // entries on the timer before and during GC.
    f.values.collect(f.values.trace);
    for (let i = 0; i < 40; i++) {
      await new Promise(resolve => setTimeout(resolve, 10));
      global.gc();
      if (ticks >= 10 && !domParentRef.deref() && !domChildRef.deref() && !signalRef.deref() && !boxRef.deref()) break;
    }
    assert.ok(ticks >= 10, `expected active timer traffic during GC, saw ${ticks} ticks`);
    assert.equal(domParentRef.deref(), undefined, "detached DOM parent cycle should collect under active timers");
    assert.equal(domChildRef.deref(), undefined, "detached DOM child cycle should collect under active timers");
    assert.equal(signalRef.deref(), undefined, "discarded signal cycle should collect under active timers");
    assert.equal(boxRef.deref(), undefined, "discarded class cycle should collect under active timers");
    assert.ok(escapedRef.deref(), "escaped class callback must remain live");
    assert.equal(Box.callKept(), 99);
    Box.clearKept();
  } finally {
    clearInterval(timer);
    modules.dispose();
    f.close();
  }
});
