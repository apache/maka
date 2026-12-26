// The browser host's resource facade without a browser or nsh.wasm:
// `node --expose-gc --test crates/nsh-platform-web/web/browser/resource.test.mjs`.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInThisContext } from "node:vm";
import { createResource } from "./resource.js";

function load(fetcher) {
  let cleanup;
  const invoke = op => {
    if (op === 800) return 1;
    if (op === 801) return [1, "pending"];
    if (op === 804) return "ready";
    if (op === 805) return "errored";
  };
  const signal = initial => {
    let value = initial;
    const read = () => value;
    read.set = next => { value = next; };
    read.update = update => { value = update(value); };
    return read;
  };
  const reactive = {
    signal,
    batch: fn => fn(),
    untracked: fn => fn(),
    renderEffect: fn => fn(),
    cleanup: fn => { cleanup = fn; },
  };
  createResource(invoke, reactive, () => true, () => {})(fetcher);
  return () => cleanup();
}

test("the signal of a load that resolved is not aborted when the resource goes away", async () => {
  let signal;
  const stop = load(info => { signal = info.signal; return Promise.resolve("done"); });
  await new Promise(resolve => setImmediate(resolve));
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that returned a plain value is not aborted when the resource goes away", () => {
  let signal;
  const stop = load(info => { signal = info.signal; return "done"; });
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that failed is not aborted when the resource goes away", async () => {
  let signal;
  const stop = load(info => { signal = info.signal; return Promise.reject(new Error("failed")); });
  await new Promise(resolve => setImmediate(resolve));
  stop();
  assert.equal(signal.aborted, false);
});

test("the signal of a load that still runs is aborted when the resource goes away", () => {
  let signal;
  const stop = load(info => { signal = info.signal; return new Promise(() => {}); });
  stop();
  assert.equal(signal.aborted, true);
});

test("a function source returning the same value does not abort or reload", () => {
  let runs = 0;
  let current = null;
  let listener = null;
  const subs = new Set();
  const signal = initial => {
    let value = initial;
    const listeners = new Set();
    const read = () => { if (listener) listeners.add(listener); return value; };
    read.set = next => {
      if (Object.is(value, next)) return;
      value = next;
      for (const fn of [...listeners]) fn();
    };
    read.update = update => read.set(update(value));
    return read;
  };
  const computed = fn => {
    let value;
    let initialized = false;
    const out = signal(undefined);
    const recompute = () => {
      const prev = listener;
      listener = recompute;
      let next;
      try { next = fn(); } finally { listener = prev; }
      if (!initialized || !Object.is(value, next)) {
        initialized = true;
        value = next;
        out.set(next);
      }
    };
    recompute();
    return () => out();
  };
  const renderEffect = fn => {
    let cleanup;
    const run = () => {
      cleanup?.();
      cleanup = undefined;
      const prev = listener;
      const prevCleanup = current;
      listener = run;
      current = c => { cleanup = c; };
      try { fn(); } finally { listener = prev; current = prevCleanup; }
    };
    subs.add(run);
    run();
  };
  const invoke = op => {
    if (op === 800) return 1;
    if (op === 801) return [++runs, "pending"];
    if (op === 802) return "unresolved";
    if (op === 804) return "ready";
    if (op === 805) return "errored";
  };
  const reactive = {
    signal,
    computed,
    batch: fn => fn(),
    untracked: fn => { const prev = listener; listener = null; try { return fn(); } finally { listener = prev; } },
    renderEffect,
    cleanup: fn => current?.(fn),
  };
  const route = signal("settings");
  const seen = [];
  const signals = [];
  const res = createResource(invoke, reactive, () => true, () => {})(
    () => route().startsWith("settings"),
    (key, info) => { seen.push(key); signals.push(info.signal); return new Promise(() => {}); },
  );
  assert.deepEqual(seen, [true]);
  assert.equal(signals[0].aborted, false);

  // Upstream signal changes, but derived source stays `true`: must not abort or reload.
  route.set("settings/badges");
  assert.deepEqual(seen, [true]);
  assert.equal(signals[0].aborted, false);

  // Explicit refetch still reloads.
  res.refetch();
  assert.deepEqual(seen, [true, true]);
  assert.equal(signals[0].aborted, true);
  assert.equal(signals[1].aborted, false);

  // Derived source changes to `false`: aborts and does not call fetcher.
  route.set("home");
  assert.deepEqual(seen, [true, true]);
  assert.equal(signals[1].aborted, true);

  // Derived source changes back to `true`: reloads once.
  route.set("settings/account");
  assert.deepEqual(seen, [true, true, true]);
});

// The factories as apps run them. Bundling drops statements without an effect,
// such as a `void read` meant to keep an object alive, so what a collection
// takes is checked in the generated file.
function shipped() {
  let scope;
  globalThis.__nsh_browser_bootstrap = value => { scope = value; };
  try { runInThisContext(readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8")); }
  finally { delete globalThis.__nsh_browser_bootstrap; }
  return scope;
}
const collect = async () => { for (let i = 0; i < 20; i++) { await new Promise(resolve => setTimeout(resolve, 5)); global.gc(); } };

test("a resource lives as long as its effect or a load, then goes", { skip: !global.gc }, async () => {
  const released = [], settled = [];
  const invoke = (op, [id]) => {
    if (op === 800) return 7;
    if (op === 801) return [1, "pending"];
    if (op === 804) { settled.push([...released]); return "ready"; }
    if (op === 807) released.push(id);
  };
  const signal = value => Object.assign(() => value, { set: next => { value = next; }, update: f => { value = f(value); } });
  // What the core holds of the resource: its effect, and the cleanup of its last run.
  // Only these functions touch it, so no reference stays in this test's own frame.
  const core = {};
  const reactive = {
    signal,
    batch: fn => fn(),
    untracked: fn => fn(),
    renderEffect: fn => { core.effect = fn; fn(); },
    cleanup: fn => { core.cleanup = fn; },
  };
  // Kept for the whole test, as an app keeps it: its registry goes with it.
  const resource = shipped().createResource(invoke, reactive, () => true, () => {});
  let finish;
  const make = () => { resource(() => new Promise(resolve => { finish = resolve; })); };
  const rerun = () => { core.cleanup(); core.effect(); };
  const dispose = () => { core.effect = undefined; core.cleanup(); core.cleanup = undefined; };
  make();
  await collect();
  assert.deepEqual(released, [], "its accessor is gone, its effect is not");
  rerun();
  dispose();
  await collect();
  assert.deepEqual(released, [], "its load still runs");
  finish("done");
  finish = undefined;
  await collect();
  assert.deepEqual(settled, [[]], "the load settled before the release");
  assert.deepEqual(released, [7]);
  assert.equal(typeof resource, "function");
});
